use std::marker::PhantomData;

use super::{declared_alignments, Ask, Class, GraphError, Iri, Property, Select};

pub struct Var<C: Class> {
    name: &'static str,
    _phantom: PhantomData<fn() -> C>,
}

impl<C: Class> Var<C> {
    pub const fn new(name: &'static str) -> Self {
        Var {
            name,
            _phantom: PhantomData,
        }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

#[must_use = "call .select(..) or .ask()"]
pub struct GoalBuilder {
    patterns: Vec<(Option<Iri>, String)>,
    in_graph: Option<Iri>,
    absent_counter: u32,
    validation_errors: Vec<String>,
}

impl Default for GoalBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl GoalBuilder {
    pub fn new() -> Self {
        GoalBuilder {
            patterns: Vec::new(),
            in_graph: None,
            absent_counter: 0,
            validation_errors: Vec::new(),
        }
    }

    fn check(&mut self, err: String) {
        self.validation_errors.push(err);
    }

    pub fn is<C: Class>(mut self, v: &Var<C>) -> Self {
        if let Err(e) = validate_var_name(v.name()) {
            self.check(e.to_string());
        }
        let pattern = format!("?{} a <{}>", v.name(), C::IRI);
        self.patterns.push((self.in_graph.clone(), pattern));
        self
    }

    /// ```compile_fail
    /// use kr0ki_core::graph::{b00t, req, GoalBuilder, Var};
    /// let wrong = Var::<b00t::Datum>::new("d");
    /// let ok = Var::<req::Requirement>::new("r");
    /// let _ = GoalBuilder::new().has::<req::DependsOn>(&wrong, &ok);
    /// ```
    pub fn has<P: Property>(mut self, s: &Var<P::Domain>, o: &Var<P::Range>) -> Self {
        if let Err(e) = validate_var_name(s.name()) {
            self.check(e.to_string());
        }
        if let Err(e) = validate_var_name(o.name()) {
            self.check(e.to_string());
        }
        let predicate = predicate_iri::<P>();
        let pattern = format!("?{} {} ?{}", s.name(), predicate, o.name());
        self.patterns.push((self.in_graph.clone(), pattern));
        self
    }

    pub fn has_plus<P: Property>(mut self, s: &Var<P::Domain>, o: &Var<P::Range>) -> Self {
        if let Err(e) = validate_var_name(s.name()) {
            self.check(e.to_string());
        }
        if let Err(e) = validate_var_name(o.name()) {
            self.check(e.to_string());
        }
        let predicate = predicate_iri::<P>();
        let pattern = format!("?{} {}+ ?{}", s.name(), predicate, o.name());
        self.patterns.push((self.in_graph.clone(), pattern));
        self
    }

    pub fn absent<P: Property>(mut self, s: &Var<P::Domain>) -> Self {
        if let Err(e) = validate_var_name(s.name()) {
            self.check(e.to_string());
        }
        let predicate = predicate_iri::<P>();
        self.absent_counter += 1;
        let placeholder = format!("_:absent{}", self.absent_counter);
        let filter = format!(
            "FILTER NOT EXISTS {{ ?{} {} {} }}",
            s.name(),
            predicate,
            placeholder
        );
        self.patterns.push((self.in_graph.clone(), filter));
        self
    }

    pub fn in_graph(mut self, g: &Iri) -> Self {
        self.in_graph = Some(g.clone());
        self
    }

    fn lower_patterns(&self) -> String {
        let mut parts = Vec::new();
        let mut i = 0;
        while i < self.patterns.len() {
            let scope = self.patterns[i].0.clone();
            let mut group = Vec::new();
            while i < self.patterns.len() && self.patterns[i].0 == scope {
                group.push(self.patterns[i].1.clone());
                i += 1;
            }
            let joined = group.join(" . ");
            match scope {
                Some(g) => parts.push(format!("GRAPH <{}> {{ {} }}", g, joined)),
                None => parts.push(joined),
            }
        }
        parts.join(" . ")
    }

    pub fn select(self, vars: &[&'static str]) -> Result<Select, GraphError> {
        if !self.validation_errors.is_empty() {
            return Err(GraphError::Query(self.validation_errors.join("; ")));
        }
        if self.patterns.is_empty() {
            return Err(GraphError::Query("goal has no patterns".to_string()));
        }
        for v in vars {
            validate_var_name(v)?;
        }
        let var_list = vars
            .iter()
            .map(|v| format!("?{}", v))
            .collect::<Vec<_>>()
            .join(" ");

        let body = self.lower_patterns();
        let query = format!("SELECT {} WHERE {{ {} }}", var_list, body);
        Select::parse(&query)
    }

    pub fn ask(self) -> Result<Ask, GraphError> {
        if !self.validation_errors.is_empty() {
            return Err(GraphError::Query(self.validation_errors.join("; ")));
        }
        if self.patterns.is_empty() {
            return Err(GraphError::Query("goal has no patterns".to_string()));
        }
        let body = self.lower_patterns();
        let query = format!("ASK {{ {} }}", body);
        Ask::parse(&query)
    }
}

fn validate_var_name(name: &str) -> Result<(), GraphError> {
    if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        return Err(GraphError::Query(format!(
            "invalid variable name: {}",
            name
        )));
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(GraphError::Query(format!(
            "invalid variable name: {}",
            name
        )));
    }
    Ok(())
}

fn predicate_iri<P: Property>() -> String {
    let iri = P::IRI;
    let pairs = declared_alignments();
    let mut alternatives = vec![iri];
    for (a, b) in pairs {
        if a == &iri {
            alternatives.push(b);
        } else if b == &iri {
            alternatives.push(a);
        }
    }
    alternatives.sort();
    alternatives.dedup();

    if alternatives.len() == 1 {
        format!("<{}>", alternatives[0])
    } else {
        let parts: Vec<String> = alternatives
            .iter()
            .map(|iri| format!("<{}>", iri))
            .collect();
        format!("({})", parts.join(" | "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::*;

    #[test]
    fn ontology_macro_declares_marker_types() {
        assert_eq!(
            <req::Requirement as Class>::IRI,
            "urn:kr0ki:req#Requirement"
        );
        assert_eq!(<req::DependsOn as Property>::IRI, "urn:kr0ki:req#dependsOn");
        assert_eq!(
            <b00t::DependsOn as Property>::IRI,
            format!("{B00T_NS}dependsOn")
        );
    }

    #[tokio::test]
    async fn alignment_turtle_loads_as_one_triple() {
        assert_eq!(declared_alignments().len(), 1);
        let b = MemBackend::new();
        let g = Iri::new("urn:kr0ki:graph:alignment").unwrap();
        assert_eq!(
            b.load(&g, Format::Turtle, alignment_turtle().as_bytes())
                .await
                .unwrap(),
            1
        );
    }

    #[test]
    fn has_lowers_with_aligned_alternatives() {
        let a = Var::<req::Requirement>::new("a");
        let b = Var::<req::Requirement>::new("b");
        let q = GoalBuilder::new()
            .has::<req::DependsOn>(&a, &b)
            .select(&["a", "b"])
            .unwrap();
        let s = q.as_str();
        assert!(s.contains("urn:kr0ki:req#dependsOn"));
        assert!(s.contains("http://b00t.promptexecution.com/ontology#dependsOn"));
        assert!(s.contains('|'));
    }

    #[test]
    fn a_property_without_alignment_lowers_to_a_single_iri() {
        let r = Var::<req::Requirement>::new("r");
        let e = Var::<req::Element>::new("e");
        let q = GoalBuilder::new()
            .has::<req::SatisfiedBy>(&r, &e)
            .select(&["r"])
            .unwrap();
        assert!(q.as_str().contains("<urn:kr0ki:req#satisfiedBy>"));
        assert!(!q.as_str().contains('|'));
    }

    #[test]
    fn absence_and_closure_lower_to_sparql_forms() {
        let r = Var::<req::Requirement>::new("r");
        let p = Var::<req::Requirement>::new("p");
        let q = GoalBuilder::new()
            .is::<req::Requirement>(&r)
            .absent::<req::SatisfiedBy>(&r)
            .select(&["r"])
            .unwrap();
        assert!(q.as_str().contains("FILTER NOT EXISTS"));
        let q = GoalBuilder::new()
            .has_plus::<req::DerivedFrom>(&r, &p)
            .select(&["r"])
            .unwrap();
        assert!(q.as_str().contains("+"));
    }

    #[test]
    fn a_variable_name_cannot_inject() {
        let r = Var::<req::Requirement>::new("r");
        let q = GoalBuilder::new().is::<req::Requirement>(&r);
        assert!(matches!(q.select(&["r } DROP"]), Err(GraphError::Query(_))));
        let bad = Var::<req::Requirement>::new("r } DROP");
        assert!(matches!(
            GoalBuilder::new().is::<req::Requirement>(&bad).ask(),
            Err(GraphError::Query(_))
        ));
    }

    #[tokio::test]
    async fn goals_cross_graphs_through_the_alignment() {
        use crate::rdf_store::{ReqEdge, ReqGraph, ReqNode};
        let node = |id: &str| ReqNode {
            id: id.into(),
            ..Default::default()
        };
        let g = ReqGraph {
            nodes: vec![node("R1"), node("R2")],
            edges: vec![ReqEdge {
                from: "R2".into(),
                to: "R1".into(),
                kind: "dependsOn".into(),
            }],
        };
        let b = MemBackend::from_req_graph(&g).unwrap();
        let gi = Iri::new("urn:kr0ki:graph:b00t").unwrap();
        b.load(
            &gi,
            Format::Turtle,
            b"<http://b00t.promptexecution.com/ontology#datum/rust.cli> <http://b00t.promptexecution.com/ontology#dependsOn> <http://b00t.promptexecution.com/ontology#datum/cargo.cli> .",
        )
        .await
        .unwrap();
        let x = Var::<req::Requirement>::new("x");
        let y = Var::<req::Requirement>::new("y");
        let unscoped = GoalBuilder::new()
            .has::<req::DependsOn>(&x, &y)
            .select(&["x", "y"])
            .unwrap();
        assert_eq!(b.select(&unscoped).await.unwrap().rows.len(), 1);
        let scoped = GoalBuilder::new()
            .in_graph(&gi)
            .has::<req::DependsOn>(&x, &y)
            .select(&["x", "y"])
            .unwrap();
        assert_eq!(b.select(&scoped).await.unwrap().rows.len(), 1);
    }

    #[tokio::test]
    async fn absent_finds_unsatisfied_requirements() {
        use crate::rdf_store::{ReqGraph, ReqNode};
        let mut r1 = ReqNode {
            id: "R1".into(),
            ..Default::default()
        };
        r1.satisfied_by = vec!["Engine".into()];
        let r2 = ReqNode {
            id: "R2".into(),
            ..Default::default()
        };
        let b = MemBackend::from_req_graph(&ReqGraph {
            nodes: vec![r1, r2],
            edges: vec![],
        })
        .unwrap();
        let r = Var::<req::Requirement>::new("r");
        let q = GoalBuilder::new()
            .is::<req::Requirement>(&r)
            .absent::<req::SatisfiedBy>(&r)
            .select(&["r"])
            .unwrap();
        assert_eq!(b.select(&q).await.unwrap().rows.len(), 1);
    }

    #[test]
    fn an_empty_goal_is_refused() {
        assert!(matches!(
            GoalBuilder::new().ask(),
            Err(GraphError::Query(_))
        ));
        assert!(matches!(
            GoalBuilder::new().select(&["x"]),
            Err(GraphError::Query(_))
        ));
    }

    #[test]
    fn in_graph_scopes_only_the_goals_added_after_it() {
        let x = Var::<req::Requirement>::new("x");
        let y = Var::<req::Requirement>::new("y");
        let z = Var::<req::Requirement>::new("z");
        let e = Var::<req::Element>::new("e");
        let gi = Iri::new("urn:kr0ki:graph:b00t").unwrap();
        let q = GoalBuilder::new()
            .has::<req::SatisfiedBy>(&x, &e)
            .in_graph(&gi)
            .has::<req::DependsOn>(&y, &z)
            .select(&["x", "z"])
            .unwrap();
        let body = q.as_str().split(" WHERE ").nth(1).unwrap().to_string();
        let graph_at = body.find("GRAPH <urn:kr0ki:graph:b00t>").unwrap();
        let x_at = body.find("?x ").unwrap();
        assert!(
            x_at < graph_at,
            "the unscoped goal must stay outside the GRAPH block: {body}"
        );
        let scoped = &body[graph_at..];
        assert!(scoped.contains("?y "));
        assert!(
            !scoped.contains("?x "),
            "the earlier goal must not be scoped: {body}"
        );
    }
}
