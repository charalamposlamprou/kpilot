//! Our own `describe`: a summary of the object for a human, then its
//! events, as sections and cards. Pods, deployments, nodes and secrets get
//! dedicated sections; other kinds show their spec and status as YAML.
//!
//! [`document`] reads the object; [`layout`] fits the result to a width.
//! Both are pure; the screen only turns a [`Tone`] into a colour.

use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{Container, ContainerState, ContainerStatus, EnvVar, Event, Node, Pod, Secret};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;
use kube::core::DynamicObject;
use serde::de::DeserializeOwned;
use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::model::age::{self, AgeBuf};
use crate::model::row::Health;

/// From this many columns on, the sections sit in two columns.
pub const TWO_COLUMNS: usize = 100;
/// Between the two columns.
const GAP: usize = 3;

/// What a piece of text means, which the theme gives a colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Strong,
    Dim,
    Heading,
    Border,
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub tone: Tone,
}

pub type Row = Vec<Run>;

fn run(text: impl Into<String>, tone: Tone) -> Run {
    Run { text: text.into(), tone }
}

fn plain(text: impl Into<String>) -> Row {
    vec![run(text, Tone::Plain)]
}

fn row_width(row: &[Run]) -> usize {
    row.iter().map(|r| r.text.width()).sum()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    /// A dim label and its value; each row of the value starts a line.
    Field(String, Vec<Row>),
    /// `lead`, then `body`, which wraps under its own start.
    Entry {
        lead: Row,
        body: Row,
    },
    Card {
        border: Tone,
        title: Row,
        fields: Vec<Item>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Section {
    heading: &'static str,
    items: Vec<Item>,
}

/// A described object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Document {
    /// The panel's top right: a pod's status and restarts.
    pub status: Row,
    /// A pod's containers (not the init ones), for a shell.
    pub containers: Vec<String>,
    /// A Secret's values are in it, decoded.
    pub revealed: bool,
    left: Vec<Section>,
    right: Vec<Section>,
}

fn typed<K: DeserializeOwned>(obj: &DynamicObject) -> Option<K> {
    serde_json::to_value(obj).ok().and_then(|v| serde_json::from_value(v).ok())
}

fn ago(t: i64, now: i64) -> String {
    age::format(t, now, &mut AgeBuf::default()).to_owned()
}

fn field(label: &str, value: impl Into<String>) -> Item {
    Item::Field(label.to_owned(), vec![plain(value)])
}

fn toned(label: &str, value: impl Into<String>, tone: Tone) -> Item {
    Item::Field(label.to_owned(), vec![vec![run(value, tone)]])
}

fn stamp(label: &str, t: &Time, now: i64) -> Item {
    let age = run(format!(" ({} ago)", ago(t.0.as_second(), now)), Tone::Dim);
    Item::Field(label.to_owned(), vec![vec![run(t.0.to_string(), Tone::Plain), age]])
}

fn pairs(map: Option<&std::collections::BTreeMap<String, String>>) -> Vec<String> {
    map.into_iter()
        .flatten()
        // The last-applied annotation is a copy of the whole object.
        .filter(|(k, _)| k.as_str() != "kubectl.kubernetes.io/last-applied-configuration")
        .map(|(k, v)| {
            let cut: String = v.chars().take(80).collect();
            if cut.len() < v.len() { format!("{k}={cut}…") } else { format!("{k}={v}") }
        })
        .collect()
}

/// `obj` and its events, as of `now` (Unix seconds). With `reveal` a Secret's
/// values are decoded; otherwise only their sizes are in the document.
pub fn document(obj: &DynamicObject, events: &[Event], now: i64, reveal: bool) -> Document {
    let mut doc = Document::default();
    let meta = &obj.metadata;
    let kind = obj.types.as_ref().map(|t| t.kind.as_str()).unwrap_or("");
    let mut overview =
        vec![Item::Field("Name".into(), vec![vec![run(meta.name.as_deref().unwrap_or(""), Tone::Strong)]])];
    if let Some(ns) = &meta.namespace {
        overview.push(field("Namespace", ns));
    }
    if let Some(t) = obj.types.as_ref().filter(|t| t.api_version != "v1") {
        overview.push(field("API Version", &t.api_version));
    }
    let labels = pairs(meta.labels.as_ref());
    overview.push(if labels.is_empty() {
        toned("Labels", "<none>", Tone::Dim)
    } else {
        field("Labels", labels.join(", "))
    });
    let annotations = pairs(meta.annotations.as_ref());
    if !annotations.is_empty() {
        overview.push(Item::Field("Annotations".into(), annotations.into_iter().map(plain).collect()));
    }
    if let Some(t) = &meta.creation_timestamp {
        overview.push(stamp("Created", t, now));
    }
    if let Some(t) = &meta.deletion_timestamp {
        overview.push(toned("Deleting Since", t.0.to_string(), Tone::Warn));
    }
    for r in meta.owner_references.iter().flatten() {
        overview.push(field("Controlled By", format!("{}/{}", r.kind, r.name)));
    }
    doc.left.push(Section { heading: "OVERVIEW", items: overview });

    let known = match kind {
        "Pod" => pod(&mut doc, obj, now),
        "Deployment" => deployment(&mut doc, obj),
        "Node" => node(&mut doc, obj),
        "Secret" => secret(&mut doc, obj, reveal),
        _ => None,
    };
    if known.is_none() {
        generic(&mut doc, obj);
    }
    doc.right.push(Section { heading: "EVENTS", items: event_items(events, now) });
    doc
}

impl Document {
    fn overview(&mut self, items: impl IntoIterator<Item = Item>) {
        self.left[0].items.extend(items);
    }
}

fn push(sections: &mut Vec<Section>, heading: &'static str, items: Vec<Item>) {
    if !items.is_empty() {
        sections.push(Section { heading, items });
    }
}

fn pod(doc: &mut Document, obj: &DynamicObject, now: i64) -> Option<()> {
    let p = typed::<Pod>(obj)?;
    let s = crate::model::pod_status::summarize(obj);
    let spec = p.spec.unwrap_or_default();
    let status = p.status.unwrap_or_default();
    let (glyph, tone) = mark(s.health);
    doc.status = vec![run(format!("{glyph} {}", s.status), tone)];
    if s.restarts > 0 {
        doc.status.extend([run(" · ", Tone::Dim), run(format!("↻ {}", s.restarts), Tone::Warn)]);
    }
    doc.containers = spec.containers.iter().map(|c| c.name.clone()).collect();
    doc.overview([
        toned("Status", &s.status, tone),
        field("Ready", &s.ready),
        field("Node", spec.node_name.as_deref().unwrap_or("<none>")),
        field("IP", status.pod_ip.as_deref().unwrap_or("<none>")),
        field("QoS Class", status.qos_class.as_deref().unwrap_or("")),
        field("Service Account", spec.service_account_name.as_deref().unwrap_or("default")),
    ]);
    let conditions = status.conditions.unwrap_or_default();
    let conditions = conditions.iter().map(|c| (c.type_.as_str(), c.status.as_str(), "")).collect();
    push(&mut doc.left, "CONDITIONS", condition_items(conditions));
    let volumes = spec.volumes.unwrap_or_default();
    let volumes = volumes.iter().map(|v| {
        let source = if let Some(s) = &v.secret {
            format!("secret {}", s.secret_name.as_deref().unwrap_or(""))
        } else if let Some(c) = &v.config_map {
            format!("configmap {}", c.name)
        } else if let Some(p) = &v.persistent_volume_claim {
            format!("pvc {}", p.claim_name)
        } else if v.empty_dir.is_some() {
            "emptyDir".into()
        } else if v.projected.is_some() {
            "projected".into()
        } else if let Some(h) = &v.host_path {
            format!("hostPath {}", h.path)
        } else {
            "other".into()
        };
        field(&v.name, source)
    });
    push(&mut doc.left, "VOLUMES", volumes.collect());

    for (heading, containers, statuses) in [
        ("INIT CONTAINERS", spec.init_containers.unwrap_or_default(), status.init_container_statuses),
        ("CONTAINERS", spec.containers, status.container_statuses),
    ] {
        let statuses = statuses.unwrap_or_default();
        let cards = containers.iter().map(|c| container(c, statuses.iter().find(|s| s.name == c.name), now)).collect();
        push(&mut doc.right, heading, cards);
    }
    Some(())
}

/// A health's glyph, as in the tables, and its tone.
fn mark(h: Health) -> (char, Tone) {
    match h {
        Health::Ok => ('●', Tone::Ok),
        Health::Warn => ('◐', Tone::Warn),
        Health::Error => ('✗', Tone::Error),
        Health::Done => ('✓', Tone::Dim),
    }
}

/// How a container is doing, from its state now.
fn container_health(cs: &ContainerStatus) -> Health {
    match &cs.state {
        Some(ContainerState { running: Some(_), .. }) if cs.ready => Health::Ok,
        // Up, but failing its readiness probe or not probed yet.
        Some(ContainerState { running: Some(_), .. }) => Health::Warn,
        Some(ContainerState { terminated: Some(t), .. }) if t.exit_code == 0 => Health::Done,
        Some(ContainerState { terminated: Some(_), .. }) => Health::Error,
        Some(ContainerState { waiting: Some(w), .. })
            if !matches!(w.reason.as_deref(), None | Some("" | "ContainerCreating" | "PodInitializing")) =>
        {
            Health::Error
        }
        _ => Health::Warn,
    }
}

fn container(c: &Container, cs: Option<&ContainerStatus>, now: i64) -> Item {
    let mut fields = Vec::new();
    let health = cs.map_or(Health::Warn, container_health);
    let (glyph, tone) = mark(health);
    if let Some(cs) = cs {
        let mut reason = None;
        let (state, detail) = match &cs.state {
            Some(ContainerState { running: Some(r), .. }) => {
                let since = r.started_at.as_ref().map(|t| format!(", started {} ago", ago(t.0.as_second(), now)));
                ("Running", since.unwrap_or_default())
            }
            Some(ContainerState { waiting: Some(w), .. }) => {
                reason = w.reason.clone();
                ("Waiting", String::new())
            }
            Some(ContainerState { terminated: Some(t), .. }) => {
                reason = Some(format!("{} (exit code {})", t.reason.as_deref().unwrap_or("-"), t.exit_code));
                ("Terminated", String::new())
            }
            _ => ("Unknown", String::new()),
        };
        fields.push(Item::Field("State".into(), vec![vec![run(state, tone), run(detail, Tone::Dim)]]));
        if let Some(reason) = reason.filter(|r| !r.is_empty()) {
            fields.push(toned("Reason", reason, tone));
        }
        if let Some(t) = cs.last_state.as_ref().and_then(|s| s.terminated.as_ref()) {
            fields.push(field("Last State", "Terminated"));
            if let Some(reason) = t.reason.as_deref().filter(|r| !r.is_empty()) {
                fields.push(field("Reason", reason));
            }
            let bad = if t.exit_code == 0 { Tone::Plain } else { Tone::Error };
            fields.push(toned("Exit Code", t.exit_code.to_string(), bad));
        }
        // An init container that finished is ready; one that ended otherwise, or runs unready, isn't.
        let (ready, tone) = match (cs.ready, health) {
            (true, _) => ("True", Tone::Ok),
            (false, Health::Done) => ("False", Tone::Dim),
            (false, _) => ("False", Tone::Error),
        };
        fields.push(toned("Ready", ready, tone));
        fields.push(field("Restart Count", cs.restart_count.to_string()));
    }
    if let Some(cmd) = &c.command {
        fields.push(field("Command", cmd.join(" ")));
    }
    if let Some(args) = &c.args {
        fields.push(field("Args", args.join(" ")));
    }
    let ports: Vec<String> = c
        .ports
        .iter()
        .flatten()
        .map(|p| format!("{}/{}", p.container_port, p.protocol.as_deref().unwrap_or("TCP")))
        .collect();
    if !ports.is_empty() {
        fields.push(field("Ports", ports.join(", ")));
    }
    if let Some(r) = &c.resources {
        for (label, amounts) in [("Requests", &r.requests), ("Limits", &r.limits)] {
            if let Some(m) = amounts {
                let text: Vec<String> = m.iter().map(|(k, v)| format!("{k} {}", v.0)).collect();
                fields.push(field(label, text.join(", ")));
            }
        }
    }
    let env: Vec<Row> = c.env.iter().flatten().map(env_row).collect();
    if !env.is_empty() {
        fields.push(Item::Field("Env".into(), env));
    }
    let title = vec![
        run(format!("{glyph} "), tone),
        run(&c.name, Tone::Strong),
        run(format!("  {}", c.image.as_deref().unwrap_or("")), Tone::Dim),
    ];
    Item::Card { border: if health == Health::Error { Tone::Error } else { Tone::Border }, title, fields }
}

/// A variable's name, and where its value comes from. A value written in
/// the pod itself is never shown: it may be a secret.
fn env_row(e: &EnvVar) -> Row {
    let from = e.value_from.as_ref().and_then(|f| {
        if let Some(s) = &f.secret_key_ref {
            Some(format!("secret {}/{}", s.name, s.key))
        } else if let Some(c) = &f.config_map_key_ref {
            Some(format!("configmap {}/{}", c.name, c.key))
        } else if let Some(p) = &f.field_ref {
            Some(format!("field {}", p.field_path))
        } else {
            f.resource_field_ref.as_ref().map(|r| format!("resource {}", r.resource))
        }
    });
    match from {
        Some(from) => vec![run(format!("{}=<{from}>", e.name), Tone::Dim)],
        None => plain(&e.name),
    }
}

/// (type, status, reason) rows. `True` is good, but for the types that
/// name a problem.
fn condition_items(conditions: Vec<(&str, &str, &str)>) -> Vec<Item> {
    let width = conditions.iter().map(|c| c.0.width()).max().unwrap_or(0);
    conditions
        .into_iter()
        .map(|(type_, status, reason)| {
            let inverted = type_.ends_with("Pressure") || matches!(type_, "NetworkUnavailable" | "ReplicaFailure");
            let (glyph, tone) = match (status, inverted) {
                ("True", false) | ("False", true) => mark(Health::Ok),
                ("True", true) | ("False", false) => mark(Health::Error),
                _ => mark(Health::Warn),
            };
            let pad = width - type_.width() + 3;
            Item::Entry {
                lead: vec![
                    run(format!("{glyph} "), tone),
                    run(format!("{type_}{:pad$}", ""), Tone::Plain),
                    run(format!("{status:<7}"), tone),
                ],
                body: vec![run(reason, Tone::Dim)],
            }
        })
        .collect()
}

fn deployment(doc: &mut Document, obj: &DynamicObject) -> Option<()> {
    let d = typed::<Deployment>(obj)?;
    let spec = d.spec.unwrap_or_default();
    let st = d.status.unwrap_or_default();
    let selector: Vec<String> = spec.selector.match_labels.iter().flatten().map(|(k, v)| format!("{k}={v}")).collect();
    doc.overview([
        field(
            "Replicas",
            format!(
                "{} desired | {} updated | {} total | {} available | {} unavailable",
                spec.replicas.unwrap_or(1),
                st.updated_replicas.unwrap_or(0),
                st.replicas.unwrap_or(0),
                st.available_replicas.unwrap_or(0),
                st.unavailable_replicas.unwrap_or(0)
            ),
        ),
        field("Selector", selector.join(", ")),
        field("Strategy", spec.strategy.and_then(|s| s.type_).unwrap_or_else(|| "RollingUpdate".into())),
    ]);
    let conditions = st.conditions.unwrap_or_default();
    let conditions = conditions
        .iter()
        .map(|c| (c.type_.as_str(), c.status.as_str(), c.reason.as_deref().unwrap_or_default()))
        .collect();
    push(&mut doc.left, "CONDITIONS", condition_items(conditions));
    let containers = spec.template.spec.map(|t| t.containers).unwrap_or_default();
    let template = containers.into_iter().map(|c| field(&c.name, c.image.unwrap_or_default())).collect();
    push(&mut doc.right, "POD TEMPLATE", template);
    Some(())
}

fn node(doc: &mut Document, obj: &DynamicObject) -> Option<()> {
    let n = typed::<Node>(obj)?;
    let status = n.status.unwrap_or_default();
    if let Some(i) = &status.node_info {
        doc.overview([
            field("Kubelet", &i.kubelet_version),
            field("OS", format!("{} ({}, {})", i.os_image, i.operating_system, i.architecture)),
            field("Kernel", &i.kernel_version),
            field("Runtime", &i.container_runtime_version),
        ]);
    }
    doc.overview([field("Unschedulable", n.spec.and_then(|s| s.unschedulable).unwrap_or(false).to_string())]);
    let conditions = status.conditions.unwrap_or_default();
    let conditions = conditions
        .iter()
        .map(|c| (c.type_.as_str(), c.status.as_str(), c.reason.as_deref().unwrap_or_default()))
        .collect();
    push(&mut doc.left, "CONDITIONS", condition_items(conditions));
    let addresses = status.addresses.iter().flatten().map(|a| field(&a.type_, &a.address)).collect();
    push(&mut doc.left, "ADDRESSES", addresses);
    for (heading, m) in [("CAPACITY", &status.capacity), ("ALLOCATABLE", &status.allocatable)] {
        push(&mut doc.right, heading, m.iter().flatten().map(|(k, v)| field(k, &v.0)).collect());
    }
    Some(())
}

fn secret(doc: &mut Document, obj: &DynamicObject, reveal: bool) -> Option<()> {
    let s = typed::<Secret>(obj).unwrap_or_default();
    doc.overview([field("Type", s.type_.as_deref().unwrap_or("Opaque"))]);
    doc.revealed = reveal;
    // Sizes only unless asked, as kubectl does.
    let data = s.data.iter().flatten().map(|(k, v)| match reveal {
        true => Item::Field(k.clone(), decoded(&v.0)),
        false => field(k, format!("{} bytes", v.0.len())),
    });
    let data = data.collect();
    push(&mut doc.right, "DATA", data);
    Some(())
}

/// A Secret's value, a row per line; a note if there is no text to show.
fn decoded(bytes: &[u8]) -> Vec<Row> {
    let note = |text: String| vec![vec![run(text, Tone::Dim)]];
    match std::str::from_utf8(bytes) {
        Ok("") => note("(empty)".into()),
        // Control characters would be lost on screen: a tab is spaces, the
        // others a mark.
        Ok(text) => {
            text.lines().map(|l| plain(l.replace('\t', "    ").replace(char::is_control, "\u{fffd}"))).collect()
        }
        Err(_) => note(format!("{} bytes, not text", bytes.len())),
    }
}

fn generic(doc: &mut Document, obj: &DynamicObject) {
    for (section, heading) in [("spec", "SPEC"), ("status", "STATUS"), ("data", "DATA")] {
        let Some(v) = obj.data.get(section).filter(|v| !matches!(v, Value::Null)) else { continue };
        let text = serde_saphyr::to_string(v).unwrap_or_default();
        let lines = text.lines().map(yaml_item).collect();
        push(if section == "spec" { &mut doc.left } else { &mut doc.right }, heading, lines);
    }
}

/// A line of YAML: its indent stays, its key is dim, its value wraps after it.
fn yaml_item(line: &str) -> Item {
    let indent = line.len() - line.trim_start_matches([' ', '-']).len();
    let body = &line[indent..];
    let key = match body.find(':') {
        Some(c) if !body[..c].contains(['"', '\'', ' ']) && body[c + 1..].chars().next().is_none_or(|n| n == ' ') => {
            indent + c + 1
        }
        _ => indent,
    };
    let value = line[key..].trim_start();
    let gap = &line[key..line.len() - value.len()];
    Item::Entry { lead: vec![run(format!("{}{gap}", &line[..key]), Tone::Dim)], body: plain(value) }
}

/// The events, newest first: `▲ BackOff  2m (x58 over 6h)  message`.
fn event_items(events: &[Event], now: i64) -> Vec<Item> {
    if events.is_empty() {
        return vec![Item::Entry { lead: vec![run("<none>", Tone::Dim)], body: Vec::new() }];
    }
    let secs = |t: &Option<Time>| t.as_ref().map(|t| t.0.as_second());
    let when = |e: &Event| {
        secs(&e.last_timestamp)
            .or_else(|| e.event_time.as_ref().map(|t| t.0.as_second()))
            .or_else(|| secs(&e.metadata.creation_timestamp))
    };
    let mut events: Vec<&Event> = events.iter().collect();
    events.sort_by_key(|e| std::cmp::Reverse(when(e)));
    let rows: Vec<(&str, String, &Event)> = events
        .into_iter()
        .map(|e| {
            let mut at = when(e).map(|t| ago(t, now)).unwrap_or_default();
            if let Some(n) = e.count.filter(|n| *n > 1) {
                let over = secs(&e.first_timestamp).map(|t| format!(" over {}", ago(t, now))).unwrap_or_default();
                at.push_str(&format!(" (x{n}{over})"));
            }
            (e.reason.as_deref().unwrap_or(""), at, e)
        })
        .collect();
    let reason_w = rows.iter().map(|r| r.0.width()).max().unwrap_or(0);
    let at_w = rows.iter().map(|r| r.1.width()).max().unwrap_or(0);
    rows.into_iter()
        .map(|(reason, at, e)| {
            let warning = e.type_.as_deref() == Some("Warning");
            let (glyph, dot, name) =
                if warning { ("▲ ", Tone::Warn, Tone::Warn) } else { ("· ", Tone::Dim, Tone::Strong) };
            Item::Entry {
                lead: vec![
                    run(glyph, dot),
                    run(format!("{reason:<reason_w$}  "), name),
                    run(format!("{at:<at_w$}  "), Tone::Dim),
                ],
                body: plain(e.message.as_deref().unwrap_or("").trim()),
            }
        })
        .collect()
}

/// `doc` in rows of at most `width` cells. Text too long for its place
/// wraps there, or without `wrap` ends in `…`.
pub fn layout(doc: &Document, width: usize, wrap: bool) -> Vec<Row> {
    // A cell of air inside the panel's border.
    let room = width.saturating_sub(2).max(1);
    let rows = if width >= TWO_COLUMNS {
        let left_w = (room - GAP) / 2;
        let left = column(&doc.left, left_w, wrap);
        let right = column(&doc.right, room - GAP - left_w, wrap);
        let mut rows = Vec::with_capacity(left.len().max(right.len()));
        let (mut left, mut right) = (left.into_iter(), right.into_iter());
        loop {
            let (l, r) = (left.next(), right.next());
            if l.is_none() && r.is_none() {
                break rows;
            }
            let mut row = l.unwrap_or_default();
            if let Some(r) = r.filter(|r| !r.is_empty()) {
                pad(&mut row, left_w + GAP);
                row.extend(r);
            }
            rows.push(row);
        }
    } else {
        let mut rows = column(&doc.left, room, wrap);
        rows.push(Row::new());
        rows.extend(column(&doc.right, room, wrap));
        rows
    };
    rows.into_iter()
        .map(|mut row| {
            if !row.is_empty() {
                row.insert(0, run(" ", Tone::Plain));
            }
            row
        })
        .collect()
}

fn pad(row: &mut Row, width: usize) {
    let have = row_width(row);
    if have < width {
        row.push(run(" ".repeat(width - have), Tone::Plain));
    }
}

fn column(sections: &[Section], width: usize, wrap: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for s in sections {
        if !rows.is_empty() {
            rows.push(Row::new());
        }
        rows.extend(flow(&[run(s.heading, Tone::Heading)], width, false));
        rows.extend(items(&s.items, width, wrap));
    }
    rows
}

fn items(items: &[Item], width: usize, wrap: bool) -> Vec<Row> {
    let labels = items.iter().filter_map(|i| if let Item::Field(l, _) = i { Some(l.width()) } else { None });
    let label_w = (labels.max().unwrap_or(0) + 2).min(width / 2);
    let mut rows = Vec::new();
    for item in items {
        match item {
            Item::Field(label, values) => {
                let mut lead = flow(&[run(label, Tone::Dim)], label_w.saturating_sub(1), false).remove(0);
                for value in values {
                    rows.extend(hang(std::mem::take(&mut lead), label_w, value, width, wrap));
                }
            }
            Item::Entry { lead, body } => {
                let lead_w = row_width(lead);
                if lead_w <= width * 3 / 5 {
                    rows.extend(hang(lead.clone(), lead_w, body, width, wrap));
                } else {
                    // Too narrow for both side by side.
                    rows.extend(flow(lead, width, wrap));
                    if row_width(body) > 0 {
                        rows.extend(hang(Row::new(), 2.min(width - 1), body, width, wrap));
                    }
                }
            }
            Item::Card { border, title, fields } => {
                let inner = width.saturating_sub(4).max(1);
                let rule = "─".repeat(width.saturating_sub(2));
                rows.push(vec![run(format!("╭{rule}╮"), *border)]);
                for mut line in flow(title, inner, wrap).into_iter().chain(self::items(fields, inner, wrap)) {
                    pad(&mut line, inner);
                    line.insert(0, run("│ ", *border));
                    line.push(run(" │", *border));
                    rows.push(line);
                }
                rows.push(vec![run(format!("╰{rule}╯"), *border)]);
            }
        }
    }
    rows
}

/// `body` from column `at` on, with `lead` before its first row.
fn hang(lead: Row, at: usize, body: &[Run], width: usize, wrap: bool) -> Vec<Row> {
    let mut lead = Some(lead);
    flow(body, width.saturating_sub(at).max(1), wrap)
        .into_iter()
        .map(|part| {
            let mut row = lead.take().unwrap_or_default();
            if !part.is_empty() {
                pad(&mut row, at);
                row.extend(part);
            }
            row
        })
        .collect()
}

/// `runs` in rows of at most `width` cells, broken at spaces where there
/// are any; one row ending in `…` without `wrap`. Never empty.
fn flow(runs: &[Run], width: usize, wrap: bool) -> Vec<Row> {
    let cells: Vec<(char, Tone)> = runs
        .iter()
        // A script in a command has newlines and tabs.
        .flat_map(|r| r.text.chars().map(|c| (if c.is_control() { ' ' } else { c }, r.tone)))
        .collect();
    let w = |c: &(char, Tone)| c.0.width().unwrap_or(0);
    let mut rows = Vec::new();
    let mut rest = &cells[..];
    loop {
        let mut used = 0;
        let fits = rest.iter().take_while(|c| {
            used += w(c);
            used <= width
        });
        let n = fits.count();
        if n == rest.len() {
            rows.push(join(rest));
            return rows;
        }
        if !wrap {
            let mut used = 0;
            let n = rest
                .iter()
                .take_while(|c| {
                    used += w(c);
                    used < width
                })
                .count();
            let mut row = join(&rest[..n]);
            row.push(run("…", rest[n.min(rest.len() - 1)].1));
            rows.push(row);
            return rows;
        }
        // At least one character a row, however narrow.
        let n = n.max(1);
        if n == rest.len() {
            rows.push(join(rest));
            return rows;
        }
        let cut = if rest[n].0 == ' ' { n } else { rest[..n].iter().rposition(|c| c.0 == ' ').unwrap_or(n) };
        let cut = if rest[..cut].iter().all(|c| c.0 == ' ') { n } else { cut };
        rows.push(join(&rest[..cut]));
        rest = &rest[cut..];
        let blank = rest.iter().take_while(|c| c.0 == ' ').count();
        rest = &rest[blank..];
    }
}

fn join(cells: &[(char, Tone)]) -> Row {
    let mut row: Row = Vec::new();
    for &(c, tone) in cells {
        match row.last_mut() {
            Some(r) if r.tone == tone => r.text.push(c),
            _ => row.push(run(c, tone)),
        }
    }
    row
}

/// A row's text alone.
pub fn text(row: &Row) -> String {
    row.iter().map(|r| r.text.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_767_225_600 + 3600;

    fn obj(v: Value) -> DynamicObject {
        serde_json::from_value(v).unwrap()
    }

    fn event(type_: &str, reason: &str, msg: &str, at: &str) -> Event {
        serde_json::from_value(json!({
            "metadata": {"name": "e"}, "involvedObject": {"kind": "Pod", "name": "p"},
            "type": type_, "reason": reason, "message": msg, "count": 3,
            "firstTimestamp": "2026-01-01T00:00:00Z", "lastTimestamp": at, "source": {"component": "kubelet"}
        }))
        .unwrap()
    }

    fn lines(doc: &Document, width: usize, wrap: bool) -> Vec<String> {
        layout(doc, width, wrap).iter().map(text).collect()
    }

    fn render(o: &DynamicObject, events: &[Event]) -> String {
        lines(&document(o, events, NOW, false), 90, true).join("\n")
    }

    fn crashing() -> DynamicObject {
        obj(json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"name": "web-1", "namespace": "shop", "creationTimestamp": "2026-01-01T00:00:00Z",
                         "labels": {"app": "web", "tier": "front"},
                         "annotations": {"kubectl.kubernetes.io/last-applied-configuration": "{...}"},
                         "ownerReferences": [{"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-7d", "uid": "u"}]},
            "spec": {"nodeName": "node-a", "containers": [
                {"name": "app", "image": "nginx:1.27", "command": ["sh", "-c", "echo a\necho b"],
                 "ports": [{"containerPort": 80}],
                 "resources": {"requests": {"cpu": "250m", "memory": "256Mi"}},
                 "env": [{"name": "DB_PASSWORD", "value": "hunter2"},
                         {"name": "STRIPE_KEY", "valueFrom": {"secretKeyRef": {"name": "stripe", "key": "api-key"}}}]},
                {"name": "envoy", "image": "envoy:1"}]},
            "status": {"phase": "Running", "podIP": "10.0.0.7",
                "conditions": [{"type": "Ready", "status": "False"}, {"type": "PodScheduled", "status": "True"}],
                "containerStatuses": [
                    {"name": "app", "ready": false, "restartCount": 14, "image": "nginx", "imageID": "",
                     "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                     "lastState": {"terminated": {"reason": "Error", "exitCode": 1}}},
                    {"name": "envoy", "ready": true, "restartCount": 0, "image": "envoy", "imageID": "",
                     "state": {"running": {"startedAt": "2026-01-01T00:00:00Z"}}}]}
        }))
    }

    /// The tone of the first run that is exactly `want` (but for padding).
    fn tone(doc: &Document, want: &str) -> Tone {
        let rows = layout(doc, 90, true);
        rows.iter().flatten().find(|r| r.text.trim() == want).unwrap_or_else(|| panic!("{want}")).tone
    }

    #[test]
    fn a_pod_has_an_overview_conditions_container_cards_and_events() {
        let d = render(&crashing(), &[event("Warning", "BackOff", "Back-off restarting", "2026-01-01T00:30:00Z")]);
        for want in [
            "OVERVIEW",
            "Name             web-1",
            "Labels           app=web, tier=front",
            "Created          2026-01-01T00:00:00Z (60m ago)",
            "Controlled By    ReplicaSet/web-7d",
            "Node             node-a",
            "CONDITIONS",
            "✗ Ready          False",
            "● PodScheduled   True",
            "CONTAINERS",
            "│ ✗ app  nginx:1.27",
            "│ State          Waiting",
            "│ Reason         CrashLoopBackOff",
            "│ Last State     Terminated",
            "│ Exit Code      1",
            "│ Restart Count  14",
            "│ Command        sh -c echo a echo b",
            "│ Ports          80/TCP",
            "│ Requests       cpu 250m, memory 256Mi",
            "│ Env            DB_PASSWORD ",
            "│                STRIPE_KEY=<secret stripe/api-key>",
            "│ ● envoy  envoy:1",
            "Running, started 60m ago",
            "EVENTS",
            "▲ BackOff  30m (x3 over 60m)  Back-off restarting",
        ] {
            assert!(d.contains(want), "missing {want:?} in\n{d}");
        }
        assert!(!d.contains("hunter2"), "env values never shown");
        assert!(!d.contains("last-applied"), "{d}");
    }

    #[test]
    fn a_pods_status_and_restarts_go_top_right_and_tones_follow_the_states() {
        let doc = document(&crashing(), &[], NOW, false);
        assert_eq!(text(&doc.status), "✗ CrashLoopBackOff · ↻ 14");
        assert_eq!(doc.status[0].tone, Tone::Error);
        assert_eq!(doc.containers, ["app", "envoy"]);
        assert_eq!((tone(&doc, "Waiting"), tone(&doc, "Running")), (Tone::Error, Tone::Ok));
        assert_eq!((tone(&doc, "False"), tone(&doc, "True")), (Tone::Error, Tone::Ok));
        assert_eq!((tone(&doc, "Name"), tone(&doc, "web-1")), (Tone::Dim, Tone::Strong));
        let borders: Vec<Tone> =
            layout(&doc, 90, true).iter().flatten().filter(|r| r.text.starts_with('╭')).map(|r| r.tone).collect();
        assert_eq!(borders, [Tone::Error, Tone::Border], "the failing container's card stands out");
    }

    #[test]
    fn wide_enough_the_containers_sit_beside_the_overview() {
        let doc = document(&crashing(), &[], NOW, false);
        let wide = lines(&doc, TWO_COLUMNS, true);
        assert!(wide[0].contains("OVERVIEW") && wide[0].contains("CONTAINERS"), "{}", wide[0]);
        let narrow = lines(&doc, TWO_COLUMNS - 1, true);
        assert!(narrow[0].contains("OVERVIEW") && !narrow[0].contains("CONTAINERS"), "{}", narrow[0]);
    }

    #[test]
    fn no_row_is_wider_than_asked_and_wrapping_loses_nothing() {
        let long = "one two three ".repeat(20) + &"x".repeat(150) + " end 日本語日本語日本語";
        let doc = document(&crashing(), &[event("Normal", "Pulled", &long, "2026-01-01T00:30:00Z")], NOW, false);
        for width in [1, 2, 5, 12, 30, 60, 99, 100, 101, 137, 220] {
            for wrap in [true, false] {
                for l in lines(&doc, width, wrap) {
                    // Below a card's own frame there is nothing left to give.
                    assert!(l.width() <= width.max(8), "{width} {wrap}: {l:?}");
                }
            }
        }
        let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        assert!(squash(&lines(&doc, 90, true).join("")).contains(&squash(&long)));
        assert!(lines(&doc, 90, false).iter().any(|l| l.ends_with('…')));
    }

    #[test]
    fn events_are_newest_first() {
        let d = render(
            &crashing(),
            &[
                event("Normal", "Pulled", "old", "2026-01-01T00:10:00Z"),
                event("Warning", "BackOff", "new", "2026-01-01T00:50:00Z"),
            ],
        );
        assert!(d.find("BackOff  10m").unwrap() < d.find("Pulled ").unwrap(), "{d}");
    }

    #[test]
    fn a_nodes_pressure_conditions_are_good_when_false() {
        let n = obj(json!({"apiVersion": "v1", "kind": "Node", "metadata": {"name": "n"},
            "status": {"capacity": {"cpu": "8"}, "conditions": [
                {"type": "MemoryPressure", "status": "False", "reason": "Enough"},
                {"type": "DiskPressure", "status": "True", "reason": "Full"},
                {"type": "Ready", "status": "True", "reason": "KubeletReady"}]}}));
        let d = render(&n, &[]);
        for want in ["● MemoryPressure   False  Enough", "✗ DiskPressure     True   Full", "CAPACITY\n cpu  8"] {
            assert!(d.contains(want), "missing {want:?} in\n{d}");
        }
    }

    #[test]
    fn a_deployment_shows_its_replicas_and_template() {
        let o = obj(json!({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": "web"},
            "spec": {"replicas": 2, "selector": {"matchLabels": {"app": "web"}},
                     "template": {"spec": {"containers": [{"name": "app", "image": "nginx:1"}]}}},
            "status": {"replicas": 2, "conditions": [
                {"type": "Available", "status": "True", "reason": "MinimumReplicasAvailable"}]}}));
        let d = render(&o, &[]);
        for want in
            ["2 desired", "● Available   True   MinimumReplicasAvailable", "POD TEMPLATE\n app  nginx:1", "apps/v1"]
        {
            assert!(d.contains(want), "missing {want:?} in\n{d}");
        }
    }

    #[test]
    fn a_revealed_secret_shows_its_values() {
        // "a\n\tb\n", `ff fe fd`, "" and "hunter2".
        let o = obj(json!({"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "db"}, "type": "Opaque",
            "data": {"cert": "YQoJYgo=", "key": "//79", "none": "", "password": "aHVudGVyMg=="}}));
        let doc = document(&o, &[], NOW, true);
        assert!(doc.revealed);
        let shown = lines(&doc, 90, true);
        let at = shown.iter().position(|l| l.contains("cert")).expect("the values");
        let words: Vec<Vec<&str>> = shown[at..at + 5].iter().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(
            words,
            [
                vec!["cert", "a"],
                vec!["b"],
                vec!["key", "3", "bytes,", "not", "text"],
                vec!["none", "(empty)"],
                vec!["password", "hunter2"]
            ]
        );
        let (a, b) = (shown[at].find('a').unwrap(), shown[at + 1].find('b').unwrap());
        assert_eq!(b, a + 4, "under each other, a tab as spaces: {shown:#?}");
        // Only a Secret has anything to reveal.
        assert!(!document(&crashing(), &[], NOW, true).revealed);
    }

    #[test]
    fn secret_shows_sizes_only() {
        let s = obj(json!({"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "db"},
                           "data": {"password": "aHVudGVyMg=="}}));
        let d = render(&s, &[]);
        assert!(d.contains("password  7 bytes"), "{d}");
        assert!(!d.contains("aHVudGVyMg") && !d.contains("hunter2"));
        assert!(d.contains("EVENTS\n <none>"), "{d}");
    }

    #[test]
    fn generic_kinds_show_spec_and_status() {
        let c = obj(json!({"apiVersion": "stable.example.com/v1", "kind": "CronTab", "metadata": {"name": "c"},
                           "spec": {"cronSpec": "0 1 * * *", "nested": {"a": 1}}, "status": {"ok": true}}));
        let d = render(&c, &[]);
        assert!(d.contains("SPEC\n cronSpec: 0 1 * * *\n nested:\n   a: 1"), "{d}");
        assert!(d.contains("STATUS\n ok: true"), "{d}");
    }
}
