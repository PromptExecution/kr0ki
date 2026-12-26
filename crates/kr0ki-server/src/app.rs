//! The axum router, split from `main` so tests can drive it in-process.

use std::str::FromStr;
use std::sync::Arc;
use std::{path::Component, path::PathBuf};

use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Redirect, Response,
    },
    routing::{get, post},
    Json, Router,
};
use kr0ki_core::{
    cache::{CacheStatus, OutputKind},
    format::DiagramFormat,
    native_render::NativeFirstBackend,
    render::RenderError,
    RenderService, Rendered, ServiceError,
};

pub type Service = RenderService<NativeFirstBackend>;

// Declared here (not in main.rs) so every build context that includes app.rs
// — the bin crate and the integration-test binaries — resolves this module
// relative to src/, where health.rs lives.
#[path = "assurance.rs"]
pub mod assurance;
#[path = "gateway.rs"]
pub mod gateway;
#[path = "graph_routes.rs"]
pub mod graph_routes;
#[path = "health.rs"]
pub mod health;

#[derive(Clone)]
pub struct AppState {
    pub service: Arc<Service>,
    /// Built Vue/Vite assets. Empty in in-process tests unless a test supplies one.
    pub playbook_dir: PathBuf,
    /// CSI-mounted base directory holding `tags/<tag>/kerml-view.ttl` b00t-graph
    /// artifacts (kr0ki#13). `None` disables `/b00t-graph/:tag` (503, not a panic).
    pub b00t_graph_artifacts_path: Option<PathBuf>,
    /// Path to the `kroki` container's self-reported `capabilities.json`
    /// (kr0ki#20), written to a shared pod volume at its startup — see
    /// `deploy/kr0ki-local.pod.yaml`. `None` disables `/capabilities` (503).
    pub capabilities_path: Option<PathBuf>,
    /// Base URL of the `kr0ki-mcp` sidecar's internal KubeDiagrams-rendering
    /// listener (`http_worker.py`), e.g. `http://127.0.0.1:8788` — mcp-http-
    /// parity design, 2026-09-16. `None` disables `/render/kubediagram`
    /// (503, not a panic).
    pub kubediagram_worker_url: Option<String>,
    /// Read-only client for the configured OMG Systems Modeling API server. `None`
    /// deliberately makes every `/model/*` route return a retryable 503.
    pub sysmlv2_client: Option<Arc<kr0ki_sysmlv2_client::SysmlV2Client>>,
    /// Disposable RDF triples materialized from model-query results. This is a
    /// derived cache, never an authoritative model store.
    pub model_graph: Arc<kr0ki_core::graph_store::GraphStore>,
    /// Steers the playbook UI from the planning agent / MCP clients (`/ui/:session/*`).
    pub ui_bus: Arc<kr0ki_core::ui_bus::UiBus>,
    /// Brand packages (`<dir>/<name>/brand.json`) applied by `?brand=<name>` on SysML renders.
    pub brand_dir: PathBuf,
    /// SysML v2 MCP sidecar client (`KR0KI_SYSML_MCP_URL`); `None` makes `/sysml/*` return 503.
    pub sysml_mcp: Option<Arc<kr0ki_core::sysml_mcp::SysmlMcpClient>>,
    /// SysMD constraint-solver sidecar client (`KR0KI_SYSMD_URL`); `None` makes `/sysmd/solve` return 503.
    pub sysmd: Option<Arc<kr0ki_core::sysmd_client::SysmdClient>>,
    /// AG-UI storyb00k sidecar base URL (deep /health probe). `None` skips it.
    pub storyb00k_agent_url: Option<String>,
    /// OpenAI-compatible LLM endpoint for the storyb00k agent. The /health LLM
    /// check only enumerates models (GET /models) — never an inference call.
    pub llm_api_url: Option<String>,
    pub llm_api_key: Option<String>,
    /// Process boot instant (uptime) and wall-clock boot time (RFC3339 reporting).
    pub started_at: std::time::Instant,
    pub boot_wall_clock: std::time::SystemTime,
    /// Caller-auth token presence for /health reporting (material never echoed).
    pub auth_token: Option<String>,
    /// Ledgrrr contract reference for response headers.
    pub contract: Arc<super::contract::ContractReference>,
    /// The assurance thread (`/assurance/*`). `None` makes those routes return 503.
    pub assurance: Option<Arc<assurance::AssuranceRuntime>>,
}

/// The legacy entry point: `auth_token` is the single shared `KR0KI_AUTH_TOKEN` (or none).
/// It builds a gateway in `SharedToken` / `Open` mode with no audit log; use
/// [`router_with_gateway`] for per-identity grants and auditing.
#[allow(dead_code)] // the bin uses router_with_gateway; the integration tests use this
pub fn router(
    state: AppState,
    auth_token: Option<String>,
    contract: Arc<super::contract::ContractReference>,
) -> Router {
    let mode = match auth_token {
        Some(token) => gateway::AuthMode::SharedToken(token),
        None => gateway::AuthMode::Open,
    };
    router_with_gateway(state, Arc::new(gateway::Gateway::new(mode, None)), contract)
}

/// The router with a [`gateway::Gateway`] in front of every route.
pub fn router_with_gateway(
    state: AppState,
    gateway: Arc<gateway::Gateway>,
    contract: Arc<super::contract::ContractReference>,
) -> Router {
    router_with_graph(
        state,
        gateway,
        contract,
        Arc::new(graph_routes::GraphConfig::default()),
    )
}

/// The router with a [`gateway::Gateway`] and a graph backend (`/graph/*` routes).
pub fn router_with_graph(
    state: AppState,
    gateway: Arc<gateway::Gateway>,
    contract: Arc<super::contract::ContractReference>,
    graph: Arc<graph_routes::GraphConfig>,
) -> Router {
    let r = Router::new()
        .route("/", get(root))
        .route("/welcome", get(welcome))
        .route("/health", get(health))
        .route("/formats", get(formats))
        .route("/mcp/tools", get(mcp_tools))
        .route("/capabilities", get(capabilities))
        .route("/api/examples", get(examples))
        .route("/playbook/api/examples.json", get(examples))
        .route("/api/catalog", get(catalog))
        .route("/api/catalog/suggest", post(suggest_diagram_type))
        .route("/brand", get(list_brands))
        .route("/sparql", post(sparql_query))
        .route("/sparql/shapes", post(sparql_shapes))
        .route("/sparql/rollup", post(sparql_rollup))
        .route("/sysmd/solve", post(sysmd_solve))
        .route(
            "/sysml/validate",
            post(|s: State<AppState>, b: Bytes| sysml_tool(s, "validate", b)),
        )
        .route(
            "/sysml/parse",
            post(|s: State<AppState>, b: Bytes| sysml_tool(s, "parse", b)),
        )
        .route(
            "/sysml/symbols",
            post(|s: State<AppState>, b: Bytes| sysml_tool(s, "getSymbols", b)),
        )
        .route(
            "/sysml/summary",
            post(|s: State<AppState>, b: Bytes| sysml_tool(s, "getModelSummary", b)),
        )
        .route("/ui/:session/events", get(ui_events))
        .route("/ui/:session/navigate", post(ui_navigate))
        .route("/playbook", get(playbook_index))
        .route("/playbook/", get(playbook_index))
        .route("/playbook/*path", get(playbook_asset))
        .route(
            "/requirements/import",
            post(import_requirements).layer(DefaultBodyLimit::max(
                kr0ki_core::reqif_import::DEFAULT_MAX_REQIF_IMPORT_BYTES,
            )),
        )
        .route("/requirements/import/url", post(import_requirements_url))
        .route(
            "/requirements/export",
            post(export_requirements).layer(DefaultBodyLimit::max(MAX_REQUIREMENTS_EXPORT_BYTES)),
        )
        .route("/requirements/views", post(requirements_view))
        .route("/render/:format", post(render))
        .route("/render/requirements-view", post(render_requirements_view))
        .route("/render/kubediagram", post(render_kubediagram))
        .route("/render/k8s-topology", post(render_k8s_topology))
        .route("/render/rust-source", post(render_rust_source))
        .route(
            "/render/rust-behavior",
            post(render_rust_behavior).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/render/sysmlv2/projects/:project_id/commits/:commit_id",
            post(render_sysmlv2_snapshot),
        )
        .route("/model/projects", get(list_model_projects))
        .route(
            "/model/projects/:project_id/commits",
            get(list_model_commits),
        )
        .route(
            "/model/projects/:project_id/commits/:commit_id/snapshot",
            get(get_model_snapshot),
        )
        .route(
            "/model/projects/:project_id/recompute",
            post(recompute_model),
        )
        .route("/model/projects/:project_id/sync", post(sync_model))
        .route(
            "/model/projects/:project_id/requirements",
            post(sync_requirements).layer(DefaultBodyLimit::max(MAX_REQUIREMENTS_EXPORT_BYTES)),
        )
        .route(
            "/model/projects/:project_id/commits/:commit_id/elements",
            get(query_model_elements),
        )
        .route(
            "/model/projects/:project_id/commits/:commit_id/roots",
            get(get_model_roots),
        )
        .route(
            "/model/projects/:project_id/commits/:commit_id/elements/:element_id/relationships",
            get(query_model_relationships),
        )
        .route("/model/graph/query", get(query_model_graph))
        .route("/b00t-graph/:tag", get(b00t_graph))
        .route("/cache/:key", get(cache_get))
        .merge(crate::docs::routes())
        .merge(assurance::routes())
        .merge(graph_routes::routes(graph))
        .with_state(state);

    let r = r.layer(axum::middleware::from_fn(move |req, next| {
        gateway::gateway_middleware(req, next, gateway.clone())
    }));

    // Added last so it is the *outermost* layer (axum layers wrap what came before):
    // every response, including a 401/403 the gateway returns itself, then carries the
    // contract and request-id headers, and the gateway sees the RequestId extension.
    r.layer(axum::middleware::from_fn(move |req, next| {
        super::contract::contract_middleware(req, next, contract.clone())
    }))
}

async fn health(State(state): State<AppState>) -> Json<health::HealthReport> {
    Json(health::collect(&state).await)
}

async fn root() -> Redirect {
    Redirect::temporary("/welcome")
}

async fn welcome() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Welcome to kr0ki</title>
<style>
:root { color-scheme: light dark; }
body { font-family: system-ui, sans-serif; line-height: 1.5; max-width: 56rem; margin: 3rem auto; padding: 0 1rem; }
h1 { margin-bottom: .25rem; }
.lede { font-size: 1.2rem; color: #666; }
.grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(15rem, 1fr)); gap: 1rem; margin: 2rem 0; }
article { border: 1px solid #8886; border-radius: .6rem; padding: 1rem; }
code { background: #8882; border-radius: .25rem; padding: .1rem .3rem; }
a { color: #5271ff; }
</style>
</head>
<body>
<main>
<h1>Welcome to kr0ki</h1>
<p class="lede">A small, cache-aware HTTP service that turns validated diagram models into portable artifacts.</p>
<div class="grid">
<article><h2>Render diagrams</h2><p>POST source to <code>/render/{format}</code> for standalone Kroki formats such as D2, GraphViz, and PlantUML.</p></article>
<article><h2>Reuse artifacts</h2><p>Content-addressed caching returns repeat renders efficiently; retrieve known artifacts at <code>/cache/{key}</code>.</p></article>
<article><h2>Explore the API</h2><p>Read the live <a href="/docs">documentation</a>, discover formats at <a href="/formats"><code>/formats</code></a>, or inspect MCP-compatible bindings at <a href="/mcp/tools"><code>/mcp/tools</code></a>.</p></article>
<article><h2>Try the playbook</h2><p>When bundled, the interactive <a href="/playbook/">playbook</a> provides test-backed diagram examples and previews.</p></article>
</div>
<p>For automation, check <a href="/health"><code>/health</code></a>. If this deployment uses caller authentication, include its configured bearer token for every route except health.</p>
<div id="health-badge" aria-live="polite" style="margin-top:1.5rem;font-size:.95rem;border:1px solid #8886;border-radius:.6rem;padding:.75rem 1rem;">Validating backend health…</div>
<script>
(function () {
  var el = document.getElementById('health-badge');
  fetch('/health').then(function (r) { return r.json(); }).then(function (h) {
    var parts = ['<strong>' + (h.status === 'ok' ? '\\u2705 healthy' : '\\u26a0 degraded') + '</strong>',
      'kr0ki v' + h.version,
      'uptime ' + Math.floor(h.uptime_secs / 60) + 'm ' + (h.uptime_secs % 60) + 's'];
    if (h.checks.llm.configured) {
      parts.push(h.checks.llm.ok ? 'LLM ok (' + h.checks.llm.model_count + ' model(s))' : 'LLM unreachable');
    } else {
      parts.push('LLM not configured');
    }
    if (!h.checks.kroki_backend.ok) {
      var native = h.checks.native_renderers.map(function (r) { return r.format; }).join(', ');
      parts.push(native ? 'kroki DOWN, only ' + native + ' render' : 'render backend DOWN');
    }
    if (h.status !== 'ok') {
      var failed = [];
      if (!h.checks.kroki_backend.ok && !h.checks.native_renderers.length) failed.push('kroki backend');
      if (h.checks.stores && !h.checks.stores.cache_dir.writable) failed.push('cache dir');
      parts.push('failing: ' + failed.join(', '));
    }
    el.innerHTML = parts.join(' &middot; ');
  }).catch(function (e) {
    el.innerHTML = '<strong>\\u274c backend unreachable</strong> &middot; ' + String(e);
  });
})();
</script>
</main>
</body>
</html>"#,
    )
}

async fn formats() -> Json<Vec<&'static str>> {
    Json(DiagramFormat::ALL.iter().map(|f| f.kroki_slug()).collect())
}

/// Backend-neutral input shared by the Playb00k HTTP surface, an MCP adapter,
/// and a future Flexo Web Modeler client. A Flexo/ReqIF adapter owns loading
/// the baseline; kr0ki receives the normalized graph only.
#[derive(Debug, serde::Deserialize)]
struct RequirementsViewInput {
    graph: kr0ki_core::requirements::RequirementGraph,
    request: kr0ki_core::requirements::ViewRequest,
    /// How to draw it. `/requirements/views` returns no drawing and does not read this.
    #[serde(default)]
    render: kr0ki_core::requirements_render::RenderOptions,
}

/// `POST /requirements/import` — accept a raw ReqIF XML document or ReqIFz
/// archive, validate it under the bounded M2 intake policy, and return the
/// resulting normalized graphs.  This service never persists the source or
/// attachments: a requirements store (for example Flexo) owns retention.
///
/// The route accepts bytes rather than a `file://` or arbitrary URL so a
/// deployment cannot accidentally turn kr0ki into a server-side file/network
/// reader.  A future approved HTTPS fetcher and an allow-listed CLI/MCP local
/// loader can call the same core import boundary after acquiring bytes.
async fn import_requirements(body: Bytes) -> Response {
    match kr0ki_core::reqif_import::import_reqif_artifact(
        &body,
        &kr0ki_core::reqif_import::ReqIfImportConfig::default(),
    ) {
        Ok(imported) => Json(imported).into_response(),
        Err(
            kr0ki_core::reqif_import::ReqIfImportError::ArtifactTooLarge { .. }
            | kr0ki_core::reqif_import::ReqIfImportError::ExpandedTooLarge { .. },
        ) => error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "reqif_import_too_large",
            "ReqIF import exceeds this deployment's size policy",
        ),
        Err(error) => error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_reqif_import",
            &error.to_string(),
        ),
    }
}

/// `POST /requirements/import/url` -- fetch a ReqIF/ReqIFz artifact from an
/// HTTPS URL (SSRF-hardened, see kr0ki_core::reqif_fetch) and import it
/// through the same bounded-byte boundary `/requirements/import` uses. The
/// request body is the raw URL as UTF-8 text, not JSON -- this matches the
/// ArgPlacement::Body convention every other MCP-bound POST route here uses.
async fn import_requirements_url(body: Bytes) -> Response {
    let url = match std::str::from_utf8(&body) {
        Ok(s) => s.trim(),
        Err(_) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_url_encoding",
                "request body must be UTF-8",
            )
        }
    };

    let fetched = match kr0ki_core::reqif_fetch::fetch_reqif_url(
        url,
        &kr0ki_core::reqif_fetch::FetchConfig::default(),
    )
    .await
    {
        Ok(fetched) => fetched,
        // `DisallowedAddress`'s `Display` includes the actual resolved
        // private/internal IP address, and `Resolution`'s includes the raw
        // DNS resolver error -- forwarding either verbatim into the HTTP
        // response would turn this (unauthenticated-by-default, per
        // AGENTS.md FR7) endpoint into an internal-network reconnaissance
        // oracle. Log the real detail server-side; return a generic
        // message to the caller.
        Err(error @ kr0ki_core::reqif_fetch::FetchError::DisallowedAddress(_)) => {
            tracing::warn!(%error, "reqif url fetch rejected by SSRF policy");
            return error_json(
                StatusCode::BAD_REQUEST,
                "reqif_fetch_rejected",
                "the URL's host resolves to an address this service will not connect to",
            );
        }
        Err(error @ kr0ki_core::reqif_fetch::FetchError::Resolution(_)) => {
            tracing::warn!(%error, "reqif url fetch: host resolution failed");
            return error_json(
                StatusCode::BAD_GATEWAY,
                "reqif_fetch_upstream_error",
                "could not resolve the URL's host",
            );
        }
        // Same "too large" condition as `ReqIfImportError::ArtifactTooLarge`/
        // `ExpandedTooLarge` below -- keep the status code consistent (413)
        // rather than bucketing it with the other caller-controlled 400s.
        Err(error @ kr0ki_core::reqif_fetch::FetchError::TooLarge { .. }) => {
            return error_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                "reqif_fetch_rejected",
                &error.to_string(),
            )
        }
        Err(
            error @ (kr0ki_core::reqif_fetch::FetchError::UnsupportedScheme { .. }
            | kr0ki_core::reqif_fetch::FetchError::InvalidUrl(_)
            | kr0ki_core::reqif_fetch::FetchError::DisallowedRedirect(_)
            | kr0ki_core::reqif_fetch::FetchError::TooManyRedirects { .. }),
        ) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "reqif_fetch_rejected",
                &error.to_string(),
            )
        }
        Err(error) => {
            return error_json(
                StatusCode::BAD_GATEWAY,
                "reqif_fetch_upstream_error",
                &error.to_string(),
            )
        }
    };

    let config = kr0ki_core::reqif_import::ReqIfImportConfig {
        source_uri: Some(fetched.final_url),
        revision: fetched.etag.or(fetched.last_modified),
        ..Default::default()
    };

    match kr0ki_core::reqif_import::import_reqif_artifact(&fetched.bytes, &config) {
        Ok(imported) => Json(imported).into_response(),
        Err(
            kr0ki_core::reqif_import::ReqIfImportError::ArtifactTooLarge { .. }
            | kr0ki_core::reqif_import::ReqIfImportError::ExpandedTooLarge { .. },
        ) => error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "reqif_import_too_large",
            "fetched ReqIF artifact exceeds this deployment's size policy",
        ),
        Err(error) => error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_reqif_import",
            &error.to_string(),
        ),
    }
}

/// `POST /requirements/views` — return an induced typed graph, not diagram
/// source. This is the stable view contract for requirements clients.
async fn requirements_view(Json(input): Json<RequirementsViewInput>) -> Response {
    match kr0ki_core::requirements_render::view(&input.graph, &input.request) {
        Ok(view) => Json(view).into_response(),
        Err(error) => error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_requirement_view",
            &error.to_string(),
        ),
    }
}

/// `GET /mcp/tools` — the MCP/HTTP capability manifest (mcp-http-parity
/// design, 2026-09-16). One entry per `McpTool`, each carrying both its MCP
/// schema and its HTTP binding — `containers/kr0ki-mcp/bridge.py` fetches
/// this once and dispatches every `tools/call` generically from it.
async fn mcp_tools() -> Json<Vec<serde_json::Value>> {
    Json(
        kr0ki_core::mcp_tool::McpTool::ALL
            .iter()
            .map(|t| t.to_manifest_json())
            .collect(),
    )
}

fn require_sysmlv2_client(
    state: &AppState,
) -> Result<Arc<kr0ki_sysmlv2_client::SysmlV2Client>, Box<Response>> {
    state.sysmlv2_client.clone().ok_or_else(|| {
        Box::new(error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "sysmlv2_client_not_configured",
            "KR0KI_SYSMLV2_BASE_URL is not set on this server",
        ))
    })
}

fn client_error_response(error: kr0ki_sysmlv2_client::ClientError) -> Response {
    error_json(
        StatusCode::BAD_GATEWAY,
        "sysmlv2_upstream_error",
        &error.to_string(),
    )
}

async fn list_model_projects(State(state): State<AppState>) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    match client.projects().await {
        Ok(projects) => Json(projects).into_response(),
        Err(error) => client_error_response(error),
    }
}

async fn list_model_commits(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    match client.commits(&project_id).await {
        Ok(commits) => Json(commits).into_response(),
        Err(error) => client_error_response(error),
    }
}

async fn get_model_snapshot(
    State(state): State<AppState>,
    Path((project_id, commit_id)): Path<(String, String)>,
) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    match client.snapshot(&project_id, &commit_id).await {
        Ok(snapshot) => {
            for element in &snapshot.elements {
                state
                    .model_graph
                    .insert_element_triples(&project_id, &commit_id, element);
            }
            Json(snapshot).into_response()
        }
        Err(error) => client_error_response(error),
    }
}

async fn recompute_model(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    match kr0ki_core::recompute::recompute_and_evaluate(&client, &project_id).await {
        Ok(result) => Json(result).into_response(),
        Err(error) => client_error_response(error),
    }
}

/// Upper bound on a `SysGraph` JSON body for the sync route (matches axum's default limit).
const MAX_SYNC_GRAPH_BYTES: usize = 2 * 1024 * 1024;

/// `POST /model/projects/{project_id}/sync[?branch_id=...]` -- body is a `SysGraph` as JSON.
/// Reconciles its `dbt:`-prefixed nodes into the project as at most one commit
/// (`kr0ki_core::digital_thread_sync::sync_dbt_graph`); other elements are never touched.
/// Responds `{"commit": {...}}` -- the new commit, or the unchanged head (or `null` for an
/// empty project) when the graph already matches.
async fn sync_model(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    use kr0ki_core::digital_thread_sync::{sync_dbt_graph, SyncConfig, SysGraph};

    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    if body.len() > MAX_SYNC_GRAPH_BYTES {
        return error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "graph_too_large",
            "SysGraph body exceeds the 2 MiB limit",
        );
    }
    let graph: SysGraph = match serde_json::from_slice(&body) {
        Ok(graph) => graph,
        Err(e) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_graph",
                &format!("body is not a valid SysGraph: {e}"),
            )
        }
    };
    let config = SyncConfig {
        project_id,
        branch_id: params.get("branch_id").cloned(),
    };
    match sync_dbt_graph(&client, &graph, &config).await {
        Ok(commit) => Json(serde_json::json!({ "commit": commit })).into_response(),
        Err(e) => sync_error_response(e),
    }
}

fn sync_error_response(e: kr0ki_core::digital_thread_sync::SyncError) -> Response {
    use kr0ki_core::digital_thread_sync::SyncError;
    match e {
        SyncError::Conflict { attempts } => error_json(
            StatusCode::CONFLICT,
            "sync_conflict",
            &format!("concurrent commits kept moving the branch after {attempts} attempt(s); nothing was committed"),
        ),
        e @ SyncError::DuplicateIdentifier(_) => error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "duplicate_identifier",
            &e.to_string(),
        ),
        SyncError::Client(e) => client_error_response(e),
        e @ SyncError::Encode(_) => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sync_encode_error",
            &e.to_string(),
        ),
    }
}

/// `POST /model/projects/{project_id}/requirements[?branch_id=...]` -- body is a `RequirementGraph` as JSON (the
/// `graph` of a `/requirements/import` document). Reconciles that baseline's requirements into the project as
/// `RequirementUsage` elements, at most one commit; other baselines and unrelated elements are never touched.
/// Responds `{"commit": {...}}` (the new commit, or the unchanged head when nothing differs).
async fn sync_requirements(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    let graph: kr0ki_core::requirements::RequirementGraph = match serde_json::from_slice(&body) {
        Ok(g) => g,
        Err(e) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_requirement_graph",
                &format!("body is not a valid RequirementGraph: {e}"),
            )
        }
    };
    let config = kr0ki_core::digital_thread_sync::SyncConfig {
        project_id,
        branch_id: params.get("branch_id").cloned(),
    };
    match kr0ki_core::flexo_reqif_sync::sync_requirement_baseline(&client, &graph, &config).await {
        Ok(commit) => Json(serde_json::json!({ "commit": commit })).into_response(),
        Err(e) => sync_error_response(e),
    }
}

/// Render a content-addressed SysML v2 snapshot from the configured model
/// server. A compiler may produce the model upstream; kr0ki never ingests or
/// interprets the compiler's source language.
async fn render_sysmlv2_snapshot(
    State(state): State<AppState>,
    Path((project_id, commit_id)): Path<(String, String)>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    let snapshot = match client.snapshot(&project_id, &commit_id).await {
        Ok(snapshot) => snapshot,
        Err(error) => return client_error_response(error),
    };
    let edges = kr0ki_core::ufo_graph::build_ufo_graph(&snapshot);
    let lifted = kr0ki_core::sysml_lift::lift_edges(&edges);
    let relations: Vec<_> = match params.get("view") {
        Some(view) => {
            let kind = match kr0ki_core::sysml_lift::parse_view_kind_slug(view) {
                Some(kind) => kind,
                None => {
                    return error_json(
                        StatusCode::BAD_REQUEST,
                        "unknown_view_kind",
                        &format!("unrecognized view kind: {view}"),
                    )
                }
            };
            kr0ki_core::sysml_lift::group_by_view_kind(lifted)
                .into_iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, relations)| relations)
                .unwrap_or_default()
        }
        None => lifted.into_iter().map(|l| l.relation).collect(),
    };
    // Node key = the element's `@id` (stable, selectable); label = its human name when the model has one.
    let names: std::collections::BTreeMap<String, String> = snapshot
        .elements
        .iter()
        .filter_map(|e| e.name().map(|n| (e.id().to_owned(), n.to_owned())))
        .collect();
    let d2 = kr0ki_core::sysml_render::to_d2_named(&relations, &names);
    let output = params
        .get("output")
        .and_then(|value| OutputKind::from_param(value))
        .unwrap_or(OutputKind::Svg);

    // Optional brand overlay (SVG only): validated up front so a bad name fails before any rendering.
    let brand = match params
        .get("brand")
        .map(String::as_str)
        .filter(|b| !b.is_empty())
    {
        Some(name) => match load_brand(&state.brand_dir, name).await {
            Ok(b) => Some((name.to_owned(), b)),
            Err(response) => return *response,
        },
        None => None,
    };
    match state
        .service
        .render_model(
            "sysmlv2-snapshot",
            DiagramFormat::D2,
            output,
            &d2,
            &snapshot.content_hash,
            // Part of the cache key: bump whenever the D2 emitted for the same model changes
            // (v2: nodes are labelled with element names; the id stays the key).
            "sysmlv2-ufo-graph-v2",
        )
        .await
    {
        Ok(rendered) => match (&brand, output) {
            (Some((name, brand)), OutputKind::Svg) => {
                let known: Vec<kr0ki_svg::enhance::KnownElement> = snapshot
                    .elements
                    .iter()
                    // nodes have names; relationship elements (no name) are never drawn as nodes and would only
                    // pad the "unindexed" count
                    .filter(|e| e.name().is_some())
                    .map(|e| kr0ki_svg::enhance::KnownElement {
                        id: e.id().to_owned(),
                        ty: Some(e.ty().to_owned()).filter(|t| !t.is_empty()),
                        name: e.name().map(str::to_owned),
                    })
                    .collect();
                let svg = String::from_utf8_lossy(&rendered.bytes).into_owned();
                match kr0ki_svg::enhance::enhance(&svg, &known, brand) {
                    Ok((enhanced, report)) => {
                        let mut response = rendered_response(
                            output,
                            Rendered {
                                bytes: enhanced.into_bytes(),
                                ..rendered
                            },
                        );
                        let headers = response.headers_mut();
                        if let Ok(v) = header::HeaderValue::from_str(name) {
                            headers.insert(header::HeaderName::from_static("x-kr0ki-brand"), v);
                        }
                        if let Ok(v) = header::HeaderValue::from_str(&format!(
                            "indexed={};unindexed={}",
                            report.indexed,
                            report.unindexed.len()
                        )) {
                            headers.insert(header::HeaderName::from_static("x-kr0ki-enhance"), v);
                        }
                        response
                    }
                    Err(e) => error_json(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "brand_rejected",
                        &e.to_string(),
                    ),
                }
            }
            _ => rendered_response(output, rendered),
        },
        Err(error) => service_error_response(error),
    }
}

async fn query_model_elements(
    State(state): State<AppState>,
    Path((project_id, commit_id)): Path<(String, String)>,
) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    match client.all_elements(&project_id, &commit_id).await {
        Ok(elements) => {
            for element in &elements {
                state
                    .model_graph
                    .insert_element_triples(&project_id, &commit_id, element);
            }
            Json(elements).into_response()
        }
        Err(error) => client_error_response(error),
    }
}

async fn get_model_roots(
    State(state): State<AppState>,
    Path((project_id, commit_id)): Path<(String, String)>,
) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    match client.roots(&project_id, &commit_id).await {
        Ok(roots) => Json(roots).into_response(),
        Err(error) => client_error_response(error),
    }
}

async fn query_model_relationships(
    State(state): State<AppState>,
    Path((project_id, commit_id, element_id)): Path<(String, String, String)>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let client = match require_sysmlv2_client(&state) {
        Ok(client) => client,
        Err(response) => return *response,
    };
    let direction = match params.get("direction").map(String::as_str) {
        Some("in") => kr0ki_sysmlv2_client::Direction::In,
        Some("out") => kr0ki_sysmlv2_client::Direction::Out,
        _ => kr0ki_sysmlv2_client::Direction::Both,
    };
    match client
        .relationships(&project_id, &commit_id, &element_id, direction)
        .await
    {
        Ok(elements) => {
            for element in &elements {
                state.model_graph.insert_relationship_triple(
                    &element_id,
                    element.ty(),
                    element.id(),
                );
            }
            Json(elements).into_response()
        }
        Err(error) => client_error_response(error),
    }
}

/// `GET /model/graph/query?shape=triples_about|related_via&subject=<id>`.
/// This is purposefully a closed query surface, never a general SPARQL endpoint.
async fn query_model_graph(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let shape = match params.get("shape").map(String::as_str) {
        Some("triples_about") => kr0ki_core::graph_store::QueryShape::TriplesAbout,
        Some("related_via") => kr0ki_core::graph_store::QueryShape::RelatedVia,
        _ => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_shape",
                "shape must be triples_about or related_via",
            )
        }
    };
    let triples = state
        .model_graph
        .query(shape, params.get("subject").map(String::as_str));
    Json(
        triples
            .into_iter()
            .map(|(subject, predicate, object)| {
                serde_json::json!({
                    "subject": subject, "predicate": predicate, "object": object
                })
            })
            .collect::<Vec<_>>(),
    )
    .into_response()
}

/// `GET /capabilities` — the `kroki` container's own self-reported
/// companion-required status per converter (kr0ki#20), read from a shared
/// pod volume the `kroki` container wrote at its startup. 503 when
/// `KR0KI_CAPABILITIES_PATH` isn't configured; 503 (not 404) when it's
/// configured but the file isn't there yet — a benign, retryable pod-startup
/// race (the two containers in `deploy/kr0ki-local.pod.yaml` aren't
/// ordered), not a hard error.
async fn capabilities(State(state): State<AppState>) -> Response {
    let Some(path) = state.capabilities_path.as_ref() else {
        return error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "capabilities_not_configured",
            "KR0KI_CAPABILITIES_PATH is not set on this server",
        );
    };

    match tokio::fs::read(path).await {
        Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(value) => (StatusCode::OK, Json(value)).into_response(),
            Err(e) => error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "capabilities_invalid_json",
                &e.to_string(),
            ),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "capabilities_not_ready",
            "capabilities.json not written yet — the kroki container may still be starting",
        ),
        Err(e) => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "capabilities_read_failed",
            &e.to_string(),
        ),
    }
}

/// `GET /api/examples` — the single example catalog shared by Rust tests,
/// mdb00k static export, and the Vue/Vite playb00k.
async fn examples() -> Json<&'static [kr0ki_core::examples::PlaybookExample]> {
    Json(kr0ki_core::examples::ALL)
}

/// `GET /api/catalog[?use_case=<tag>]` — the intent-first diagram-type taxonomy (Plan 005):
/// distinct addressible typeIds, use-case tags for the gallery filter, and
/// per-type sample prompts for the Agent handoff button. `use_case` narrows `types`
/// (the planning agent's `list_diagram_types` tool); an unknown tag is a 422, not an empty list.
async fn catalog(Query(q): Query<std::collections::HashMap<String, String>>) -> Response {
    use kr0ki_core::catalog;
    let filter = q
        .get("use_case")
        .map(|u| u.trim().to_lowercase())
        .filter(|u| !u.is_empty() && u != "all");
    if let Some(u) = &filter {
        if !catalog::USE_CASES.contains(&u.as_str()) {
            return error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unknown_use_case",
                &format!(
                    "unknown use case '{u}'; valid: {}",
                    catalog::USE_CASES.join(", ")
                ),
            );
        }
    }
    Json(serde_json::json!({
        "useCases": catalog::used_use_cases(),
        "types": catalog::TYPES.iter()
            .filter(|t| filter.as_deref().is_none_or(|u| t.use_cases.contains(&u)))
            .map(|t| serde_json::json!({
                "id": t.id,
                "syntax": t.syntax,
                "exampleId": t.example_id,
                "name": t.name,
                "useCases": t.use_cases,
                "blurb": t.blurb,
                "samplePrompt": t.sample_prompt,
            })).collect::<Vec<_>>(),
        "discoveryGuide": catalog::discovery_guide(),
    }))
    .into_response()
}

const MAX_REQUIREMENTS_BYTES: usize = 16 * 1024;

/// `POST /api/catalog/suggest[?use_cases=a,b&limit=n]` — body is the user's requirements as plain text.
/// Returns a ranked, explained shortlist (deterministic; the planning agent supplies the judgement).
async fn suggest_diagram_type(
    Query(q): Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    use kr0ki_core::catalog;
    if body.len() > MAX_REQUIREMENTS_BYTES {
        return error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "requirements_too_large",
            "requirements are limited to 16 KiB",
        );
    }
    let Ok(text) = std::str::from_utf8(&body) else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "invalid_utf8",
            "requirements must be UTF-8 text",
        );
    };
    let known: Vec<String> = q
        .get("use_cases")
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if let Some(bad) = known
        .iter()
        .find(|u| !catalog::USE_CASES.contains(&u.as_str()))
    {
        return error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unknown_use_case",
            &format!("unknown use case '{bad}'"),
        );
    }
    let use_cases: Vec<&str> = known.iter().map(String::as_str).collect();
    let limit = q
        .get("limit")
        .and_then(|l| l.parse::<usize>().ok())
        .unwrap_or(5)
        .clamp(1, 10);
    let suggestions = catalog::suggest(
        &catalog::Requirements {
            text,
            use_cases: &use_cases,
        },
        limit,
    );
    Json(serde_json::json!({
        "suggestions": suggestions.iter().map(|s| {
            let t = catalog::by_id(s.type_id);
            serde_json::json!({
                "typeId": s.type_id,
                "name": t.map(|t| t.name),
                "syntax": t.map(|t| t.syntax),
                "blurb": t.map(|t| t.blurb),
                "score": s.score,
                "reasons": s.reasons,
            })
        }).collect::<Vec<_>>(),
        "note": if suggestions.is_empty() {
            "No type matched. Ask the user what they want to convey (see the use-case vocabulary from list_diagram_types)."
        } else {
            "Ranked by keyword/intent evidence only; weigh it against what the user actually said before recommending."
        },
    }))
    .into_response()
}

/// `GET /ui/:session/events` — SSE of [`UiEnvelope`]s for one playbook session.
async fn ui_events(State(state): State<AppState>, Path(session): Path<String>) -> Response {
    let rx = match state.ui_bus.subscribe(&session) {
        Ok(rx) => rx,
        Err(e @ kr0ki_core::ui_bus::UiBusError::BadSessionId) => {
            return error_json(StatusCode::BAD_REQUEST, "bad_session", &e.to_string())
        }
        Err(e) => {
            return error_json(
                StatusCode::SERVICE_UNAVAILABLE,
                "ui_sessions_full",
                &e.to_string(),
            )
        }
    };
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(envelope) => {
                    let event = Event::default()
                        .id(envelope.seq.to_string())
                        .event("ui")
                        .json_data(&envelope)
                        .unwrap_or_else(|_| Event::default().comment("unserializable"));
                    return Some((Ok::<_, std::convert::Infallible>(event), rx));
                }
                // A slow client missed some commands; keep going from the oldest retained one.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// `POST /ui/:session/navigate?view=&use_case=&type_id=&suggest=a,b&note=` — steer one playbook session.
/// 200 with `delivered` = listeners reached; 0 means no UI is connected for that session.
async fn ui_navigate(
    State(state): State<AppState>,
    Path(session): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    use kr0ki_core::ui_bus::{commands_from_navigation, UiBusError};
    let commands = match commands_from_navigation(
        q.get("view").map(String::as_str),
        q.get("use_case").map(String::as_str),
        q.get("type_id").map(String::as_str),
        q.get("suggest").map(String::as_str),
        q.get("note").map(String::as_str),
    ) {
        Ok(c) => c,
        Err(e) => {
            return error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "bad_ui_command",
                &e.to_string(),
            )
        }
    };
    let sent = commands.len();
    match state.ui_bus.publish(&session, commands) {
        Ok(delivered) => Json(serde_json::json!({
            "delivered": delivered,
            "commands": sent,
            "message": if delivered == 0 {
                "No playbook UI is connected for this session; nothing moved. Tell the user in chat instead."
            } else {
                "The playbook UI has been updated."
            },
        }))
        .into_response(),
        Err(e @ UiBusError::BadSessionId) => error_json(StatusCode::BAD_REQUEST, "bad_session", &e.to_string()),
        Err(e) => error_json(StatusCode::SERVICE_UNAVAILABLE, "ui_sessions_full", &e.to_string()),
    }
}

async fn playbook_index(State(state): State<AppState>) -> Response {
    playbook_file(&state.playbook_dir, "index.html").await
}

async fn playbook_asset(State(state): State<AppState>, Path(path): Path<String>) -> Response {
    playbook_file(&state.playbook_dir, &path).await
}

async fn playbook_file(root: &std::path::Path, requested: &str) -> Response {
    let relative = std::path::Path::new(requested);
    if relative.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return error_json(
            StatusCode::BAD_REQUEST,
            "invalid_asset_path",
            "invalid playb00k asset",
        );
    }

    let path = root.join(relative);
    match tokio::fs::read(&path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, playbook_content_type(&path))],
            bytes,
        )
            .into_response(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => error_json(
            StatusCode::NOT_FOUND,
            "playbook_asset_not_found",
            "playb00k assets are not installed in this server image",
        ),
        Err(error) => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "playbook_asset_read_failed",
            &error.to_string(),
        ),
    }
}

fn playbook_content_type(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    }
}

/// `POST /render/{format}?output=svg|png` — body is the raw diagram source.
/// `X-Kr0ki-Cache: hit|miss` and `X-Kr0ki-Key: <sha256>` on success.
async fn render(
    State(state): State<AppState>,
    Path(format): Path<String>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    axum::extract::Extension(request_id): axum::extract::Extension<super::contract::RequestId>,
    body: Bytes,
) -> Response {
    let format = match DiagramFormat::from_str(&format) {
        Ok(f) => f,
        Err(e) => {
            return error_json_with_id(
                StatusCode::BAD_REQUEST,
                "unsupported_format",
                &e.to_string(),
                &request_id,
            )
        }
    };

    let source = match std::str::from_utf8(&body) {
        Ok(s) if !s.trim().is_empty() => s,
        Ok(_) => {
            return error_json_with_id(
                StatusCode::BAD_REQUEST,
                "empty_source",
                "diagram source is empty",
                &request_id,
            )
        }
        Err(_) => {
            return error_json_with_id(
                StatusCode::BAD_REQUEST,
                "invalid_utf8",
                "diagram source is not UTF-8",
                &request_id,
            )
        }
    };

    let output = params
        .get("output")
        .and_then(|v| OutputKind::from_param(v))
        .unwrap_or(OutputKind::Svg);

    match state.service.render(format, output, source).await {
        Ok(r) => rendered_response(output, r),
        Err(e) => service_error_response(e),
    }
}

/// `POST /render/requirements-view?output=svg|png` — the semantic graph
/// boundary for ReqIF/Flexo requirements. It first induces a typed view and
/// only then lowers that view to D2 for the existing cache-aware renderer.
/// A behaviour view must carry the user's explicit confirmation before it can
/// become an artifact; recommendations alone are intentionally non-rendering.
async fn render_requirements_view(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    Json(input): Json<RequirementsViewInput>,
) -> Response {
    if input.request.kind == kr0ki_core::requirements::ViewKind::Behaviour
        && input.request.confirmed_behaviour.is_none()
    {
        return error_json(
            StatusCode::CONFLICT,
            "behaviour_confirmation_required",
            "confirm the recommended behaviour view before rendering it",
        );
    }
    if let Some(name) = input.render.unknown_attribute(&input.graph) {
        return error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unknown_requirement_attribute",
            &format!("no requirement in the graph has an attribute named {name:?}"),
        );
    }
    let view = match kr0ki_core::requirements_render::view(&input.graph, &input.request) {
        Ok(view) => view,
        Err(error) => {
            return error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_requirement_view",
                &error.to_string(),
            )
        }
    };
    let output = params
        .get("output")
        .and_then(|v| OutputKind::from_param(v))
        .unwrap_or(OutputKind::Svg);
    let d2 = kr0ki_core::requirements_render::to_d2_with(
        &view,
        &input.render,
        input.request.root_id.as_deref(),
    );
    match state.service.render(DiagramFormat::D2, output, &d2).await {
        Ok(rendered) => rendered_response(output, rendered),
        Err(error) => service_error_response(error),
    }
}

/// `GET /b00t-graph/{tag}?output=svg|png` — kr0ki#13. Reads a b00t-graph
/// artifact's Turtle dump (`{base}/tags/{tag}/kerml-view.ttl`) from a
/// CSI-mounted local path — no S3 SDK / HTTP fetch, and no signature
/// verification (the mount is the trust boundary for v1; both are this
/// issue's own decided scope, not oversights). Converts it through
/// `holon_viz::type_graph::TypeRelationshipGraph` to D2 text and renders it
/// via the same cache-in-front-of-a-backend path as `/render/{format}`, so
/// the response shape (headers, cache semantics) matches that route exactly.
async fn b00t_graph(
    State(state): State<AppState>,
    Path(tag): Path<String>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let Some(base) = state.b00t_graph_artifacts_path.as_ref() else {
        return error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "b00t_graph_not_configured",
            "B00T_GRAPH_ARTIFACTS_PATH is not set on this server",
        );
    };

    let tag_path = std::path::Path::new(&tag);
    if tag.is_empty()
        || tag_path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return error_json(StatusCode::BAD_REQUEST, "invalid_tag", "invalid tag");
    }

    let ttl_path = base.join("tags").join(&tag).join("kerml-view.ttl");
    let ttl = match tokio::fs::read(&ttl_path).await {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return error_json(
                StatusCode::NOT_FOUND,
                "b00t_graph_not_found",
                &format!("no b00t-graph artifact for tag {tag:?}"),
            )
        }
        Err(e) => {
            return error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "b00t_graph_read_failed",
                &e.to_string(),
            )
        }
    };

    let type_graph = match kr0ki_core::b00t_graph::parse_turtle_to_type_graph(&ttl) {
        Ok(g) => g,
        Err(e) => {
            return error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "b00t_graph_bad_turtle",
                &e.to_string(),
            )
        }
    };
    let d2 = kr0ki_core::b00t_graph::D2Emitter::emit(&type_graph.to_cytoscape());

    let output = params
        .get("output")
        .and_then(|v| OutputKind::from_param(v))
        .unwrap_or(OutputKind::Svg);

    match state.service.render(DiagramFormat::D2, output, &d2).await {
        Ok(r) => rendered_response(output, r),
        Err(e) => service_error_response(e),
    }
}

/// The plan's Global Constraints mandate the 1 MiB manifest limit be
/// enforced exactly once, here in `kr0ki-server`'s HTTP handler — not
/// duplicated in `bridge.py` or `http_worker.py` (both of which also happen
/// to enforce it downstream, but this is the one authoritative check).
const MAX_MANIFEST_BYTES: usize = 1_048_576;

/// `POST /render/kubediagram?output=svg|dot_json` — mcp-http-parity design,
/// 2026-09-16. Body is a Kubernetes manifest (multi-doc YAML). Proxies to
/// the `kr0ki-mcp` sidecar's internal `/render` listener. Content-addressed
/// via `FsCache::get_raw`/`put_raw` keyed by
/// [`kr0ki_core::cache::kubediagram_cache_key`] — this route's `dot_json`
/// output isn't one of `OutputKind`'s two image variants, so it bypasses
/// `RenderService` and calls the raw cache methods directly instead of
/// every other `/render/*` route's `state.service.render`.
async fn render_kubediagram(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let Some(worker_url) = state.kubediagram_worker_url.as_ref() else {
        return error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "kubediagram_worker_not_configured",
            "KR0KI_KUBEDIAGRAM_WORKER_URL is not set on this server",
        );
    };

    if body.is_empty() {
        return error_json(
            StatusCode::BAD_REQUEST,
            "empty_manifest",
            "kubernetes manifest body is empty",
        );
    }

    if body.len() > MAX_MANIFEST_BYTES {
        return error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "manifest_too_large",
            "kubernetes manifest exceeds the 1 MiB limit",
        );
    }

    let output = params.get("output").map(String::as_str).unwrap_or("svg");
    if output != "svg" && output != "dot_json" {
        return error_json(
            StatusCode::BAD_REQUEST,
            "invalid_output",
            "output must be svg or dot_json",
        );
    }

    // `output` was validated above to be exactly "svg" or "dot_json" -- reuse it
    // directly as the cache file extension.
    let cache_ext = output;
    let key = kr0ki_core::cache::kubediagram_cache_key(output, &body);
    // A cache read error is treated as a miss, not a hard failure -- caching
    // must never make this route less reliable than it already is.
    if let Ok(Some(cached)) = state.service.cache().get_raw(&key, cache_ext).await {
        let content_type = if output == "svg" {
            "image/svg+xml"
        } else {
            "application/json"
        };
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, content_type)],
            cached,
        )
            .into_response();
    }

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("{worker_url}/render?output={output}"))
        .body(body.to_vec())
        .send()
        .await;

    match resp {
        Ok(r) if r.status().is_success() => {
            let content_type = if output == "svg" {
                "image/svg+xml"
            } else {
                "application/json"
            };
            match r.bytes().await {
                Ok(bytes) => {
                    // Non-fatal on a cache write error (e.g. disk full) -- the
                    // response still succeeds even if the write fails.
                    let _ = state.service.cache().put_raw(&key, cache_ext, &bytes).await;
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, content_type)],
                        bytes,
                    )
                        .into_response()
                }
                Err(e) => error_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "kubediagram_worker_read_failed",
                    &e.to_string(),
                ),
            }
        }
        Ok(r) if r.status() == StatusCode::UNPROCESSABLE_ENTITY => {
            let body = r.text().await.unwrap_or_default();
            error_json(StatusCode::UNPROCESSABLE_ENTITY, "bad_manifest", &body)
        }
        Ok(r) => {
            let status = r.status();
            let body = r.text().await.unwrap_or_default();
            error_json(
                StatusCode::BAD_GATEWAY,
                "kubediagram_worker_error",
                &format!("{status}: {body}"),
            )
        }
        Err(e) => error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "kubediagram_worker_unreachable",
            &e.to_string(),
        ),
    }
}

/// `POST /render/k8s-topology?output=svg|png` — the new native pipeline
/// (`docs/PATTERNS-kubernetes.md`, `crates/kr0ki-core/src/{k8s_recognizer,
/// sysml_lift,sysml_render}.rs`), distinct from `/render/kubediagram`'s proxy
/// to the vendored KubeDiagrams tool. Body is a multi-doc Kubernetes YAML
/// manifest bundle. `k8s_recognizer::KubernetesRecognizer::recognize` lifts
/// it to `OntologicalEdge`s (box 2/3), `sysml_lift::lift_edges` lifts those to
/// `sysml_model::Relation` (box 4), `sysml_render::to_d2` emits D2 text, and
/// — unlike `/render/kubediagram` — that text goes through the same
/// content-addressed `RenderService` cache every other `/render/*` route
/// uses (mirrors `b00t_graph`'s own parse-then-`state.service.render` shape).
async fn render_k8s_topology(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    if body.is_empty() {
        return error_json(
            StatusCode::BAD_REQUEST,
            "empty_manifest",
            "kubernetes manifest body is empty",
        );
    }
    if body.len() > MAX_MANIFEST_BYTES {
        return error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "manifest_too_large",
            "kubernetes manifest exceeds the 1 MiB limit",
        );
    }
    let text = match std::str::from_utf8(&body) {
        Ok(t) => t,
        Err(_) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_utf8",
                "manifest is not UTF-8",
            )
        }
    };

    let manifests = match parse_multi_doc_yaml(text) {
        Ok(m) => m,
        Err(e) => {
            return error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "bad_manifest",
                &e.to_string(),
            )
        }
    };
    if manifests.is_empty() {
        return error_json(
            StatusCode::BAD_REQUEST,
            "empty_manifest",
            "manifest contains no documents",
        );
    }

    let recognizer = kr0ki_core::k8s_recognizer::KubernetesRecognizer::new();
    let edges = recognizer.recognize(&manifests);
    let lifted = kr0ki_core::sysml_lift::lift_edges(&edges);
    let relations: Vec<_> = match params.get("view") {
        Some(view) => {
            let kind = match kr0ki_core::sysml_lift::parse_view_kind_slug(view) {
                Some(kind) => kind,
                None => {
                    return error_json(
                        StatusCode::BAD_REQUEST,
                        "unknown_view_kind",
                        &format!("unrecognized view kind: {view}"),
                    )
                }
            };
            kr0ki_core::sysml_lift::group_by_view_kind(lifted)
                .into_iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, relations)| relations)
                .unwrap_or_default()
        }
        None => lifted.into_iter().map(|l| l.relation).collect(),
    };
    let d2 = kr0ki_core::sysml_render::to_d2(&relations);

    let output = params
        .get("output")
        .and_then(|v| OutputKind::from_param(v))
        .unwrap_or(OutputKind::Svg);

    match state.service.render(DiagramFormat::D2, output, &d2).await {
        Ok(r) => rendered_response(output, r),
        Err(e) => service_error_response(e),
    }
}

/// `POST /render/rust-source?output=svg|png[&view=...]` -- the Rust-source
/// arm (`PLAN-KR0KI-003.md`, `docs/PATTERNS-rust-source.md`): body is a
/// single Rust source file's text. `rust_recognizer::recognize_source`
/// parses it via `syn` into `iso_ir::{Node, Edge}` (box 1, already emitting
/// UfoRelation-named edge_types per the patterns doc's vocabulary table),
/// `rust_lift::lift_rust_edges` converts those into `OntologicalEdge`s (box
/// 3->4 bridge), `sysml_lift::lift_edges` lifts to `sysml_model::Relation`
/// (box 4, same as the Kubernetes arm), `sysml_render::to_d2` emits D2 text,
/// rendered through the same content-addressed cache every other
/// `/render/*` route uses.
/// Consume already-extracted evidence. This route never runs Cargo or rustc.
async fn render_rust_behavior(
    State(state): State<AppState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let request: kr0ki_core::rust_behavior::BehaviorRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(e) => return error_json(StatusCode::BAD_REQUEST, "bad_behavior_json", &e.to_string()),
    };
    let format = params
        .get("format")
        .map(String::as_str)
        .unwrap_or("svg")
        .to_owned();
    if !["svg", "png", "json", "d2", "mermaid", "sysml"].contains(&format.as_str()) {
        return error_json(
            StatusCode::BAD_REQUEST,
            "unknown_behavior_format",
            "expected svg, png, json, d2, mermaid, or sysml",
        );
    }
    let prepared = match tokio::task::spawn_blocking(move || {
        kr0ki_core::rust_behavior::prepare(request)
    })
    .await
    {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(e)) => {
            return error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_behavior",
                &e.to_string(),
            )
        }
        Err(_) => {
            return error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "behavior_worker_failed",
                "behavior worker failed",
            )
        }
    };
    match format.as_str() {
        "json" => Json(prepared).into_response(),
        "d2" => (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            prepared.d2,
        )
            .into_response(),
        "mermaid" => (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            prepared.mermaid,
        )
            .into_response(),
        "sysml" => (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            prepared.sysml,
        )
            .into_response(),
        _ => {
            let output = if format == "png" {
                OutputKind::Png
            } else {
                OutputKind::Svg
            };
            // Output kind is part of the model key; SVG and PNG cannot collide.
            match state
                .service
                .render_model(
                    &format!("rust-behavior-{format}"),
                    DiagramFormat::D2,
                    output,
                    &prepared.d2,
                    &prepared.content_hash,
                    kr0ki_core::rust_behavior::RULE_VERSION,
                )
                .await
            {
                Ok(rendered) => rendered_response(output, rendered),
                Err(e) => service_error_response(e),
            }
        }
    }
}

async fn render_rust_source(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
    body: Bytes,
) -> Response {
    if body.is_empty() {
        return error_json(
            StatusCode::BAD_REQUEST,
            "empty_source",
            "rust source body is empty",
        );
    }
    if body.len() > MAX_MANIFEST_BYTES {
        return error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "source_too_large",
            "rust source exceeds the 1 MiB limit",
        );
    }
    let source = match std::str::from_utf8(&body) {
        Ok(t) => t,
        Err(_) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_utf8",
                "source is not UTF-8",
            )
        }
    };

    let (_nodes, edges) = match kr0ki_core::rust_recognizer::recognize_source(source) {
        Ok(r) => r,
        Err(e) => {
            return error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "bad_rust_source",
                &e.to_string(),
            )
        }
    };

    let ontological = match kr0ki_core::rust_lift::lift_rust_edges(&edges) {
        Ok(edges) => edges,
        Err(e) => {
            return error_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unsupported_rust_relation",
                &e.to_string(),
            )
        }
    };
    let lifted = kr0ki_core::sysml_lift::lift_edges(&ontological);
    let relations: Vec<_> = match params.get("view") {
        Some(view) => {
            let kind = match kr0ki_core::sysml_lift::parse_view_kind_slug(view) {
                Some(kind) => kind,
                None => {
                    return error_json(
                        StatusCode::BAD_REQUEST,
                        "unknown_view_kind",
                        &format!("unrecognized view kind: {view}"),
                    )
                }
            };
            kr0ki_core::sysml_lift::group_by_view_kind(lifted)
                .into_iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, relations)| relations)
                .unwrap_or_default()
        }
        None => lifted.into_iter().map(|l| l.relation).collect(),
    };
    let d2 = kr0ki_core::sysml_render::to_d2(&relations);

    let output = params
        .get("output")
        .and_then(|v| OutputKind::from_param(v))
        .unwrap_or(OutputKind::Svg);

    match state.service.render(DiagramFormat::D2, output, &d2).await {
        Ok(r) => rendered_response(output, r),
        Err(e) => service_error_response(e),
    }
}

/// Split a multi-doc YAML manifest bundle (`---`-separated) into one
/// `serde_json::Value` per document, skipping empty/`null` documents (a
/// leading or trailing bare `---` produces one). Each document is
/// deserialized directly from the YAML `Deserializer` into `Value` — no
/// intermediate `serde_yaml::Value` — so nested numeric/string typing
/// matches what `k8s_recognizer` (built against real `kubectl get -o json`
/// shape) expects.
fn parse_multi_doc_yaml(text: &str) -> Result<Vec<serde_json::Value>, serde_yaml::Error> {
    use serde::Deserialize;
    serde_yaml::Deserializer::from_str(text)
        .map(serde_json::Value::deserialize)
        .collect::<Result<Vec<_>, _>>()
        .map(|docs| docs.into_iter().filter(|v| !v.is_null()).collect())
}

/// `POST /sysml/{validate,parse,symbols,summary}` — body is SysML v2 text; answered by the MCP sidecar. Read-only language
/// service: it does not know `satisfy` relations or short names (use the model routes for requirement graphs).
async fn sysml_tool(State(state): State<AppState>, tool: &'static str, body: Bytes) -> Response {
    use kr0ki_core::sysml_mcp::SysmlMcpError;
    let Some(client) = state.sysml_mcp.as_ref() else {
        return error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "sysml_mcp_not_configured",
            "set KR0KI_SYSML_MCP_URL to the SysML MCP sidecar (just sysml-mcp-up)",
        );
    };
    let Ok(source) = std::str::from_utf8(&body) else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "invalid_utf8",
            "SysML source must be UTF-8 text",
        );
    };
    match client.call_tool(tool, source).await {
        Ok(result) => Json(result).into_response(),
        Err(SysmlMcpError::TooLarge) => error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "sysml_source_too_large",
            "SysML source is limited to 256 KiB",
        ),
        Err(e @ (SysmlMcpError::Unavailable(_) | SysmlMcpError::Protocol(_))) => error_json(
            StatusCode::BAD_GATEWAY,
            "sysml_mcp_unavailable",
            &e.to_string(),
        ),
        Err(e) => error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sysml_mcp_error",
            &e.to_string(),
        ),
    }
}

#[derive(serde::Deserialize)]
struct SysmdSolveQuery {
    language: Option<String>,
}

/// `POST /sysmd/solve[?language=sysml|kerml|sysmd]` — body is model text; solved by the SysMD sidecar. Read-only: nothing is
/// stored in SysMD (the throwaway project and session are deleted). Ranges are widened outward, see `kr0ki_core::sysmd_client`.
async fn sysmd_solve(
    State(state): State<AppState>,
    Query(q): Query<SysmdSolveQuery>,
    body: Bytes,
) -> Response {
    use kr0ki_core::sysmd_client::{SysmdError, SysmdLanguage};
    let Some(client) = state.sysmd.as_ref() else {
        return error_json(
            StatusCode::SERVICE_UNAVAILABLE,
            "sysmd_not_configured",
            "set KR0KI_SYSMD_URL to the SysMD sidecar (just sysmd-up)",
        );
    };
    let language = match q
        .language
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("sysml") => SysmdLanguage::Sysml,
        Some("kerml") => SysmdLanguage::Kerml,
        Some("sysmd") => SysmdLanguage::Sysmd,
        Some(_) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_language",
                "language must be sysml, kerml or sysmd",
            )
        }
    };
    let Ok(code) = std::str::from_utf8(&body) else {
        return error_json(
            StatusCode::BAD_REQUEST,
            "invalid_utf8",
            "model text must be UTF-8",
        );
    };
    match client.solve(code, language).await {
        Ok(report) => Json(report).into_response(),
        Err(SysmdError::TooLarge) => error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "sysmd_source_too_large",
            "model text is limited to 256 KiB",
        ),
        Err(e @ (SysmdError::Unavailable(_) | SysmdError::Protocol(_))) => {
            error_json(StatusCode::BAD_GATEWAY, "sysmd_unavailable", &e.to_string())
        }
        Err(e) => error_json(StatusCode::BAD_GATEWAY, "sysmd_rejected", &e.to_string()),
    }
}

const MAX_BRAND_BYTES: u64 = 256 * 1024;

fn valid_brand_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Read and parse `<brand_dir>/<name>/brand.json`. The name is validated first, so it cannot escape the directory.
async fn load_brand(
    dir: &std::path::Path,
    name: &str,
) -> Result<kr0ki_svg::enhance::Brand, Box<Response>> {
    if !valid_brand_name(name) {
        return Err(Box::new(error_json(
            StatusCode::BAD_REQUEST,
            "bad_brand_name",
            "brand names are 1-40 characters of a-z, 0-9, '-' or '_'",
        )));
    }
    let path = dir.join(name).join("brand.json");
    let unknown = || {
        Box::new(error_json(
            StatusCode::NOT_FOUND,
            "unknown_brand",
            &format!("no brand package '{name}' (see GET /brand)"),
        ))
    };
    let meta = tokio::fs::metadata(&path).await.map_err(|_| unknown())?;
    if !meta.is_file() || meta.len() > MAX_BRAND_BYTES {
        return Err(unknown());
    }
    let text = tokio::fs::read_to_string(&path)
        .await
        .map_err(|_| unknown())?;
    serde_json::from_str(&text).map_err(|e| {
        Box::new(error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_brand",
            &format!("brand '{name}' is not a valid brand package: {e}"),
        ))
    })
}

/// `GET /brand` — names of the installed brand packages.
async fn list_brands(State(state): State<AppState>) -> Response {
    let mut names = Vec::new();
    if let Ok(mut rd) = tokio::fs::read_dir(&state.brand_dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if valid_brand_name(&name) && entry.path().join("brand.json").is_file() {
                names.push(name);
            }
        }
    }
    names.sort();
    Json(serde_json::json!({ "brands": names })).into_response()
}

fn rendered_response(output: OutputKind, r: Rendered) -> Response {
    let cache_hdr = match r.status {
        CacheStatus::Hit => "hit",
        CacheStatus::Miss => "miss",
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, output.content_type().to_string()),
            (
                header::HeaderName::from_static("x-kr0ki-cache"),
                cache_hdr.to_string(),
            ),
            (header::HeaderName::from_static("x-kr0ki-key"), r.key),
        ],
        r.bytes,
    )
        .into_response()
}

pub(crate) fn service_error_response(e: ServiceError) -> Response {
    match e {
        ServiceError::Render(RenderError::BadSource { body, .. }) => {
            error_json(StatusCode::UNPROCESSABLE_ENTITY, "bad_source", &body)
        }
        ServiceError::Render(RenderError::Unavailable(msg)) => {
            error_json(StatusCode::BAD_GATEWAY, "backend_unavailable", &msg)
        }
        ServiceError::Render(RenderError::Flatten(msg)) => {
            error_json(StatusCode::INTERNAL_SERVER_ERROR, "flatten_failed", &msg)
        }
        ServiceError::Render(RenderError::Busy(msg)) => {
            let mut response = error_json(StatusCode::SERVICE_UNAVAILABLE, "busy", &msg);
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, header::HeaderValue::from_static("10"));
            response
        }
        ServiceError::CacheIo(e) => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "cache_io",
            &e.to_string(),
        ),
    }
}

/// `GET /cache/{key}?output=svg|png` — serve a previously rendered artifact.
async fn cache_get(
    State(state): State<AppState>,
    Path(key): Path<String>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    if key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
        return error_json(
            StatusCode::BAD_REQUEST,
            "bad_key",
            "key must be 64 hex chars",
        );
    }
    let output = params
        .get("output")
        .and_then(|v| OutputKind::from_param(v))
        .unwrap_or(OutputKind::Svg);

    match state.service.cache().get(&key, output).await {
        Ok(Some(bytes)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, output.content_type())],
            bytes,
        )
            .into_response(),
        Ok(None) => error_json(
            StatusCode::NOT_FOUND,
            "not_found",
            "no artifact for that key",
        ),
        Err(e) => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "cache_io",
            &e.to_string(),
        ),
    }
}

pub(crate) fn error_json(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": code, "message": message })),
    )
        .into_response()
}

/// Extract request ID from request extensions (set by contract middleware).
/// Returns a default "unknown" if not present (shouldn't happen in normal flow).
pub(crate) fn error_json_with_id(
    status: StatusCode,
    code: &str,
    message: &str,
    request_id: &super::contract::RequestId,
) -> Response {
    (
        status,
        Json(super::contract::error_with_request_id(
            code, message, request_id,
        )),
    )
        .into_response()
}

// ---- /sparql*: the requirements graph as RDF in a per-request oxigraph store (PLAN-KR0KI-008 WP7) ----
const MAX_SPARQL_BODY_BYTES: usize = 4 * 1024 * 1024;
const SPARQL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(serde::Deserialize)]
struct SparqlRequest {
    graph: kr0ki_core::rdf_store::ReqGraph,
    #[serde(default)]
    query: String,
    #[serde(default, rename = "prefixDepth")]
    prefix_depth: Option<usize>,
}

/// Parse the body, build the store, and run `work` on a blocking thread under a deadline. Property-path queries can be
/// expensive; the deadline bounds the *response*, and the row/query/node caps in `rdf_store` bound the work.
async fn with_rdf_store<F>(body: Bytes, work: F) -> Response
where
    F: FnOnce(
            &kr0ki_core::rdf_store::RdfStore,
            &SparqlRequest,
        ) -> Result<serde_json::Value, kr0ki_core::rdf_store::RdfError>
        + Send
        + 'static,
{
    use kr0ki_core::rdf_store::{RdfError, RdfStore};
    if body.len() > MAX_SPARQL_BODY_BYTES {
        return error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "sparql_body_too_large",
            "request is limited to 4 MiB",
        );
    }
    let req: SparqlRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                &format!("expected {{graph, query}}: {e}"),
            )
        }
    };
    let job = tokio::task::spawn_blocking(move || {
        RdfStore::from_graph(&req.graph).and_then(|st| work(&st, &req))
    });
    match tokio::time::timeout(SPARQL_TIMEOUT, job).await {
        Err(_) => error_json(
            StatusCode::GATEWAY_TIMEOUT,
            "sparql_timeout",
            "query exceeded 10s",
        ),
        Ok(Err(e)) => error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sparql_task_failed",
            &e.to_string(),
        ),
        Ok(Ok(Ok(v))) => Json(v).into_response(),
        Ok(Ok(Err(e @ (RdfError::Parse(_) | RdfError::NotReadOnly | RdfError::QueryTooLarge)))) => {
            error_json(StatusCode::BAD_REQUEST, "invalid_sparql", &e.to_string())
        }
        Ok(Ok(Err(e @ RdfError::TooLarge(_)))) => error_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "graph_too_large",
            &e.to_string(),
        ),
        Ok(Ok(Err(e))) => error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sparql_error",
            &e.to_string(),
        ),
    }
}

/// `POST /sparql` `{graph, query}` -> SELECT rows or an ASK boolean. Read-only; the store is rebuilt per request.
async fn sparql_query(body: Bytes) -> Response {
    with_rdf_store(body, |st, req| st.query(&req.query)).await
}

/// `POST /sparql/shapes` `{graph}` -> the starter rule pack's violations (SHACL-style checks as SPARQL).
async fn sparql_shapes(body: Bytes) -> Response {
    with_rdf_store(body, |st, _| {
        st.check_shapes()
            .map(|r| serde_json::json!({ "shapes": r }))
    })
    .await
}

/// `POST /sparql/rollup` `{graph, prefixDepth?}` -> cost attribution summed by code (optionally folded by code prefix).
async fn sparql_rollup(body: Bytes) -> Response {
    with_rdf_store(body, |st, req| st.attribution_rollup(req.prefix_depth)).await
}

const MAX_REQUIREMENTS_EXPORT_BYTES: usize = 8 * 1024 * 1024;

/// `POST /requirements/export` — a `RequirementGraph` as JSON (the `graph` of a document returned by
/// `/requirements/import`, or a baseline read back from a project) in, a ReqIF XML document out. The inverse of
/// `/requirements/import`: import -> export -> import yields the same requirements.
async fn export_requirements(body: Bytes) -> Response {
    let graph: kr0ki_core::requirements::RequirementGraph = match serde_json::from_slice(&body) {
        Ok(g) => g,
        Err(e) => {
            return error_json(
                StatusCode::BAD_REQUEST,
                "invalid_requirement_graph",
                &format!("expected a RequirementGraph as JSON: {e}"),
            )
        }
    };
    match kr0ki_core::reqif_export::export_bundle_to_xml(&graph) {
        Ok(xml) => (
            [(header::CONTENT_TYPE, "application/reqif+xml; charset=utf-8")],
            xml,
        )
            .into_response(),
        Err(e) => error_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            "reqif_export_failed",
            &e.to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_renderer_asks_to_come_back_later() {
        let response = service_error_response(ServiceError::Render(RenderError::Busy("x".into())));
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().contains_key(header::RETRY_AFTER));
    }
}
