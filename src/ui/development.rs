use super::*;
use crate::ade::{self, Checkpoint, Conflict, Operation};

type Point<'a> = (&'a Task, &'a Attempt, &'a Checkpoint);
/// Show one representative per tree per project. The full history remains in Workspaces.
pub(super) fn recent_points(c: &Coordinator) -> Vec<Point<'_>> {
    let mut entries = vec![];
    for t in c.store.data.tasks.values() {
        for a in &t.attempts {
            if let Some(p) = &a.progress.checkpoint
                && a.ended.is_some()
                && c.fleet.values().any(|h| {
                    h.metrics
                        .projects
                        .get(&t.request.project)
                        .is_some_and(|v| v.sync_id == Some(p.group))
                })
            {
                entries.push((t, a, p));
            }
        }
    }
    entries.sort_by_key(|(_, a, _)| std::cmp::Reverse((a.ended, a.offered, a.id)));
    let mut seen = BTreeSet::new();
    entries
        .into_iter()
        .filter(|(t, _, p)| seen.insert((&t.request.project, p.group, &p.tip)))
        .take(16)
        .collect()
}
pub(super) fn branch_label(name: &str) -> String {
    if let Some((prefix, suffix)) = name.split_once('/')
        && let Ok(id) = suffix.parse::<Id>()
    {
        return format!("{prefix}/{}", short(id));
    }
    clip(name, 44)
}
fn bytes(size: u64) -> String {
    if size >= 1048576 {
        format!("{:.1} MiB", size as f64 / 1048576.)
    } else if size >= 1024 {
        format!("{:.1} KiB", size as f64 / 1024.)
    } else {
        format!("{size} B")
    }
}
fn href(alias: &str, group: Id) -> String {
    format!("/?page=projects&project={alias}&group={group}")
}
fn machine_shape(os: &str, name: &str) -> &'static str {
    if name.to_ascii_lowercase().contains("laptop") || os == "macos" {
        "laptop"
    } else {
        "monitor"
    }
}
fn hidden(name: &str, value: impl std::fmt::Display) -> Html {
    html! {input type="hidden" name=(name) value=(value.to_string());}
}
fn operation(op: &str, alias: &str, group: Id) -> Html {
    html! {(hidden("op",op))(hidden("group",group))(hidden("project",alias))(hidden("id",Id::new_v4()))}
}
fn submit(label: &str) -> Html {
    html! {p.feedback role="alert"{}button.primary type="submit"{(label)(icon("arrow-right"))}}
}
fn pairing(machines: &[&str]) -> Html {
    let first = machines.first().copied().unwrap_or("desktop");
    let second = machines.get(1).copied().unwrap_or("laptop");
    html! {div.pair-guide{
        h2{(icon("folder-git-2"))"Pair a repository"}
        p{"Choose an existing Git folder on one machine. Arzion creates an isolated worktree for each task. Only the projects you enable can exchange files."}
        ol{
            li{b{"On the source machine"}small{"Open a terminal in the repository. Replace atlas with your project name."}
                code{ "arzion pair "(first)" atlas ." }
            }
            li{b{"On the receiving machine"}small{"Use the pairing ID from the first command. No clone is needed."}
                code{ "arzion pair "(second)" atlas --receive PAIRING_ID" }
            }
        }
        small{"Each command grants workspace write access for that project. Core stores the files in each checkpoint. Keep secrets outside the repository."}
        details.pair-t3{
            summary{"Use T3 Code on this desktop"}
            p{"Add --t3 to the command you run on Windows. You can repeat the same pairing command to enable it later."}
            code{"arzion pair desktop atlas . --t3"}
            small{"Open in T3 Code creates an isolated worktree. Return to Worktrees in Deck to capture saved files."}
        }
    }}
}
fn retained(t: &Task, a: &Attempt) -> bool {
    t.request.follow.is_none() && ade::retained(t, a).is_some()
}
pub(super) fn projects(c: &Coordinator, v: &View) -> Html {
    let machines = c.fleet.keys().map(String::as_str).collect::<Vec<_>>();
    let mut groups = BTreeSet::new();
    for h in c.fleet.values() {
        for (alias, p) in &h.metrics.projects {
            if let Some(group) = p.sync_id {
                groups.insert((alias.as_str(), group));
            }
        }
    }
    let mut all = vec![];
    for t in c.store.data.tasks.values() {
        for a in &t.attempts {
            if a.ended.is_some()
                && let Some(cp) = &a.progress.checkpoint
            {
                groups.insert((t.request.project.as_str(), cp.group));
                all.push((t, a, cp));
            }
        }
    }
    let chosen = groups
        .iter()
        .find(|(name, id)| *name == v.project && v.group.is_none_or(|g| g == *id))
        .or_else(|| groups.first());
    let Some(&(alias, group)) = chosen else {
        return html! {section.panel.pair-intro{(pairing(&machines))}(local_projects(c))};
    };
    let address = href(alias, group);
    let hosts = c
        .fleet
        .iter()
        .filter_map(|(name, h)| {
            h.metrics
                .projects
                .get(alias)
                .filter(|p| p.sync_id == Some(group))
                .map(|p| (name.as_str(), p, h))
        })
        .collect::<Vec<_>>();
    let mut points = all
        .into_iter()
        .filter(|(t, _, cp)| t.request.project == alias && cp.group == group)
        .collect::<Vec<_>>();
    points.sort_by_key(|(_, a, _)| std::cmp::Reverse((a.ended, a.offered)));
    let selected = points
        .iter()
        .find(|(_, a, _)| Some(a.id) == v.source)
        .or_else(|| points.first())
        .copied();
    let active = selected.map(|(_, a, _)| a.id);
    let tab = match v.mode.as_str() {
        "branches" => "branches",
        "trees" => "trees",
        _ => "history",
    };
    let online = hosts.iter().filter(|(_, _, h)| h.online(now())).count();
    let sources = hosts
        .iter()
        .filter(|(_, p, _)| !p.head().is_empty())
        .collect::<Vec<_>>();
    html! {
        div.repo-bar{
            div.repo-name{(icon("folder-git-2"))h2{(alias)}small{(online)" of "(hosts.len())" machines online"}}
            @if groups.len()>1{div.tabs{ @for (name,id) in &groups {
                a.active[*id==group&&*name==alias] href=(href(name,*id)){(name)" · "(short(*id))}
            }}}
            details.pair-info{summary{(icon("plus"))"Pair project"}(pairing(&machines))}
        }
        section.panel.repo-grid{
            div.repo-main{
                div.row.section-head{
                    nav.tabs aria-label="Project views"{
                    @for (mode,title) in [("history","Checkpoints"),("trees","Worktrees"),("branches","Branches")]{
                        a.active[tab==mode] href=(format!("{address}&mode={mode}")){(title)}
                    }}
                    @if tab=="history"{small{(points.len())" saved"}}
                }
                @if tab=="history"{
                    @if points.is_empty(){
                        div.empty{(icon("git-branch"))h3{"No checkpoints yet"}p.muted{"Capture a revision from the source machine to start a shared workspace."}}
                    }@else{
                        div.points{
                        @for (t,a,cp) in &points{
                            @let picked=Some(a.id)==active;
                            @let name=if a.progress.workspace.is_empty(){alias}else{&a.progress.workspace};
                            a.point.picked[picked] aria-current=[picked.then_some("true")] href=(format!("{address}&source={}#checkpoint",a.id)){
                                span.rail-dot{}
                                div.point-title{
                                    b{(clip(&redact(&t.request.prompt),75))}
                                    small{(a.host)" · "(branch_label(name))" · "(age(a.ended.unwrap_or(a.offered)))" ago"}
                                }
                                div.point-id{code{(&cp.tip[..8])}small{(a.progress.changes.files.len())" changed"}}
                                (icon("chevron-right"))
                            }
                        }}
                    }
                }@else if tab=="trees"{
                    @if !points.iter().any(|(t,a,_)|retained(t,a)){p.empty{"No worktrees yet. Create a branch from a checkpoint."}}
                    @for (t,a,_) in points.iter().filter(|(t,a,_)|retained(t,a)){
                        div.tree-line{
                            (icon("git-branch"))
                            div{a.textlink href=(format!("/?task={}",t.request.id)) title=(a.progress.workspace){(branch_label(&a.progress.workspace))}small{(a.host)" · "(short(a.id))" · "(age(a.offered))" ago"}}
                            form method="post" action="/workspace"{
                                (operation("refresh",alias,group))(hidden("owner",a.id))(hidden("host",&a.host))
                                p.feedback role="alert"{}button{"Capture edits"}
                            }
                        }
                    }
                }@else{
                    @if sources.is_empty(){p.empty{"Reconnect the source repository to manage branches."}}
                    @for (host,p,_) in &sources{
                        div.branch-source{(icon("monitor"))b{(host)}small{(p.branches.len())" branches"}}
                        @for branch in &p.branches{
                            div.branch-list{
                                div.tree-line{
                                    (icon("git-branch"))div{b{(branch.name)}small{code{(&branch.head[..10])}@if branch.checked_out{" · checked out"}}}
                                    form method="post" action="/workspace"{
                                        (operation("capture",alias,group))(hidden("expected",&branch.head))(hidden("branch",&branch.name))(hidden("host",host))
                                        p.feedback role="alert"{}button{"Capture"}
                                    }
                                }
                                @if let Some(name)=branch.name.strip_prefix("arzion/") && !branch.checked_out{
                                    details.rename{summary{"Rename branch"}
                                        form.op method="post" action="/workspace"{
                                            (operation("rename",alias,group))(hidden("expected",&branch.head))(hidden("previous",name))(hidden("host",host))
                                            label{"New name under arzion/" input name="branch" maxlength="100" required;}
                                            (submit("Rename branch"))
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            aside.inspector #checkpoint{
                @if let Some(point)=selected{
                    (inspector(alias,group,point,&points,&hosts))
                }@else{
                    div.ins-head{h3{"Source revision"}}
                }
                div.ins-hosts{
                    h3{"Project machines"}
                    @for (name,p,h) in &hosts{
                        div.ins-host{
                            (icon(machine_shape(&h.metrics.os,name)))
                            div{b{(name)}small{(if !h.online(now()){"Offline"}else if p.head().is_empty(){"Receiver"}else{"Source"})@if p.t3{" · T3 Code"}}}
                            @if !p.head().is_empty(){code{(&p.head()[..8])}}
                        }
                        @if !p.head().is_empty(){
                            details.capture{summary{"Capture from "(name)}
                                form.op method="post" action="/workspace"{
                                    (operation("capture",alias,group))(hidden("host",name))
                                    label{"Revision" select name="reference"{
                                        option value=(format!("{}:",p.head())){"Current checkout · "(&p.head()[..8])}
                                        @for b in &p.branches{option value=(format!("{}:{}",b.head,b.name)){(b.name)" · "(&b.head[..8])}}
                                    }}
                                    label.check{input type="checkbox" name="dirty";"Include saved edits and untracked files on the current checkout"}
                                    small{"Ignored untracked files stay local. Check that selected files contain no secrets."}
                                    (submit("Capture checkpoint"))
                                }
                            }
                        }
                    }
                    @if hosts.is_empty(){small{"Reconnect a paired worker to run a task."}}
                    details.pair-more{summary{"Connect another machine"}
                        p.muted{"On the other machine, replace MACHINE with its worker name."}
                        code{"arzion pair MACHINE "(alias)" --receive "(group)}
                    }
                }
            }
        }
        details.panel.repo-all{summary{"All local projects and retained worktrees"}(local_projects(c))}
    }
}

type Host<'a> = (&'a str, &'a Project, &'a scheduler::Host);
fn choose_host(hosts: &[Host], t3: bool) -> Html {
    html! {label{"Machine" select name="host"{
        @if !t3{option value=""{"Automatic · Arzion Flux"}}
        @for (name,p,h) in hosts{
            @if !t3 || p.t3{option value=(name){(name)@if !h.online(now()){" · offline"}}}
        }
    }}}
}
fn inspector(
    alias: &str,
    group: Id,
    (task, a, cp): Point,
    points: &[Point],
    hosts: &[Host],
) -> Html {
    let run = a.id;
    let peer = |b: &Point| b.2.root == cp.root && b.1.id != run && b.2.tip != cp.tip;
    html! {
        div.ins-head{
            div.row{h3{(icon("git-branch"))"Checkpoint"}code{(&cp.tip[..10])}}
            p{(clip(&redact(&task.request.prompt),128))}
            div.row{small{(cp.files)" files · "(bytes(cp.expanded))}a.textlink href=(format!("/?task={}#changes",task.request.id)){"Review changes"(icon("arrow-up-right"))}}
            a.primary href=(format!("/?page=new&source={run}")){(icon("bot"))"Start agent"}
        }
        div.ins-actions{
            details{summary{(icon("git-branch"))"Create worktree"}
                form.op method="post" action="/workspace"{
                    (operation("checkout",alias,group))(hidden("source",run))(choose_host(hosts,false))
                    label{"Isolated branch name" input name="branch" placeholder="Use the run ID" maxlength="100";}
                    (submit("Create worktree"))
                }
            }
            @if hosts.iter().any(|(_,p,_)|p.t3){
                details{summary{(icon("external-link"))"Open in T3 Code"}
                    form.op method="post" action="/workspace"{
                        (operation("open_t3",alias,group))(hidden("source",run))(choose_host(hosts,true))
                        small{"Add an isolated worktree to T3 Code and open it if the desktop app is running. Capture saved edits from Worktrees."}
                        (submit("Add to T3 Code"))
                    }
                }
            }
            @if points.iter().any(|p|p.2.tip!=cp.tip){
                details{summary{(icon("file-diff"))"Compare changes"}
                    form.op method="post" action="/workspace"{
                        (operation("compare",alias,group))(hidden("other",run))
                        label{"Compare "(&cp.tip[..8])" against" select name="source" required{
                            @for (t,other,p) in points.iter().filter(|p|p.2.tip!=cp.tip && p.2.tip.len()==cp.tip.len()){
                                option value=(other.id){(&p.tip[..8])" · "(other.host)" · "(clip(&redact(&t.request.prompt),44))}
                            }
                        }}
                        small{"Show the file changes from the chosen revision to the selected checkpoint."}
                        (submit("Compare changes"))
                    }
                }
            }
            details{summary{(icon("git-pull-request"))"Merge checkpoints"}
                @if points.iter().any(peer){
                    form.op method="post" action="/workspace"{
                        (operation("merge",alias,group))(hidden("source",run))
                        label{"Merge into "(&cp.tip[..8]) select name="other" required{
                            @for (t,other,p) in points.iter().filter(|item|peer(item)){
                                option value=(other.id){(&p.tip[..8])" · "(other.host)" · "(clip(&redact(&t.request.prompt),44))}
                            }
                        }}
                        (choose_host(hosts,false))
                        small{"Review conflicts in Deck. The merged result stays on an isolated branch."}
                        (submit("Start merge"))
                    }
                }@else{p.muted{"Choose a second change from the same base to merge."}}
            }
            @for (name,p,_) in hosts.iter().filter(|(_,p,_)|!p.head().is_empty()){
                @if !p.branches.is_empty(){
                    details{summary{(icon("git-branch"))"Bring in branch changes · "(name)}
                        form.op method="post" action="/workspace"{
                            (operation("capture",alias,group))(hidden("source",run))(hidden("host",name))
                            label{"Local branch" select name="reference" required{
                                @for branch in &p.branches{option value=(format!("{}:{}",branch.head,branch.name)){(branch.name)" · "(&branch.head[..8])}}
                            }}
                            small{"Capture committed changes on a branch that descends from this checkpoint’s original revision. You can merge both in Deck."}
                            (submit("Capture related branch"))
                        }
                    }
                }
                details{summary{(icon("shield-check"))"Apply on "(name)}
                    form.op method="post" action="/workspace"{
                        (operation("publish",alias,group))(hidden("source",run))(hidden("host",name))
                        label{"New branch under arzion/" input name="branch" placeholder="feature/sidebar" required maxlength="100";}
                        small{"Create a local commit from this exact tree. Your current checkout stays in place. Nothing is pushed."}
                        (submit("Create branch"))
                    }
                    @if p.branches.iter().any(|b|!b.checked_out&&b.name.starts_with("arzion/")){
                        form.op method="post" action="/workspace"{
                            (operation("publish",alias,group))(hidden("source",run))(hidden("host",name))
                            label{"Update an existing branch" select name="reference" required{
                                @for branch in &p.branches{
                                    @if let Some(short_name)=branch.name.strip_prefix("arzion/") && !branch.checked_out{
                                        option value=(format!("{}:{short_name}",branch.head)){(branch.name)" · "(&branch.head[..8])}
                                    }
                                }
                            }}
                            small{"Only an unchanged branch with a matching checkpoint ancestor can advance."}
                            (submit("Update branch"))
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn history(c: &Coordinator, t: &Task) -> Html {
    let tasks = &c.store.data.tasks;
    let mut turns = vec![];
    let mut source = t.request.follow.or(t.request.handoff);
    while let Some(id) = source
        && let Some(prev) = tasks.get(&id)
        && turns.len() < 24
    {
        turns.push(prev);
        source = prev.request.follow.or(prev.request.handoff);
    }
    turns.reverse();
    let mut children = tasks
        .values()
        .filter(|next| next.request.follow.or(next.request.handoff) == Some(t.request.id))
        .collect::<Vec<_>>();
    children.sort_by_key(|turn| turn.created);
    html! {
        @if !turns.is_empty(){
            details.turns{summary{(icon("messages-square"))"Earlier turns · "(turns.len())}
                @if let Some(more)=source{a.textlink href=(format!("/?task={more}")){"Earlier history"}}
                @for turn in turns{
                    article.turn{
                        div.row{
                            a.textlink href=(format!("/?task={}",turn.request.id)){(turn.request.engine())" · "(turn.host().unwrap_or("Unassigned"))(icon("arrow-up-right"))}
                            small{(date(turn.created))" UTC"}
                        }
                        b.prompt{(clip(&redact(&turn.request.prompt),1800))}
                        @if let Some(a)=turn.last(){p.prompt{(clip(&a.progress.output,3600))}}
                    }
                }
            }
        }
        @if !children.is_empty(){
            details.turns{
                summary{(icon("route"))"Next turns · "(children.len())}
                @for child in children {
                    a.turn.next href=(format!("/?task={}",child.request.id)){
                        span{(if child.request.handoff.is_some(){"Handoff"}else{"Follow-up"})" · "(child.request.engine())" · "(child.host().unwrap_or("Pending"))}
                        b{(clip(&redact(&child.request.prompt),160))}
                        (phase(child))
                    }
                }
            }
        }
    }
}
pub(super) fn activity(c: &Coordinator, t: &Task, a: &Attempt) -> Html {
    let r = &t.request;
    let handoff = a.granted.is_some()
        && !r.maintenance()
        && r.kind != Kind::Terminal
        && (ade::continuation(&c.store.data.tasks, t).is_some()
            || (r.access == Access::Read && r.work.is_none()));
    html! {
        @if let Some(tr)=&a.progress.transfer{
            div.progress-row{
                span{(if tr.blob.run==a.id{"Sending checkpoint"}else{"Receiving checkpoint"})}
                code{(bytes(tr.done))" / "(bytes(tr.blob.bytes))}
                progress max=(tr.blob.bytes) value=(tr.done){}
            }
        }
        @if let Some(cp)=&a.progress.checkpoint{
            div.point-bar{
                div{h3{(icon("git-branch"))(branch_label(if a.progress.workspace.is_empty(){&r.project}else{&a.progress.workspace}))}
                    small{code{(&cp.tip[..10])}" · "(cp.files)" files · "(bytes(cp.expanded))}
                }
                a.secondary href=(format!("{}&source={}",href(&r.project,cp.group),a.id)){"Workspace actions"(icon("chevron-right"))}
                @if r.maintenance(){a.primary href=(format!("/?page=new&source={}",a.id)){"Start agent"}}
            }
        }@else if let Some(work)=&r.work{
            a.textlink href=(href(&r.project,work.group)){(icon("folder-git-2"))"View workspace"(icon("arrow-up-right"))}
        }
        @if a.progress.checkpoint.is_none() && let Some(group)=ade::retained(t,a) {
            form.op.recover method="post" action="/workspace"{
                (operation("refresh",&r.project,group))(hidden("owner",a.id))(hidden("host",&a.host))
                small{"The run ended without publishing. Recover saved files from the retained worktree before retrying."}
                (submit("Recover saved edits"))
            }
        }
        @if let Some(owner)=r.work.as_ref().and_then(|w|w.owner) && a.progress.checkpoint.is_some() &&
            let Some((prior,_))=ade::by_run(&c.store.data.tasks,owner) && !prior.request.maintenance() && prior.last().is_some_and(|p|p.id==owner) {
            div.hand-control{
                a.secondary href=(format!("/?page=new&handoff={}&source={}",prior.request.id,a.id)){(icon("route"))"Hand off saved edits"}
                small{"Include the original task history and this checkpoint."}
            }
        }
        @if let Some(w)=&r.work && w.op==Operation::Capture && let [run]=w.sources.as_slice() && a.progress.checkpoint.is_some(){
            form.op.recover method="post" action="/workspace"{
                (operation("merge",&r.project,w.group))(hidden("source",a.id))(hidden("other",*run))
                small{"Merge the selected checkpoint into a copy of this branch. Review before applying."}
                (submit("Merge with checkpoint"))
            }
        }
        @if let Some(w)=&r.work && t.phase==Phase::Completed && w.op==Operation::Compare{
            div.hand-control{
                a.secondary href=(format!("/?page=new&source={}&review={}",w.sources[1],r.id)){(icon("bot"))"Start agent with review"}
                small{"Send the comparison and open notes with the selected checkpoint."}
            }
        }
        @if handoff{
            div.hand-control{
                a.secondary href=(format!("/?page=new&handoff={}",r.id)){(icon("route"))"Hand off task"}
                small{(if t.phase.terminal(){"Start a new session with this context on any eligible machine."}else{"Queue a new session after the current agent stops."})}
            }
        }
    }
}
pub(super) fn conflict(
    tasks: &Tasks,
    r: &Request,
    q: &Question,
    c: &Conflict,
    waiting: bool,
) -> Html {
    let id = r.id;
    let inputs = r
        .work
        .as_ref()
        .map(|w| w.sources.as_slice())
        .unwrap_or_default();
    html! {
        section.conflict{
            div.row{h3{(icon("git-pull-request"))"Resolve conflict"}code{(c.path)}}
            @if waiting{small{"Applying resolution…"}}@else{
                div.sides{
                    @for (side,label,choice,text) in [(0,"Current","left",&c.left),(1,"Incoming","right",&c.right)]{
                        section{div.row{
                            div{b{(label)}
                                @if let Some((source,attempt))=inputs.get(side).and_then(|run|ade::by_run(tasks,*run))
                                    && let Some(cp)=&attempt.progress.checkpoint{
                                    a.merge-source href=(format!("/?task={}#changes",source.request.id)) title=(attempt.progress.workspace){(attempt.host)" · "(&cp.tip[..8])}
                                }
                            }
                            form method="post" action="/action"{
                                (hidden("action","answer"))(hidden("id",id))(hidden("question",q.id))(hidden("value",choice))
                                p.feedback role="alert"{}button{(if text.is_some(){format!("Keep {}",label.to_lowercase())}else{"Keep deletion".into()})}
                            }
                        }
                        @if let Some(text)=text{pre{(text)}}@else{p.muted{"File deleted"}}
                        }
                    }
                }
                @if let Some(base)=&c.base{details{summary{"Common base"}pre{(base)}}}
                @if c.editable{
                    form.op method="post" action="/action"{
                        (hidden("action","manual"))(hidden("id",id))(hidden("question",q.id))
                        label{"Resolved file" textarea name="value" rows="7" spellcheck="false" maxlength="49145"{"\n"(c.left.as_deref().unwrap_or_default())}}
                        small{"This replaces the file in the isolated merge worktree."}
                        (submit("Use edited file"))
                    }
                }@else{small{"This file cannot be edited as plain text. Choose which version to keep."}}
            }
        }
    }
}

pub(super) fn review_stamp(t: &Task) -> String {
    let a = t.last();
    format!(
        "{}-{}-{}-{}",
        a.map(|a| a.id).unwrap_or_default(),
        a.map_or(0, |a| a.progress.revision),
        t.notes.len(),
        t.notes
            .iter()
            .map(|n| if n.resolved_by.is_some() { '1' } else { '0' })
            .collect::<String>()
    )
}
pub(super) fn notes(t: &Task, a: &Attempt) -> Html {
    let notes = t.notes.iter().filter(|n| n.run == a.id).collect::<Vec<_>>();
    html! {
        section.panel.review-notes #review-notes{
            div.row{h2{(icon("messages-square"))"Review notes"}small{(notes.iter().filter(|n|n.resolved_by.is_none()).count())" open"}}
            @for note in notes{
                article.note.resolved[note.resolved_by.is_some()]{
                    div.row{h3{(note.by)small{(age(note.when))" ago"}}
                        form method="post" action="/action"{
                            (hidden("id",t.request.id))(hidden("action","mark"))(hidden("note",note.id))
                            (hidden("value",if note.resolved_by.is_some(){"open"}else{"resolved"}))
                            button{(if note.resolved_by.is_some(){"Reopen"}else{"Resolve"})}
                        }}
                    @if !note.path.is_empty(){code{(note.path)@if let Some(line)=note.line{" · line "(line)}}}
                    p.prompt{(note.body)}
                    @if let Some(user)=&note.resolved_by{small{"Resolved by "(user)}}
                }
            }
            form.note-form method="post" action="/action"{
                (hidden("id",t.request.id))(hidden("run",a.id))(hidden("action","comment"))(hidden("note",Id::new_v4()))
                @if !a.progress.changes.files.is_empty(){
                    div.note-location{
                        label{"File" select #note-path name="path"{option value=""{"General feedback"}
                            @for file in &a.progress.changes.files{option value=(file){(file)}}
                        }}
                        label{"Line" input #note-line name="line" type="number" min="1" max="4294967295" placeholder="Optional";}
                    }
                }
                label{span.sr{"Review comment"}textarea #note-text name="value" maxlength="4096" rows="3" placeholder="Leave feedback for the next agent or reviewer" required{}}
                div.row{small{"Open notes accompany the next handoff or checkpoint task."}(submit("Add note"))}
            }
        }
    }
}

fn hunk(line: &str) -> Option<(u32, u32)> {
    let mut parts = line.strip_prefix("@@ -")?.split_whitespace();
    let old = parts.next()?.split(',').next()?.parse().ok()?;
    let new = parts
        .next()?
        .strip_prefix('+')?
        .split(',')
        .next()?
        .parse()
        .ok()?;
    Some((old, new))
}
pub(super) fn diff(patch: &str, notes: &[ade::Note], run: Id) -> Html {
    let open: std::collections::BTreeSet<_> = notes
        .iter()
        .filter(|n| n.run == run && n.resolved_by.is_none())
        .filter_map(|n| n.line.map(|line| (n.path.as_str(), line)))
        .collect();
    let mut plus = 0;
    let mut minus = 0;
    let mut groups = vec![];
    let mut files = vec![];
    let starts = patch
        .match_indices("diff --git ")
        .filter_map(|(at, _)| (at == 0 || patch.as_bytes()[at - 1] == b'\n').then_some(at))
        .chain([patch.len()])
        .collect::<Vec<_>>();
    if starts.len() == 1 {
        return html! {pre{(patch)}};
    }
    let prefix = &patch[..starts[0]];
    for offsets in starts.windows(2) {
        let block = &patch[offsets[0] + "diff --git ".len()..offsets[1]];
        if block.trim().is_empty() {
            continue;
        }
        let mut lines = block.lines();
        let title = lines.next().unwrap_or("");
        let mut path = String::new();
        let mut left = 0u32;
        let mut right = 0u32;
        let mut in_hunk = false;
        let mut rows = vec![];
        for line in lines {
            if let Some((a, b)) = hunk(line) {
                left = a;
                right = b;
                in_hunk = true;
                rows.push(html! {div.diff-hunk{(line)}});
            } else if !in_hunk {
                if let Some(name) = line.strip_prefix("+++ b/") {
                    path = name.trim_end_matches('\t').into();
                } else if let Some(name) = line.strip_prefix("--- a/") {
                    path = name.trim_end_matches('\t').into();
                } else if !line.starts_with("index ")
                    && !matches!(line, "--- /dev/null" | "+++ /dev/null")
                {
                    rows.push(html! {div.diff-meta{(line)}})
                }
            } else {
                let add = line.starts_with('+');
                let del = line.starts_with('-');
                let meta = line.starts_with('\\');
                let pos = if del { left } else { right };
                rows.push(html!{
                    div.diff-line.added[add].removed[del]{
                        span{@if !add&&!meta{(left)}}
                        @if !path.is_empty() && !meta{
                            button.annotated[open.contains(&(path.as_str(),pos))] type="button" title=(format!("Comment on {path} line {pos}")) aria-label=(format!("Comment on {path} line {pos}")) data-note-path=(path) data-note-line=(pos){@if !del{(right)}@else{"+"}}
                        }@else{span{}}
                        code{(line)}
                    }
                });
                if !add && !meta {
                    left = left.saturating_add(1)
                }
                if !del && !meta {
                    right = right.saturating_add(1)
                }
                if add {
                    plus += 1
                }
                if del {
                    minus += 1
                }
            }
        }
        if path.is_empty() {
            path = title
                .trim_start_matches("a/")
                .split(" b/")
                .next()
                .unwrap_or(title)
                .into();
        }
        groups.push(html! {section.diff-file data-file=(files.len()){
            div.diff-head{(icon("file-diff"))(path)}
            @for row in rows{(row)}
        }});
        files.push(path);
    }
    html! {
        div.patch{
            @if !prefix.trim().is_empty(){pre{(prefix.trim())}}
            div.patch-title{
                @if files.len()>1{
                    label{span.sr{"Show changes for file"}select #diff-files{
                        option value=""{"All "(files.len())" files"}
                        @for (index,file) in files.iter().enumerate(){option value=(index){(file)}}
                    }}
                }@else{span{"Unified diff"}}
                span{b{"+"(plus)}"  −"(minus)}
            }
            div.diff-scroll tabindex="0" role="region" aria-label="Git diff"{@for group in groups{(group)}}
        }
    }
}
