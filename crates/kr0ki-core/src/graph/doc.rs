use super::{Format, GraphError, Iri, MAX_DOC_BYTES};
use oxigraph::io::{RdfFormat, RdfParser, RdfSerializer};
use oxigraph::model::{GraphName, NamedNode, Quad};

fn format_to_oxrdf(f: Format) -> RdfFormat {
    match f {
        Format::Turtle => RdfFormat::Turtle,
        Format::NTriples => RdfFormat::NTriples,
    }
}

/// Parse `body` leniently (UTF-8 BOM stripped, CRLF fine), enforce `MAX_DOC_BYTES`, and require that
/// EVERY IRI in the document (subject, predicate, object, literal datatype, graph name) is accepted
/// by `Iri::new`. Returns the quads in the named graph `graph`; inserts nothing anywhere.
pub(crate) fn parse_document(
    graph: &Iri,
    format: Format,
    body: &[u8],
) -> Result<Vec<Quad>, GraphError> {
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
    let named = NamedNode::new(graph.as_str()).map_err(|e| GraphError::BadIri(e.to_string()))?;
    let parser = RdfParser::from_format(format_to_oxrdf(format)).with_default_graph(named.clone());
    let quads = parser
        .for_slice(&data)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| GraphError::BadDocument(e.to_string()))?;
    for q in &quads {
        if let oxigraph::model::NamedOrBlankNode::NamedNode(n) = &q.subject {
            Iri::new(n.as_str()).map_err(|e| {
                GraphError::BadDocument(format!("IRI not accepted by this API: {e}"))
            })?;
        }
        Iri::new(q.predicate.as_str())
            .map_err(|e| GraphError::BadDocument(format!("IRI not accepted by this API: {e}")))?;
        if let oxigraph::model::Term::NamedNode(n) = &q.object {
            Iri::new(n.as_str()).map_err(|e| {
                GraphError::BadDocument(format!("IRI not accepted by this API: {e}"))
            })?;
        }
        if let oxigraph::model::Term::Literal(l) = &q.object {
            if l.language().is_none()
                && l.datatype().as_str() != "http://www.w3.org/2001/XMLSchema#string"
            {
                Iri::new(l.datatype().as_str()).map_err(|e| {
                    GraphError::BadDocument(format!("IRI not accepted by this API: {e}"))
                })?;
            }
        }
        if let GraphName::NamedNode(n) = &q.graph_name {
            Iri::new(n.as_str()).map_err(|e| {
                GraphError::BadDocument(format!("IRI not accepted by this API: {e}"))
            })?;
        }
    }
    Ok(quads)
}

/// Canonical N-Triples for `quads` (graph name dropped), one triple per line, lines sorted,
/// newline-terminated. Not used by the in-memory backend; the HTTP backend sends this on the wire.
#[allow(dead_code)]
pub(crate) fn to_ntriples(quads: &[Quad]) -> Result<String, GraphError> {
    let mut lines = Vec::with_capacity(quads.len());
    for q in quads {
        let triple = oxigraph::model::TripleRef::new(
            q.subject.as_ref(),
            q.predicate.as_ref(),
            q.object.as_ref(),
        );
        let mut buf = Vec::new();
        let mut serializer = RdfSerializer::from_format(RdfFormat::NTriples).for_writer(&mut buf);
        serializer
            .serialize_triple(triple)
            .map_err(|e| GraphError::Backend(e.to_string()))?;
        serializer
            .finish()
            .map_err(|e| GraphError::Backend(e.to_string()))?;
        lines.push(String::from_utf8(buf).map_err(|e| GraphError::Backend(e.to_string()))?);
    }
    lines.sort();
    Ok(lines.join(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_document_strips_bom_and_accepts_crlf() {
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        let doc = b"\xEF\xBB\xBF<urn:a> <urn:p> <urn:b> .\r\n<urn:c> <urn:p> <urn:d> .\r\n";
        assert_eq!(parse_document(&g, Format::Turtle, doc).unwrap().len(), 2);
    }

    #[test]
    fn parse_document_refuses_unrepresentable_iris_everywhere() {
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        for doc in [
            "<urn:> <urn:p> <urn:b> .",
            "<urn:a> <urn:> <urn:b> .",
            "<urn:a> <urn:p> <urn:> .",
            "<urn:a> <urn:p> \"x\"^^<urn:> .",
        ] {
            let r = parse_document(&g, Format::Turtle, doc.as_bytes());
            assert!(matches!(r, Err(GraphError::BadDocument(_))), "{doc}");
        }
    }

    #[test]
    fn parse_document_enforces_the_size_cap() {
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        let big = vec![b' '; MAX_DOC_BYTES + 1];
        assert!(matches!(
            parse_document(&g, Format::Turtle, &big),
            Err(GraphError::TooLarge { .. })
        ));
    }

    #[test]
    fn to_ntriples_is_sorted_canonical_and_round_trips() {
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        let doc = b"<urn:z> <urn:p> \"line\\none \\\"q\\\"\"@en . <urn:a> <urn:p> <urn:b> .";
        let quads = parse_document(&g, Format::Turtle, doc).unwrap();
        let text = to_ntriples(&quads).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut sorted = lines.clone();
        sorted.sort();
        assert_eq!(lines, sorted);
        assert!(text.ends_with('\n'));
        assert_eq!(
            parse_document(&g, Format::NTriples, text.as_bytes())
                .unwrap()
                .len(),
            2
        );
    }
}
