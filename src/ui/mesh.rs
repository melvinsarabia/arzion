//! The same live reports drive the topology, machine list, and CPU instrument.
use super::*;
use crate::scheduler::Host;

fn state(c: &Coordinator, name: &str, h: &Host) -> &'static str {
    let m = &h.metrics;
    if !h.online(now()) {
        "Offline"
    } else if c.store.data.policy.hosts.get(name).is_some_and(|p| p.drain) {
        "Draining"
    } else if m.protect_battery && m.plugged != Some(true) && m.battery.is_some_and(|b| b < 20) {
        "Low battery"
    } else if c
        .store
        .data
        .tasks
        .values()
        .filter(|t| t.active_on(name))
        .count()
        .max(m.active)
        >= limit(c, name, m.slots)
    {
        "Occupied"
    } else if m
        .temperature
        .is_some_and(|v| v >= c.store.data.policy.temp_stop)
    {
        "Hot"
    } else if m.pressure.is_some_and(|v| v >= 20)
        || m.free_mb.saturating_sub(m.reserve_mb) < Size::Light.mb()
    {
        "Low memory"
    } else if m.disk_mb.saturating_sub(m.reserve_disk_mb) < Size::Light.disk() {
        "Low disk"
    } else if h.blocked || m.cpu >= c.store.data.policy.cpu_stop {
        "Busy"
    } else {
        "Online"
    }
}
fn laptop(name: &str, h: &Host) -> bool {
    h.metrics.battery.is_some() || name.eq_ignore_ascii_case("laptop")
}
pub(super) fn platform(m: &Metrics) -> &str {
    match m.os.as_str() {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "macOS",
        s => s,
    }
}
fn link(v: &View, name: &str, range: u32, mode: &str) -> String {
    let page = if v.page == "devices" { "devices" } else { "" };
    format!("/?page={page}&machine={name}&range={range}&mode={mode}")
}
fn machine_image(name: &str, h: &Host) -> Html {
    if laptop(name, h) {
        let points = h
            .history
            .iter()
            .rev()
            .take(15)
            .enumerate()
            .map(|(i, (_, cpu))| {
                let x = 72 - i * 5;
                let y = 44 - 30 * cpu.min(&100) / 100;
                format!("M{x} 45V{y}")
            })
            .collect::<String>();
        let bars = format!(r#"<path d="{points}" stroke="currentColor" stroke-width="2.6"/>"#);
        Html::from_already_escaped(
            include_str!("../../assets/laptop.svg").replace("{{SAMPLES}}", &bars),
        )
    } else {
        Html::from_already_escaped_const(include_str!("../../assets/desktop.svg"))
    }
}
fn trace(h: &Host, range: u32) -> Html {
    let period = u64::from(range);
    let end = now();
    let mut coords = vec![];
    let mut path = String::new();
    let mut last = None;
    for &(at, load) in &h.history {
        let age = end.saturating_sub(at);
        if age > period {
            continue;
        }
        let x = 480 - age * 480 / period;
        let y = 100 - load.min(100);
        let verb = if last.is_none_or(|t| at.saturating_sub(t) > 4) {
            "M"
        } else {
            "L"
        };
        path += &format!("{verb}{x} {y}");
        coords.push((x, y));
        last = Some(at);
    }
    html! {div.trace{
    div.scale{span{"100%"}span{"50%"}span{"0%"}}
    svg viewBox="0 0 480 100" preserveAspectRatio="none" role="img" aria-label=(format!("CPU usage over the last {range} seconds")){
    @for y in [0,25,50,75,100]{path.grid d=(format!("M0 {y} H480")){}}
    @for x in [0,120,240,360,480]{path.grid.minor d=(format!("M{x} 0 V100")){}}
    @if let (Some((start,_)),Some((end,last)))=(coords.first(),coords.last()){
    @if path.matches('M').count()==1{path.shade d=(format!("{path} L{end} 100 H{start}Z")){}}
    path.line d=(path){}
    @if h.online(now()){path.tip d=(format!("M{end} {last}h.01")){}}
    }
    }
    div.ticks{span{"−"(range)"s"}span{"−"(range/2)"s"}span{"Now"}}
    }}
}
fn map(c: &Coordinator, v: &View, current: &str, range: u32) -> Html {
    let all: Vec<_> = c.fleet.iter().collect();
    // With additional devices the roster below the diagram can select any host.
    let shown = if all.len() > 2 {
        let selected = all
            .iter()
            .copied()
            .find(|(name, _)| *name == current)
            .unwrap_or(all[0]);
        if selected.0 == all[0].0 {
            vec![selected, all[1]]
        } else {
            vec![all[0], selected]
        }
    } else {
        all
    };
    html! {
    div.topology role="group" aria-label="Select a machine to inspect its telemetry"{
    svg.routing viewBox="0 0 640 276" preserveAspectRatio="none" aria-hidden="true"{
    defs{
    pattern id="lattice" width="60" height="32" patternUnits="userSpaceOnUse"{
    path d="M0 0 60 32M60 0 0 32" fill="none" stroke="currentColor" stroke-width=".75"{}
    }}
    rect width="640" height="276" fill="url(#lattice)"{}
    @for (index,(name,host)) in shown.iter().enumerate(){
    @let direction=if index==0{""}else{"translate(640 0) scale(-1 1)"};
    g class=(if !host.online(now()){"link off"}else if *name==current{"link selected"}else{"link"}) transform=(direction){
    path d="M108 172H192L302 113"{}
    path.back d="M108 178H194L308 117"{}
    @for (x,y) in [(192,172),(244,144)]{circle cx=(x) cy=(y) r="3.4"{}}
    }
    }
    }
    div.center-node{
    div.core-badge{(Html::from_already_escaped_const(include_str!("../../assets/core.svg")))}
    span{"Arzion Core"}small{"Coordinator"}
    }
    @for (idx,(name,h)) in shown.iter().enumerate(){
    @let selected=*name==current;
    @let status=state(c,name,h);
    a class=(format!("machine node {} {} {}",if idx==0{"left"}else{"right"},if selected{"selected"}else{""},if !h.online(now()){"offline"}else{""}))
    id=(format!("map-{name}")) href=(link(v,name,range,"map")) aria-current=[selected.then_some("true")] aria-label=(format!("Inspect {name}")) data-mesh="" {
    div.hardware{(machine_image(name,h))}
    span.node-label{span.indicator{}(*name)}
    small{(if h.online(now()){format!("{}% CPU",h.metrics.cpu)}else{status.into()})}
    }
    }
    }
    }
}
fn roster(c: &Coordinator, v: &View, current: &str, range: u32, mode: &str) -> Html {
    html! {div.roster{
    div.fleet-row.labels{span{"Machine"}span{"CPU"}span{"Free RAM"}span{"Slots"}}
    @for (name,h) in &c.fleet{
    @let m=&h.metrics;
    a.fleet-row.machine id=(format!("roster-{name}")) .selected[name==current] aria-current=[(name==current).then_some("true")] aria-label=(format!("Inspect {name}")) href=(link(v,name,range,mode)) data-mesh=""{
    div{(icon(if laptop(name,h){"laptop"}else{"monitor"}))div{b{(name)}small{(state(c,name,h))}}}
    span{(m.cpu)"%"}span{(mem(m.free_mb))}span{(m.active)"/"(limit(c,name,m.slots))}
    }}
    }}
}
fn telemetry(c: &Coordinator, v: &View, name: &str, h: &Host, range: u32, mode: &str) -> Html {
    let m = &h.metrics;
    let status = state(c, name, h);
    let used = m.total_mb.saturating_sub(m.free_mb);
    let reserved = c
        .store
        .data
        .tasks
        .values()
        .filter(|t| t.active_on(name))
        .count()
        .max(m.active);
    html! {section.readout aria-label="Machine telemetry"{
    div.instrument-head{
    div.node-heading{(icon(if laptop(name,h){"laptop"}else{"monitor"}))
    h2{(name)}small{(platform(m))}}
    span class=(if status=="Online"{"condition"}else{"condition flagged"}){span.indicator{}(status)}
    }
    div.plot{
    @if !h.online(now()){small.stale{"Last reported "(age(h.seen))" ago"}}
    div.row{
    div.cpu-value{small{"CPU load"}strong{(m.cpu)span{"%"}}}
    div.switch{ @for (duration,label) in [(60,"1m"),(180,"3m")]{
    a.active[range==duration] id=(format!("range-{duration}")) data-mesh="" aria-label=(format!("Last {duration} seconds")) aria-current=[(range==duration).then_some("true")] href=(link(v,name,duration,mode)){(label)}
    }}
    }
    (trace(h,range))
    }
    div.resources{
    div.ram title=(format!("{} available · {} reserved for other apps",mem(m.free_mb),mem(m.reserve_mb))){
    div.row{span{(icon("memory-stick"))"Memory"}b{(format!("{:.1}",used as f64/1024.0))small{" / "(mem(m.total_mb))}}}
    svg.meter viewBox="0 0 1000 5" preserveAspectRatio="none" role="meter" aria-label="Memory in use" aria-valuemin="0" aria-valuemax=(m.total_mb.max(1)) aria-valuenow=(used) aria-valuetext=(format!("{} of {}", mem(used),mem(m.total_mb))){
        rect width=(used.saturating_mul(1000)/m.total_mb.max(1)) height="5"{}
    }
    }
    div.row{span{(icon("hard-drive"))"Free disk"}b{(mem(m.disk_mb))}}
    div.row{span{(icon("workflow"))"Agent slots"}b{(reserved)small{" / "(limit(c,name,m.slots))" in use"}}}
    @if let Some(percent)=m.battery{div.row{span{(icon(if m.plugged==Some(true){"battery-charging"}else{"battery"}))"Battery"}b{(percent)"%"small{(if m.plugged==Some(true){" · AC"}else{" · Battery"})}}}}
    @else{div.row{span{(icon("cpu"))"Processor"}b{(m.cores)small{" cores · "}(m.threads)small{" threads"}}}}
    }
    }}
}
pub fn instrument(c: &Coordinator, v: &View) -> Html {
    let range = if v.range == 180 { 180 } else { 60 };
    let mode = if v.mode == "list" { "list" } else { "map" };
    let Some((name, h)) = c
        .fleet
        .get_key_value(&v.machine)
        .or_else(|| c.fleet.first_key_value())
    else {
        return html! {section.panel.empty{(icon("network"))h2{"Waiting for Arzion Forge"}p{"Enrolled machines will appear after the first heartbeat."}}};
    };
    html! {div.instrument{
    section.mesh{
    div.instrument-head{
    h2{"Arzion Mesh"}
    div.switch{ @for (key,label,shape) in [("map","Map","network"),("list","List","list")]{
    a.active[mode==key] id=(format!("view-{key}")) aria-current=[(mode==key).then_some("true")] data-mesh="" href=(link(v,name,range,key)){(icon(shape))(label)}
    }}
    }
    @if mode=="list"{(roster(c,v,name,range,mode))}@else{
    (map(c,v,name,range))
    @if c.fleet.len()>2{(roster(c,v,name,range,mode))}
    }
    div.mesh-foot{
    span{(icon("cable"))(c.fleet.values().filter(|h|h.online(now())).count())" connected"}
    @if v.page=="devices"{small{"Last report "(age(h.seen))" ago"}}
    @else{a.textlink href="/?page=devices"{"All machines"(icon("arrow-right"))}}
    }
    }
    (telemetry(c,v,name,h,range,mode))
    }}
}
