use crate::rdf_store::MAX_QUERY_BYTES;
use std::fmt;

pub const MAX_DOC_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Iri(String);

impl Iri {
    pub fn new(s: &str) -> Result<Iri, GraphError> {
        let bytes = s.as_bytes();
        let mut i = 0;
        if i >= bytes.len() || !bytes[i].is_ascii_alphabetic() {
            return Err(GraphError::BadIri(s.to_string()));
        }
        i += 1;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'+' | b'-' | b'.'))
        {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            return Err(GraphError::BadIri(s.to_string()));
        }
        i += 1;
        if i >= bytes.len() {
            return Err(GraphError::BadIri(s.to_string()));
        }
        for b in &bytes[i..] {
            if b.is_ascii_whitespace()
                || *b < 0x20
                || matches!(
                    b,
                    b'<' | b'>' | b'"' | b'{' | b'}' | b'|' | b'\\' | b'^' | b'`'
                )
            {
                return Err(GraphError::BadIri(s.to_string()));
            }
        }
        Ok(Iri(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Iri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Term {
    Iri(Iri),
    Blank(String),
    Literal {
        value: String,
        datatype: Option<Iri>,
        lang: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Turtle,
    NTriples,
}

impl Format {
    pub fn from_media_type(s: &str) -> Option<Format> {
        let s = s.trim().split(';').next()?.trim().to_lowercase();
        match s.as_str() {
            "text/turtle" => Some(Format::Turtle),
            "application/n-triples" => Some(Format::NTriples),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rows {
    pub vars: Vec<String>,
    pub rows: Vec<Vec<Option<Term>>>,
    pub truncated: bool,
}

impl Rows {
    pub fn to_sparql_json(&self) -> serde_json::Value {
        let mut row_objs = Vec::new();
        for row in &self.rows {
            let mut obj = serde_json::Map::new();
            for (i, cell) in row.iter().enumerate() {
                if let Some(term) = cell {
                    if let Some(var) = self.vars.get(i) {
                        obj.insert(var.clone(), term_json(term));
                    }
                }
            }
            row_objs.push(serde_json::Value::Object(obj));
        }
        serde_json::json!({
            "vars": self.vars,
            "rows": row_objs,
            "truncated": self.truncated
        })
    }
}

fn term_json(t: &Term) -> serde_json::Value {
    match t {
        Term::Iri(iri) => serde_json::json!({"type": "uri", "value": iri.as_str()}),
        Term::Blank(b) => serde_json::json!({"type": "bnode", "value": b}),
        Term::Literal {
            value,
            datatype,
            lang,
        } => {
            let mut obj = serde_json::json!({"type": "literal", "value": value});
            if let Some(dt) = datatype {
                obj["datatype"] = serde_json::Value::String(dt.as_str().to_string());
            }
            if let Some(l) = lang {
                obj["xml:lang"] = serde_json::Value::String(l.clone());
            }
            obj
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    #[error("bad IRI: {0}")]
    BadIri(String),
    #[error("bad document: {0}")]
    BadDocument(String),
    #[error("{what} too large (max {limit} bytes)")]
    TooLarge { what: &'static str, limit: usize },
    #[error("not a read-only query")]
    NotReadOnly,
    #[error("query error: {0}")]
    Query(String),
    #[error("graph unavailable: {0}")]
    Unavailable(String),
    #[error("backend error: {0}")]
    Backend(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Select(String);

impl Select {
    pub fn parse(q: &str) -> Result<Select, GraphError> {
        validate_query(q, |p| matches!(p, spargebra::Query::Select { .. }))?;
        Ok(Select(q.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ask(String);

impl Ask {
    pub fn parse(q: &str) -> Result<Ask, GraphError> {
        validate_query(q, |p| matches!(p, spargebra::Query::Ask { .. }))?;
        Ok(Ask(q.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn validate_query(
    q: &str,
    is_expected_form: impl Fn(&spargebra::Query) -> bool,
) -> Result<(), GraphError> {
    if q.len() > MAX_QUERY_BYTES {
        return Err(GraphError::TooLarge {
            what: "query",
            limit: MAX_QUERY_BYTES,
        });
    }
    match spargebra::SparqlParser::new().parse_query(q) {
        Ok(parsed) if is_expected_form(&parsed) => {
            if parsed.to_sse().contains("(service ") {
                return Err(GraphError::Query(
                    "SERVICE federation is not allowed".to_string(),
                ));
            }
            Ok(())
        }
        Ok(_) => Err(GraphError::NotReadOnly),
        Err(e) => {
            if spargebra::SparqlParser::new().parse_update(q).is_ok() {
                Err(GraphError::NotReadOnly)
            } else {
                Err(GraphError::Query(e.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rdf_store::MAX_QUERY_BYTES;

    #[test]
    fn iri_rejects_injection() {
        assert!(matches!(
            Iri::new("urn:x> . DROP"),
            Err(GraphError::BadIri(_))
        ));
        assert!(matches!(Iri::new(""), Err(GraphError::BadIri(_))));
        assert!(matches!(Iri::new("has space"), Err(GraphError::BadIri(_))));
        assert!(matches!(
            Iri::new("relative/path"),
            Err(GraphError::BadIri(_))
        ));
        assert!(matches!(Iri::new("urn:"), Err(GraphError::BadIri(_))));
        assert!(Iri::new("urn:kr0ki:graph:t").is_ok());
        assert!(Iri::new("http://b00t.promptexecution.com/ontology#datum/rust.cli").is_ok());
    }

    #[test]
    fn media_types_are_read_liberally() {
        assert_eq!(
            Format::from_media_type("TEXT/Turtle; charset=UTF-8"),
            Some(Format::Turtle)
        );
        assert_eq!(
            Format::from_media_type(" application/n-triples "),
            Some(Format::NTriples)
        );
        assert_eq!(Format::from_media_type("image/png"), None);
        assert_eq!(Format::from_media_type(""), None);
    }

    #[test]
    fn select_and_ask_parse_only_read_queries() {
        assert!(Select::parse("SELECT ?s WHERE { ?s ?p ?o }").is_ok());
        assert!(Ask::parse("ASK { ?s ?p ?o }").is_ok());
        assert!(matches!(
            Select::parse("CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }"),
            Err(GraphError::NotReadOnly)
        ));
        assert!(matches!(
            Select::parse("DESCRIBE <urn:a>"),
            Err(GraphError::NotReadOnly)
        ));
        assert!(matches!(
            Select::parse("INSERT DATA { <urn:a> <urn:p> <urn:b> }"),
            Err(GraphError::NotReadOnly)
        ));
        assert!(matches!(Select::parse("SELEC"), Err(GraphError::Query(_))));
        assert!(matches!(
            Ask::parse("SELECT * WHERE {?s ?p ?o}"),
            Err(GraphError::NotReadOnly)
        ));
        let big = "SELECT * WHERE {?s ?p ?o} # ".to_string()
            + &"x".repeat(MAX_QUERY_BYTES + 1 - "SELECT * WHERE {?s ?p ?o} # ".len());
        assert!(matches!(
            Select::parse(&big),
            Err(GraphError::TooLarge {
                what: "query",
                limit: MAX_QUERY_BYTES
            })
        ));
        assert!(
            Select::parse("PREFIX ex: <urn:ex:> # comment\nSELECT ?s WHERE { ?s ?p ?o }").is_ok()
        );
    }

    #[test]
    fn query_form_is_parsed_not_guessed() {
        assert!(matches!(
            Select::parse("PREFIX ex: <urn:ex:> CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }"),
            Err(GraphError::NotReadOnly)
        ));
        assert!(Select::parse("PREFIX ex: <urn:ex:> SELECT ?s WHERE { ?s ?p ?o }").is_ok());
        assert!(Select::parse("# a comment\nSELECT ?s WHERE { ?s ?p ?o }").is_ok());
        assert!(Select::parse("BASE <urn:b:> SELECT ?s WHERE { ?s ?p ?o }").is_ok());
        assert!(Select::parse("select ?s where { ?s ?p ?o }").is_ok());
        assert!(matches!(
            Select::parse("insert data { <urn:a> <urn:p> <urn:b> }"),
            Err(GraphError::NotReadOnly)
        ));
        assert!(matches!(
            Select::parse("SELEC ?s WHERE { ?s ?p \"ADD\" }"),
            Err(GraphError::Query(_))
        ));
        assert!(Ask::parse("PREFIX ex: <urn:ex:> ASK { ?s ?p ?o }").is_ok());
        assert!(matches!(
            Ask::parse("PREFIX ex: <urn:ex:> SELECT ?s WHERE { ?s ?p ?o }"),
            Err(GraphError::NotReadOnly)
        ));
        assert!(Ask::parse("ASK{}").is_ok());
    }

    #[test]
    fn oversized_ask_is_refused_too() {
        let q = format!("ASK {{ ?s ?p ?o }} # {}", "x".repeat(MAX_QUERY_BYTES));
        assert!(matches!(Ask::parse(&q), Err(GraphError::TooLarge { .. })));
    }

    #[test]
    fn service_patterns_are_refused_wherever_they_appear() {
        for q in [
            "SELECT * WHERE { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } }",
            "SELECT * WHERE { SERVICE SILENT <http://127.0.0.1:1/> { ?s ?p ?o } }",
            "SELECT * WHERE { OPTIONAL { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } } }",
            "SELECT * WHERE { { SELECT * WHERE { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } } } }",
            "SELECT * WHERE { { ?s ?p ?o } UNION { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } } }",
            "SELECT * WHERE { GRAPH <urn:g> { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } } }",
            "SELECT * WHERE { ?s ?p ?o FILTER EXISTS { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } } }",
        ] {
            assert!(matches!(Select::parse(q), Err(GraphError::Query(_))), "{q}");
        }
        assert!(matches!(
            Ask::parse("ASK { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } }"),
            Err(GraphError::Query(_))
        ));
        assert!(Select::parse("SELECT * WHERE { ?s ?p \"service\" } ").is_ok());
    }

    #[test]
    fn rows_with_more_cells_than_variables_do_not_panic() {
        let rows = Rows {
            vars: vec!["a".into()],
            rows: vec![vec![
                Some(Term::Blank("x".into())),
                Some(Term::Blank("y".into())),
            ]],
            truncated: false,
        };
        let j = rows.to_sparql_json();
        assert_eq!(j["rows"][0].as_object().unwrap().len(), 1);
    }

    #[test]
    fn rows_serialise_like_rdf_store() {
        let rows = Rows {
            vars: vec![
                "s".to_string(),
                "p".to_string(),
                "o".to_string(),
                "x".to_string(),
            ],
            rows: vec![vec![
                Some(Term::Iri(Iri::new("urn:a").unwrap())),
                Some(Term::Literal {
                    value: "hello".to_string(),
                    datatype: None,
                    lang: Some("en".to_string()),
                }),
                Some(Term::Literal {
                    value: "42".to_string(),
                    datatype: Some(Iri::new("http://www.w3.org/2001/XMLSchema#integer").unwrap()),
                    lang: None,
                }),
                None,
            ]],
            truncated: false,
        };
        let json = rows.to_sparql_json();
        assert_eq!(json["vars"], serde_json::json!(["s", "p", "o", "x"]));
        assert_eq!(json["rows"][0]["s"]["type"], "uri");
        assert_eq!(json["rows"][0]["s"]["value"], "urn:a");
        assert_eq!(json["rows"][0]["p"]["type"], "literal");
        assert_eq!(json["rows"][0]["p"]["value"], "hello");
        assert_eq!(json["rows"][0]["p"]["xml:lang"], "en");
        assert_eq!(json["rows"][0]["o"]["type"], "literal");
        assert_eq!(json["rows"][0]["o"]["value"], "42");
        assert_eq!(
            json["rows"][0]["o"]["datatype"],
            "http://www.w3.org/2001/XMLSchema#integer"
        );
        assert!(json["rows"][0].get("x").is_none());
        assert_eq!(json["truncated"], false);
    }
}
