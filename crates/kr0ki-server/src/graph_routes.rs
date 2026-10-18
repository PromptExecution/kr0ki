use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use kr0ki_core::graph::{
    Ask, Format, GraphBackend, GraphError, Iri, MemBackend, OxigraphHttp, Select, MAX_DOC_BYTES,
};
use serde::Deserialize;
use std::time::Duration;

pub enum Graph {
    Mem(MemBackend),
    Http(OxigraphHttp),
}

impl GraphBackend for Graph {
    async fn load(&self, graph: &Iri, format: Format, body: &[u8]) -> Result<usize, GraphError> {
        match self {
            Graph::Mem(b) => b.load(graph, format, body).await,
            Graph::Http(b) => b.load(graph, format, body).await,
        }
    }

    async fn select(&self, q: &Select) -> Result<kr0ki_core::graph::Rows, GraphError> {
        match self {
            Graph::Mem(b) => b.select(q).await,
            Graph::Http(b) => b.select(q).await,
        }
    }

    async fn ask(&self, q: &Ask) -> Result<bool, GraphError> {
        match self {
            Graph::Mem(b) => b.ask(q).await,
            Graph::Http(b) => b.ask(q).await,
        }
    }

    async fn export(&self, graph: Option<&Iri>) -> Result<String, GraphError> {
        match self {
            Graph::Mem(b) => b.export(graph).await,
            Graph::Http(b) => b.export(graph).await,
        }
    }

    async fn graphs(&self) -> Result<Vec<Iri>, GraphError> {
        match self {
            Graph::Mem(b) => b.graphs().await,
            Graph::Http(b) => b.graphs().await,
        }
    }
}

pub struct GraphConfig {
    pub graph: Graph,
}

impl GraphConfig {
    pub fn mem() -> Self {
        GraphConfig {
            graph: Graph::Mem(MemBackend::new()),
        }
    }

    pub fn http(url: &str) -> Result<Self, GraphError> {
        let b = OxigraphHttp::new(url, Duration::from_secs(10))?;
        Ok(GraphConfig {
            graph: Graph::Http(b),
        })
    }

    pub fn from_env() -> Result<Self, String> {
        match std::env::var("KR0KI_GRAPH_URL") {
            Ok(url) if !url.trim().is_empty() => {
                GraphConfig::http(url.trim()).map_err(|e| e.to_string())
            }
            _ => Ok(GraphConfig::mem()),
        }
    }
}

impl Default for GraphConfig {
    fn default() -> Self {
        Self::mem()
    }
}

#[derive(Deserialize)]
struct QueryBody {
    query: String,
}

fn graph_error(e: GraphError) -> Response {
    let (status, code) = match &e {
        GraphError::BadIri(_) => (StatusCode::BAD_REQUEST, "bad_iri"),
        GraphError::BadDocument(_) => (StatusCode::BAD_REQUEST, "bad_document"),
        GraphError::Query(_) => (StatusCode::BAD_REQUEST, "invalid_query"),
        GraphError::NotReadOnly => (StatusCode::BAD_REQUEST, "not_read_only"),
        GraphError::TooLarge { .. } => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
        GraphError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "graph_unavailable"),
        GraphError::Backend(_) => (StatusCode::BAD_GATEWAY, "graph_backend"),
    };
    (
        status,
        Json(serde_json::json!({ "error": code, "message": e.to_string() })),
    )
        .into_response()
}

async fn graph_load(
    Extension(cfg): Extension<Arc<GraphConfig>>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let graph_str = match params.get("graph") {
        Some(s) => s,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "missing_graph_parameter" })),
            )
                .into_response()
        }
    };
    let graph = match Iri::new(graph_str) {
        Ok(iri) => iri,
        Err(e) => return graph_error(e),
    };

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let format = match content_type {
        Some(ctype) => match Format::from_media_type(ctype) {
            Some(f) => f,
            None => {
                return (
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    Json(serde_json::json!({ "error": "unsupported_media_type" })),
                )
                    .into_response()
            }
        },
        None => {
            return (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                Json(serde_json::json!({ "error": "unsupported_media_type" })),
            )
                .into_response()
        }
    };

    match cfg.graph.load(&graph, format, &body).await {
        Ok(n) => (
            StatusCode::OK,
            Json(serde_json::json!({ "graph": graph_str, "triples": n })),
        )
            .into_response(),
        Err(e) => graph_error(e),
    }
}

async fn graph_graphs(Extension(cfg): Extension<Arc<GraphConfig>>) -> Response {
    match cfg.graph.graphs().await {
        Ok(iris) => {
            let list: Vec<String> = iris.iter().map(|i| i.as_str().to_string()).collect();
            (StatusCode::OK, Json(serde_json::json!({ "graphs": list }))).into_response()
        }
        Err(e) => graph_error(e),
    }
}

async fn graph_select(Extension(cfg): Extension<Arc<GraphConfig>>, body: Bytes) -> Response {
    if body.len() > 64 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({ "error": "too_large" })),
        )
            .into_response();
    }
    let qbody: QueryBody = match serde_json::from_slice(&body) {
        Ok(q) => q,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "invalid_request" })),
            )
                .into_response()
        }
    };
    let query = match Select::parse(&qbody.query) {
        Ok(q) => q,
        Err(e) => return graph_error(e),
    };
    match cfg.graph.select(&query).await {
        Ok(rows) => (StatusCode::OK, Json(rows.to_sparql_json())).into_response(),
        Err(e) => graph_error(e),
    }
}

async fn graph_ask(Extension(cfg): Extension<Arc<GraphConfig>>, body: Bytes) -> Response {
    if body.len() > 64 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({ "error": "too_large" })),
        )
            .into_response();
    }
    let qbody: QueryBody = match serde_json::from_slice(&body) {
        Ok(q) => q,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "invalid_request" })),
            )
                .into_response()
        }
    };
    let query = match Ask::parse(&qbody.query) {
        Ok(q) => q,
        Err(e) => return graph_error(e),
    };
    match cfg.graph.ask(&query).await {
        Ok(b) => (StatusCode::OK, Json(serde_json::json!({ "boolean": b }))).into_response(),
        Err(e) => graph_error(e),
    }
}

pub fn routes<S: Clone + Send + Sync + 'static>(cfg: Arc<GraphConfig>) -> Router<S> {
    Router::new()
        .route(
            "/graph/load",
            post(graph_load).layer(DefaultBodyLimit::max(MAX_DOC_BYTES + 1024)),
        )
        .route("/graph/graphs", get(graph_graphs))
        .route("/graph/select", post(graph_select))
        .route("/graph/ask", post(graph_ask))
        .layer(Extension(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn app(cfg: Arc<GraphConfig>) -> Router {
        Router::new().merge(routes::<()>(cfg))
    }

    async fn send(app: Router, req: Request<Body>) -> (StatusCode, serde_json::Value) {
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    fn post_body(uri: &str, ctype: &str, body: &str) -> Request<Body> {
        Request::post(uri)
            .header("content-type", ctype)
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn graph_load_then_select_round_trips() {
        let cfg = Arc::new(GraphConfig::mem());
        let (s, b) = send(
            app(cfg.clone()),
            post_body(
                "/graph/load?graph=urn:kr0ki:graph:t",
                "text/turtle; charset=utf-8",
                "<urn:a> <urn:p> <urn:b> .",
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["triples"], 1);
        let q = serde_json::json!({"query": "SELECT ?s WHERE { GRAPH <urn:kr0ki:graph:t> { ?s ?p ?o } }"}).to_string();
        let (s, b) = send(
            app(cfg.clone()),
            post_body("/graph/select", "application/json", &q),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["rows"][0]["s"]["value"], "urn:a");
        let ask = serde_json::json!({"query": "ASK { GRAPH <urn:kr0ki:graph:t> { <urn:a> <urn:p> <urn:b> } }"}).to_string();
        let (s, b) = send(
            app(cfg.clone()),
            post_body("/graph/ask", "application/json", &ask),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["boolean"], true);
        let (s, b) = send(
            app(cfg),
            Request::get("/graph/graphs").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["graphs"], serde_json::json!(["urn:kr0ki:graph:t"]));
    }

    #[tokio::test]
    async fn graph_errors_map_to_http_statuses() {
        let cfg = Arc::new(GraphConfig::mem());
        let cases: Vec<(Request<Body>, StatusCode, &str)> = vec![
            (
                post_body(
                    "/graph/load?graph=has%20space",
                    "text/turtle",
                    "<urn:a> <urn:p> <urn:b> .",
                ),
                StatusCode::BAD_REQUEST,
                "bad_iri",
            ),
            (
                post_body(
                    "/graph/load?graph=urn:kr0ki:graph:t",
                    "text/turtle",
                    "<<< broken",
                ),
                StatusCode::BAD_REQUEST,
                "bad_document",
            ),
            (
                post_body("/graph/load?graph=urn:kr0ki:graph:t", "image/png", "x"),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
            ),
            (
                post_body(
                    "/graph/select",
                    "application/json",
                    r#"{"query":"CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }"}"#,
                ),
                StatusCode::BAD_REQUEST,
                "not_read_only",
            ),
            (
                post_body(
                    "/graph/select",
                    "application/json",
                    r#"{"query":"SELECT * WHERE { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } }"}"#,
                ),
                StatusCode::BAD_REQUEST,
                "invalid_query",
            ),
            (
                post_body("/graph/select", "application/json", "not json"),
                StatusCode::BAD_REQUEST,
                "invalid_request",
            ),
            (
                post_body("/graph/ask", "application/json", r#"{"nope":1}"#),
                StatusCode::BAD_REQUEST,
                "invalid_request",
            ),
        ];
        for (req, status, code) in cases {
            let (s, b) = send(app(cfg.clone()), req).await;
            assert_eq!(s, status, "{code}: {b}");
            assert_eq!(b["error"], code, "{b}");
        }
    }

    #[tokio::test]
    async fn an_unreachable_graph_server_is_503_not_a_hang() {
        let cfg = Arc::new(GraphConfig::http("http://127.0.0.1:1").unwrap());
        let started = std::time::Instant::now();
        let (s, b) = send(
            app(cfg),
            Request::get("/graph/graphs").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
        assert_eq!(b["error"], "graph_unavailable");
        assert!(started.elapsed() < std::time::Duration::from_secs(15));
    }

    #[tokio::test]
    async fn an_oversized_query_body_is_413() {
        let cfg = Arc::new(GraphConfig::mem());
        let body = format!(r#"{{"query":"{}"}}"#, "x".repeat(70 * 1024));
        let (s, b) = send(
            app(cfg),
            post_body("/graph/select", "application/json", &body),
        )
        .await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    }

    #[test]
    fn from_env_reads_the_graph_url() {
        std::env::remove_var("KR0KI_GRAPH_URL");
        assert!(matches!(
            GraphConfig::from_env().unwrap().graph,
            Graph::Mem(_)
        ));
        std::env::set_var("KR0KI_GRAPH_URL", "http://127.0.0.1:7878");
        assert!(matches!(
            GraphConfig::from_env().unwrap().graph,
            Graph::Http(_)
        ));
        std::env::set_var("KR0KI_GRAPH_URL", "ftp://nope");
        assert!(GraphConfig::from_env().is_err());
        std::env::remove_var("KR0KI_GRAPH_URL");
    }
}
