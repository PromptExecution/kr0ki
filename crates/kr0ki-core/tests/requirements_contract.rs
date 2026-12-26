//! Consumer-level contract tests for `kr0ki_core::requirements`.
//!
//! The semantic model (`RequirementGraph`, the five viewpoints, promotion of
//! inferred/proposed relations) lives in `ufo_types::mbse::requirements`;
//! `kr0ki_core::requirements` is a `pub use` re-export (kr0ki M1,
//! 2026-09-19), and `kr0ki_core::requirements_render::to_d2` is the only
//! graph-to-D2 adapter kr0ki-core owns. This file exercises both exactly as
//! an external consumer would — through kr0ki-core's public API only, an
//! integration test rather than a `src/` unit test — to prove the
//! re-export/adapter seam itself behaves as the HTTP routes in
//! `kr0ki-server` depend on, not just that the upstream crate's own test
//! suite passes in isolation.

use std::collections::BTreeMap;

use kr0ki_core::requirements::{
    BaselineIdentity, EvidenceRef, ModelIdentity, NonAuthoritativeRelation, Provenance,
    RelationAuthority, Requirement, RequirementError, RequirementGraph, RequirementRelation,
    RequirementRelationKind, TraversalDirection, ViewKind, ViewRequest, ViewScope,
};
use kr0ki_core::requirements_render::{to_d2, to_d2_with, view, Layout, RenderOptions};

fn baseline() -> BaselineIdentity {
    BaselineIdentity {
        id: "BL-1".into(),
        revision: "commit-1".into(),
        import_artifact_sha256: None,
        exported_baseline_sha256: None,
    }
}

fn provenance() -> Provenance {
    Provenance {
        source_uri: "reqif://fixture".into(),
        artifact_sha256: None,
        locator: None,
    }
}

fn requirement(id: &str, title: &str) -> Requirement {
    Requirement {
        id: id.into(),
        title: title.into(),
        text: title.into(),
        baseline: baseline(),
        provenance: provenance(),
        attributes: BTreeMap::new(),
        evidence: vec![],
    }
}

#[test]
fn promotion_is_isolated_until_an_explicit_human_decision() {
    let mut graph = RequirementGraph {
        baseline: baseline(),
        requirements: vec![requirement("r1", "One"), requirement("r2", "Two")],
        evidence: vec![],
        relations: vec![RequirementRelation {
            id: "candidate".into(),
            source: "r1".into(),
            target: "r2".into(),
            kind: RequirementRelationKind::Derives,
            authority: RelationAuthority::Proposed(NonAuthoritativeRelation {
                confidence: 0.9,
                rationale: "candidate".into(),
                evidence: vec![],
                model: ModelIdentity {
                    name: "opa".into(),
                    version: "1".into(),
                },
            }),
            provenance: provenance(),
            promotion: None,
        }],
    };
    let authoritative = ViewRequest {
        kind: ViewKind::Decomposition,
        scope: ViewScope::Authoritative,
        root_id: None,
        max_depth: None,
        direction: TraversalDirection::Downstream,
        confirmed_behaviour: None,
    };
    assert_eq!(graph.view(&authoritative).unwrap().graph.relations.len(), 0);

    graph
        .promote_relation("candidate", "alice", "reviewed")
        .unwrap();
    assert_eq!(graph.view(&authoritative).unwrap().graph.relations.len(), 1);
}

#[test]
fn impact_view_is_bounded_and_reports_cycles() {
    let graph = RequirementGraph {
        baseline: baseline(),
        requirements: vec![
            requirement("r1", "One"),
            requirement("r2", "Two"),
            requirement("r3", "Three"),
        ],
        evidence: vec![],
        relations: vec![
            RequirementRelation {
                id: "a".into(),
                source: "r1".into(),
                target: "r2".into(),
                kind: RequirementRelationKind::Requires,
                authority: RelationAuthority::Asserted,
                provenance: provenance(),
                promotion: None,
            },
            RequirementRelation {
                id: "cycle".into(),
                source: "r2".into(),
                target: "r1".into(),
                kind: RequirementRelationKind::Requires,
                authority: RelationAuthority::Asserted,
                provenance: provenance(),
                promotion: None,
            },
        ],
    };
    let result = graph
        .view(&ViewRequest {
            kind: ViewKind::Impact,
            scope: ViewScope::Authoritative,
            root_id: Some("r1".into()),
            max_depth: Some(2),
            direction: TraversalDirection::Downstream,
            confirmed_behaviour: None,
        })
        .unwrap();
    assert_eq!(result.diagnostics.bounded_at_depth, Some(2));
    assert!(result.diagnostics.cycles.contains(&"cycle".to_string()));
}

#[test]
fn verification_coverage_reports_unverified_requirements_and_orphan_evidence() {
    let graph = RequirementGraph {
        baseline: baseline(),
        requirements: vec![requirement("r1", "One"), requirement("r2", "Two")],
        evidence: vec![EvidenceRef {
            id: "t1".into(),
            label: "orphan test".into(),
            uri: None,
            provenance: None,
        }],
        relations: vec![],
    };
    let result = graph
        .view(&ViewRequest {
            kind: ViewKind::VerificationCoverage,
            scope: ViewScope::Authoritative,
            root_id: None,
            max_depth: None,
            direction: TraversalDirection::Downstream,
            confirmed_behaviour: None,
        })
        .unwrap();
    let coverage = result.coverage.unwrap();
    assert!(coverage.unverified.contains(&"r1".to_string()));
    assert!(coverage.unverified.contains(&"r2".to_string()));
    assert_eq!(coverage.orphan_evidence, vec!["t1"]);
}

#[test]
fn validation_rejects_a_relation_with_an_unknown_endpoint() {
    let graph = RequirementGraph {
        baseline: baseline(),
        requirements: vec![requirement("r1", "One")],
        evidence: vec![],
        relations: vec![RequirementRelation {
            id: "dangling".into(),
            source: "r1".into(),
            target: "does-not-exist".into(),
            kind: RequirementRelationKind::Requires,
            authority: RelationAuthority::Asserted,
            provenance: provenance(),
            promotion: None,
        }],
    };
    let error = graph.validate().unwrap_err();
    assert_eq!(error, RequirementError::UnknownEndpoint("dangling".into()));
}

#[test]
fn an_induced_view_lowers_through_to_d2_with_no_renderer_source_leaking_into_the_view_itself() {
    let graph = RequirementGraph {
        baseline: baseline(),
        requirements: vec![requirement("r1", "One"), requirement("r2", "Two")],
        evidence: vec![],
        relations: vec![RequirementRelation {
            id: "e".into(),
            source: "r1".into(),
            target: "r2".into(),
            kind: RequirementRelationKind::Contains,
            authority: RelationAuthority::Asserted,
            provenance: provenance(),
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
    // The view itself is typed data, not diagram source — this is the
    // contract kr0ki_server::requirements_view (POST /requirements/views)
    // depends on.
    assert_eq!(view.graph.relations.len(), 1);
    // Only requirements_render::to_d2, the one adapter kr0ki-core owns,
    // turns that typed view into D2 — exactly what
    // kr0ki_server::render_requirements_view (POST /render/requirements-view)
    // calls.
    let d2 = to_d2(&view);
    assert_eq!(
        d2,
        "\"r1\": \"One\"\n\"r2\": \"Two\"\n\"r1\" -> \"r2\": contains\n"
    );
}

fn relation(id: &str, source: &str, target: &str) -> RequirementRelation {
    RequirementRelation {
        id: id.into(),
        source: source.into(),
        target: target.into(),
        kind: RequirementRelationKind::Traces,
        authority: RelationAuthority::Asserted,
        provenance: provenance(),
        promotion: None,
    }
}

fn graph(requirements: Vec<Requirement>, relations: Vec<RequirementRelation>) -> RequirementGraph {
    RequirementGraph {
        baseline: baseline(),
        requirements,
        evidence: vec![],
        relations,
    }
}

fn with(id: &str, text: &str, attributes: &[(&str, &str)]) -> Requirement {
    Requirement {
        text: text.into(),
        attributes: attributes
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..requirement(id, id)
    }
}

fn traceability(root: Option<&str>, depth: Option<usize>, dir: TraversalDirection) -> ViewRequest {
    ViewRequest {
        kind: ViewKind::Traceability,
        scope: ViewScope::Review,
        root_id: root.map(Into::into),
        max_depth: depth,
        direction: dir,
        confirmed_behaviour: None,
    }
}

fn whole() -> ViewRequest {
    traceability(None, None, TraversalDirection::Downstream)
}

fn grouped(group_by: &str, color_by: Option<&str>) -> RenderOptions {
    RenderOptions {
        group_by: Some(group_by.into()),
        color_by: color_by.map(Into::into),
        layout: None,
    }
}

/// law -> need -> check, plus an unrelated pair and a non-trace relation leaving `need`.
fn chain() -> RequirementGraph {
    let mut graph = graph(
        ["law", "need", "check", "x", "y", "part"]
            .map(|id| requirement(id, id))
            .to_vec(),
        vec![
            relation("1", "law", "need"),
            relation("2", "need", "check"),
            relation("3", "x", "y"),
            relation("4", "need", "part"),
        ],
    );
    graph.relations[3].kind = RequirementRelationKind::Contains;
    graph
}

fn ids(graph: &RequirementGraph) -> Vec<&str> {
    graph.requirements.iter().map(|r| r.id.as_str()).collect()
}

#[test]
fn a_box_shows_its_title_and_a_wrapped_excerpt_cut_after_a_whole_word() {
    let long = "The door shall open only with a tool, and the screws shall stay in the door. \
                It shall also survive a drop of one metre onto concrete, and a second one, and a third.";
    let view = graph(
        vec![with("r1", long, &[]), with("r2", "Short.", &[])],
        vec![relation("e", "r1", "r2")],
    )
    .view(&whole())
    .unwrap();
    let d2 = to_d2(&view);
    assert!(
        d2.contains(
            r#""r1": "r1\n\nThe door shall open only with a\ntool, and the screws shall stay in\nthe door. It shall also survive a\ndrop of one metre onto concrete, and…"
"#
        ),
        "{d2}"
    );
    assert!(d2.contains("\"r2\": \"r2\\n\\nShort.\"\n"), "{d2}");
    assert!(d2.contains("\"r1\" -> \"r2\": traces to\n"), "{d2}");
}

#[test]
fn an_unbroken_word_cannot_stretch_the_box() {
    let view = graph(
        vec![with("r1", &"x".repeat(500), &[]), requirement("r2", "r2")],
        vec![relation("e", "r1", "r2")],
    )
    .view(&whole())
    .unwrap();
    let d2 = to_d2(&view);
    assert!(
        d2.replace("\\n", "\n")
            .lines()
            .all(|line| line.chars().count() <= 50),
        "{d2}"
    );
}

#[test]
fn only_edges_that_are_not_asserted_say_so_and_are_dashed() {
    let candidate = NonAuthoritativeRelation {
        confidence: 0.5,
        rationale: "similar wording".into(),
        evidence: vec![],
        model: ModelIdentity {
            name: "m".into(),
            version: "1".into(),
        },
    };
    let mut graph = graph(
        vec![requirement("a", "a"), requirement("b", "b")],
        vec![
            relation("1", "a", "b"),
            relation("2", "a", "b"),
            relation("3", "a", "b"),
        ],
    );
    graph.relations[1].authority = RelationAuthority::Inferred(candidate.clone());
    graph.relations[1].kind = RequirementRelationKind::Satisfies;
    graph.relations[2].authority = RelationAuthority::Proposed(candidate);
    graph.relations[2].kind = RequirementRelationKind::Verifies;
    let d2 = to_d2(&graph.view(&whole()).unwrap());
    assert!(
        d2.ends_with(
            "\"a\" -> \"b\": traces to\n\
             \"a\" -> \"b\": satisfies (inferred) { style.stroke-dash: 5 }\n\
             \"a\" -> \"b\": verifies (proposed) { style.stroke-dash: 5 }\n"
        ),
        "{d2}"
    );
}

#[test]
fn grouping_and_colouring_follow_the_attributes_the_caller_names() {
    let graph = graph(
        vec![
            with("a", "", &[("region", "north"), ("topic", "heat")]),
            with("b", "", &[("region", "south"), ("topic", "heat")]),
            with("c", "", &[("region", " "), ("topic", "light")]),
        ],
        vec![relation("1", "a", "b"), relation("2", "b", "c")],
    );
    let view = graph.view(&whole()).unwrap();
    let d2 = to_d2_with(&view, &grouped("region", Some("topic")), None);
    let has = |d2: &str, part: &str| assert!(d2.contains(part), "missing {part} in\n{d2}");
    has(
        &d2,
        "\"region: north\": \"region: north\" {\n  class: group\n  \"a\": \"a\\ntopic: heat\" { class: [c1] }\n}\n",
    );
    // A blank value counts as missing, and a missing value is named rather than left out.
    has(
        &d2,
        "\"region (not set)\": \"region (not set)\" {\n  class: group\n  \"c\": \"c\\ntopic: light\" { class: [c2] }\n}\n",
    );
    // Edges reach into the containers.
    has(
        &d2,
        "\"region: north\".\"a\" -> \"region: south\".\"b\": traces to\n",
    );
    // The legend names both colours.
    has(
        &d2,
        "    c1: \"topic: heat\" { class: c1 }\n    c2: \"topic: light\" { class: c2 }\n",
    );

    // One attribute for both: the group's heading already carries the value, so boxes do not repeat it.
    let d2 = to_d2_with(&view, &grouped("region", None), None);
    has(&d2, "  \"a\": \"a\" { class: [c1] }\n");
    has(&d2, "  \"c\": \"c\" { class: [unset] }\n");
}

#[test]
fn long_values_that_start_alike_stay_separate_groups() {
    let [one, two] = ["one", "two"].map(|end| format!("{} {end}", "same words ".repeat(10)));
    let view = graph(
        vec![with("a", "", &[("k", &one)]), with("b", "", &[("k", &two)])],
        vec![relation("e", "a", "b")],
    )
    .view(&whole())
    .unwrap();
    let d2 = to_d2_with(&view, &grouped("k", None), None);
    assert_eq!(d2.matches("class: group").count(), 2, "{d2}");
}

#[test]
fn colours_are_never_reused_when_there_are_more_values_than_colours() {
    let requirements: Vec<_> = (0..9)
        .map(|i| with(&format!("r{i}"), "", &[("k", &format!("v{i}"))]))
        .collect();
    let relations = (1..9)
        .map(|i| relation(&format!("e{i}"), "r0", &format!("r{i}")))
        .collect();
    let view = graph(requirements, relations).view(&whole()).unwrap();
    let options = RenderOptions {
        color_by: Some("k".into()),
        ..Default::default()
    };
    let d2 = to_d2_with(&view, &options, None);
    for class in 1..=6 {
        let used = d2.matches(&format!("class: [c{class}]")).count();
        assert_eq!(used, 1, "{d2}");
    }
    // The rest look alike, and each still says which value it has.
    assert_eq!(d2.matches("class: [other]").count(), 3, "{d2}");
    assert!(d2.contains("\"r8\\nk: v8\" { class: [other] }"), "{d2}");
    assert!(d2.contains("other: \"k: other values\""), "{d2}");
}

#[test]
fn output_does_not_depend_on_input_order_and_layout_is_opt_in() {
    let mut graph = chain();
    for (i, r) in graph.requirements.iter_mut().enumerate() {
        r.attributes.insert("k".into(), format!("v{}", i % 3));
    }
    let options = RenderOptions {
        layout: Some(Layout::Right),
        ..grouped("k", None)
    };
    let first = to_d2_with(&graph.view(&whole()).unwrap(), &options, None);
    graph.requirements.reverse();
    graph.relations.reverse();
    let second = to_d2_with(&graph.view(&whole()).unwrap(), &options, None);
    assert_eq!(first, second);
    assert!(first.starts_with("direction: right\n"));
    assert!(!to_d2(&graph.view(&whole()).unwrap()).contains("direction"));
}

#[test]
fn ids_that_differ_only_in_case_stay_separate_boxes() {
    // D2 keys are case-insensitive: without help these two would be drawn as one box.
    let view = graph(
        vec![requirement("R1", "Upper"), requirement("r1", "Lower")],
        vec![relation("e", "R1", "r1")],
    )
    .view(&whole())
    .unwrap();
    assert_eq!(
        to_d2(&view),
        "\"R1\": \"Upper\"\n\"r1~2\": \"Lower\"\n\"R1\" -> \"r1~2\": traces to\n"
    );
}

#[test]
fn traceability_with_a_root_keeps_only_what_is_reachable() {
    use TraversalDirection::{Both, Downstream, Upstream};
    let graph = chain();
    let run = |root, depth, dir| view(&graph, &traceability(Some(root), depth, dir)).unwrap();
    let all = ["check", "law", "need"];
    assert_eq!(ids(&run("law", None, Downstream).graph), all);
    assert_eq!(ids(&run("need", None, Both).graph), all);
    assert_eq!(ids(&run("law", Some(1), Downstream).graph), all[1..]);
    assert_eq!(ids(&run("need", None, Upstream).graph), all[1..]);
    // Nothing is upstream of the law; it is still drawn, alone.
    assert_eq!(ids(&run("law", None, Upstream).graph), ["law"]);
    // Without a root nothing changes.
    let request = traceability(None, Some(1), Upstream);
    assert_eq!(view(&graph, &request), graph.view(&request));
    assert_eq!(
        view(&graph, &traceability(Some("nope"), None, Both)),
        Err(RequirementError::UnknownNode("nope".into()))
    );
}

#[test]
fn scoped_traceability_still_refuses_a_graph_that_is_invalid_elsewhere() {
    let mut graph = chain();
    graph.relations[3].target = "missing".into(); // the `contains` edge, which a trace never shows
    let request = traceability(Some("law"), None, TraversalDirection::Downstream);
    assert_eq!(
        view(&graph, &request),
        Err(RequirementError::UnknownEndpoint("4".into()))
    );
}

#[test]
fn the_root_is_marked_only_in_a_view_that_starts_from_it() {
    let graph = chain();
    let options = RenderOptions::default();
    let request = traceability(Some("law"), None, TraversalDirection::Downstream);
    let d2 = to_d2_with(&view(&graph, &request).unwrap(), &options, Some("law"));
    assert!(d2.contains("\"law\": \"law\" { class: [root] }\n"), "{d2}");
    assert!(d2.contains("root: \"starting point of this view\""), "{d2}");
    let whole = view(&graph, &whole()).unwrap();
    assert_eq!(to_d2_with(&whole, &options, Some("law")), to_d2(&whole));
}

#[test]
fn evidence_is_drawn_as_a_document_in_its_own_group() {
    let mut graph = graph(vec![with("r1", "", &[("k", "v")])], vec![]);
    graph.evidence.push(EvidenceRef {
        id: "t1".into(),
        label: "Drop test".into(),
        uri: None,
        provenance: None,
    });
    graph.relations.push(relation("e", "t1", "r1"));
    let view = graph.view(&whole()).unwrap();
    let d2 = to_d2(&view);
    assert!(d2.contains("  evidence: { shape: document }\n"), "{d2}");
    assert!(
        d2.contains("\"t1\": \"Drop test\" { class: [evidence] }\n"),
        "{d2}"
    );
    let d2 = to_d2_with(&view, &grouped("k", None), None);
    assert!(
        d2.contains("\"evidence\".\"t1\" -> \"k: v\".\"r1\": traces to\n"),
        "{d2}"
    );
}

/// Caller text in every place it can reach, holding everything D2 or its JavaScript layout engine reads.
fn hostile() -> (RequirementGraph, RenderOptions) {
    let nasty = "${x} $ `+a+` | \"q\" \\ \\n # ; : { } [ ] |md\n'''\t<b>&amp; ";
    let a = with(&format!("{nasty}1"), &nasty.repeat(20), &[(nasty, nasty)]);
    let b = with(&format!("{nasty}2"), nasty, &[]);
    let edge = relation("e", &a.id, &b.id);
    (graph(vec![a, b], vec![edge]), grouped(nasty, None))
}

#[test]
fn hostile_text_adds_no_statement_and_leaves_no_live_substitution() {
    let (graph, options) = hostile();
    let d2 = to_d2_with(&graph.view(&whole()).unwrap(), &options, None);
    // classes 5, legend 6, two groups of 4, one edge.
    assert_eq!(d2.lines().count(), 20, "{d2}");
    for (i, _) in d2.match_indices('$') {
        assert_eq!(&d2[i - 1..i], "\\", "unescaped $ in {d2}");
    }
}

/// `KR0KI_TEST_BACKEND=http://127.0.0.1:8010 cargo test -p kr0ki-core --test requirements_contract -- --ignored`
#[tokio::test]
#[ignore = "needs KR0KI_TEST_BACKEND pointing at a live Kroki"]
async fn a_real_d2_draws_hostile_text_literally() {
    use kr0ki_core::render::{HttpKrokiBackend, RenderBackend};
    let base = std::env::var("KR0KI_TEST_BACKEND").expect("KR0KI_TEST_BACKEND");
    let (graph, options) = hostile();
    let d2 = to_d2_with(&graph.view(&whole()).unwrap(), &options, None);
    let svg = HttpKrokiBackend::new(base)
        .render(
            kr0ki_core::format::DiagramFormat::D2,
            kr0ki_core::cache::OutputKind::Svg,
            &d2,
        )
        .await
        .unwrap();
    let svg = String::from_utf8_lossy(&svg);
    assert!(svg.contains("${x} $ `+a+` |"), "{svg}");
}
