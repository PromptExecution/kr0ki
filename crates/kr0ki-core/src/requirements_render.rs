//! Diagram adapter for an already-induced requirements view.
//!
//! It consumes [`crate::requirements::ViewResult`] rather than a ReqIF or
//! Flexo payload, preserving the semantic-layer/renderer boundary.
//!
//! A box shows a node's title and the start of its text; an edge shows a verb, and says so (in words and
//! with a dashed line) when it is not asserted. [`RenderOptions`] adds grouping and colouring by any
//! requirement attribute the caller names. Colour never stands alone: the same value is always written on
//! the box or on the group around it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::b00t_graph::{d2_escape_label, d2_quote, d2_string};
use crate::requirements::{
    RelationAuthority, Requirement, RequirementError, RequirementGraph, RequirementRelationKind,
    ViewKind, ViewRequest, ViewResult,
};

/// How a view is drawn, as opposed to what is in it ([`ViewRequest`]). The default draws no groups and no
/// colours and leaves the direction to D2 (top to bottom).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RenderOptions {
    /// Requirement attribute whose value decides which container a box is drawn in.
    pub group_by: Option<String>,
    /// Requirement attribute whose value decides a box's colour. Defaults to `group_by`.
    pub color_by: Option<String>,
    pub layout: Option<Layout>,
}

/// Which way the arrows run. Long traces read better to the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Down,
    Right,
}

impl RenderOptions {
    /// The first named attribute that no requirement in `graph` carries: a typo, which would otherwise
    /// come back as a picture with one big "(not set)" group.
    pub fn unknown_attribute(&self, graph: &RequirementGraph) -> Option<&str> {
        [&self.group_by, &self.color_by]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .find(|name| {
                !graph
                    .requirements
                    .iter()
                    .any(|r| r.attributes.contains_key(*name))
            })
    }
}

/// `graph.view(request)`, plus a scoped Traceability view: with a `root_id` it keeps only the trace
/// relations reachable from that node, in `direction`, within `max_depth` (3 when absent, as for Impact).
/// Composed from the upstream Impact traversal over the upstream traceability vocabulary. Every other
/// request, including Traceability without a root, is upstream's answer unchanged.
pub fn view(
    graph: &RequirementGraph,
    request: &ViewRequest,
) -> Result<ViewResult, RequirementError> {
    let (ViewKind::Traceability, Some(root)) = (request.kind, request.root_id.as_deref()) else {
        return graph.view(request);
    };
    // Validate before filtering, so an invalid relation of another kind is still refused.
    graph.validate()?;
    let mut traces = graph.clone();
    traces
        .relations
        .retain(|r| RequirementRelationKind::TRACEABILITY.contains(&r.kind));
    let mut view = traces.view(&ViewRequest {
        kind: ViewKind::Impact,
        ..request.clone()
    })?;
    if view.graph.relations.is_empty() {
        // Upstream induces nodes from edges. "Nothing traces here" is an answer, so keep the root itself.
        traces.requirements.retain(|r| r.id == root);
        traces.evidence.retain(|e| e.id == root);
        view.graph.requirements = traces.requirements;
        view.graph.evidence = traces.evidence;
    }
    Ok(view)
}

/// Excerpt geometry as (columns, lines), about 130 characters either way: a typical requirement sentence.
/// Boxes stack across the arrows, so they are kept narrow when the arrows run down and flat when they run
/// to the right; that is what keeps a view with many boxes short.
const NARROW_EXCERPT: (usize, usize) = (36, 4);
const FLAT_EXCERPT: (usize, usize) = (64, 2);
// The rest of a cut text is deliberately not a D2 tooltip: D2 v0.7.1 parses tooltips as Markdown and
// refuses the whole diagram over text such as `<b>`, and it pins an icon on every box that has one.
/// Attribute values can be whole paragraphs; one line of "name: value" is enough to recognise.
const VALUE_COLUMNS: usize = 60;

/// Fills for attribute values. Tints of the Okabe-Ito colour-blind-safe set (sky blue, orange, green,
/// yellow, purple, grey), with tint strength chosen so that every pair, and each against white, stays at
/// least 6.6 apart (OKLab distance x100) in normal vision and in simulated protanopia, deuteranopia and
/// tritanopia. Text on them ([`INK`]) has a contrast of at least 7:1, also in greyscale.
/// More values than colours share one "other values" look rather than repeating a colour.
const PALETTE: [&str; 6] = [
    "#7CC5EE", "#EDBA47", "#BFE7DC", "#F3E968", "#D592B7", "#C5C5C5",
];
const INK: &str = "#1A1A1A";

/// Deterministically lower an induced requirement view to D2 source.
pub fn to_d2(view: &ViewResult) -> String {
    to_d2_with(view, &RenderOptions::default(), None)
}

/// [`to_d2`] with drawing options. `root_id` is the node a rooted view started from; it gets a double border.
pub fn to_d2_with(view: &ViewResult, options: &RenderOptions, root_id: Option<&str>) -> String {
    let group_by = options.group_by.as_deref();
    let color_by = options.color_by.as_deref().or(group_by);
    // Only the bounded traversals start anywhere; the whole-model views ignore `root_id`.
    let root_id = root_id.filter(|root| {
        view.diagnostics.bounded_at_depth.is_some()
            && (view.graph.requirements.iter().any(|r| r.id == *root)
                || view.graph.evidence.iter().any(|e| e.id == *root))
    });
    let colors = color_by.map(|name| Colors::assign(name, &view.graph.requirements));

    let ((columns, max_lines), value_separator) = match options.layout {
        Some(Layout::Right) => (FLAT_EXCERPT, " · "),
        Some(Layout::Down) | None => (NARROW_EXCERPT, "\n"),
    };
    let mut nodes: BTreeMap<&str, Node> = BTreeMap::new();
    for requirement in &view.graph.requirements {
        let mut classes = Vec::new();
        let mut label = requirement.title.replace('\n', " ");
        if let (Some(name), Some(colors)) = (color_by, &colors) {
            let value = attribute(requirement, name);
            classes.push(colors.class(value));
            if group_by != Some(name) {
                label.push_str(value_separator);
                label.push_str(&one_line(&value_label(name, value)));
            }
        }
        let text = requirement.text.trim();
        let excerpt = if text == requirement.title.trim() {
            vec![]
        } else {
            wrap(text, columns, max_lines)
        };
        if !excerpt.is_empty() {
            label.push_str("\n\n");
            label.push_str(&excerpt.join("\n"));
        }
        nodes.insert(
            &requirement.id,
            Node {
                group: group_by.map(|name| value_label(name, attribute(requirement, name))),
                label,
                classes,
            },
        );
    }
    for evidence in &view.graph.evidence {
        nodes.insert(
            &evidence.id,
            Node {
                group: group_by.map(|_| "evidence".to_string()),
                label: evidence.label.replace('\n', " "),
                classes: vec!["evidence".into()],
            },
        );
    }
    if let Some(node) = root_id.and_then(|root| nodes.get_mut(root)) {
        node.classes.push("root".into());
    }

    // `None` sorts first, so ungrouped boxes (there are none once `group_by` is set) stay at the top level.
    let mut groups: BTreeMap<Option<&str>, Vec<(&str, &Node)>> = BTreeMap::new();
    for (id, node) in &nodes {
        groups
            .entry(node.group.as_deref())
            .or_default()
            .push((id, node));
    }

    let mut output = String::new();
    match options.layout {
        Some(Layout::Down) => output.push_str("direction: down\n"),
        Some(Layout::Right) => output.push_str("direction: right\n"),
        None => {}
    }
    output.push_str(&class_definitions(&nodes, colors.as_ref()));
    output.push_str(&legend(colors.as_ref(), root_id.is_some()));
    let mut keys = Keys::default();
    let mut paths: BTreeMap<&str, String> = BTreeMap::new();
    for (group, members) in groups {
        let parent = group.map(|label| keys.unique(label));
        let indent = if let (Some(key), Some(label)) = (&parent, group) {
            output.push_str(&format!(
                "{key}: {} {{\n  class: group\n",
                d2_escape_label(&one_line(label))
            ));
            "  "
        } else {
            ""
        };
        for (id, node) in members {
            let key = keys.unique(id);
            output.push_str(&format!(
                "{indent}{key}: {}{}\n",
                d2_string(&node.label),
                node.attributes()
            ));
            paths.insert(
                id,
                match &parent {
                    Some(parent) => format!("{parent}.{key}"),
                    None => key,
                },
            );
        }
        if parent.is_some() {
            output.push_str("}\n");
        }
    }
    for relation in &view.graph.relations {
        let (Some(source), Some(target)) = (
            paths.get(relation.source.as_str()),
            paths.get(relation.target.as_str()),
        ) else {
            continue; // unreachable for an induced view: its nodes are the endpoints of its edges
        };
        let verb = verb(relation.kind);
        output.push_str(&match authority(&relation.authority) {
            None => format!("{source} -> {target}: {verb}\n"),
            Some(status) => {
                format!("{source} -> {target}: {verb} ({status}) {{ style.stroke-dash: 5 }}\n")
            }
        });
    }
    output
}

struct Node {
    /// The whole value, so two long values that start alike stay two groups.
    group: Option<String>,
    label: String,
    classes: Vec<String>,
}

impl Node {
    fn attributes(&self) -> String {
        if self.classes.is_empty() {
            String::new()
        } else {
            format!(" {{ class: [{}] }}", self.classes.join("; "))
        }
    }
}

/// Which D2 class each value of one attribute gets: the most frequent values first, ties by name.
struct Colors<'a> {
    attribute: &'a str,
    ranked: Vec<&'a str>,
    any_unset: bool,
}

impl<'a> Colors<'a> {
    fn assign(name: &'a str, requirements: &'a [Requirement]) -> Self {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        let mut any_unset = false;
        for requirement in requirements {
            match attribute(requirement, name) {
                Some(value) => *counts.entry(value).or_default() += 1,
                None => any_unset = true,
            }
        }
        let mut ranked: Vec<&str> = counts.keys().copied().collect();
        ranked.sort_by_key(|value| std::cmp::Reverse(counts[value])); // stable: ties keep name order
        Self {
            attribute: name,
            ranked,
            any_unset,
        }
    }

    fn class(&self, value: Option<&str>) -> String {
        let Some(value) = value else {
            return "unset".into();
        };
        match self.ranked.iter().position(|v| *v == value) {
            Some(rank) if rank < PALETTE.len() => format!("c{}", rank + 1),
            _ => "other".into(),
        }
    }

    /// `(class, legend label)` for every look in use.
    fn legend(&self) -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = self
            .ranked
            .iter()
            .take(PALETTE.len())
            .map(|v| (self.class(Some(v)), value_label(self.attribute, Some(v))))
            .collect();
        if self.ranked.len() > PALETTE.len() {
            entries.push(("other".into(), format!("{}: other values", self.attribute)));
        }
        if self.any_unset {
            entries.push(("unset".into(), value_label(self.attribute, None)));
        }
        entries
    }
}

/// D2 keys are case-insensitive, so ids `R1` and `r1` would silently become one box. Hands out quoted keys
/// that stay distinct; calls come in a sorted order, so the result is deterministic.
#[derive(Default)]
struct Keys(BTreeSet<String>);

impl Keys {
    fn unique(&mut self, id: &str) -> String {
        let mut candidate = id.to_string();
        let mut n = 1;
        while !self.0.insert(d2_quote(&candidate).to_lowercase()) {
            n += 1;
            candidate = format!("{id}~{n}");
        }
        d2_quote(&candidate)
    }
}

/// Only the classes that some box uses; their names are ours, never caller text.
fn class_definitions(nodes: &BTreeMap<&str, Node>, colors: Option<&Colors>) -> String {
    let mut classes = Vec::new();
    let filled = |fill: &str| {
        format!("style: {{ fill: \"{fill}\"; stroke: \"{INK}\"; font-color: \"{INK}\" }}")
    };
    for (class, _) in colors.map(Colors::legend).unwrap_or_default() {
        let style = match class.strip_prefix('c').and_then(|n| n.parse::<usize>().ok()) {
            Some(n) => filled(PALETTE[n - 1]),
            None if class == "unset" => format!(
                "style: {{ fill: \"#FFFFFF\"; stroke: \"{INK}\"; font-color: \"{INK}\"; stroke-dash: 3 }}"
            ),
            None => filled("#FFFFFF"),
        };
        classes.push((class, style));
    }
    let uses = |class: &str| nodes.values().any(|n| n.classes.iter().any(|c| c == class));
    if uses("evidence") {
        classes.push(("evidence".into(), "shape: document".into()));
    }
    if uses("root") {
        classes.push((
            "root".into(),
            "style: { double-border: true; stroke-width: 3 }".into(),
        ));
    }
    if nodes.values().any(|n| n.group.is_some()) {
        classes.push((
            "group".into(),
            format!("style: {{ fill: \"#F7F7F7\"; stroke: \"#8A8A8A\"; font-color: \"{INK}\" }}"),
        ));
    }
    if classes.is_empty() {
        return String::new();
    }
    let mut output = String::from("classes: {\n");
    for (class, style) in classes {
        output.push_str(&format!("  {class}: {{ {style} }}\n"));
    }
    output.push_str("}\n");
    output
}

/// D2's own legend box (v0.7+; an older D2 ignores the variable and still draws the diagram).
fn legend(colors: Option<&Colors>, rooted: bool) -> String {
    let mut entries = colors.map(Colors::legend).unwrap_or_default();
    if rooted {
        entries.push(("root".into(), "starting point of this view".into()));
    }
    if entries.is_empty() {
        return String::new();
    }
    let mut output = String::from("vars: {\n  d2-legend: {\n");
    for (class, label) in entries {
        output.push_str(&format!(
            "    {class}: {} {{ class: {class} }}\n",
            d2_escape_label(&one_line(&label))
        ));
    }
    output.push_str("  }\n}\n");
    output
}

/// A blank value says no more than a missing one.
fn attribute<'a>(requirement: &'a Requirement, name: &str) -> Option<&'a str> {
    requirement
        .attributes
        .get(name)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
}

fn value_label(name: &str, value: Option<&str>) -> String {
    match value {
        Some(value) => format!("{name}: {value}"),
        None => format!("{name} (not set)"),
    }
}

fn one_line(label: &str) -> String {
    wrap(label, VALUE_COLUMNS, 1).concat()
}

/// Greedy word wrap to at most `lines` lines. If anything was left out the last line
/// ends in an ellipsis, after a whole word. A single word longer than a line is split, so one long URL
/// cannot stretch the box.
fn wrap(text: &str, columns: usize, lines: usize) -> Vec<String> {
    let mut wrapped: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let chars: Vec<char> = word.chars().collect();
        for piece in chars.chunks(columns) {
            let piece: String = piece.iter().collect();
            let full = wrapped.len() == lines;
            match wrapped.last_mut() {
                Some(line) if line.chars().count() + 1 + piece.chars().count() <= columns => {
                    line.push(' ');
                    line.push_str(&piece);
                }
                Some(line) if full => {
                    line.truncate(line.trim_end_matches(['.', ',', ';', ':']).len());
                    line.push('…');
                    return wrapped;
                }
                _ => wrapped.push(piece),
            }
        }
    }
    wrapped
}

/// Reads as a sentence from the source box to the target box.
fn verb(kind: RequirementRelationKind) -> &'static str {
    match kind {
        RequirementRelationKind::Contains => "contains",
        // The source is the original, as for Contains; "derives" would read as the reverse.
        RequirementRelationKind::Derives => "derived into",
        RequirementRelationKind::Refines => "refines",
        RequirementRelationKind::Requires => "requires",
        RequirementRelationKind::Satisfies => "satisfies",
        RequirementRelationKind::Verifies => "verifies",
        RequirementRelationKind::Implements => "implements",
        RequirementRelationKind::Traces => "traces to",
        RequirementRelationKind::AllocatedTo => "allocated to",
        RequirementRelationKind::Precedes => "precedes",
    }
}

/// Worth saying only when the edge is not asserted.
fn authority(authority: &RelationAuthority) -> Option<&'static str> {
    match authority {
        RelationAuthority::Asserted => None,
        RelationAuthority::Inferred(_) => Some("inferred"),
        RelationAuthority::Proposed(_) => Some("proposed"),
    }
}

#[cfg(test)]
mod tests {
    use super::to_d2;
    use crate::requirements::{
        BaselineIdentity, Provenance, RelationAuthority, Requirement, RequirementGraph,
        RequirementRelation, RequirementRelationKind, TraversalDirection, ViewKind, ViewRequest,
        ViewScope,
    };
    use std::collections::BTreeMap;

    #[test]
    fn emits_only_the_nodes_and_edges_in_the_induced_view() {
        let baseline = BaselineIdentity {
            id: "b".into(),
            revision: "c".into(),
            import_artifact_sha256: None,
            exported_baseline_sha256: None,
        };
        let provenance = Provenance {
            source_uri: "x".into(),
            artifact_sha256: None,
            locator: None,
        };
        let graph = RequirementGraph {
            baseline: baseline.clone(),
            requirements: vec![
                Requirement {
                    id: "r1".into(),
                    title: "One".into(),
                    text: "".into(),
                    baseline: baseline.clone(),
                    provenance: provenance.clone(),
                    attributes: BTreeMap::new(),
                    evidence: vec![],
                },
                Requirement {
                    id: "r2".into(),
                    title: "Two".into(),
                    text: "".into(),
                    baseline,
                    provenance: provenance.clone(),
                    attributes: BTreeMap::new(),
                    evidence: vec![],
                },
            ],
            evidence: vec![],
            relations: vec![RequirementRelation {
                id: "e".into(),
                source: "r1".into(),
                target: "r2".into(),
                kind: RequirementRelationKind::Contains,
                authority: RelationAuthority::Asserted,
                provenance,
                promotion: None,
            }],
        };
        let view = graph
            .view(&ViewRequest {
                kind: ViewKind::Decomposition,
                scope: ViewScope::Authoritative,
                root_id: None,
                max_depth: None,
                direction: TraversalDirection::Downstream,
                confirmed_behaviour: None,
            })
            .unwrap();
        assert_eq!(
            to_d2(&view),
            "\"r1\": \"One\"\n\"r2\": \"Two\"\n\"r1\" -> \"r2\": contains\n"
        );
    }

    #[test]
    fn adversarial_titles_cannot_alter_d2_diagram_structure() {
        // A title beginning with `{` would otherwise open a nested D2 map
        // block (Kroki: "maps must be terminated with }"); one containing
        // `{shape: circle}` would otherwise be read as D2 structure rather
        // than label text. A ReqIF/Flexo requirement title is arbitrary
        // caller-supplied text and must never be able to do either.
        let baseline = BaselineIdentity {
            id: "b".into(),
            revision: "c".into(),
            import_artifact_sha256: None,
            exported_baseline_sha256: None,
        };
        let provenance = Provenance {
            source_uri: "x".into(),
            artifact_sha256: None,
            locator: None,
        };
        let malicious_title = r#"normal requirement { {shape: circle}"#;
        let graph = RequirementGraph {
            baseline: baseline.clone(),
            requirements: vec![
                Requirement {
                    id: "r1".into(),
                    title: malicious_title.into(),
                    text: "".into(),
                    baseline: baseline.clone(),
                    provenance: provenance.clone(),
                    attributes: BTreeMap::new(),
                    evidence: vec![],
                },
                Requirement {
                    id: "r2".into(),
                    title: r#"embedded "quote" and \backslash"#.into(),
                    text: "".into(),
                    baseline: baseline.clone(),
                    provenance: provenance.clone(),
                    attributes: BTreeMap::new(),
                    evidence: vec![],
                },
            ],
            evidence: vec![],
            relations: vec![RequirementRelation {
                id: "e".into(),
                source: "r1".into(),
                target: "r2".into(),
                kind: RequirementRelationKind::Contains,
                authority: RelationAuthority::Asserted,
                provenance,
                promotion: None,
            }],
        };
        let view = graph
            .view(&ViewRequest {
                kind: ViewKind::Decomposition,
                scope: ViewScope::Authoritative,
                root_id: None,
                max_depth: None,
                direction: TraversalDirection::Downstream,
                confirmed_behaviour: None,
            })
            .unwrap();
        let d2 = to_d2(&view);
        // Exactly one statement per node/edge: the malicious braces did not
        // open a nested D2 block that spills onto (or swallows) other lines.
        assert_eq!(d2.lines().count(), 3, "{d2}");
        assert!(
            d2.contains(r#""r1": "normal requirement { {shape: circle}""#),
            "{d2}"
        );
        assert!(
            d2.contains(r#""r2": "embedded \"quote\" and \\backslash""#),
            "{d2}"
        );
    }
}
