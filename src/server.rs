use crate::{
    coordinator::{Action, Coordinator},
    model::*,
    security::{self, Keys, Role},
    ui,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Form, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request as HttpRequest, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Session {
    owner: String,
    hash: String,
    expires: u64,
}
struct App {
    changes: tokio::sync::watch::Sender<u64>,
    dir: PathBuf,
    core: Mutex<Coordinator>,
    sessions: Mutex<BTreeMap<String, Session>>,
    tickets: Mutex<BTreeMap<String, Session>>,
    local: String,
    origin: Option<String>,
    demo: bool,
}
type Shared = Arc<App>;
#[derive(Clone)]
struct User {
    name: String,
    role: Role,
}
struct Error(StatusCode, String);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}
impl From<anyhow::Error> for Error {
    fn from(e: anyhow::Error) -> Self {
        Self(
            StatusCode::BAD_REQUEST,
            security::clip(&security::redact(&e.to_string()), 512),
        )
    }
}
type Web<T> = std::result::Result<T, Error>;
fn denied() -> Error {
    Error(StatusCode::FORBIDDEN, "Access denied".into())
}
fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}
fn cookie(headers: &HeaderMap) -> Option<&str> {
    let values = headers.get(header::COOKIE)?.to_str().ok()?;
    // A pre-upgrade cookie can still be present in the browser. Its position
    // in the header must not shadow an active Arzion session.
    ["arzion_session=", "relay_session="]
        .into_iter()
        .find_map(|prefix| {
            values
                .split(';')
                .find_map(|s| s.trim().strip_prefix(prefix))
        })
}
impl App {
    fn keys(&self) -> Web<Keys> {
        security::keys(&self.dir).map_err(|_| denied())
    }
    fn auth(&self, headers: &HeaderMap) -> Web<User> {
        let keys = self.keys()?;
        if let Some(key) = bearer(headers) {
            let hash = security::digest(key);
            let (name, device) = keys
                .iter()
                .find(|(_, d)| d.hash == hash && d.role != Role::Worker)
                .ok_or_else(denied)?;
            return Ok(User {
                name: name.clone(),
                role: device.role,
            });
        }
        let id = cookie(headers).ok_or_else(denied)?;
        let sessions = self.sessions.lock().map_err(|_| denied())?;
        let s = sessions
            .get(id)
            .filter(|s| s.expires > now())
            .ok_or_else(denied)?;
        let device = keys
            .get(&s.owner)
            .filter(|d| d.hash == s.hash && d.role != Role::Worker)
            .ok_or_else(denied)?;
        Ok(User {
            name: s.owner.clone(),
            role: device.role,
        })
    }
    fn core(&self) -> Web<std::sync::MutexGuard<'_, Coordinator>> {
        self.core.lock().map_err(|_| {
            Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Coordinator unavailable".into(),
            )
        })
    }
    fn check_admin(&self, headers: &HeaderMap) -> Web<User> {
        let user = self.auth(headers)?;
        if user.role != Role::Admin {
            return Err(denied());
        }
        Ok(user)
    }
}
async fn guard(State(app): State<Shared>, req: HttpRequest, next: Next) -> Response {
    let headers = req.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let local = format!("http://{host}") == app.local;
    let remote = app
        .origin
        .as_deref()
        .is_some_and(|origin| origin == format!("https://{host}"));
    if !local && !remote {
        return denied().into_response();
    }
    if req.method() == "POST" && bearer(headers).is_none() {
        let source = headers.get(header::ORIGIN).and_then(|h| h.to_str().ok());
        if (local && source != Some(app.local.as_str()))
            || (remote && source != app.origin.as_deref())
        {
            return denied().into_response();
        }
    }
    let changed = req.method() == "POST" && !req.uri().path().starts_with("/v1/upload/");
    let mut res = next.run(req).await;
    if changed && (res.status().is_success() || res.status().is_redirection()) {
        app.changes.send_modify(|n| *n = n.wrapping_add(1));
    }
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'; object-src 'none'"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    res
}
// A desktop shortcut can hand a browser a short-lived ticket instead of a device key.
// Only a local client holding a dashboard credential may mint a ticket.
async fn ticket(State(app): State<Shared>, headers: HeaderMap) -> Web<Json<String>> {
    let key = bearer(&headers).ok_or_else(denied)?;
    let user = app.auth(&headers)?;
    let mut tickets = app.tickets.lock().map_err(|_| denied())?;
    tickets.retain(|_, item| item.expires > now());
    let value = security::token();
    tickets.insert(
        security::digest(&value),
        Session {
            owner: user.name,
            hash: security::digest(key),
            expires: now() + 90,
        },
    );
    Ok(Json(value))
}
#[derive(Deserialize)]
struct Login {
    key: String,
}
async fn login(
    State(app): State<Shared>,
    headers: HeaderMap,
    Form(input): Form<Login>,
) -> Web<Response> {
    let map = app.keys()?;
    let local =
        headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) == Some(app.local.as_str());
    let device = if app.demo && local && input.key == "demo" {
        map.get_key_value("admin")
    } else {
        let hash = security::digest(input.key.trim());
        if let Some(ticket) = app.tickets.lock().map_err(|_| denied())?.remove(&hash) {
            map.get_key_value(&ticket.owner).filter(|(_, d)| {
                d.role != Role::Worker && ticket.hash == d.hash && ticket.expires > now()
            })
        } else {
            map.iter()
                .find(|(_, d)| d.hash == hash && d.role != Role::Worker)
        }
    };
    let Some((name, d)) = device else {
        return Ok((StatusCode::UNAUTHORIZED, Html(ui::signin(app.demo, true))).into_response());
    };
    let key = security::token();
    let mut sessions = app.sessions.lock().map_err(|_| denied())?;
    sessions.retain(|_, s| s.expires > now());
    if sessions.len() >= 128 {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Session limit".into()));
    }
    sessions.insert(
        key.clone(),
        Session {
            owner: name.clone(),
            hash: d.hash.clone(),
            expires: now() + 86400,
        },
    );
    let secure = if local { "" } else { "; Secure" };
    let mut response = Redirect::to("/").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "arzion_session={key}; HttpOnly; SameSite=Strict; Path=/; Max-Age=86400{secure}"
        ))
        .map_err(|_| denied())?,
    );
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "relay_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{secure}"
        ))
        .map_err(|_| denied())?,
    );
    Ok(response)
}
async fn logout(State(app): State<Shared>, headers: HeaderMap) -> Web<Redirect> {
    if let Some(key) = cookie(&headers) {
        app.sessions.lock().map_err(|_| denied())?.remove(key);
    }
    Ok(Redirect::to("/"))
}
fn granted(
    app: &App,
    headers: &HeaderMap,
    run: Id,
    source: Option<Id>,
) -> Web<Option<crate::ade::Blob>> {
    let hash = security::digest(bearer(headers).ok_or_else(denied)?);
    let keys = app.keys()?;
    let core = app.core()?;
    let tasks = &core.store.data.tasks;
    let (task, a) = crate::ade::by_run(tasks, run).ok_or_else(denied)?;
    if core.simulation
        || a.granted.is_none()
        || a.ended.is_some()
        || a.cancel
        || task.attempts.last().is_none_or(|item| item.id != run)
        || !keys
            .get(&a.host)
            .is_some_and(|k| k.role == Role::Worker && k.hash == hash)
    {
        return Err(denied());
    }
    let host = core.fleet.get(&a.host).ok_or_else(|| {
        Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Waiting for worker heartbeat".into(),
        )
    })?;
    let pr = host
        .metrics
        .projects
        .get(&task.request.project)
        .ok_or_else(denied)?;
    let group = pr.sync_id.ok_or_else(denied)?;
    if !pr.worktrees || task.request.work.as_ref().is_some_and(|w| w.group != group) {
        return Err(denied());
    }
    if let Some(id) = source {
        if !task
            .request
            .work
            .as_ref()
            .is_some_and(|w| w.sources.contains(&id))
        {
            return Err(denied());
        }
        let cp = crate::ade::checkpoint(tasks, id)
            .filter(|cp| cp.group == group)
            .ok_or_else(denied)?;
        Ok(Some(cp.blob.clone()))
    } else {
        if task.request.access == Access::Read || pr.access == Access::Read {
            return Err(denied());
        }
        Ok(None)
    }
}
async fn upload(
    State(app): State<Shared>,
    headers: HeaderMap,
    Path((run, offset)): Path<(Id, u64)>,
    body: axum::body::Bytes,
) -> Web<Json<u64>> {
    granted(&app, &headers, run, None)?;
    let field = |k: &str| {
        headers
            .get(k)
            .and_then(|h| h.to_str().ok())
            .ok_or_else(denied)
    };
    let b = crate::ade::Blob {
        run,
        digest: field("x-arzion-digest")?.to_owned(),
        bytes: field("x-arzion-size")?.parse().map_err(|_| denied())?,
    };
    let next =
        tokio::task::spawn_blocking(move || crate::transfer::put(&app.dir, &b, offset, &body))
            .await
            .context("Storage interrupted")??;
    Ok(Json(next))
}
async fn download(
    State(app): State<Shared>,
    headers: HeaderMap,
    Path((run, source, offset)): Path<(Id, Id, u64)>,
) -> Web<Vec<u8>> {
    let blob = granted(&app, &headers, run, Some(source))?.ok_or_else(denied)?;
    Ok(
        tokio::task::spawn_blocking(move || crate::transfer::get(&app.dir, &blob, offset))
            .await
            .context("Storage interrupted")??,
    )
}
async fn poll(
    State(app): State<Shared>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(report): Json<Poll>,
) -> Web<Json<Reply>> {
    let hash = security::digest(bearer(&headers).ok_or_else(denied)?);
    if !app
        .keys()?
        .get(&name)
        .is_some_and(|k| k.role == Role::Worker && k.hash == hash)
    {
        return Err(denied());
    }
    for u in &report.updates {
        if let Some(cp) = &u.progress.checkpoint {
            cp.validate()?;
            if cp.blob.run != u.run {
                return Err(denied());
            }
            crate::transfer::verified(&app.dir, &cp.blob)?;
        }
    }
    Ok(Json(app.core()?.poll(&name, report, now())?))
}
fn create(app: &App, user: &User, r: Request) -> Web<Id> {
    if r.access == Access::Full && user.role != Role::Admin {
        return Err(denied());
    }
    let mut core = app.core()?;
    let id = r.id;
    let result = core.submit(&user.name, r);
    if result.is_err() && core.store.data.tasks.contains_key(&id) {
        return Err(Error(StatusCode::CONFLICT, "Conflicting request ID".into()));
    }
    Ok(result?)
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Submission {
    New(Box<Request>),
    Legacy((Id, Provider, String)),
}
async fn submit(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Submission>,
) -> Web<Json<Id>> {
    let user = app.auth(&headers)?;
    let r = match body {
        Submission::New(r) => *r,
        Submission::Legacy((id, provider, prompt)) => Request {
            id,
            provider,
            prompt,
            ..Default::default()
        },
    };
    Ok(Json(create(&app, &user, r)?))
}
async fn control(
    State(app): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<Id>,
    Json(action): Json<Action>,
) -> Web<StatusCode> {
    let user = app.auth(&headers)?;
    app.core()?
        .action(&user.name, id, action, user.role == Role::Admin)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn settings(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(policy): Json<Policy>,
) -> Web<StatusCode> {
    let user = app.check_admin(&headers)?;
    app.core()?.policy(&user.name, policy)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn snapshot(State(app): State<Shared>, headers: HeaderMap) -> Web<Json<serde_json::Value>> {
    app.auth(&headers)?;
    let core = app.core()?;
    Ok(Json(
        json!({"version":PROTOCOL,"simulation":core.simulation,"workers":core.fleet,"policy":core.store.data.policy,"tasks":core.store.data.tasks,"now":now()}),
    ))
}
async fn status(
    State(app): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<Id>,
) -> Web<Json<Task>> {
    app.auth(&headers)?;
    Ok(Json(
        app.core()?
            .store
            .data
            .tasks
            .get(&id)
            .context("Task missing")?
            .clone(),
    ))
}
#[derive(Deserialize)]
struct Feed {
    task: Option<Id>,
}

// A slow browser only needs the latest snapshot. Persistent audit events use
// their own cursor so reconnects can reconcile without buffering every tick.
async fn stream(
    State(app): State<Shared>,
    headers: HeaderMap,
    Query(feed): Query<Feed>,
) -> Web<Response> {
    use axum::response::{
        Sse,
        sse::{Event, KeepAlive},
    };
    app.auth(&headers)?;
    if let Some(id) = feed.task
        && !app.core()?.store.data.tasks.contains_key(&id)
    {
        return Err(anyhow::anyhow!("Task missing").into());
    }
    let rx = app.changes.subscribe();
    let updates = futures_util::stream::unfold(
        (app, headers, rx, true),
        move |(app, headers, mut rx, first)| async move {
            if !first
                && matches!(
                    tokio::time::timeout(Duration::from_secs(10), rx.changed()).await,
                    Ok(Err(_))
                )
            {
                return None;
            }
            app.auth(&headers).ok()?;
            let cursor = *rx.borrow_and_update();
            let mut payload = json!({"revision":cursor,"now":now()});
            if let Some(id) = feed.task {
                let core = app.core().ok()?;
                let task = core.store.data.tasks.get(&id)?;
                payload["task"] = json!(id);
                payload["phase"] = json!(task.phase);
                if let Some(a) = task.last() {
                    payload["run"] = json!(a.id);
                    payload["host"] = json!(&a.host);
                    payload["progress"] = json!(&a.progress);
                }
            }
            let event = Event::default()
                .id(cursor.to_string())
                .data(payload.to_string());
            Some((
                Ok::<_, std::convert::Infallible>(event),
                (app, headers, rx, false),
            ))
        },
    );
    let mut res = Sse::new(updates)
        .keep_alive(KeepAlive::default())
        .into_response();
    res.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(res)
}
#[derive(Default, Deserialize)]
struct Cursor {
    #[serde(default)]
    after: u64,
}
async fn events(
    State(app): State<Shared>,
    headers: HeaderMap,
    Query(cursor): Query<Cursor>,
) -> Web<Json<Vec<(u64, Event)>>> {
    app.auth(&headers)?;
    Ok(Json(app.core()?.store.events(cursor.after)?))
}

#[derive(Deserialize, Default, Serialize)]
#[serde(default)]
pub struct View {
    pub handoff: Option<Id>,
    pub review: Option<Id>,
    pub project: String,
    pub group: Option<Id>,
    pub source: Option<Id>,
    pub page: String,
    pub task: Option<Id>,
    pub follow: Option<Id>,
    pub filter: String,
    pub machine: String,
    pub range: u32,
    pub mode: String,
}
async fn dashboard(
    State(app): State<Shared>,
    headers: HeaderMap,
    Query(view): Query<View>,
) -> Web<Html<String>> {
    let Ok(user) = app.auth(&headers) else {
        return Ok(Html(ui::signin(app.demo, false)));
    };
    let core = app.core()?;
    Ok(Html(ui::render(
        &core,
        &view,
        user.role == Role::Admin,
        &user.name,
    )))
}
async fn new_task(
    State(app): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<ui::TaskForm>,
) -> Web<Redirect> {
    let user = app.auth(&headers)?;
    let id = create(&app, &user, form.request()?)?;
    Ok(Redirect::to(&format!("/?task={id}")))
}
#[derive(Deserialize)]
struct WorkspaceForm {
    id: Id,
    op: crate::ade::Operation,
    project: String,
    group: Id,
    #[serde(default)]
    host: String,
    #[serde(default)]
    branch: String,
    #[serde(default)]
    reference: String,
    #[serde(default)]
    expected: String,
    #[serde(default)]
    previous: String,
    dirty: Option<String>,
    source: Option<Id>,
    other: Option<Id>,
    owner: Option<Id>,
}
async fn workspace_form(
    State(app): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<WorkspaceForm>,
) -> Web<Redirect> {
    let user = app.auth(&headers)?;
    use crate::ade::Operation;
    if form.op == Operation::Agent {
        return Err(denied());
    }
    let mut branch = form.branch.trim().to_owned();
    let mut expected = form.expected;
    if !form.reference.is_empty() {
        let (sha, name) = form
            .reference
            .split_once(':')
            .context("Choose a revision")?;
        expected = sha.into();
        branch = name.into();
    }
    let work = crate::ade::Work {
        op: form.op,
        group: form.group,
        branch: branch.clone(),
        expected,
        previous: form.previous.trim().into(),
        owner: form.owner,
        sources: form.source.into_iter().chain(form.other).collect(),
        dirty: form.dirty.is_some(),
        ..Default::default()
    };
    let label = if branch.is_empty() {
        form.project.clone()
    } else {
        branch
    };
    let r = Request {
        id: form.id,
        project: form.project,
        host: form.host,
        access: Access::Write,
        work: Some(work),
        prompt: format!("{} · {label}", form.op.label()),
        ..Request::default()
    };
    let id = create(&app, &user, r)?;
    Ok(Redirect::to(&format!("/?task={id}")))
}
#[derive(Deserialize)]
struct ActionForm {
    id: Id,
    action: String,
    question: Option<Id>,
    value: Option<String>,
    run: Option<Id>,
    access: Option<Access>,
    note: Option<Id>,
    line: Option<String>,
    path: Option<String>,
}
async fn action_form(
    State(app): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<ActionForm>,
) -> Web<Redirect> {
    let user = app.auth(&headers)?;
    let id = form.id;
    let action = match form.action.as_str() {
        "cancel" => Action::Cancel,
        "retry" => Action::Retry,
        "pause" => Action::Pause,
        "resume" => Action::Resume,
        "expand" => Action::Expand {
            access: form.access.unwrap_or_default(),
            combine: false,
        },
        "expand_combined" => Action::Expand {
            access: Access::Write,
            combine: true,
        },
        "answer" => Action::Answer {
            question: form.question.context("Missing question")?,
            value: form.value.context("Missing answer")?,
        },
        "manual" => Action::Answer {
            question: form.question.context("Missing conflict")?,
            value: format!(
                "manual\n{}",
                form.value.unwrap_or_default().replace("\r\n", "\n")
            ),
        },
        "comment" => Action::Comment {
            note: form.note.context("Missing note ID")?,
            run: form.run.context("Missing run")?,
            path: form.path.unwrap_or_default(),
            line: form
                .line
                .filter(|s| !s.is_empty())
                .map(|s| s.parse::<u32>())
                .transpose()
                .context("Use a positive line number")?,
            body: form.value.context("Missing feedback")?,
        },
        "mark" => Action::Mark {
            note: form.note.context("Missing note ID")?,
            resolved: form.value.as_deref() == Some("resolved"),
        },
        "resolve" => Action::Resolve {
            run: form.run.context("Missing run")?,
            confirmed_stopped: form.value.as_deref() == Some("confirmed"),
        },
        _ => return Err(denied()),
    };
    app.core()?
        .action(&user.name, id, action, user.role == Role::Admin)?;
    Ok(Redirect::to(&format!("/?task={id}")))
}
#[derive(Deserialize)]
struct SettingsForm {
    host: Option<String>,
    drain: Option<String>,
    slots: Option<usize>,
    bias: Option<i32>,
    cpu_stop: Option<u32>,
    cpu_resume: Option<u32>,
    cooldown: Option<u64>,
    weights: Option<String>,
}
async fn policy_form(
    State(app): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<SettingsForm>,
) -> Web<Redirect> {
    let user = app.check_admin(&headers)?;
    let mut core = app.core()?;
    let mut p = core.store.data.policy.clone();
    if let Some(host) = form.host {
        p.hosts.insert(
            host,
            Preference {
                drain: form.drain.is_some(),
                slots: form.slots,
                bias: form.bias.unwrap_or(0),
            },
        );
    } else {
        p.cpu_stop = form.cpu_stop.context("Missing limit")?;
        p.cpu_resume = form.cpu_resume.context("Missing threshold")?;
        p.cooldown = form.cooldown.context("Missing cooldown")?;
        let values = form
            .weights
            .context("Missing weights")?
            .split(',')
            .map(|s| s.trim().parse::<u32>())
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("Use whole numbers")?;
        p.weights = values
            .try_into()
            .map_err(|_| anyhow::anyhow!("Supply five weights"))?;
    }
    core.policy(&user.name, p)?;
    Ok(Redirect::to("/?page=settings"))
}
pub fn serve(dir: &std::path::Path, port: u16, simulation: bool, demo: bool) -> Result<()> {
    security::keys(dir)?;
    let origin = security::setting("ORIGIN").ok();
    if let Some(ref url) = origin {
        ensure!(
            !demo && security::https_origin(url),
            "Set ARZION_ORIGIN to the exact private HTTPS origin"
        );
    }
    let local = format!("http://127.0.0.1:{port}");
    let database = if simulation {
        dir.join("simulation")
    } else {
        dir.into()
    };
    security::private_dir(&database)?;
    let app = Arc::new(App {
        changes: tokio::sync::watch::channel(0).0,
        dir: dir.into(),
        core: Mutex::new(Coordinator::open(&database, simulation)?),
        sessions: Mutex::new(BTreeMap::new()),
        tickets: Mutex::new(BTreeMap::new()),
        local,
        origin,
        demo,
    });
    let routes = Router::new()
        .route("/", get(dashboard))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/new", post(new_task))
        .route("/workspace", post(workspace_form))
        .route("/action", post(action_form))
        .route("/settings", post(policy_form))
        .route(
            "/poll/{name}",
            post(|| async {
                (
                    StatusCode::UPGRADE_REQUIRED,
                    "Upgrade the worker to the two-stage v1 protocol",
                )
            }),
        )
        .route("/submit", post(submit))
        .route("/v1/tasks", post(submit))
        .route("/v1/tasks/{id}", get(status).post(control))
        .route("/v1/events", get(events))
        .route("/v1/stream", get(stream))
        .route("/v1/state", get(snapshot))
        .route("/v1/policy", post(settings))
        .route("/v1/ticket", post(ticket))
        .route("/v1/poll/{name}", post(poll))
        .route(
            "/v1/upload/{run}/{offset}",
            post(upload).layer(DefaultBodyLimit::max(crate::ade::CHUNK as usize)),
        )
        .route("/v1/download/{run}/{source}/{offset}", get(download))
        .route("/manifest.webmanifest", get(ui::manifest))
        .route("/icon-192.png", get(ui::icon_small))
        .route("/icon-512.png", get(ui::icon_large))
        .route("/favicon.ico", get(ui::icon_small))
        .route("/relay.css", get(ui::css))
        .route("/arzion.css", get(ui::css))
        .route("/assets/{name}", get(ui::asset))
        .route("/live.js", get(ui::script))
        .route("/live_bg.wasm", get(ui::wasm))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app.clone());
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
            println!(
                "Arzion Core · {} · {}",
                app.local,
                if simulation { "simulation" } else { "live" }
            );
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if let Ok(mut core) = app.core() {
                        if let Ok(keys) = app.keys() {
                            core.fleet.retain(|name, _| {
                                keys.get(name).is_some_and(|k| k.role == Role::Worker)
                            });
                        }
                        if core.tick(now()).is_err() {
                            eprintln!("Storage error during reconciliation")
                        }
                    }
                }
            });
            axum::serve(listener, routes).await
        })?;
    Ok(())
}
