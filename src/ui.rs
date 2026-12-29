use crate::{
    coordinator::Coordinator,
    model::*,
    planning, scheduler,
    security::{clip, redact},
    server::View,
};
use anyhow::{Context, Result, ensure};
use maud::{DOCTYPE, Html, html};
mod development;
mod mesh;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use time::{OffsetDateTime, macros::format_description};

pub async fn css() -> ([(&'static str, &'static str); 1], &'static str) {
    (
        [("content-type", "text/css")],
        include_str!("../assets/arzion.css"),
    )
}
pub async fn script() -> ([(&'static str, &'static str); 1], &'static str) {
    (
        [("content-type", "text/javascript")],
        include_str!("../assets/live.js"),
    )
}
pub async fn wasm() -> ([(&'static str, &'static str); 1], &'static [u8]) {
    (
        [("content-type", "application/wasm")],
        include_bytes!("../assets/live_bg.wasm"),
    )
}

pub async fn manifest() -> ([(&'static str, &'static str); 1], &'static str) {
    (
        [("content-type", "application/manifest+json")],
        include_str!("../assets/manifest.webmanifest"),
    )
}
pub async fn icon_small() -> ([(&'static str, &'static str); 1], &'static [u8]) {
    (
        [("content-type", "image/png")],
        include_bytes!("../assets/icon-192.png"),
    )
}
pub async fn icon_large() -> ([(&'static str, &'static str); 1], &'static [u8]) {
    (
        [("content-type", "image/png")],
        include_bytes!("../assets/icon-512.png"),
    )
}

#[derive(Deserialize)]
pub struct TaskForm {
    id: Id,
    provider: Provider,
    prompt: String,
    model: String,
    project: String,
    host: String,
    size: Size,
    access: Access,
    priority: u8,
    kind: Kind,
    follow: Option<Id>,
    handoff: Option<Id>,
    source: Option<Id>,
    group: Option<Id>,
    branch: Option<String>,
    tools: String,
    gpu: String,
    vram_mb: u64,
    base: String,
    retries: u8,
    dependencies: String,
}
impl TaskForm {
    pub fn request(mut self) -> Result<Request> {
        if self.project.contains(':') {
            ensure!(
                self.source.is_none()
                    && self.group.is_none()
                    && self.follow.is_none()
                    && self.handoff.is_none(),
                "This session already has a project"
            );
            let mut parts = self.project.splitn(3, ':');
            let alias = parts.next().context("Missing project")?.to_owned();
            self.group = Some(parts.next().context("Missing pairing")?.parse()?);
            self.source = Some(parts.next().context("Missing checkpoint")?.parse()?);
            self.project = alias;
        }
        ensure!(self.dependencies.len() < 1024, "Too many dependencies");
        Ok(Request {
            id: self.id,
            prompt: self.prompt,
            provider: self.provider,
            model: self.model.trim().into(),
            project: self.project,
            host: self.host,
            size: self.size,
            access: self.access,
            priority: self.priority,
            kind: self.kind,
            follow: self.follow,
            handoff: self.handoff,
            work: match (self.source, self.group) {
                (Some(source), Some(group)) => Some(crate::ade::Work {
                    group,
                    sources: vec![source],
                    branch: self.branch.unwrap_or_default().trim().into(),
                    ..Default::default()
                }),
                (None, None) => None,
                _ => anyhow::bail!("Choose an available project checkpoint"),
            },
            tools: self.tools.split_whitespace().map(String::from).collect(),
            gpu: self.gpu.trim().into(),
            vram_mb: self.vram_mb,
            base: self.base.trim().into(),
            retries: self.retries,
            dependencies: self
                .dependencies
                .split_whitespace()
                .map(str::parse)
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}
fn date(t: u64) -> String {
    OffsetDateTime::from_unix_timestamp(t as i64)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        .format(format_description!(
            "[month]-[day] [hour]:[minute]:[second]"
        ))
        .unwrap_or_default()
}
fn age(at: u64) -> String {
    let s = now().saturating_sub(at);
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}
fn mem(mb: u64) -> String {
    format!("{:.1} GiB", mb as f64 / 1024.)
}
fn provider(p: Provider) -> &'static str {
    match p {
        Provider::Codex => "Codex",
        Provider::Claude => "Claude Code",
        Provider::OpenCode => "OpenCode",
    }
}

pub async fn asset(
    axum::extract::Path(name): axum::extract::Path<String>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let data: &'static [u8] = match name.as_str() {
        "geist.woff2" => include_bytes!("../assets/fonts/geist.woff2"),
        "jetbrainsmono.woff2" => include_bytes!("../assets/fonts/jetbrainsmono.woff2"),
        "spacegrotesk.woff2" => include_bytes!("../assets/fonts/spacegrotesk.woff2"),
        "emblem.svg" => include_bytes!("../assets/emblem.svg"),
        "wordmark.svg" => include_bytes!("../assets/wordmark.svg"),
        _ => return axum::http::StatusCode::NOT_FOUND.into_response(),
    };
    let mime = if name.ends_with(".svg") {
        "image/svg+xml"
    } else {
        "font/woff2"
    };
    ([("content-type", mime)], data).into_response()
}

fn icon(name: &str) -> Html {
    html! {svg.i aria-hidden="true" focusable="false"{use href=(format!("#i-{name}")){}}}
}
fn phase(t: &Task) -> Html {
    let (label, shape) = if t.phase.reserved() && t.last().is_some_and(|a| a.cancel) {
        ("Cancelling", "clock")
    } else {
        match t.phase {
            Phase::Waiting => ("Needs input", "circle-help"),
            Phase::Unknown => ("Disconnected", "unplug"),
            Phase::Offered => ("Scheduled", "clock"),
            Phase::Starting => ("Starting", "loader"),
            Phase::Paused => ("Paused", "pause"),
            Phase::Running => ("Running", "activity"),
            Phase::Completed => ("Completed", "circle-check"),
            Phase::Cancelled => ("Cancelled", "circle-x"),
            Phase::Failed => ("Failed", "circle-alert"),
            Phase::Queued => ("Queued", "clock"),
        }
    };
    html! {span class=(format!("state {}",t.phase.key())){(icon(shape))(label)}}
}
fn logo() -> Html {
    html! {a.logo href="/" aria-label="Arzion home"{
    img.emblem src="/assets/emblem.svg" alt="";
    img.lettering src="/assets/wordmark.svg" alt="ARZION";
    }}
}
fn shell(title: &str, body: Html) -> String {
    html!{(DOCTYPE)html lang="en"{
 head{
 meta charset="utf-8";meta name="viewport" content="width=device-width, initial-scale=1";
 meta name="color-scheme" content="dark";meta name="theme-color" content="#090A0C";
 title{(title)" · Arzion"}
 link rel="preload" as="font" type="font/woff2" crossorigin="anonymous" href="/assets/geist.woff2";
 link rel="stylesheet" href="/arzion.css";
 link rel="manifest" href="/manifest.webmanifest";link rel="icon" href="/assets/emblem.svg";
 link rel="apple-touch-icon" href="/icon-192.png";
 script type="module" src="/live.js"{}
 }
 body{(Html::from_already_escaped_const(include_str!("../assets/symbols.svg")))(body)}
 }}.into_string()
}
pub fn signin(demo: bool, error: bool) -> String {
    shell(
        "Sign in",
        html! {main #login{
        section.auth{
        (logo())
        h1{(if demo{"Explore Arzion Deck"}else{"Sign in to Arzion Deck"})}
        @if error{p.warn role="alert"{"This key was rejected. Open Arzion again or check your device key."}}
        form method="post" action="/login"{
        @if demo{p{"Two simulated machines. No provider calls or project changes."}input type="hidden" name="key" value="demo";}
        @else{
        label{"Device key" input type="password" name="key" autocomplete="current-password" placeholder="Enter your Arzion key" required minlength="32";}
        small{"For automatic sign-in, open Arzion from your computer’s app menu. Use a separate operator key on other devices."}}
        button.primary type="submit"{(if demo{"Open simulation"}else{"Sign in"})(icon("arrow-right"))}
        }
        footer{(icon("shield-check"))"Private cluster" span{"v"(env!("CARGO_PKG_VERSION"))}}
        }
        }},
    )
}
const PAGES: [(&str, &str, &str); 8] = [
    ("", "Arzion Deck", "layout-dashboard"),
    ("queue", "Task queue", "list-checks"),
    ("running", "Running agents", "workflow"),
    ("sessions", "Conversations", "messages-square"),
    ("projects", "Workspaces", "folder-git-2"),
    ("devices", "Machines", "network"),
    ("history", "Activity", "activity"),
    ("settings", "Settings", "settings-2"),
];
fn heading(page: &str) -> &'static str {
    PAGES
        .iter()
        .find(|(k, _, _)| *k == page)
        .map_or("Arzion Deck", |(_, t, _)| *t)
}
fn links(page: &str) -> Html {
    html! {nav aria-label="Cluster"{
    @for (i,(key,label,shape)) in PAGES.into_iter().enumerate(){
    @if i==0{small.navtitle{"Workspace"}}
    @if i==5{small.navtitle{"System"}}
    @let active=key==page;
    a.active[active] aria-current=[active.then_some("page")] href=(format!("/?page={key}")){(icon(shape))(label)}
    }
    }}
}
fn identity(admin: bool, user: &str) -> Html {
    html! {
    div.identity{
    (icon("circle-user-round"))
    div{b{(user)}small{(if admin{"Administrator"}else{"Operator"})}}
    form action="/logout" method="post"{button.square title="Sign out" aria-label="Sign out"{(icon("log-out"))}}
    }}
}
fn uptime() -> Html {
    let clock =
        OffsetDateTime::from_unix_timestamp(now() as i64).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    html! {time #clock{(clock.format(format_description!("[hour]:[minute]:[second]")).unwrap_or_default())" UTC"}}
}

pub fn render(core: &Coordinator, v: &View, admin: bool, user: &str) -> String {
    let page = v.page.as_str();
    let title = if v.task.is_some() {
        "Task details"
    } else if page == "new" {
        if v.handoff.is_some() {
            "Hand off task"
        } else if v.follow.is_some() {
            "Follow-up"
        } else {
            "New task"
        }
    } else {
        heading(page)
    };
    let live = !matches!(page, "new" | "settings");
    let tasks = &core.store.data.tasks;
    let section = v.task.and_then(|id| tasks.get(&id)).map_or(page, |task| {
        if task.request.maintenance() {
            "projects"
        } else if task.request.follow.is_some() || task.request.handoff.is_some() {
            "sessions"
        } else {
            "queue"
        }
    });
    let mut attention: Vec<_> = tasks
        .values()
        .filter(|t| matches!(t.phase, Phase::Waiting | Phase::Unknown))
        .collect();
    attention.sort_by_key(|t| {
        std::cmp::Reverse((t.last().map_or(t.created, |a| a.offered), t.request.id))
    });
    shell(
        title,
        html! {
        a.skip href="#content"{"Skip to content"}
        aside.rail{
        div.brand{(logo())}
        (links(section))
        div.foot{
        div.coreline{(icon("server"))div{b{"Arzion Core"}small{"v"(env!("CARGO_PKG_VERSION"))}}span.signal title="Coordinator"{}}
        (identity(admin,user))
        }
        }
        main.workspace #content{
        header.topline{
        div.title{
        details.mobile{
        summary aria-label="Open navigation"{(icon("menu"))}
        div.menu{(logo())(links(section))(identity(admin,user))}
        }
        @if v.task.is_some(){a.square href="/?page=queue&filter=all" aria-label="All tasks"{(icon("arrow-left"))}}
        @if page.is_empty()&&v.task.is_none(){img.tiny-mark src="/assets/emblem.svg" alt="";}
        h1{(title)}
        @if core.simulation{span.sim{"Simulation"}}
        }
        div.toolbar{
        @if live{span.connection{span.signal{}span #connection role="status"{"Live"}}(uptime())}
        details.alerts{
        summary.square aria-label="Notifications" title="Notifications"{(icon("bell"))span #badge{@if !attention.is_empty(){span.dot{}}}}
        section{h3{"Notifications"}div #inbox{
        @if attention.is_empty(){p.muted{"No tasks need attention"}}
        @for t in &attention{a href=(format!("/?task={}",t.request.id)){(phase(t))span{(clip(&redact(&t.request.prompt),68))}}}
        }a.textlink href="/?page=settings"{"Notification settings"(icon("chevron-right"))}}
        }
        @if page!="new"{a.primary.new-task href="/?page=new" aria-label="New task"{(icon("plus"))span{"New task"}}}
        }
        }
        div.inset{
        @if core.simulation{p.demo{"Simulation uses local test workers. Provider calls are disabled."}}
        div #notice data-latest=[attention.first().map(|t|t.last().and_then(|a|a.progress.question.as_ref()).map_or(t.request.id,|q|q.id).to_string())]{
        @for t in attention.iter().filter(|t|Some(t.request.id)!=v.task).take(3){
        a.alert href=(format!("/?task={}",t.request.id)){(phase(t))span{(clip(&redact(&t.request.prompt),86))}"View"(icon("arrow-right"))}
        }}
        @if let Some(id)=v.task{
        @if let Some(t)=tasks.get(&id){div.task-detail{(detail(core,t,admin))}}@else{p.empty{"Task unavailable"}}
        }@else{
        @match page{
        "new"=>(compose(core,v,admin)),
        "devices"=>div #devices{(devices(core,v))},
        "projects"=>div #workspaces{(development::projects(core,v))},
        "settings"=>(settings(core,admin)),
        "history"=>div #events{(events(core))},
        "queue"|"running"|"sessions"=>div #queue{(queue(core,page,&v.filter))},
        _=>{
        div #summary{(summary(core))}
        div #capacity{(mesh::instrument(core,v))}
        div #queue{(queue(core,"",""))}
        }
        }}
        }
        }
        },
    )
}
fn summary(c: &Coordinator) -> Html {
    let tasks = &c.store.data.tasks;
    let online = c.fleet.values().filter(|h| h.online(now())).count();
    let slots: usize = c
        .fleet
        .iter()
        .filter(|(_, h)| h.online(now()))
        .map(|(name, h)| limit(c, name, h.metrics.slots))
        .sum();
    let running = tasks.values().filter(|t| t.phase.reserved()).count();
    let queued = tasks.values().filter(|t| t.phase == Phase::Queued).count();
    let done = tasks
        .values()
        .filter(|t| t.phase == Phase::Completed)
        .count();
    html! {div.stats{
    @for (key,label,glyph,value,total) in [
    ("devices","Machines online","monitor",online,Some(c.fleet.len())),
    ("running","Agent slots in use","workflow",running,Some(slots)),
    ("queue","Queued tasks","layers-3",queued,None),
    ("queue&filter=completed","Completed tasks","circle-check",done,None)]{
    a href=(format!("/?page={key}")){
    small{(icon(glyph))(label)}
    strong{(value) @if let Some(n)=total{span{" / "(n)}}}
    }
    }
    }}
}
fn limit(c: &Coordinator, name: &str, slots: usize) -> usize {
    c.store
        .data
        .policy
        .hosts
        .get(name)
        .and_then(|p| p.slots)
        .unwrap_or(slots)
        .min(slots)
}
fn queue(c: &Coordinator, page: &str, filter: &str) -> Html {
    let mut tasks: Vec<_> = c
        .store
        .data
        .tasks
        .values()
        .filter(|t| match page {
            "running" => t.phase.reserved(),
            "sessions" => t.last().is_some_and(|a| !a.progress.session.is_empty()),
            "queue" => {
                if filter == "all" {
                    true
                } else if filter.is_empty() {
                    t.phase == Phase::Queued
                } else {
                    t.phase.key() == filter
                }
            }
            _ => true,
        })
        .collect();
    tasks.sort_by_key(|t| std::cmp::Reverse((t.created, t.request.id)));
    if page == "queue" && filter.is_empty() {
        let order = scheduler::order(&c.store.data.tasks, now());
        let positions: BTreeMap<_, _> = order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        tasks.sort_by_key(|t| positions.get(&t.request.id).copied().unwrap_or(usize::MAX));
    }

    html! {section.panel.list{
    div.row.section-head{
    @if page.is_empty(){h2{"Recent tasks"}a.textlink href="/?page=queue&filter=all"{"View all"(icon("arrow-right"))}}
    @else if page=="queue"{
    div.tabs{@for (k,n) in [("","Queued"),("all","All"),("running","Running"),("completed","Completed"),("failed","Failed"),("cancelled","Cancelled")]{
    a.active[filter==k] href=(format!("/?page=queue&filter={k}")){(n)}}}}
    @else{h2{(if page=="sessions"{"Agent sessions"}else{"Arzion Swarm"})}small{(tasks.len())" "(if page=="sessions"{"sessions"}else{"active"})}}
    }
    @if tasks.is_empty(){div.empty{
    (icon(if page=="running"{"workflow"}else if page=="sessions"{"messages-square"}else{"list-checks"}))
    p{(match page{"running"=>"No agents are running","queue"=>"No tasks in this view","sessions"=>"No saved conversations",_=>"No tasks yet"})}
    a.textlink href="/?page=new"{"Create a task"(icon("arrow-right"))}}}
    @else{div.taskrow.labels{span{"Task"}span{"Provider"}span{"Machine"}span{"Status"}span{"Age"}span{}}
    @for t in tasks.iter().take(if page.is_empty(){8}else{usize::MAX}){
    a.taskrow href=(format!("/?task={}",t.request.id)){
    div.task-name{
        b{(clip(&redact(&t.request.prompt),110))}
        small{(t.request.project)" · "
            @if let Some(tr)=t.last().and_then(|a|a.progress.transfer.as_ref()){
                "Checkpoint "(tr.done.saturating_mul(100).checked_div(tr.blob.bytes).unwrap_or(0))"%"
            }@else if t.request.handoff.is_some(){"Handoff · "code{(short(t.request.id))}}
            @else if t.request.follow.is_some(){"Follow-up · "code{(short(t.request.id))}}
            @else if page=="running" && let Some(line)=t.last().and_then(|a|a.progress.log.lines().next_back()){(clip(line,60))}
            @else{code{(short(t.request.id))}}
        }
    }
    span.provider{(t.request.engine())}
    span.hostname{
    @if t.phase==Phase::Queued{"Pending"}@else if let Some(host)=t.host(){(icon(if c.fleet.get(host).is_some_and(|h|h.metrics.battery.is_some()){"laptop"}else{"monitor"}))(host)}
    @else{"Unassigned"}}
    div.taskstatus{(phase(t))}
    small.ago{(age(t.created))}
    (icon("chevron-right"))
    }
    }}
    }}
}
fn devices(c: &Coordinator, view: &View) -> Html {
    html! {(mesh::instrument(c,view))
    div.device-grid{
    @for (name,h) in &c.fleet{
    @let m=&h.metrics;
    section.panel.machine-spec{div.row{h2{(icon(if m.battery.is_some(){"laptop"}else{"monitor"}))(name)}small{"Last heartbeat "(age(h.seen))" ago"}}
    small{"Arzion Forge · "(if h.online(now()){"Connected"}else{"Offline"})}
    dl{
    dt{"Platform"}dd{(mesh::platform(m))" · "(m.cores)" cores · "(m.threads)" threads"}
    dt{"Resources"}dd{(mem(m.free_mb))" of "(mem(m.total_mb))" available · "(mem(m.disk_mb))" free disk"}
    dt{"Providers"}dd{(m.providers.iter().map(|p|provider(*p)).collect::<Vec<_>>().join(", "))}
    @if !m.login_required.is_empty(){dt{"Needs sign-in"}dd.warning{(m.login_required.iter().map(|p|provider(*p)).collect::<Vec<_>>().join(", "))}}
    @if let Some(pressure)=m.pressure{dt{"Memory stalls"}dd{(pressure)"% over the last 10 seconds"}}
    dt{"Tools detected"}dd{(m.tools.join(", "))}
    dt{"CPU average"}dd{(h.average)"% · "(h.reliability)"% recent heartbeat score"}
    @let (completed,failed,median)=scheduler::history(&c.store.data.tasks,name);
    dt{"Job history"}dd{(completed)" completed · "(failed)" failed" @if let Some(s)=median{" · median "(s)"s"}}
    dt{"Reserves"}dd{(m.reserve_mb)" MiB RAM · "(m.reserve_disk_mb)" MiB disk · "(m.reserve_cpu)"% of one core"}
    @if let Some(temp)=m.temperature{dt{"Temperature"}dd{(temp)" °C"}}
    @if let Some(b)=m.battery{dt{"Battery"}dd{(b)"% · "(if m.plugged==Some(true){"External power"}else{"On battery"})}}
    @if let Some(g)=&m.gpu{dt{"GPU"}dd{(g.backend)" · "(mem(g.free_mb))" VRAM free · "(g.utilization)"% used"}}
    }
    }
    }
    }}
}
fn local_projects(c: &Coordinator) -> Html {
    html! {section.panel{h2{"Project checkouts"}
    @for (name,h) in &c.fleet{
    @for (alias,p) in h.metrics.projects.iter().filter(|(_,p)|p.alias_of.is_none()){
    div.project{div{h3{(icon(if p.worktrees{"git-branch"}else{"folder-git-2"}))(alias)}small{(name)" · "(p.access.key())" · "(if p.worktrees{"Git worktrees"}else if alias=="scratch"{"Disposable folder"}else{"Single checkout"})}}
    code{(clip(&p.revision,12))}small{(mem(p.disk_mb))" free"}}
    }}
    @if c.fleet.is_empty(){p.empty{"Connect a worker to see its project aliases"}}
    }
    section.panel{h2{"Retained worktrees"}
    @if !c.store.data.tasks.values().flat_map(|t|&t.attempts).any(|a|a.progress.workspace.starts_with("arzion/")||a.progress.workspace.starts_with("relay/")){p.muted{"Isolated Git worktrees will appear here after a project runs."}}
    @for t in c.store.data.tasks.values().rev(){
    @for a in &t.attempts{
    @if a.progress.workspace.starts_with("arzion/")||a.progress.workspace.starts_with("relay/"){
    a.project href=(format!("/?task={}",t.request.id)){(t.request.project)code{(a.progress.workspace)}(a.host)}
    }}}
    }}
}
fn events(c: &Coordinator) -> Html {
    html! {section.panel.ledger{div.row.section-head{h2{"Audit trail"}small{"Coordinator time · UTC"}}
    div.event.labels{span{"Time"}span{"Actor"}span{"Event"}span{"Task"}}
    @for event in c.store.recent.iter().rev(){
    div.event{time{(date(event.at))}span{(event.actor)}span{(event.action)}
    @if let Some(id)=event.task{a href=(format!("/?task={id}")){(short(id))}}}
    }
    }}
}

fn compose(c: &Coordinator, v: &View, admin: bool) -> Html {
    let tasks = &c.store.data.tasks;
    let prior = v.follow.and_then(|id| tasks.get(&id));
    let handoff = v.handoff.and_then(|id| tasks.get(&id));
    let source = if let Some(t) = handoff {
        let restored = v
            .source
            .and_then(|id| crate::ade::checkpoint(tasks, id).map(|cp| (id, cp.group)));
        restored
            .or_else(|| crate::ade::continuation(tasks, t))
            .map(|(run, group)| (run, group, t.request.project.as_str()))
    } else {
        v.source.and_then(|id| {
            crate::ade::by_run(tasks, id).and_then(|(t, _)| {
                crate::ade::checkpoint(tasks, id)
                    .map(|cp| (id, cp.group, t.request.project.as_str()))
            })
        })
    };
    if (v.source.is_some() && source.is_none())
        || (v.handoff.is_some() && handoff.is_none())
        || (v.follow.is_some() && prior.is_none())
        || (v.follow.is_some() && (v.source.is_some() || v.handoff.is_some()))
    {
        return html! {section.panel{h2{"Session unavailable"}p{"Return to the previous task and choose an available checkpoint."}}};
    }
    let mut default = Request::default();
    if let Some((_, _, project)) = source {
        default.project = project.into()
    } else if label(&v.project) {
        default.project = v.project.clone()
    }
    let r = prior.or(handoff).map_or(&default, |t| &t.request);
    let mut aliases = BTreeSet::from(["scratch"]);
    for h in c.fleet.values() {
        aliases.extend(
            h.metrics
                .projects
                .iter()
                .filter(|(_, p)| p.alias_of.is_none())
                .map(|(name, _)| name.as_str()),
        );
    }
    aliases.insert(&r.project);
    let recent = if prior.is_none() && source.is_none() && handoff.is_none() {
        development::recent_points(c)
    } else {
        vec![]
    };
    html! {form.panel.compose.create method="post" action="/new"{
    div.row{h2{(icon("square-terminal"))"Task instructions"}small{"Arzion Swarm"}}
    input type="hidden" name="id" value=(Id::new_v4());
    @if let Some(t)=prior{
    input type="hidden" name="follow" value=(t.request.id);
    small{"Continue "(short(t.request.id))" on "(t.host().unwrap_or("its original worker"))}
    }
    @if let Some(review)=v.review{small{"Use comparison "(short(review))" and its open review notes."}}
    @if let Some(t)=handoff{
        input type="hidden" name="handoff" value=(t.request.id);
        p.hint{"A fresh session receives recent messages and open review notes from "(short(t.request.id))". "
        @if !t.phase.terminal(){"It will wait for the current run to stop. "}
        "Provider credentials and approvals stay on the original machine."}
    }
    @if let Some((run,group,_))=source{
        input type="hidden" name="group" value=(group);
        input type="hidden" name="source" value=(run);
        div.origin-line{(icon("git-branch"))span{(r.project)" · "(if crate::ade::checkpoint(tasks,run).is_some(){"Checkpoint "}else{"Pending checkpoint "})code{(crate::ade::checkpoint(tasks,run).map(|cp|cp.tip[..8].to_owned()).unwrap_or_else(||short(run)))}}"Isolated branch"}
    }
    label{span.sr{"Instructions"} textarea name="prompt" rows="6" placeholder="Describe the work and how to check it" required maxlength="32768" autofocus{}}
    div.fields{
    label{"Provider" select name="provider"{@for p in Provider::ALL{@if prior.is_none()||*p==r.provider{option value=(p.key()) selected[*p==r.provider]{(provider(*p))}}}}}
    label{"Project" select name="project"{
        @for a in aliases{@if (prior.is_none()&&source.is_none()&&handoff.is_none())||a==r.project{
            option value=(a) selected[a==r.project]{(a)@if recent.iter().any(|(t,_,_)|t.request.project==a){" · local checkout"}}
        }}
        @if !recent.is_empty(){
            optgroup label="Recent checkpoints"{
                @for (task,attempt,point) in &recent{
                    option value=(format!("{}:{}:{}",task.request.project,point.group,attempt.id)){
                        (task.request.project)" / "(development::branch_label(&attempt.progress.workspace))" · "(&point.tip[..8])" · "(attempt.host)
                    }
                }
            }
        }
    }}
    label{"Task type" select name="kind"{option value="task"{"Single task"}@if prior.is_none(){@if handoff.is_none(){option value="plan"{"Propose a plan"}} option value="review"{"Review changes"} @if source.is_none()&&handoff.is_none()&&admin&&c.fleet.values().any(|h|h.metrics.projects.values().any(|p|p.terminal)){option value="terminal"{"Interactive terminal"}}}}}
    label{"Machine" select name="host"{
    @if let Some(t)=prior{option value=(t.host().unwrap_or("")){(t.host().unwrap_or("Original worker"))}}
    @else{option value=""{"Automatic · Arzion Flux"}@for (name,h) in &c.fleet{@if source.is_none_or(|(_,group,_)|h.metrics.projects.get(&r.project).and_then(|p|p.sync_id)==Some(group)){option value=(name){(name)@if handoff.is_some_and(|t|t.host()==Some(name.as_str())){" · original"}}}}}
    }}
    label{"Access" select name="access"{
    option value="read"{"Read only"}
    @if (prior.is_none()&&handoff.is_none())||r.access>=Access::Write{option value="write"{"Workspace write"}}
    @if admin&&((prior.is_none()&&handoff.is_none()&&source.is_none())||r.access==Access::Full){option value="full"{"Full access on trusted worker"}}
    }}
    label{"Priority" select name="priority"{@for (i,p) in ["Lowest","Low","Normal","High","Highest"].iter().enumerate(){option value=(i) selected[i==2]{(p)}}}}
    }
    @if source.is_some(){
        label{"Branch name" input name="branch" placeholder="Use the run ID" maxlength="100";}
        small{"A write task publishes a new checkpoint for review. Plans and reviews use read-only access."}
    }@else if !recent.is_empty(){
        div.quick-source #quick-source hidden{
            label{"Isolated branch name" input name="branch" placeholder="Use the run ID" maxlength="100";}
        }
        small{"Choose a checkpoint under Project to use the same files on either machine. "a.textlink href="/?page=projects"{"Browse workspaces" (icon("arrow-up-right"))}}
    }@else if handoff.is_none()&&prior.is_none(){small{"Scratch runs read-only tasks in a new folder. Plans require review before dispatch."}}
    @if admin&&c.fleet.values().any(|h|h.metrics.projects.values().any(|p|p.terminal)){small{"For terminals, enter a session title and select a trusted full-access project. The terminal starts without sending a prompt."}}
    details{summary{"Model and resource requirements"}
    div.fields{
    label{"Model" input name="model" value=(r.model) placeholder="Provider default";}
    label{"Workload" select name="size"{@for s in Size::ALL{option value=(s.key()) selected[*s==r.size]{(s.key())" · "(s.mb())" MiB"}}}}
    label{"Required tools" input name="tools" placeholder="git node";}
    label{"Retries before launch" input type="number" name="retries" min="0" max="3" value="0";}
    label{"GPU backend" input name="gpu" placeholder="Optional";}
    label{"VRAM in MiB" input name="vram_mb" type="number" min="0" value="0";}
    }
    @if source.is_none(){label{"Base commit" input name="base" placeholder="Optional full commit ID" value=(r.base);}}@else{input type="hidden" name="base" value="";}
    label{"Dependencies" input name="dependencies" placeholder="Task UUIDs separated by spaces" value=(v.review.map(|id|id.to_string()).unwrap_or_default());}
    }
    p.feedback role="alert"{}div.row.formfoot{a href="/"{"Cancel"}button.primary{"Submit task"(icon("arrow-right"))}}
    }}
}

fn control(id: Id, action: &str, name: &str) -> Html {
    html! {form method="post" action="/action"{
    input type="hidden" name="id" value=(id);button name="action" value=(action){(name)}
    }}
}
fn detail(c: &Coordinator, t: &Task, admin: bool) -> Html {
    let r = &t.request;
    let id = r.id;
    html! {
    section.panel #task-meta{
    div.row{h2{(icon(if r.maintenance(){"git-branch"}else{"terminal"}))(r.engine())" · "(r.project)}small{(date(t.created))" UTC"}}
    p.prompt{(redact(&r.prompt))}
    code{(id)}
    div.meta{(r.access.key())" · "(r.size.key())" · priority "(r.priority)
    @if !r.maintenance(){" · "(if r.model.is_empty(){"Default model"}else{&r.model})}}
    @if let Some(w)=&r.work{
        @for run in &w.sources{
            @if let Some((task,attempt))=crate::ade::by_run(&c.store.data.tasks,*run){
                a.textlink href=(format!("/?task={}#changes",task.request.id)){(icon("git-branch"))@if r.kind==Kind::Review&&t.parent.is_some(){"Review source · "}(attempt.host)" · "(attempt.progress.checkpoint.as_ref().map(|cp|cp.tip[..8].to_owned()).unwrap_or_else(||short(*run)))}
            }
        }
    }
    @if let Some(parent)=t.parent.or(r.follow).or(r.handoff){a href=(format!("/?task={parent}")){"Parent task "(short(parent))}}
    (development::history(c,t))
    @for dep in &r.dependencies{a href=(format!("/?task={dep}")){"Depends on "(short(*dep))}" "}
    }
    div #task-body{
    section.panel{div.row{(phase(t))div.actions{
    @if r.access==Access::Full&&!admin{small{"Administrator controls this task"}}
    @else if !t.phase.terminal(){
    @if !r.maintenance()&&r.kind!=Kind::Terminal&&t.phase==Phase::Running&&t.host().and_then(|h|c.fleet.get(h)).is_some_and(|h|h.metrics.can_pause){(control(id,"pause","Pause"))}
    @if t.phase==Phase::Paused{(control(id,"resume","Resume"))}
    @if !t.phase.reserved()||t.last().is_none_or(|a|!a.cancel){(control(id,"cancel","Cancel task"))}
    }@else if t.phase!=Phase::Completed{(control(id,"retry","Retry"))}
    @else if t.last().is_some_and(|a|!a.progress.session.is_empty()){a.primary href=(format!("/?page=new&follow={id}")){"Send follow-up"}}
    }}
    @if t.phase==Phase::Queued{
    @if let Some(why)=scheduler::blocked(t,&c.store.data.tasks,now()){p{(why)}}
    @else if c.fleet.is_empty(){p{"Waiting for a worker to connect"}}
    @else{
    @for candidate in scheduler::candidates(&c.fleet,&c.store.data.tasks,r,&c.store.data.policy,now()){
    div.row{b{(candidate.host)}small{(candidate.reason)}}
    }
    }
    }
    @if let Some(a)=t.last(){
    @if t.phase==Phase::Waiting&&(admin||r.access!=Access::Full){
    @if let Some(q)=&a.progress.question{
    @if let Some(conflict)=&a.progress.conflict{(development::conflict(&c.store.data.tasks,r,q,conflict,a.answer.is_some()))}
    @else{form.interact method="post" action="/action"{
    input type="hidden" name="id" value=(id);input type="hidden" name="question" value=(q.id);input type="hidden" name="action" value="answer";
    p.prompt{(q.text)}
    @if a.answer.is_some(){small{"Delivering response…"}}
    @else if q.approval{div.actions{button name="value" value="deny"{"Deny"}button.primary name="value" value="allow"{"Allow once"}}}
    @else if r.kind==Kind::Terminal{
    label{"Terminal input" input name="value" required maxlength="4096" autocomplete="off";}
    button.primary{"Send line"}
    small{"Use :enter, :up, :down, :left, :right, :escape, :tab, :backspace or :interrupt for special keys. Keep credentials out of this terminal."}
    }
    @else{label{"Your reply" textarea name="value" required maxlength="4096"{}}button.primary{"Reply"}}
    }
    }}}
    (development::activity(c,t,a))
    dl{dt{"Machine"}dd{(a.host)}dt{"Arzion Flux"}dd{(a.reason)}
    dt{"Attempt"}dd{code{(a.id)}}
    @if let (Some(start),Some(end))=(a.granted,a.ended){dt{"Elapsed"}dd{(end.saturating_sub(start))"s"}}
    @if let Some(port)=a.progress.port{dt{"Workspace"}dd{(a.progress.workspace)" · port "(port)}}
    @if let Some(cp)=&a.progress.checkpoint{
        dt{"Checkpoint"}dd{code{(cp.tip)}}dt{"File tree"}dd{code{(cp.tree)}}
    }
    @if !a.progress.session.is_empty(){dt{"Session"}dd{code{(a.progress.session)}}}
    }
    @if !a.progress.error.is_empty(){p.warn{(a.progress.error)}}
    @if t.phase==Phase::Unknown&&admin{
    details{summary{"Resolve disconnected attempt"}
    form method="post" action="/action"{
    input type="hidden" name="id" value=(id);input type="hidden" name="run" value=(a.id);
    label.check{input type="checkbox" name="value" value="confirmed" required;"I verified the original process has stopped"}
    button name="action" value="resolve"{"Release reservation"}
    }}
    }
    @if t.phase==Phase::Completed&&r.kind==Kind::Plan{
    @if t.expanded{
    h3{"Delegated tasks"}
    @for child in c.store.data.tasks.values().filter(|child|child.parent==Some(id)){
    a.project href=(format!("/?task={}",child.request.id)){div{small{(if child.request.kind==Kind::Review{"Final review"}else{child.request.engine()})" · "(child.host().unwrap_or("Unassigned"))}br;(clip(&redact(&child.request.prompt),80))}(phase(child))}
    }
    }@else if let Ok(steps)=planning::parse_plan(&a.progress.output){
    h3{"Review the proposed tasks"}
    @for (i,s) in steps.iter().enumerate(){
    p{b{(i+1)". "(provider(s.provider))" · "(s.size.key())}br;(s.prompt)
    @if !s.after.is_empty(){small{"After tasks "(s.after.iter().map(|v|(v+1).to_string()).collect::<Vec<_>>().join(", "))}}}
    }
    form method="post" action="/action"{
    input type="hidden" name="id" value=(id);
    label{"Delegated task access" select name="access"{option value="read"{"Read only"}@if admin&&r.project!="scratch"{option value="write"{"Workspace write"}}}}
    button.primary name="action" value="expand"{"Approve tasks and final review"}
    }
    @if admin && r.work.is_some(){
        form method="post" action="/action"{
            input type="hidden" name="id" value=(id);
            h3{(icon("git-branch"))"Integrate changes"}
            small{"Each agent can write to its own branch. Dependent steps receive the combined files. Conflicts pause for your input. The final review is read only."}
            button name="action" value="expand_combined"{"Approve writes and combine branches"}
        }
    }
    }@else{p.warn{"The provider returned an invalid plan. No tasks were dispatched."}}
    }
    }
    }
    div #stream{
    @if let Some(a)=t.last(){
    @if !r.maintenance()||!a.progress.output.is_empty(){section.panel{@if r.kind==Kind::Terminal{h2{(icon("square-terminal"))"Live terminal"}pre{(a.progress.output)}}@else{h2{(if r.maintenance(){"Result"}else{"Response"})}}@if r.kind==Kind::Terminal{}@else if a.progress.output.is_empty(){small{"Waiting for output"}}@else{p.prompt{(a.progress.output)}}}}
    section.panel{h2{(icon("terminal"))"Execution log"}pre{(a.progress.log)}}
    }
    }
    div #changes data-stamp=(development::review_stamp(t)){
    @if let Some(a)=t.last(){
    @if !a.progress.diff.is_empty()||a.progress.changes.pull_request.is_some(){
    section.panel{h2{(icon("file-diff"))"Git changes"}
    @if let Some(link)=&a.progress.changes.pull_request{a href=(link) target="_blank" rel="noreferrer noopener"{"View pull request ↗"}}
    @if !a.progress.changes.conflicts.is_empty(){p.warn{"Unresolved Git conflicts in "(a.progress.changes.conflicts.join(", "))}}
    @for (other,paths) in crate::workspace::overlaps(t,&c.store.data.tasks){
    p.warn{"Also changed by " a href=(format!("/?task={other}")){"task "(short(other))}" · "(paths.join(", "))}
    }
    @if a.progress.changes.truncated{small{"Showing a partial list. Check the full workspace before integrating."}}
    (development::diff(&a.progress.diff,if admin||r.access!=Access::Full{&t.notes}else{&[]},a.id))
    }}

    @if admin||r.access!=Access::Full{(development::notes(t,a))}
    @if t.attempts.len()>1{
    section.panel{h2{"Previous attempts"}@for old in t.attempts.iter().rev().skip(1){
    details{summary{(short(old.id))" · "(old.host)" · "(old.progress.phase.key())}p{(old.progress.error)}pre{(old.progress.log)(old.progress.output)(old.progress.diff)}}}}
    }
    }
    }
    }}
}
fn settings(c: &Coordinator, admin: bool) -> Html {
    let p = &c.store.data.policy;
    html! {
    section.panel.notifications{div{h2{"Notifications"}p.muted{"Get a browser alert when a task needs attention while Arzion is open."}}button #notify type="button"{"Enable notifications"}}
    @if admin{
    form.panel.compose method="post" action="/settings"{
    h2{"Arzion Flux"}small{"Scheduling policy"}
    div.fields{
    label{"CPU stop (%)" input type="number" min="1" max="100" name="cpu_stop" value=(p.cpu_stop) required;}
    label{"CPU resume (%)" input type="number" min="1" max="99" name="cpu_resume" value=(p.cpu_resume) required;}
    label{"Cooldown in seconds" input type="number" min="0" max="600" name="cooldown" value=(p.cooldown) required;}
    label{"Placement weights" input name="weights" value=(p.weights.iter().map(|v|v.to_string()).collect::<Vec<_>>().join(", ")) required;}
    }
    small{"Weights apply to RAM, CPU, slots, temperature and connectivity, in that order."}
    p.feedback role="alert"{}button.primary{"Save policy"}
    }
    @for (name,h) in &c.fleet{
    @let pref=p.hosts.get(name).cloned().unwrap_or_default();
    form.panel.compose method="post" action="/settings"{
    h2{"Arzion Forge · "(name)}input type="hidden" name="host" value=(name);
    div.fields{
    label{"Maximum slots" input type="number" name="slots" min="1" max=(h.metrics.slots) value=(pref.slots.unwrap_or(h.metrics.slots)) required;}
    label{"Preference points" input type="number" name="bias" min="-20" max="20" value=(pref.bias) required;}
    }
    label.check{input type="checkbox" name="drain" checked[pref.drain];"Finish current tasks and pause new assignments"}
    p.feedback role="alert"{}button{"Save machine"}
    }
    }
    }@else{p{"Only administrators can change placement policy."}}
    }
}
