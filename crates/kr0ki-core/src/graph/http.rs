use super::doc::{parse_document, to_ntriples};
use super::{Ask, Format, GraphBackend, GraphError, Iri, Rows, Select, Term};
use crate::rdf_store::MAX_ROWS;

pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

pub struct OxigraphHttp {
    client: reqwest::Client,
    base: String,
    max_response_bytes: usize,
}

impl OxigraphHttp {
    pub fn new(base: &str, timeout: std::time::Duration) -> Result<Self, GraphError> {
        let base = base.trim_end_matches('/');
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err(GraphError::BadIri(base.to_string()));
        }
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout)
            .build()
            .map_err(|e| GraphError::Unavailable(e.to_string()))?;
        Ok(OxigraphHttp {
            client,
            base: base.to_string(),
            max_response_bytes: MAX_RESPONSE_BYTES,
        })
    }

    pub fn with_max_response_bytes(self, n: usize) -> Self {
        OxigraphHttp {
            max_response_bytes: n,
            ..self
        }
    }

    pub async fn drop_graph(&self, graph: &Iri) -> Result<(), GraphError> {
        let url = format!("{}/store", self.base);
        let resp = self
            .client
            .delete(&url)
            .query(&[("graph", graph.as_str())])
            .send()
            .await
            .map_err(|e| GraphError::Unavailable(e.to_string()))?;
        let status = resp.status();
        if status == 204 || status == 404 {
            Ok(())
        } else {
            let text = self.read_body(resp).await?;
            Err(GraphError::Backend(format!("HTTP {status}: {text}")))
        }
    }

    fn query_url(&self) -> String {
        format!("{}/query", self.base)
    }

    fn store_url(&self) -> String {
        format!("{}/store", self.base)
    }

    async fn read_body(&self, mut resp: reqwest::Response) -> Result<String, GraphError> {
        let mut parts = Vec::new();
        let mut total = 0usize;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| GraphError::Unavailable(e.to_string()))?
        {
            total = total.checked_add(chunk.len()).ok_or(GraphError::TooLarge {
                what: "response",
                limit: self.max_response_bytes,
            })?;
            if total > self.max_response_bytes {
                return Err(GraphError::TooLarge {
                    what: "response",
                    limit: self.max_response_bytes,
                });
            }
            parts.push(chunk);
        }
        let bytes: Vec<u8> = parts.into_iter().flatten().collect();
        String::from_utf8(bytes).map_err(|e| GraphError::Backend(e.to_string()))
    }

    async fn post_query(&self, q: &str) -> Result<String, GraphError> {
        let resp = self
            .client
            .post(self.query_url())
            .header("Content-Type", "application/sparql-query")
            .header("Accept", "application/sparql-results+json")
            .body(q.to_string())
            .send()
            .await
            .map_err(|e| GraphError::Unavailable(e.to_string()))?;
        let status = resp.status();
        if status.is_success() {
            self.read_body(resp).await
        } else if status == 400 {
            let text = self.read_body(resp).await?;
            Err(GraphError::Query(text.trim().to_string()))
        } else if status == 413 {
            let _ = self.read_body(resp).await;
            Err(GraphError::TooLarge {
                what: "response",
                limit: self.max_response_bytes,
            })
        } else {
            let text = self.read_body(resp).await?;
            Err(GraphError::Backend(format!("HTTP {status}: {text}")))
        }
    }

    async fn post_store(&self, graph: &Iri, body: &[u8]) -> Result<(), GraphError> {
        let url = self.store_url();
        let resp = self
            .client
            .post(url)
            .query(&[("graph", graph.as_str())])
            .header("Content-Type", "application/n-triples")
            .body(body.to_vec())
            .send()
            .await
            .map_err(|e| GraphError::Unavailable(e.to_string()))?;
        let status = resp.status();
        if status == 201 || status == 204 {
            let _ = self.read_body(resp).await;
            Ok(())
        } else if status == 400 {
            let text = self.read_body(resp).await?;
            Err(GraphError::BadDocument(text))
        } else {
            let text = self.read_body(resp).await?;
            Err(GraphError::Backend(format!("HTTP {status}: {text}")))
        }
    }

    async fn get_store(&self, graph: Option<&Iri>) -> Result<String, GraphError> {
        let url = self.store_url();
        let mut req = self
            .client
            .get(url)
            .header("Accept", "application/n-triples");
        if let Some(g) = graph {
            req = req.query(&[("graph", g.as_str())]);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| GraphError::Unavailable(e.to_string()))?;
        let status = resp.status();
        if status == 200 {
            self.read_body(resp).await
        } else if status == 404 {
            let _ = self.read_body(resp).await;
            Ok("".to_string())
        } else {
            let text = self.read_body(resp).await?;
            Err(GraphError::Backend(format!("HTTP {status}: {text}")))
        }
    }
}

fn decode_rows(bytes: &[u8]) -> Result<Rows, GraphError> {
    let v: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| GraphError::Backend(e.to_string()))?;
    let head = v["head"]["vars"]
        .as_array()
        .ok_or_else(|| GraphError::Backend("missing head.vars".into()))?;
    let vars: Vec<String> = head
        .iter()
        .map(|x| x.as_str().unwrap_or_default().to_string())
        .collect();
    let bindings = v["results"]["bindings"]
        .as_array()
        .ok_or_else(|| GraphError::Backend("missing results.bindings".into()))?;
    let mut rows = Vec::new();
    let mut truncated = false;
    for b in bindings {
        if rows.len() >= MAX_ROWS {
            truncated = true;
            break;
        }
        let mut row = Vec::new();
        for var in &vars {
            let cell = b[var]
                .as_object()
                .map(|o| decode_term(&serde_json::Value::Object(o.clone())))
                .transpose()?;
            row.push(cell);
        }
        rows.push(row);
    }
    Ok(Rows {
        vars,
        rows,
        truncated,
    })
}

fn decode_term(v: &serde_json::Value) -> Result<Term, GraphError> {
    let t = v["type"]
        .as_str()
        .ok_or_else(|| GraphError::Backend("missing term type".into()))?;
    let value = v["value"]
        .as_str()
        .ok_or_else(|| GraphError::Backend("missing term value".into()))?;
    match t {
        "uri" => Iri::new(value).map(Term::Iri).map_err(|e| {
            GraphError::Backend(format!(
                "server returned an IRI the API cannot represent: {e}"
            ))
        }),
        "bnode" => Ok(Term::Blank(value.to_string())),
        "literal" => {
            let lang = v["xml:lang"].as_str().map(|s| s.to_string());
            let datatype = if lang.is_some() {
                None
            } else {
                let dt = v["datatype"].as_str();
                match dt {
                    Some("http://www.w3.org/2001/XMLSchema#string") => None,
                    Some(s) => Some(Iri::new(s).map_err(|e| {
                        GraphError::Backend(format!(
                            "server returned an IRI the API cannot represent: {e}"
                        ))
                    })?),
                    None => None,
                }
            };
            Ok(Term::Literal {
                value: value.to_string(),
                datatype,
                lang,
            })
        }
        other => Err(GraphError::Backend(format!("unknown term type: {other}"))),
    }
}

impl GraphBackend for OxigraphHttp {
    async fn load(&self, graph: &Iri, format: Format, body: &[u8]) -> Result<usize, GraphError> {
        let quads = parse_document(graph, format, body)?;
        if quads.is_empty() {
            return Ok(0);
        }
        let ntriples = to_ntriples(&quads)?;
        self.post_store(graph, ntriples.as_bytes()).await?;
        Ok(quads.len())
    }

    async fn select(&self, q: &Select) -> Result<Rows, GraphError> {
        let json = self.post_query(q.as_str()).await?;
        decode_rows(json.as_bytes())
    }

    async fn ask(&self, q: &Ask) -> Result<bool, GraphError> {
        let json = self.post_query(q.as_str()).await?;
        let v: serde_json::Value =
            serde_json::from_str(&json).map_err(|e| GraphError::Backend(e.to_string()))?;
        v["boolean"]
            .as_bool()
            .ok_or_else(|| GraphError::Backend("missing boolean field".into()))
    }

    async fn export(&self, graph: Option<&Iri>) -> Result<String, GraphError> {
        let text = self.get_store(graph).await?;
        if text.is_empty() {
            return Ok("".to_string());
        }
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort();
        Ok(lines.join("\n") + "\n")
    }

    async fn graphs(&self) -> Result<Vec<Iri>, GraphError> {
        let q = Select::parse("SELECT DISTINCT ?g WHERE { GRAPH ?g { ?s ?p ?o } }")?;
        let rows = self.select(&q).await?;
        let mut result = Vec::new();
        for row in rows.rows {
            if let Some(Term::Iri(iri)) = row.first().and_then(|t| t.as_ref()) {
                result.push(iri.clone());
            }
        }
        result.sort();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::*;

    async fn canned_server(status: u16, content_type: &'static str, body: Vec<u8>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 65536];
                let mut seen = Vec::new();
                loop {
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    seen.extend_from_slice(&buf[..n]);
                    if seen.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            }
        });
        format!("http://{addr}")
    }

    fn client(base: &str) -> OxigraphHttp {
        OxigraphHttp::new(base, std::time::Duration::from_secs(5)).unwrap()
    }

    #[tokio::test]
    async fn unreachable_server_is_unavailable_within_the_timeout() {
        let b =
            OxigraphHttp::new("http://127.0.0.1:1", std::time::Duration::from_millis(500)).unwrap();
        let started = std::time::Instant::now();
        assert!(matches!(b.graphs().await, Err(GraphError::Unavailable(_))));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[tokio::test]
    async fn load_validates_before_it_touches_the_network() {
        let b =
            OxigraphHttp::new("http://127.0.0.1:1", std::time::Duration::from_millis(500)).unwrap();
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        let r = b
            .load(&g, Format::Turtle, b"<urn:> <urn:p> <urn:b> .")
            .await;
        assert!(matches!(r, Err(GraphError::BadDocument(_))));
    }

    #[tokio::test]
    async fn bindings_are_decoded_into_terms() {
        let json = r#"{"head":{"vars":["a","b","c","d"]},"results":{"bindings":[{"a":{"type":"uri","value":"urn:x"},"b":{"type":"bnode","value":"b0"},"c":{"type":"literal","value":"hi","xml:lang":"en"},"d":{"type":"literal","value":"5","datatype":"http://www.w3.org/2001/XMLSchema#integer"}}]}}"#;
        let base = canned_server(
            200,
            "application/sparql-results+json",
            json.as_bytes().to_vec(),
        )
        .await;
        let q = Select::parse("SELECT ?a ?b ?c ?d WHERE { ?a ?b ?c }").unwrap();
        let rows = client(&base).select(&q).await.unwrap();
        assert_eq!(rows.vars, vec!["a", "b", "c", "d"]);
        assert_eq!(rows.rows.len(), 1);
        let r = &rows.rows[0];
        assert_eq!(r[0], Some(Term::Iri(Iri::new("urn:x").unwrap())));
        assert_eq!(r[1], Some(Term::Blank("b0".into())));
        assert_eq!(
            r[2],
            Some(Term::Literal {
                value: "hi".into(),
                datatype: None,
                lang: Some("en".into())
            })
        );
        assert_eq!(
            r[3],
            Some(Term::Literal {
                value: "5".into(),
                datatype: Some(Iri::new("http://www.w3.org/2001/XMLSchema#integer").unwrap()),
                lang: None
            })
        );
    }

    #[tokio::test]
    async fn rows_over_the_cap_are_truncated() {
        let one = r#"{"s":{"type":"uri","value":"urn:x"}}"#;
        let many = vec![one; crate::rdf_store::MAX_ROWS + 1].join(",");
        let json = format!(r#"{{"head":{{"vars":["s"]}},"results":{{"bindings":[{many}]}}}}"#);
        let base = canned_server(200, "application/sparql-results+json", json.into_bytes()).await;
        let q = Select::parse("SELECT ?s WHERE { ?s ?p ?o }").unwrap();
        let rows = client(&base).select(&q).await.unwrap();
        assert_eq!(rows.rows.len(), crate::rdf_store::MAX_ROWS);
        assert!(rows.truncated);
    }

    #[tokio::test]
    async fn oversized_responses_are_refused() {
        let base = canned_server(200, "application/sparql-results+json", vec![b' '; 4096]).await;
        let q = Select::parse("SELECT ?s WHERE { ?s ?p ?o }").unwrap();
        let r = client(&base).with_max_response_bytes(1024).select(&q).await;
        assert!(matches!(r, Err(GraphError::TooLarge { .. })));
    }

    #[tokio::test]
    async fn http_errors_map_to_graph_errors() {
        let q = Select::parse("SELECT ?s WHERE { ?s ?p ?o }").unwrap();
        let base = canned_server(400, "text/plain", b"bad query".to_vec()).await;
        assert!(matches!(
            client(&base).select(&q).await,
            Err(GraphError::Query(_))
        ));
        let base = canned_server(503, "text/plain", b"down".to_vec()).await;
        assert!(matches!(
            client(&base).select(&q).await,
            Err(GraphError::Backend(_))
        ));
    }

    #[tokio::test]
    async fn a_server_iri_the_api_cannot_represent_is_an_error_not_a_panic() {
        let json = r#"{"head":{"vars":["s"]},"results":{"bindings":[{"s":{"type":"uri","value":"urn:"}}]}}"#;
        let base = canned_server(
            200,
            "application/sparql-results+json",
            json.as_bytes().to_vec(),
        )
        .await;
        let q = Select::parse("SELECT ?s WHERE { ?s ?p ?o }").unwrap();
        assert!(matches!(
            client(&base).select(&q).await,
            Err(GraphError::Backend(_))
        ));
    }

    #[tokio::test]
    async fn ask_decodes_the_boolean() {
        let base = canned_server(
            200,
            "application/sparql-results+json",
            br#"{"head":{},"boolean":true}"#.to_vec(),
        )
        .await;
        assert!(client(&base)
            .ask(&Ask::parse("ASK { ?s ?p ?o }").unwrap())
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn export_sorts_lines_and_treats_404_as_empty() {
        let body = b"<urn:z> <urn:p> <urn:b> .\n<urn:a> <urn:p> <urn:b> .\n".to_vec();
        let base = canned_server(200, "application/n-triples", body).await;
        let g = Iri::new("urn:kr0ki:graph:t").unwrap();
        let text = client(&base).export(Some(&g)).await.unwrap();
        assert_eq!(
            text,
            "<urn:a> <urn:p> <urn:b> .\n<urn:z> <urn:p> <urn:b> .\n"
        );
        let base = canned_server(404, "text/plain", b"no such graph".to_vec()).await;
        assert_eq!(client(&base).export(Some(&g)).await.unwrap(), "");
    }

    #[tokio::test]
    async fn graphs_are_sorted_and_blank_nodes_are_skipped() {
        let json = r#"{"head":{"vars":["g"]},"results":{"bindings":[{"g":{"type":"uri","value":"urn:g:2"}},{"g":{"type":"bnode","value":"x"}},{"g":{"type":"uri","value":"urn:g:1"}}]}}"#;
        let base = canned_server(
            200,
            "application/sparql-results+json",
            json.as_bytes().to_vec(),
        )
        .await;
        let got = client(&base).graphs().await.unwrap();
        assert_eq!(
            got,
            vec![Iri::new("urn:g:1").unwrap(), Iri::new("urn:g:2").unwrap()]
        );
    }

    #[test]
    fn base_urls_are_checked() {
        assert!(OxigraphHttp::new("ftp://x", std::time::Duration::from_secs(1)).is_err());
        assert!(
            OxigraphHttp::new("http://127.0.0.1:7878/", std::time::Duration::from_secs(1)).is_ok()
        );
    }

    // Live tests run only against a real server: KR0KI_TEST_OXIGRAPH=http://127.0.0.1:7878 cargo test -p kr0ki-core graph::http -- --ignored
    async fn live() -> OxigraphHttp {
        let url = std::env::var("KR0KI_TEST_OXIGRAPH").expect("set KR0KI_TEST_OXIGRAPH");
        let b = OxigraphHttp::new(&url, std::time::Duration::from_secs(10)).unwrap();
        for g in b.graphs().await.unwrap() {
            b.drop_graph(&g).await.unwrap();
        }
        b
    }

    #[tokio::test]
    #[ignore = "needs a running Oxigraph server (KR0KI_TEST_OXIGRAPH)"]
    async fn live_oxigraph_satisfies_the_backend_contract() {
        let b = live().await;
        crate::graph::backend_contract(&b).await;
        for g in b.graphs().await.unwrap() {
            b.drop_graph(&g).await.unwrap();
        }
    }

    #[tokio::test]
    #[ignore = "needs a running Oxigraph server (KR0KI_TEST_OXIGRAPH)"]
    async fn live_round_trip_keeps_languages_and_datatypes() {
        let b = live().await;
        let g = Iri::new("urn:kr0ki:graph:live").unwrap();
        let doc = b"\xEF\xBB\xBF<urn:a> <urn:p> \"x\"@en .\r\n<urn:a> <urn:q> 5 .\r\n";
        assert_eq!(b.load(&g, Format::Turtle, doc).await.unwrap(), 2);
        let q = Select::parse(
            "SELECT ?o WHERE { GRAPH <urn:kr0ki:graph:live> { <urn:a> ?p ?o } } ORDER BY ?o",
        )
        .unwrap();
        let rows = b.select(&q).await.unwrap();
        assert_eq!(rows.rows.len(), 2);
        let text = b.export(Some(&g)).await.unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(matches!(
            b.load(&g, Format::Turtle, b"<urn:> <urn:p> <urn:b> .")
                .await,
            Err(GraphError::BadDocument(_))
        ));
        b.drop_graph(&g).await.unwrap();
    }
}
