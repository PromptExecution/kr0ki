use crate::graph::{Ask, Format, GraphBackend, GraphError, Iri, Rows, Select, Term, MAX_DOC_BYTES};
use crate::rdf_store::{RdfStore, ReqGraph, MAX_ROWS};
use oxigraph::io::{RdfFormat, RdfParser, RdfSerializer};
use oxigraph::model::{GraphNameRef, NamedNode};
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::Store;

pub struct MemBackend {
    store: Store,
}

impl MemBackend {
    pub fn new() -> Self {
        MemBackend {
            store: Store::new().expect("oxigraph Store::new"),
        }
    }

    pub fn from_req_graph(g: &ReqGraph) -> Result<Self, GraphError> {
        let st = RdfStore::from_graph(g).map_err(|e| GraphError::Backend(e.to_string()))?;
        Ok(MemBackend {
            store: st.into_store(),
        })
    }
}

impl Default for MemBackend {
    fn default() -> Self {
        Self::new()
    }
}

fn format_to_oxrdf(f: Format) -> RdfFormat {
    match f {
        Format::Turtle => RdfFormat::Turtle,
        Format::NTriples => RdfFormat::NTriples,
    }
}

fn term_to_our(t: &oxigraph::model::Term) -> Result<Term, GraphError> {
    match t {
        oxigraph::model::Term::NamedNode(n) => {
            let iri = Iri::new(n.as_str()).map_err(|e| {
                GraphError::Backend(format!("store holds an IRI the API cannot represent: {e}"))
            })?;
            Ok(Term::Iri(iri))
        }
        oxigraph::model::Term::BlankNode(b) => Ok(Term::Blank(b.as_str().to_string())),
        oxigraph::model::Term::Literal(l) => {
            let lang = l.language().map(|s| s.to_string());
            let datatype = if lang.is_none()
                && l.datatype().as_str() != "http://www.w3.org/2001/XMLSchema#string"
            {
                Some(Iri::new(l.datatype().as_str()).map_err(|e| {
                    GraphError::Backend(format!("store holds an IRI the API cannot represent: {e}"))
                })?)
            } else {
                None
            };
            Ok(Term::Literal {
                value: l.value().to_string(),
                datatype,
                lang,
            })
        }
    }
}

impl GraphBackend for MemBackend {
    async fn load(&self, graph: &Iri, format: Format, body: &[u8]) -> Result<usize, GraphError> {
        if body.len() > MAX_DOC_BYTES {
            return Err(GraphError::TooLarge {
                what: "document",
                limit: MAX_DOC_BYTES,
            });
        }
        let mut data = body.to_vec();
        if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
            data.drain(0..3);
        }
        let named =
            NamedNode::new(graph.as_str()).map_err(|e| GraphError::BadIri(e.to_string()))?;
        let parser =
            RdfParser::from_format(format_to_oxrdf(format)).with_default_graph(named.clone());
        let quads = parser
            .for_slice(&data)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| GraphError::BadDocument(e.to_string()))?;
        // Validate all IRIs before inserting anything.
        for q in &quads {
            if let oxigraph::model::NamedOrBlankNode::NamedNode(n) = &q.subject {
                Iri::new(n.as_str()).map_err(|e| {
                    GraphError::BadDocument(format!("IRI not accepted by this API: {e}"))
                })?;
            }
            Iri::new(q.predicate.as_str()).map_err(|e| {
                GraphError::BadDocument(format!("IRI not accepted by this API: {e}"))
            })?;
            if let oxigraph::model::Term::NamedNode(n) = &q.object {
                Iri::new(n.as_str()).map_err(|e| {
                    GraphError::BadDocument(format!("IRI not accepted by this API: {e}"))
                })?;
            }
            if let oxigraph::model::GraphName::NamedNode(n) = &q.graph_name {
                Iri::new(n.as_str()).map_err(|e| {
                    GraphError::BadDocument(format!("IRI not accepted by this API: {e}"))
                })?;
            }
        }
        let count = quads.len();
        let mut tx = self
            .store
            .start_transaction()
            .map_err(|e| GraphError::Backend(e.to_string()))?;
        for q in quads {
            tx.insert(q.as_ref());
        }
        tx.commit()
            .map_err(|e| GraphError::Backend(e.to_string()))?;
        Ok(count)
    }

    async fn select(&self, q: &Select) -> Result<Rows, GraphError> {
        let prepared = SparqlEvaluator::new()
            .parse_query(q.as_str())
            .map_err(|e| GraphError::Query(e.to_string()))?;
        let results = prepared
            .on_store(&self.store)
            .execute()
            .map_err(|e| GraphError::Query(e.to_string()))?;
        let QueryResults::Solutions(sols) = results else {
            return Err(GraphError::Query("not a SELECT query".into()));
        };
        let vars: Vec<String> = sols
            .variables()
            .iter()
            .map(|v| v.as_str().to_string())
            .collect();
        let mut rows = Vec::new();
        let mut truncated = false;
        for sol in sols {
            if rows.len() >= MAX_ROWS {
                truncated = true;
                break;
            }
            let sol = sol.map_err(|e| GraphError::Query(e.to_string()))?;
            let mut row = Vec::new();
            for v in &vars {
                let term = sol.get(v.as_str()).map(term_to_our).transpose()?;
                row.push(term);
            }
            rows.push(row);
        }
        Ok(Rows {
            vars,
            rows,
            truncated,
        })
    }

    async fn ask(&self, q: &Ask) -> Result<bool, GraphError> {
        let prepared = SparqlEvaluator::new()
            .parse_query(q.as_str())
            .map_err(|e| GraphError::Query(e.to_string()))?;
        let results = prepared
            .on_store(&self.store)
            .execute()
            .map_err(|e| GraphError::Query(e.to_string()))?;
        match results {
            QueryResults::Boolean(b) => Ok(b),
            _ => Err(GraphError::Query("not an ASK query".into())),
        }
    }

    async fn export(&self, graph: Option<&Iri>) -> Result<String, GraphError> {
        let named = match graph {
            Some(g) => {
                Some(NamedNode::new(g.as_str()).map_err(|e| GraphError::BadIri(e.to_string()))?)
            }
            None => None,
        };
        let mut buffer = Vec::new();
        let graph_name = match &named {
            Some(n) => GraphNameRef::NamedNode(n.as_ref()),
            None => GraphNameRef::DefaultGraph,
        };
        self.store
            .dump_graph_to_writer(
                graph_name,
                RdfSerializer::from_format(RdfFormat::NTriples),
                &mut buffer,
            )
            .map_err(|e| GraphError::Backend(e.to_string()))?;
        let text = String::from_utf8(buffer).map_err(|e| GraphError::Backend(e.to_string()))?;
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort();
        Ok(lines.join("\n") + "\n")
    }

    async fn graphs(&self) -> Result<Vec<Iri>, GraphError> {
        let mut result = Vec::new();
        for g in self.store.named_graphs() {
            let g = g.map_err(|e| GraphError::Backend(e.to_string()))?;
            if let oxigraph::model::NamedOrBlankNode::NamedNode(n) = g {
                result.push(Iri::new(n.as_str()).map_err(|e| GraphError::BadIri(e.to_string()))?);
            }
        }
        result.sort();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mem_backend_satisfies_the_contract() {
        crate::graph::backend_contract(&MemBackend::new()).await;
    }

    #[tokio::test]
    async fn load_is_liberal_about_bom_and_crlf() {
        let b = MemBackend::new();
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        let doc = b"\xEF\xBB\xBF<urn:a> <urn:p> <urn:b> .\r\n<urn:c> <urn:p> <urn:d> .\r\n";
        assert_eq!(b.load(&g, Format::Turtle, doc).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn oversized_documents_are_refused() {
        let b = MemBackend::new();
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        let big = vec![b' '; MAX_DOC_BYTES + 1];
        assert!(matches!(
            b.load(&g, Format::Turtle, &big).await,
            Err(GraphError::TooLarge { .. })
        ));
        assert!(b.graphs().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn export_round_trips_through_ntriples() {
        let a = MemBackend::new();
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        a.load(
            &g,
            Format::Turtle,
            b"<urn:a> <urn:p> \"x\"@en . <urn:a> <urn:q> 5 .",
        )
        .await
        .unwrap();
        let text = a.export(Some(&g)).await.unwrap();
        let b = MemBackend::new();
        assert_eq!(
            b.load(&g, Format::NTriples, text.as_bytes()).await.unwrap(),
            2
        );
        assert_eq!(b.export(Some(&g)).await.unwrap(), text);
    }

    #[tokio::test]
    async fn service_federation_makes_no_network_call() {
        let b = MemBackend::new();
        let q =
            Select::parse("SELECT * WHERE { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } }").unwrap();
        let started = std::time::Instant::now();
        assert!(matches!(b.select(&q).await, Err(GraphError::Query(_))));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[tokio::test]
    async fn a_requirements_graph_is_queryable_in_the_default_graph() {
        use crate::rdf_store::{ReqGraph, ReqNode};
        let node = |id: &str| ReqNode {
            id: id.into(),
            ..Default::default()
        };
        let g = ReqGraph {
            nodes: vec![node("R1"), node("R2"), node("R3")],
            edges: vec![],
        };
        let b = MemBackend::from_req_graph(&g).unwrap();
        let q = Select::parse("SELECT ?s WHERE { ?s a <urn:kr0ki:req#Requirement> }").unwrap();
        assert_eq!(b.select(&q).await.unwrap().rows.len(), 3);
    }

    #[tokio::test]
    async fn load_refuses_iris_the_api_cannot_represent() {
        let b = MemBackend::new();
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        let r = b
            .load(&g, Format::Turtle, b"<urn:> <urn:p> <urn:b> .")
            .await;
        assert!(matches!(r, Err(GraphError::BadDocument(_))));
        assert!(b.graphs().await.unwrap().is_empty());
        let q = Select::parse("SELECT ?s WHERE { GRAPH ?g { ?s ?p ?o } }").unwrap();
        assert_eq!(b.select(&q).await.unwrap().rows.len(), 0);
    }

    #[tokio::test]
    async fn language_tagged_literals_carry_no_datatype() {
        let b = MemBackend::new();
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        b.load(&g, Format::Turtle, b"<urn:a> <urn:p> \"x\"@en .")
            .await
            .unwrap();
        let q = Select::parse("SELECT ?o WHERE { GRAPH ?g { ?s ?p ?o } }").unwrap();
        let rows = b.select(&q).await.unwrap();
        match &rows.rows[0][0] {
            Some(Term::Literal { datatype, lang, .. }) => {
                assert!(datatype.is_none());
                assert_eq!(lang.as_deref(), Some("en"));
            }
            other => panic!("expected a literal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn export_default_graph_returns_the_requirement_triples() {
        use crate::rdf_store::{ReqGraph, ReqNode};
        let g = ReqGraph {
            nodes: vec![ReqNode {
                id: "R1".into(),
                ..Default::default()
            }],
            edges: vec![],
        };
        let b = MemBackend::from_req_graph(&g).unwrap();
        let text = b.export(None).await.unwrap();
        assert!(text.contains("<urn:kr0ki:req#Requirement>"));
        assert!(text.lines().count() >= 3);
    }

    #[tokio::test]
    async fn blank_node_graph_names_are_not_listed() {
        use oxigraph::model::{BlankNode, GraphName, NamedNode, Quad};
        let b = MemBackend::new();
        let q = Quad::new(
            NamedNode::new("urn:a").unwrap(),
            NamedNode::new("urn:p").unwrap(),
            NamedNode::new("urn:b").unwrap(),
            GraphName::BlankNode(BlankNode::default()),
        );
        b.store.insert(&q).unwrap();
        assert!(b.graphs().await.unwrap().is_empty());
    }
}
