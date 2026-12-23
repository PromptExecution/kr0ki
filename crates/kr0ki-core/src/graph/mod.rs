mod doc;
pub mod goal;
pub mod http;
pub mod mem;
pub mod ontology;
pub mod saved_view;
pub mod shapes;
pub mod types;
pub use goal::{GoalBuilder, Var};
pub use http::{OxigraphHttp, MAX_RESPONSE_BYTES};
pub use mem::MemBackend;
pub use ontology::{
    alignment_turtle, b00t, declared_alignments, req, Aligned, Class, Property, B00T_NS,
};
pub use saved_view::{is_valid_view_id, GraphView, ViewError, ViewStore};
pub use shapes::{shape_query, violations, Severity, ShapeSpec, SHAPES};
pub use types::*;

pub trait GraphBackend: Send + Sync {
    /// Returns the number of triples parsed from the document (duplicates included). Atomic: on any error nothing is inserted.
    fn load(
        &self,
        graph: &Iri,
        format: Format,
        body: &[u8],
    ) -> impl std::future::Future<Output = Result<usize, GraphError>> + Send;
    fn select(
        &self,
        q: &Select,
    ) -> impl std::future::Future<Output = Result<Rows, GraphError>> + Send;
    fn ask(&self, q: &Ask) -> impl std::future::Future<Output = Result<bool, GraphError>> + Send;
    fn export(
        &self,
        graph: Option<&Iri>,
    ) -> impl std::future::Future<Output = Result<String, GraphError>> + Send;
    fn graphs(&self) -> impl std::future::Future<Output = Result<Vec<Iri>, GraphError>> + Send;
}

#[cfg(test)]
pub(crate) async fn backend_contract<B: GraphBackend>(b: &B) {
    let g = Iri::new("urn:kr0ki:graph:t").unwrap();
    assert_eq!(
        b.load(&g, Format::Turtle, b"<urn:a> <urn:p> <urn:b> .")
            .await
            .unwrap(),
        1
    );
    assert_eq!(b.graphs().await.unwrap(), vec![g.clone()]);
    let in_graph =
        Select::parse("SELECT ?s WHERE { GRAPH <urn:kr0ki:graph:t> { ?s ?p ?o } }").unwrap();
    assert_eq!(b.select(&in_graph).await.unwrap().rows.len(), 1);
    let in_default = Select::parse("SELECT ?s WHERE { ?s ?p ?o }").unwrap();
    assert_eq!(b.select(&in_default).await.unwrap().rows.len(), 0);
    let hit = Ask::parse("ASK { GRAPH <urn:kr0ki:graph:t> { <urn:a> <urn:p> <urn:b> } }").unwrap();
    assert!(b.ask(&hit).await.unwrap());
    let before = b.export(Some(&g)).await.unwrap();
    let bad = b"<urn:c> <urn:p> <urn:d> .\n<<< broken";
    assert!(matches!(
        b.load(&g, Format::Turtle, bad).await,
        Err(GraphError::BadDocument(_))
    ));
    assert_eq!(b.export(Some(&g)).await.unwrap(), before);
    assert_eq!(b.graphs().await.unwrap(), vec![g.clone()]);
    b.load(
        &g,
        Format::Turtle,
        b"<urn:z> <urn:p> <urn:b> . <urn:m> <urn:p> <urn:b> .",
    )
    .await
    .unwrap();
    let e1 = b.export(Some(&g)).await.unwrap();
    assert_eq!(e1, b.export(Some(&g)).await.unwrap());
    let lines: Vec<&str> = e1.lines().collect();
    let mut sorted = lines.clone();
    sorted.sort();
    assert_eq!(lines, sorted);
    assert_eq!(lines.len(), 3);
    assert_eq!(b.export(None).await.unwrap(), "");
}
