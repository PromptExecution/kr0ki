//! Five requirement-graph SHACL-style rules as `Satisfies<ShapeSpec>` impls in pure Rust,
//! each also lowered to a SPARQL SELECT. The pure and SPARQL forms are cross-checked in tests.

use std::collections::{HashMap, HashSet};

use ufo_types::satisfies::{NodeId, Satisfies, SatisfiesResult};

use crate::graph::goal::{GoalBuilder, Var};
use crate::graph::ontology::req;
use crate::graph::GraphError;
use crate::graph::Select;
use crate::rdf_store::{ReqGraph, MAX_NODES};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

#[derive(Debug)]
pub struct ShapeSpec {
    pub name: &'static str,
    pub severity: Severity,
    pub message: &'static str,
}

pub const SHAPES: &[ShapeSpec] = &[
    ShapeSpec {
        name: "unsatisfied",
        severity: Severity::Warning,
        message: "requirement has no satisfying element",
    },
    ShapeSpec {
        name: "unverified",
        severity: Severity::Warning,
        message: "requirement has no verification",
    },
    ShapeSpec {
        name: "unattributed",
        severity: Severity::Info,
        message: "requirement carries no cost attribution code",
    },
    ShapeSpec {
        name: "over-allocated",
        severity: Severity::Error,
        message: "attribution shares sum to more than 1",
    },
    ShapeSpec {
        name: "derivation-cycle",
        severity: Severity::Error,
        message: "requirement is (transitively) derived from itself",
    },
];

fn is_derivation_edge(kind: &str) -> bool {
    let alnum: String = kind.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    alnum == "derive" || alnum == "derivedFrom"
}

fn nodes_in_derivation_cycles(g: &ReqGraph) -> HashSet<String> {
    let ids: Vec<&str> = g.nodes.iter().map(|n| n.id.as_str()).collect();
    let index: HashMap<&str, usize> = ids.iter().enumerate().map(|(i, s)| (*s, i)).collect();
    let n = ids.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut self_loop = vec![false; n];
    for e in &g.edges {
        if !is_derivation_edge(&e.kind) {
            continue;
        }
        if let (Some(&a), Some(&b)) = (index.get(e.from.as_str()), index.get(e.to.as_str())) {
            adj[a].push(b);
            if a == b {
                self_loop[a] = true;
            }
        }
    }
    let mut idx = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next_index = 0usize;
    let mut in_cycle: HashSet<String> = HashSet::new();
    for root in 0..n {
        if idx[root] != usize::MAX {
            continue;
        }
        idx[root] = next_index;
        low[root] = next_index;
        next_index += 1;
        stack.push(root);
        on_stack[root] = true;
        let mut call: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(&(v, ei)) = call.last() {
            if ei < adj[v].len() {
                if let Some(top) = call.last_mut() {
                    top.1 += 1;
                }
                let w = adj[v][ei];
                if idx[w] == usize::MAX {
                    idx[w] = next_index;
                    low[w] = next_index;
                    next_index += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    call.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(idx[w]);
                }
            } else {
                call.pop();
                if let Some(&(parent, _)) = call.last() {
                    low[parent] = low[parent].min(low[v]);
                }
                if low[v] == idx[v] {
                    let mut component = Vec::new();
                    while let Some(w) = stack.pop() {
                        on_stack[w] = false;
                        component.push(w);
                        if w == v {
                            break;
                        }
                    }
                    if component.len() > 1 || self_loop[v] {
                        for w in component {
                            in_cycle.insert(ids[w].to_string());
                        }
                    }
                }
            }
        }
    }
    in_cycle
}

fn is_well_formed(g: &ReqGraph) -> bool {
    let mut seen = HashSet::new();
    for n in &g.nodes {
        if !seen.insert(n.id.as_str()) {
            return false;
        }
        if n.attributions
            .iter()
            .any(|a| !a.share.is_finite() || a.share < 0.0)
        {
            return false;
        }
    }
    true
}

pub fn violations(g: &ReqGraph, shape: &ShapeSpec) -> Vec<String> {
    match shape.name {
        "unsatisfied" => {
            let mut out = Vec::new();
            for n in &g.nodes {
                if n.satisfied_by.is_empty() {
                    out.push(n.id.clone());
                }
            }
            out.sort();
            out
        }
        "unverified" => {
            let mut out = Vec::new();
            for n in &g.nodes {
                if n.verified_by.is_empty() {
                    out.push(n.id.clone());
                }
            }
            out.sort();
            out
        }
        "unattributed" => {
            let mut out = Vec::new();
            for n in &g.nodes {
                if n.attributions.is_empty() {
                    out.push(n.id.clone());
                }
            }
            out.sort();
            out
        }
        "over-allocated" => {
            let mut out = Vec::new();
            for n in &g.nodes {
                if !n.attributions.is_empty() {
                    let sum: f64 = n.attributions.iter().map(|a| a.share).sum();
                    if sum > 1.0000001 {
                        out.push(n.id.clone());
                    }
                }
            }
            out.sort();
            out
        }
        "derivation-cycle" => {
            let in_cycle = nodes_in_derivation_cycles(g);
            let mut out: Vec<String> = g
                .nodes
                .iter()
                .filter(|n| in_cycle.contains(&n.id))
                .map(|n| n.id.clone())
                .collect();
            out.sort();
            out
        }
        _ => Vec::new(),
    }
}

impl Satisfies<ShapeSpec> for ReqGraph {
    fn satisfies(&self, c: &ShapeSpec) -> SatisfiesResult {
        if self.nodes.len() > MAX_NODES
            || !is_well_formed(self)
            || !SHAPES.iter().any(|s| s.name == c.name)
        {
            return SatisfiesResult::unknown();
        }
        let ids = violations(self, c);
        if ids.is_empty() {
            SatisfiesResult::satisfied(1.0, vec![])
        } else {
            let evidence: Vec<NodeId> = ids.iter().map(|id| NodeId::new(id.clone())).collect();
            SatisfiesResult::violated(format!("{}: {}", c.message, ids.join(", ")))
                .with_evidence(evidence)
        }
    }
}

pub fn shape_query(shape: &ShapeSpec) -> Result<Select, GraphError> {
    let r = Var::<req::Requirement>::new("r");
    let id = Var::<req::Text>::new("id");
    match shape.name {
        "unsatisfied" => GoalBuilder::new()
            .is::<req::Requirement>(&r)
            .has::<req::Id>(&r, &id)
            .absent::<req::SatisfiedBy>(&r)
            .select(&["id"]),
        "unverified" => GoalBuilder::new()
            .is::<req::Requirement>(&r)
            .has::<req::Id>(&r, &id)
            .absent::<req::VerifiedBy>(&r)
            .select(&["id"]),
        "unattributed" => Select::parse(
            "PREFIX r: <urn:kr0ki:req#> SELECT ?id WHERE { ?q a r:Requirement ; r:id ?id . FILTER NOT EXISTS { ?q r:attribution ?l } } ORDER BY ?id",
        ),
        "over-allocated" => Select::parse(
            "PREFIX r: <urn:kr0ki:req#> SELECT ?id (SUM(?s) AS ?total) WHERE { ?q r:id ?id ; r:attribution ?l . ?l r:share ?s } GROUP BY ?id HAVING (SUM(?s) > 1.0000001) ORDER BY ?id",
        ),
        "derivation-cycle" => GoalBuilder::new()
            .has::<req::Id>(&r, &id)
            .has_plus::<req::DerivedFrom>(&r, &r)
            .select(&["id"]),
        other => Err(GraphError::Query(format!("unknown shape: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GraphBackend, MemBackend, Property, Term};
    use crate::rdf_store::{Attribution, ReqEdge, ReqGraph, ReqNode, MAX_NODES};
    use ufo_types::satisfies::Disposition;

    fn graph() -> ReqGraph {
        let node = |id: &str| ReqNode {
            id: id.into(),
            ..Default::default()
        };
        let mut r1 = node("R1");
        r1.satisfied_by = vec!["Engine".into()];
        r1.verified_by = vec!["T1".into()];
        r1.attributions = vec![
            Attribution {
                code: "CC-1".into(),
                share: 0.6,
            },
            Attribution {
                code: "CC-2".into(),
                share: 0.4,
            },
        ];
        let mut r2 = node("R2");
        r2.attributions = vec![
            Attribution {
                code: "CC-9".into(),
                share: 0.7,
            },
            Attribution {
                code: "CC-8".into(),
                share: 0.5,
            },
        ];
        ReqGraph {
            nodes: vec![r1, r2, node("R3"), node("R4"), node("R5")],
            edges: vec![
                ReqEdge {
                    from: "R2".into(),
                    to: "R1".into(),
                    kind: "derive".into(),
                },
                ReqEdge {
                    from: "R4".into(),
                    to: "R5".into(),
                    kind: "derive".into(),
                },
                ReqEdge {
                    from: "R5".into(),
                    to: "R4".into(),
                    kind: "derivedFrom".into(),
                },
            ],
        }
    }

    fn shape(name: &str) -> &'static ShapeSpec {
        SHAPES.iter().find(|s| s.name == name).unwrap()
    }

    #[test]
    fn the_id_property_is_declared() {
        assert_eq!(<crate::graph::req::Id as Property>::IRI, "urn:kr0ki:req#id");
    }

    #[test]
    fn shapes_match_the_existing_rule_pack() {
        let existing = crate::rdf_store::RdfStore::from_graph(&graph())
            .unwrap()
            .check_shapes()
            .unwrap();
        let theirs: Vec<(String, String, String)> = existing
            .iter()
            .map(|r| (r.shape.clone(), r.severity.clone(), r.message.clone()))
            .collect();
        let ours: Vec<(String, String, String)> = SHAPES
            .iter()
            .map(|s| {
                (
                    s.name.to_string(),
                    s.severity.as_str().to_string(),
                    s.message.to_string(),
                )
            })
            .collect();
        assert_eq!(ours, theirs);
    }

    #[test]
    fn the_pure_form_finds_exactly_the_violating_requirements() {
        let g = graph();
        assert_eq!(
            violations(&g, shape("unsatisfied")),
            ["R2", "R3", "R4", "R5"]
        );
        assert_eq!(
            violations(&g, shape("unverified")),
            ["R2", "R3", "R4", "R5"]
        );
        assert_eq!(violations(&g, shape("unattributed")), ["R3", "R4", "R5"]);
        assert_eq!(violations(&g, shape("over-allocated")), ["R2"]);
        assert_eq!(violations(&g, shape("derivation-cycle")), ["R4", "R5"]);
    }

    #[tokio::test]
    async fn pure_and_sparql_forms_agree_for_every_shape() {
        let g = graph();
        let b = MemBackend::from_req_graph(&g).unwrap();
        for s in SHAPES {
            let rows = b.select(&shape_query(s).unwrap()).await.unwrap();
            let mut from_sparql: Vec<String> = rows
                .rows
                .iter()
                .filter_map(|r| match r.first() {
                    Some(Some(Term::Literal { value, .. })) => Some(value.clone()),
                    _ => None,
                })
                .collect();
            from_sparql.sort();
            from_sparql.dedup();
            assert_eq!(violations(&g, s), from_sparql, "shape {}", s.name);
        }
    }

    #[test]
    fn disposition_is_three_valued() {
        let unsat = shape("unsatisfied");
        let mut ok_node = ReqNode {
            id: "R1".into(),
            ..Default::default()
        };
        ok_node.satisfied_by = vec!["E".into()];
        let ok = ReqGraph {
            nodes: vec![ok_node],
            edges: vec![],
        };
        assert!(ok.satisfies(unsat).is_satisfied());

        let bad = graph().satisfies(unsat);
        assert!(bad.is_violated());
        match &bad.disposition {
            Disposition::Violated { reason } => {
                assert!(reason.contains("R2") && reason.contains("R5"))
            }
            other => panic!("expected Violated, got {other:?}"),
        }

        let huge = ReqGraph {
            nodes: (0..=MAX_NODES)
                .map(|i| ReqNode {
                    id: format!("N{i}"),
                    ..Default::default()
                })
                .collect(),
            edges: vec![],
        };
        assert_eq!(huge.satisfies(unsat).disposition, Disposition::Unknown);
    }

    #[test]
    fn results_are_deterministic() {
        let g = graph();
        for s in SHAPES {
            assert_eq!(g.satisfies(s), g.satisfies(s));
        }
    }

    #[test]
    fn a_long_derivation_chain_does_not_overflow_the_stack() {
        let n = 20_000;
        let nodes: Vec<ReqNode> = (0..n)
            .map(|i| ReqNode {
                id: format!("C{i}"),
                ..Default::default()
            })
            .collect();
        let edges: Vec<ReqEdge> = (0..n - 1)
            .map(|i| ReqEdge {
                from: format!("C{i}"),
                to: format!("C{}", i + 1),
                kind: "derive".into(),
            })
            .collect();
        let g = ReqGraph { nodes, edges };
        assert!(violations(&g, shape("derivation-cycle")).is_empty());
    }

    #[test]
    fn an_unknown_shape_is_an_error() {
        let nope = ShapeSpec {
            name: "nope",
            severity: Severity::Info,
            message: "",
        };
        assert!(shape_query(&nope).is_err());
    }

    #[test]
    fn ill_formed_input_is_unknown_not_a_confident_answer() {
        let unsat = shape("unsatisfied");
        let dup = ReqGraph {
            nodes: vec![
                ReqNode {
                    id: "R1".into(),
                    ..Default::default()
                },
                ReqNode {
                    id: "R1".into(),
                    ..Default::default()
                },
            ],
            edges: vec![],
        };
        assert_eq!(dup.satisfies(unsat).disposition, Disposition::Unknown);
        for bad in [f64::NAN, f64::INFINITY, -0.5] {
            let mut n = ReqNode {
                id: "R1".into(),
                ..Default::default()
            };
            n.attributions = vec![Attribution {
                code: "CC".into(),
                share: bad,
            }];
            let g = ReqGraph {
                nodes: vec![n],
                edges: vec![],
            };
            assert_eq!(
                g.satisfies(shape("over-allocated")).disposition,
                Disposition::Unknown,
                "share {bad}"
            );
        }
        let mut n = ReqNode {
            id: "R1".into(),
            ..Default::default()
        };
        n.attributions = vec![Attribution {
            code: "CC".into(),
            share: 1.5,
        }];
        let g = ReqGraph {
            nodes: vec![n],
            edges: vec![],
        };
        assert!(g.satisfies(shape("over-allocated")).is_violated());
    }

    #[test]
    fn an_unknown_shape_is_unknown_not_satisfied() {
        let nope = ShapeSpec {
            name: "nope",
            severity: Severity::Info,
            message: "",
        };
        assert_eq!(graph().satisfies(&nope).disposition, Disposition::Unknown);
    }
}
