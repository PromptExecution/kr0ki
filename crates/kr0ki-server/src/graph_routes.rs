use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use kr0ki_core::graph::{
    Ask, Format, GraphBackend, GraphError, GraphView, Iri, MemBackend, OxigraphHttp, Select, Term,
    ViewError, ViewStore, MAX_DOC_BYTES,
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
    pub views: Option<ViewStore>,
    pub deadline: std::time::Duration,
}

impl GraphConfig {
    pub fn mem() -> Self {
        GraphConfig {
            graph: Graph::Mem(MemBackend::new()),
            views: None,
            deadline: std::time::Duration::from_secs(10),
        }
    }

    pub fn http(url: &str) -> Result<Self, GraphError> {
        let b = OxigraphHttp::new(url, Duration::from_secs(10))?;
        Ok(GraphConfig {
            graph: Graph::Http(b),
            views: None,
            deadline: std::time::Duration::from_secs(10),
        })
    }

    #[allow(dead_code)]
    pub fn with_deadline(mut self, d: std::time::Duration) -> Self {
        self.deadline = d;
        self
    }

    pub fn with_views(mut self, v: ViewStore) -> Self {
        self.views = Some(v);
        self
    }

    pub fn from_env() -> Result<Self, String> {
        let cfg = match std::env::var("KR0KI_GRAPH_URL") {
            Ok(url) if !url.trim().is_empty() => {
                GraphConfig::http(url.trim()).map_err(|e| e.to_string())?
            }
            _ => GraphConfig::mem(),
        };
        match std::env::var("KR0KI_VIEWS_DIR") {
            Ok(dir) if !dir.trim().is_empty() => {
                Ok(cfg.with_views(ViewStore::open(dir.trim()).map_err(|e| e.to_string())?))
            }
            _ => Ok(cfg),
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

async fn run_select(cfg: &GraphConfig, q: &Select) -> Result<kr0ki_core::graph::Rows, GraphError> {
    match &cfg.graph {
        Graph::Mem(b) => {
            let b = b.clone();
            let q = q.clone();
            let task = tokio::task::spawn_blocking(move || b.select_blocking(&q));
            tokio::time::timeout(cfg.deadline, task)
                .await
                .map_err(|_| GraphError::Unavailable("query deadline exceeded".into()))?
                .map_err(|_| GraphError::Backend("evaluation task failed".into()))?
        }
        Graph::Http(b) => b.select(q).await,
    }
}

async fn run_ask(cfg: &GraphConfig, q: &Ask) -> Result<bool, GraphError> {
    match &cfg.graph {
        Graph::Mem(b) => {
            let b = b.clone();
            let q = q.clone();
            let task = tokio::task::spawn_blocking(move || b.ask_blocking(&q));
            tokio::time::timeout(cfg.deadline, task)
                .await
                .map_err(|_| GraphError::Unavailable("query deadline exceeded".into()))?
                .map_err(|_| GraphError::Backend("evaluation task failed".into()))?
        }
        Graph::Http(b) => b.ask(q).await,
    }
}

fn graph_error(e: GraphError) -> Response {
    let (status, code, msg) = match &e {
        GraphError::BadIri(_) => (StatusCode::BAD_REQUEST, "bad_iri", e.to_string()),
        GraphError::BadDocument(_) => (StatusCode::BAD_REQUEST, "bad_document", e.to_string()),
        GraphError::Query(_) => (StatusCode::BAD_REQUEST, "invalid_query", e.to_string()),
        GraphError::NotReadOnly => (StatusCode::BAD_REQUEST, "not_read_only", e.to_string()),
        GraphError::TooLarge { .. } => (StatusCode::PAYLOAD_TOO_LARGE, "too_large", e.to_string()),
        GraphError::Unavailable(_) => {
            eprintln!("graph_routes: {e}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "graph_unavailable",
                "graph backend unavailable".into(),
            )
        }
        GraphError::Backend(_) => {
            eprintln!("graph_routes: {e}");
            (
                StatusCode::BAD_GATEWAY,
                "graph_backend",
                "graph backend error".into(),
            )
        }
    };
    (
        status,
        Json(serde_json::json!({ "error": code, "message": msg })),
    )
        .into_response()
}

fn view_error(e: ViewError) -> Response {
    let (status, code) = match &e {
        ViewError::InvalidId(_) => (StatusCode::BAD_REQUEST, "invalid_view_id"),
        ViewError::InvalidName(_) | ViewError::InvalidQuery(_) | ViewError::InvalidGraph(_) => {
            (StatusCode::BAD_REQUEST, "invalid_view")
        }
        ViewError::Corrupt(_) => (StatusCode::INTERNAL_SERVER_ERROR, "view_corrupt"),
        ViewError::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "view_io"),
    };
    (
        status,
        Json(serde_json::json!({ "error": code, "message": e.to_string() })),
    )
        .into_response()
}

fn views_not_configured() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(serde_json::json!({ "error": "views_dir_unset" })),
    )
        .into_response()
}

fn view_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": "view_not_found" })),
    )
        .into_response()
}

pub fn csv_field(s: &str) -> String {
    let formula = matches!(s.chars().next(), Some('=' | '+' | '-' | '@' | '\t' | '\r'));
    let v = if formula {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if v.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

/// Header row of the variable names, then one row per result; every line ends with CRLF. An
/// unbound cell is empty; an IRI is its text; a blank node is `_:` + label; a literal is its
/// lexical value.
pub fn rows_to_csv(rows: &kr0ki_core::graph::Rows) -> String {
    let mut out = String::new();
    out.push_str(
        &rows
            .vars
            .iter()
            .map(|v| csv_field(v))
            .collect::<Vec<_>>()
            .join(","),
    );
    out.push_str("\r\n");
    for row in &rows.rows {
        let fields: Vec<String> = row
            .iter()
            .map(|t| match t {
                None => String::new(),
                Some(Term::Iri(iri)) => csv_field(iri.as_str()),
                Some(Term::Blank(b)) => csv_field(&format!("_:{b}")),
                Some(Term::Literal { value, .. }) => csv_field(value),
            })
            .collect();
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    out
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
    match run_select(&cfg, &query).await {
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
    match run_ask(&cfg, &query).await {
        Ok(b) => (StatusCode::OK, Json(serde_json::json!({ "boolean": b }))).into_response(),
        Err(e) => graph_error(e),
    }
}

async fn views_list(Extension(cfg): Extension<Arc<GraphConfig>>) -> Response {
    let store = match &cfg.views {
        Some(s) => s,
        None => return views_not_configured(),
    };
    match store.list() {
        Ok(views) => (StatusCode::OK, Json(serde_json::json!({ "views": views }))).into_response(),
        Err(e) => view_error(e),
    }
}

async fn views_get(
    Extension(cfg): Extension<Arc<GraphConfig>>,
    Path(id): Path<String>,
) -> Response {
    let store = match &cfg.views {
        Some(s) => s,
        None => return views_not_configured(),
    };
    match store.get(&id) {
        Ok(Some(v)) => (StatusCode::OK, Json(v)).into_response(),
        Ok(None) => view_not_found(),
        Err(e) => view_error(e),
    }
}

async fn views_put(
    Extension(cfg): Extension<Arc<GraphConfig>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let store = match &cfg.views {
        Some(s) => s,
        None => return views_not_configured(),
    };
    if body.len() > 64 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(serde_json::json!({ "error": "too_large" })),
        )
            .into_response();
    }
    let v: GraphView = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "invalid_request" })),
            )
                .into_response()
        }
    };
    if v.id != id {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "id_mismatch" })),
        )
            .into_response();
    }
    match store.put(&v) {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "id": id }))).into_response(),
        Err(e) => view_error(e),
    }
}

async fn views_delete(
    Extension(cfg): Extension<Arc<GraphConfig>>,
    Path(id): Path<String>,
) -> Response {
    let store = match &cfg.views {
        Some(s) => s,
        None => return views_not_configured(),
    };
    match store.delete(&id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => view_not_found(),
        Err(e) => view_error(e),
    }
}

async fn views_run(
    Extension(cfg): Extension<Arc<GraphConfig>>,
    Path(id): Path<String>,
) -> Response {
    let store = match &cfg.views {
        Some(s) => s,
        None => return views_not_configured(),
    };
    let v = match store.get(&id) {
        Ok(Some(v)) => v,
        Ok(None) => return view_not_found(),
        Err(e) => return view_error(e),
    };
    if let Ok(q) = Select::parse(&v.query) {
        match run_select(&cfg, &q).await {
            Ok(rows) => (StatusCode::OK, Json(rows.to_sparql_json())).into_response(),
            Err(e) => graph_error(e),
        }
    } else if let Ok(q) = Ask::parse(&v.query) {
        match run_ask(&cfg, &q).await {
            Ok(b) => (StatusCode::OK, Json(serde_json::json!({ "boolean": b }))).into_response(),
            Err(e) => graph_error(e),
        }
    } else {
        graph_error(GraphError::Query(
            "view query is not SELECT or ASK".to_string(),
        ))
    }
}

async fn views_export(
    Extension(cfg): Extension<Arc<GraphConfig>>,
    Path(id): Path<String>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let store = match &cfg.views {
        Some(s) => s,
        None => return views_not_configured(),
    };
    let v = match store.get(&id) {
        Ok(Some(v)) => v,
        Ok(None) => return view_not_found(),
        Err(e) => return view_error(e),
    };
    let format = params
        .get("format")
        .map(|s| s.as_str())
        .unwrap_or("sparql-json");
    match format {
        "sparql-json" => {
            if let Ok(q) = Select::parse(&v.query) {
                match run_select(&cfg, &q).await {
                    Ok(rows) => match serde_json::to_string(&rows.to_sparql_json()) {
                        Ok(body) => ([("content-type", "application/sparql-results+json")], body)
                            .into_response(),
                        Err(e) => graph_error(GraphError::Backend(e.to_string())),
                    },
                    Err(e) => graph_error(e),
                }
            } else if let Ok(q) = Ask::parse(&v.query) {
                match run_ask(&cfg, &q).await {
                    Ok(b) => match serde_json::to_string(&serde_json::json!({ "boolean": b })) {
                        Ok(body) => ([("content-type", "application/sparql-results+json")], body)
                            .into_response(),
                        Err(e) => graph_error(GraphError::Backend(e.to_string())),
                    },
                    Err(e) => graph_error(e),
                }
            } else {
                graph_error(GraphError::Query(
                    "view query is not SELECT or ASK".to_string(),
                ))
            }
        }
        "csv" => {
            let q = match Select::parse(&v.query) {
                Ok(q) => q,
                Err(_) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({ "error": "format_not_supported" })),
                    )
                        .into_response()
                }
            };
            match run_select(&cfg, &q).await {
                Ok(rows) => {
                    let body = rows_to_csv(&rows);
                    ([("content-type", "text/csv; charset=utf-8")], body).into_response()
                }
                Err(e) => graph_error(e),
            }
        }
        "turtle" => {
            let graph = v.graphs.first().and_then(|s| Iri::new(s).ok());
            match cfg.graph.export(graph.as_ref()).await {
                Ok(turtle) => {
                    ([("content-type", "text/turtle; charset=utf-8")], turtle).into_response()
                }
                Err(e) => graph_error(e),
            }
        }
        _ => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "unsupported_format" })),
        )
            .into_response(),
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
        .route("/views", get(views_list))
        .route(
            "/views/:id",
            get(views_get).put(views_put).delete(views_delete),
        )
        .route("/views/:id/run", get(views_run))
        .route("/views/:id/export", get(views_export))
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

    use kr0ki_core::graph::{Rows, Term, ViewStore};

    struct TmpDir(std::path::PathBuf);
    impl TmpDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let p = std::env::temp_dir().join(format!(
                "kr0ki-vroutes-{tag}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&p).unwrap();
            TmpDir(p)
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn views_cfg(d: &TmpDir) -> Arc<GraphConfig> {
        Arc::new(GraphConfig::mem().with_views(ViewStore::open(&d.0).unwrap()))
    }

    async fn send_text(app: Router, req: Request<Body>) -> (StatusCode, String, String) {
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status();
        let ctype = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (status, ctype, String::from_utf8_lossy(&bytes).to_string())
    }

    fn put_json(uri: &str, body: serde_json::Value) -> Request<Body> {
        Request::put(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[test]
    fn csv_fields_are_quoted_and_formulas_neutralised() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field(""), "");
        assert_eq!(csv_field("a,\"b\"\nc"), "\"a,\"\"b\"\"\nc\"");
        assert_eq!(csv_field("=1+1"), "'=1+1");
        assert_eq!(csv_field("+SUM(A1)"), "'+SUM(A1)");
        assert_eq!(csv_field("-2"), "'-2");
        assert_eq!(csv_field("@x"), "'@x");
        assert_eq!(csv_field("=a,b"), "\"'=a,b\"");
    }

    #[test]
    fn rows_become_crlf_csv() {
        let rows = Rows {
            vars: vec!["a".into(), "b".into()],
            rows: vec![
                vec![
                    Some(Term::Literal {
                        value: "x,y".into(),
                        datatype: None,
                        lang: None,
                    }),
                    Some(Term::Iri(kr0ki_core::graph::Iri::new("urn:a").unwrap())),
                ],
                vec![
                    Some(Term::Literal {
                        value: "=1+1".into(),
                        datatype: None,
                        lang: None,
                    }),
                    None,
                ],
                vec![Some(Term::Blank("b0".into())), None],
            ],
            truncated: false,
        };
        assert_eq!(
            rows_to_csv(&rows),
            "a,b\r\n\"x,y\",urn:a\r\n'=1+1,\r\n_:b0,\r\n"
        );
    }

    #[tokio::test]
    async fn views_are_501_until_a_directory_is_configured() {
        let (s, b) = send(
            app(Arc::new(GraphConfig::mem())),
            Request::get("/views").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_IMPLEMENTED, "{b}");
        assert_eq!(b["error"], "views_dir_unset");
    }

    #[tokio::test]
    async fn a_saved_view_runs_and_exports_in_three_formats() {
        let d = TmpDir::new("life");
        let cfg = views_cfg(&d);
        let (s, b) = send(
            app(cfg.clone()),
            post_body(
                "/graph/load?graph=urn:kr0ki:graph:t",
                "text/turtle",
                "<urn:a> <urn:p> \"v,1\" . <urn:b> <urn:p> \"=cmd\" .",
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let view = serde_json::json!({
            "id": "v1", "name": "all",
            "query": "SELECT ?s ?o WHERE { GRAPH <urn:kr0ki:graph:t> { ?s <urn:p> ?o } } ORDER BY ?s",
            "graphs": ["urn:kr0ki:graph:t"]
        });
        let (s, b) = send(app(cfg.clone()), put_json("/views/v1", view)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let (s, b) = send(
            app(cfg.clone()),
            Request::get("/views").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["views"].as_array().unwrap().len(), 1);
        let (s, b) = send(
            app(cfg.clone()),
            Request::get("/views/v1").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["name"], "all");
        let (s, b) = send(
            app(cfg.clone()),
            Request::get("/views/v1/run").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["rows"].as_array().unwrap().len(), 2);
        let (s, ctype, body) = send_text(
            app(cfg.clone()),
            Request::get("/views/v1/export?format=csv")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert!(ctype.starts_with("text/csv"), "{ctype}");
        assert_eq!(body, "s,o\r\nurn:a,\"v,1\"\r\nurn:b,'=cmd\r\n");
        let (s, ctype, body) = send_text(
            app(cfg.clone()),
            Request::get("/views/v1/export?format=turtle")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert!(ctype.starts_with("text/turtle"), "{ctype}");
        assert!(body.contains("<urn:a> <urn:p> \"v,1\" ."), "{body}");
        let (s, ctype, _) = send_text(
            app(cfg.clone()),
            Request::get("/views/v1/export")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            ctype.starts_with("application/sparql-results+json"),
            "{ctype}"
        );
        let (s, b) = send(
            app(cfg.clone()),
            Request::get("/views/v1/export?format=xml")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["error"], "unsupported_format");
        let ask = serde_json::json!({"id":"v2","name":"has","query":"ASK { GRAPH <urn:kr0ki:graph:t> { <urn:a> <urn:p> ?o } }","graphs":[]});
        let (s, _) = send(app(cfg.clone()), put_json("/views/v2", ask)).await;
        assert_eq!(s, StatusCode::OK);
        let (s, b) = send(
            app(cfg.clone()),
            Request::get("/views/v2/run").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(
            (s, b["boolean"].clone()),
            (StatusCode::OK, serde_json::json!(true))
        );
        let (s, b) = send(
            app(cfg.clone()),
            Request::get("/views/v2/export?format=csv")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["error"], "format_not_supported");
        let (s, _) = send(
            app(cfg.clone()),
            Request::delete("/views/v1").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        let (s, b) = send(
            app(cfg),
            Request::get("/views/v1").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
        assert_eq!(b["error"], "view_not_found");
    }

    #[tokio::test]
    async fn bad_view_ids_and_bodies_are_400_and_write_nothing() {
        let d = TmpDir::new("bad");
        let cfg = views_cfg(&d);
        let good = serde_json::json!({"id":"A","name":"n","query":"SELECT * WHERE { ?s ?p ?o }","graphs":[]});
        let (s, b) = send(app(cfg.clone()), put_json("/views/A", good)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["error"], "invalid_view_id");
        let (s, b) = send(
            app(cfg.clone()),
            Request::get("/views/a.json").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["error"], "invalid_view_id");
        let mismatch = serde_json::json!({"id":"other","name":"n","query":"SELECT * WHERE { ?s ?p ?o }","graphs":[]});
        let (s, b) = send(app(cfg.clone()), put_json("/views/x", mismatch)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["error"], "id_mismatch");
        for q in [
            "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            "SELECT * WHERE { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } }",
        ] {
            let v = serde_json::json!({"id":"x","name":"n","query":q,"graphs":[]});
            let (s, b) = send(app(cfg.clone()), put_json("/views/x", v)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{q}: {b}");
            assert_eq!(b["error"], "invalid_view");
        }
        let (s, b) = send(
            app(cfg),
            Request::put("/views/x")
                .body(Body::from("not json"))
                .unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["error"], "invalid_request");
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_runaway_query_hits_the_deadline_and_does_not_stall_the_server() {
        let cfg = Arc::new(GraphConfig::mem().with_deadline(std::time::Duration::from_millis(50)));
        let mut doc = String::new();
        for i in 0..150 {
            doc.push_str(&format!("<urn:s{i}> <urn:p> <urn:o{i}> .\n"));
        }
        let (s, b) = send(
            app(cfg.clone()),
            post_body("/graph/load?graph=urn:kr0ki:graph:big", "text/turtle", &doc),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let heavy = serde_json::json!({"query": "SELECT (COUNT(*) AS ?n) WHERE { GRAPH <urn:kr0ki:graph:big> { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i } }"}).to_string();
        let started = std::time::Instant::now();
        let (s, b) = send(
            app(cfg.clone()),
            post_body("/graph/select", "application/json", &heavy),
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
        assert_eq!(b["error"], "graph_unavailable");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        let (s, _) = send(
            app(cfg),
            Request::get("/graph/graphs").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn backend_errors_do_not_leak_the_backend_url() {
        let cfg = Arc::new(GraphConfig::http("http://127.0.0.1:1").unwrap());
        let (s, b) = send(
            app(cfg),
            Request::get("/graph/graphs").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
        assert_eq!(b["error"], "graph_unavailable");
        let msg = b["message"].as_str().unwrap();
        assert!(!msg.contains("127.0.0.1"), "{msg}");
        assert_eq!(msg, "graph backend unavailable");
    }

    #[tokio::test]
    async fn a_normal_query_still_works_through_the_deadline_path() {
        let cfg = Arc::new(GraphConfig::mem());
        let (s, _) = send(
            app(cfg.clone()),
            post_body(
                "/graph/load?graph=urn:kr0ki:graph:t",
                "text/turtle",
                "<urn:a> <urn:p> <urn:b> .",
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let ask = serde_json::json!({"query": "ASK { GRAPH <urn:kr0ki:graph:t> { <urn:a> <urn:p> <urn:b> } }"}).to_string();
        let (s, b) = send(app(cfg), post_body("/graph/ask", "application/json", &ask)).await;
        assert_eq!(
            (s, b["boolean"].clone()),
            (StatusCode::OK, serde_json::json!(true))
        );
    }
}
