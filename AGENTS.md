# kr0ki — Agent Orientation

**What this is:** the cut-node in the b00tyverse graph between Kroki and b00t/systhread.
It renders diagrams from validated models. It does not model, and it does not invent
grammars. Everything upstream of kr0ki is `ufo-types`/`systhread`; everything downstream
is a CDN-cached artifact.

**Ecosystem home:** `PromptExecution/kr0ki` — upstream of `elasticdotventures/_b00t_#1177`.
**Parent PRD:** `docs/PRD-KR0KI-001-foundational.md`. **Ingestion plan:**
`docs/PLAN-KR0KI-002.md`. **Typed layer design note:** `docs/DESIGN-NOTE-typed-model-layer.md`.

---

## 0. Quick start (copy-paste)

```bash
just test          # unit + in-process HTTP (all pass)
just check         # fmt + clippy gate
just run           # binds 0.0.0.0:8787, logs hostname + docs URL
# visit http://<hostname>:8787/docs  ← live docgen from kr0ki's own source
```

Live render against the private, air-gapped kroki-compatible backend:
```bash
just test-live        # SVG template render
curl -X POST http://localhost:8787/render/graphviz?output=png \
  --data-binary "digraph { a -> b }" --output /tmp/test.png
```

---

## 1. Architecture — the five-box pipeline

kr0ki implements source recognizers, graph lifting, view selection, and the render
loop in the **five-box ingestion chain** (PLAN §2). Shared semantic types and
grammars remain upstream (`ufo-types`, `sysml-v2-parser`); model servers remain
external. Compiler behavior extraction is isolated under `tools/rust-behavior-extractor`.

```
Box 1 ──► Box 2 ──► Box 3 ──► Box 4 ──► Box 5
source   UFO       pattern   SysML v2  renderer
front-end semantic  recog-    constructs adapters
         graph      nizers    (viewpts)
```

| Box | What | Status | Blocked on |
|---|---|---|---|
| 1 | Source front-ends (SysML-v2 API client, Rust AST, k8s manifests, ReqIF) | **Partial** — `kr0ki-sysmlv2-client` reads *and writes* OMG-API servers; the k8s manifest and Rust-source front-ends are built (Box 3 recognizers); ReqIF import/export exist (`reqif_import`/`reqif_export`/`reqif_fetch`). Not built: dbt manifest, live databases | dbt `SysGraph` builder (upstream, `ufo-types`) |
| 2 | Canonical UFO-typed semantic graph | **Partial** — `ufo-types` ships the `SysGraph` container (`sysgraph` module); the SysML-v2 arm builds it (`ufo_graph.rs`). The dbt arm's builder (`PLAN-KR0KI-006` piece 1) is spec-only, not yet in `ufo-types` | dbt `SysGraph` builder (upstream, `ufo-types`) |
| 3 | Pattern recognizers (Kubernetes first) | **✅ Both arms shipped** — `k8s_recognizer.rs` (955 lines), wired into `kr0ki-server`'s routes, oracle-tested against real KubeDiagrams. Rust arm's recognizer (`rust_recognizer.rs`, `PLAN-KR0KI-003`) emits the full `UfoRelation` vocabulary (`has_part`/`flows_to`/`satisfies`/`requires`/`governed_by`, per `PATTERNS-rust-source.md`), including generic/blanket trait-impl bound tracking and `self`/`super`/`crate`/child-submodule path-qualified call resolution, both added 2026-09-29; wired end-to-end via the `rust_lift.rs` bridge and `POST /render/rust-source` — verified live against real Rust source. The AST-only route still defers method calls, type-qualified/trait-dispatch calls, and external module boundaries; the isolated compiler extractor handles these with compiler evidence (`PATTERNS-rust-source.md` §5) | Rust arm: method/trait-dispatch call resolution (needs type info, not just AST) |
| 4 | SysML v2 model constructs / view definitions | **Partial** — `ElementKind` (24), `Relation` (12), `SysmlViewKind` done; edges are lifted to `Relation`s (`sysml_lift.rs`) and rendered as D2/Mermaid (`sysml_render.rs`); model-authored `ViewDefinition`/`Expose` selection is implemented by the validated Rust behavior route | Box 2 + Box 3 |
| 5 | **Renderer adapters + HTTP service** | **✅ Implemented** — `kr0ki-core` + `kr0ki-server`: cache, auth, PNG, docgen, contract headers, `/model/*` read routes and the `/sync` write route | CDN tier (D5), artifact resolver (FR6) |

**Current implemented surface:**
- `kr0ki-core`: `RenderService` (cache + backend), `FsCache`, `HttpKrokiBackend`, `DiagramFormat` (26 companion-free Kroki formats), docgen (syn harvester + formatters), the recognizers (`k8s_recognizer`, `rust_recognizer`) and lifts (`ufo_graph`, `rust_lift`, `sysml_lift`, `sysml_render`), the requirements stack (`reqif_*`, `requirements_*`, `rule_eval`, `recompute`), and the write path (`sync_engine`, `digital_thread_sync`, `flexo_reqif_sync`)
- `kr0ki-server`: axum routes `/health`, `/formats`, `/render/{format}`, `/render/k8s-topology`, `/render/rust-source`, `POST /requirements/export` (RequirementGraph JSON → ReqIF XML, inverse of `/requirements/import`), `POST /model/projects/{id}/requirements` (write a RequirementGraph baseline into a SysML v2 project as RequirementUsage elements; idempotent), `/model/projects/{id}/sync` (write a `SysGraph`'s `dbt:` nodes into a SysML v2 project), `/api/catalog[?use_case=]`, `POST /api/catalog/suggest` (explained type ranking), `GET /ui/{session}/events` (SSE) + `POST /ui/{session}/navigate` (steer a playbook tab), `GET /brand` + `?brand=<name>` on SysML renders (identifier-driven SVG overlay, `kr0ki-svg::enhance`), `/cache/{key}`, `/docs*` (HTML/JSON/tomllm/rustdoc)
- `kr0ki-sysmlv2-client`: OMG-API REST client, `ModelSnapshot` with `content_hash`

---

## 2. Crate map

```
crates/
├── kr0ki-core/         # P0 render loop + docgen (NO model code)
│   ├── src/cache.rs     # SHA-256 content-addressed FsCache; OutputKind {Svg,Png}
│   ├── src/format.rs    # DiagramFormat enum (26 companion-free Kroki slugs, no Mermaid)
│   ├── src/render.rs    # RenderBackend trait; HttpKrokiBackend POST /{slug}/{output}
│   ├── src/native_render.rs # NativeFirstBackend: D2/Graphviz via `d2`/`dot` child processes, the rest via HttpKrokiBackend
│   ├── src/docgen/      # syn-based source harvester + formatters (json, tomllm, rustdoc, html)
│   ├── src/sync_engine.rs          # fetch -> diff -> commit into a SysML v2 project: branch head, stale-head check, 409/412 retry, diff_managed
│   ├── src/digital_thread_sync.rs  # SysGraph (dbt: nodes) -> project; flexo_reqif_sync.rs: ReqIF baseline <-> RequirementUsage elements
│   └── tests/           # template_render.rs (live), live_png.rs (live), conformance.rs (ignored)
├── kr0ki-server/        # axum HTTP service
│   ├── src/main.rs      # entrypoint; KR0KI_BIND, KR0KI_BACKEND_URL, KR0KI_AUTH_TOKEN env
│   ├── src/app.rs       # router: health, formats, render, /model/*, requirements, cache; auth (`/health` exempt) + contract middleware
│   ├── src/contract.rs  # X-Kr0ki-Contract / X-Kr0ki-Request-Id headers on every response
│   ├── src/docs.rs      # /docs, /docs/api.json, /docs/api.tomllm, /docs/api.rustdoc
│   └── tests/http.rs    # in-process HTTP tests (no backend needed)
├── kr0ki-svg/           # browser/WASM SVG enrichment + constraint layout (fdg-sim); see docs/DESIGN-NOTE-svg-layout-solver.md
└── kr0ki-sysmlv2-client/# OMG Systems Modeling API client
    ├── src/lib.rs       # Client, Project, Commit, Branch, Element, Relationship, ModelSnapshot
    └── tests/live.rs    # env-gated live test vs real OMG-API server
```

---

## 3. Environment / config

| Env var | Default | Purpose |
|---|---|---|
| `KR0KI_BIND` | `0.0.0.0:8787` | TCP listen address |
| `KR0KI_BACKEND_URL` | `http://127.0.0.1:8010` in dev; `http://127.0.0.1:8000` in the pod | Private kroki-compatible backend; never point production at the public Kroki service |
| `KR0KI_NATIVE_RENDER` | on | Draw D2 and Graphviz with the installed `d2`/`dot` instead of Kroki; `0`/`false`/`off`/`no` disables. See `docs/OPERATIONS.md` §3a |
| `KR0KI_D2_BIN` / `KR0KI_DOT_BIN` | first on `PATH` | The native programs (`d2` 0.10 or newer) |
| `KR0KI_CACHE_DIR` | `./.kr0ki-cache` | Filesystem cache root |
| `KR0KI_AUTH_TOKEN` | unset | If set, require `Authorization: Bearer <token>` on all routes except `/health` |
| `KR0KI_PUBLIC_URL` / `KR0KI_AGENT_PUBLIC_URL` | loopback `:8787` / `:8789` | Where the server / StoryB00k agent are reached from a browser, `tests/functional`, and the Vite dev proxy. Put LAN/remote addresses in the gitignored `.env` (copy `.env.example`); `just` loads `.env` automatically. Never hard-code a machine address in tracked files |
| `KR0KI_BRAND_DIR` | `./brand` | Brand packages: `<dir>/<name>/brand.json` (see `brand/example`, a placeholder) |
| `KR0KI_TEST_BACKEND` | unset | Live render test backend; use the local/private kroki-compatible service |
| `KR0KI_SYSMLV2_BASE_URL` | unset | Live SysML-v2 client test target (`just sysml-api-up` serves one on `127.0.0.1:9000`; `just test-live-sysml`) |
| `OPENAI_API_URL` | (in `.env`) | The agent's / `/health`'s LLM. Boot default is Qwen3.8 NEO-CODER + mmproj (vision) on `127.0.0.1:8002/v1` via `deploy/systemd/b00t-hive-inference-heretic-neo-coder.service`; Qwen3.6 units are disabled |
| `KR0KI_IDENTITIES_FILE` | unset | Per-identity bearer tokens (stored as SHA-256) and capability grants (`render`, `model.read`, `model.commit`, `assurance.read`, `assurance.propose`, `assurance.verify`, `audit.read`, `ui.steer`, `admin`). When set it **replaces** the shared `KR0KI_AUTH_TOKEN`; every route is classified in `kr0ki-server/src/gateway.rs` and an unclassified route needs `admin`. A tool's visibility or annotations are never what enforces anything |
| `KR0KI_PUBLIC_UI` | unset (off) | `1`/`true`: serve the static `/playbook` UI **without a token** (a browser navigation cannot send an `Authorization` header, so with per-identity grants on the page could not otherwise load). GET only, exact static routes only (`gateway::PUBLIC_UI_PATTERNS`); every data route still needs a token. Enter the token under Playb00k Setup (kept in `sessionStorage` only). Other Playb00k tabs still call the server without a token, so with grants on they need an `anonymous`-style open server or will show auth errors; the **Assurance** tab sends the token |
| `KR0KI_AUDIT_FILE` | `./.kr0ki-audit/audit.jsonl` when identities are set | Hash-chained, append-only audit log (one record per invocation, permitted or denied). If a record cannot be written the request is refused (503) |
| `KR0KI_ASSURANCE_BASELINE` / `KR0KI_REPO_ROOT` / `KR0KI_EVIDENCE_DIR` / `KR0KI_ASSURANCE_PREFIX` | `docs/assurance/kr0ki.assurance.toml` / `.` / `./.kr0ki-evidence` / `kr0ki:assurance:` | Enable `/assurance/*` (the assurance thread) and where its baseline, repository and evidence live |
| `KR0KI_SYSMD_URL` | unset | SysMD constraint-solver sidecar (`containers/kr0ki-sysmd`, `127.0.0.1:8081`, `just sysmd-image` then `just sysmd-up`); enables `POST /sysmd/solve` (MCP `solve_constraints`) and the `sysmd` health check. See `docs/SYSMD-SIDECAR.md` |
| `KR0KI_SYSML_MCP_URL` | unset | SysML v2 MCP sidecar (`containers/kr0ki-sysml-mcp`, `127.0.0.1:8790`); enables `/sysml/{validate,parse,symbols,summary}` and the `sysml_mcp` health check |

---

## 4. What NOT to build here (scope guardrails)

These are **upstream or sibling concerns** — build them in their proper crates:

- **Typed model layer** → `ufo-types` (D3 resolved: kr0ki consumes, does not host)
- **SysML v2 parser** → `sysml-v2-parser` crate (consumed as dev-dependency for conformance)
- **Kubernetes recognizer** → starts in `PATTERNS-kubernetes.md`, probably a new crate
- **Isometric renderer** → `systhread-core` (call it, don't port it); `kr0ki-svg`'s 2D force layout is the only layout code kr0ki hosts, and only because it must run client-side in WASM
- **Raster → diagram-as-code ingestion** → its own crate (`kr0ki-raster-ingest`, proposed) per [`docs/PLAN-KR0KI-007-raster-to-diagram-as-code.md`](docs/PLAN-KR0KI-007-raster-to-diagram-as-code.md), not `kr0ki-svg`
- **Comic engine / joke renderer** → `kroki-b00t` (downstream leaf, not core)
- **CDN / edge caching** → infrastructure / Cloudflare R2 (D5)
- **Graph reasoning / SHACL** → `ledgrrr`

---

## 5. Docgen / mdb00k capability (new)

`kr0ki-core/src/docgen/` is a clean-room implementation of the b00t `docgen.rs` pattern.
It uses `syn` (not `codebase-memory-mcp`) to harvest Rust source and formats output
matching b00t conventions so downstream tooling consumes it without translation.

**Endpoints:**
- `GET /docs` — HTML with dark/light mode, symbol index, diagram example
- `GET /docs/api.json` — JSON array of `Symbol` structs
- `GET /docs/api.tomllm` — `.tomllm` with `b00t:map v1` trailer
- `GET /docs/api.rustdoc` — rustdoc-style `///` blocks

The HTML includes a **live diagram example** — the b00t-stack-orchestration D2 template
with copy-paste curl command. When kr0ki is running, `/docs` is self-documenting.

---

## 6. Test discipline

- **Unit tests** in each crate (`cargo test --workspace`) — must pass
- **Live tests** are `#[ignore]` — require env vars (`KR0KI_TEST_BACKEND`, `KR0KI_SYSMLV2_BASE_URL`)
- **HTTP tests** in `kr0ki-server/tests/http.rs` — run against stub backend, no network
- **Template render test** — `tests/template_render.rs` renders `templates/b00t-stack-orchestration.d2` live
- **PNG live test** — `tests/live_png.rs` verifies byte-identical cache hits for PNG
- **Conformance** — `tests/conformance.rs` gates SysML-v2 handling (ignored, Phase 1)

Run the gate:
```bash
just check         # fmt + clippy
just test          # workspace unit tests
just test-live     # live SVG render
just test-live-png # live PNG render
just test-live-native # real d2/dot, no Kroki
```

---

## 7. Sharp corners & tribal knowledge

🤓 **D2 PNG does not exist.** Kroki returns 400 for `POST /d2/png`. GraphViz/PlantUML
support PNG; D2 does not. The `OutputKind::Png` plumbing is correct — it's a Kroki/D2
upstream limitation.

🤓 **Mermaid is companion-only.** `DiagramFormat::ALL` excludes Mermaid because Kroki's
Mermaid renderer requires a companion (puppeteer/Chrome). kr0ki only advertises the 26
standalone formats.

🤓 **Cache key must include output kind.** Same D2 source → SVG and PNG must have
different cache keys (already implemented — `cache_key()` hashes `(format, output, source)`).

🤓 **Docgen workspace root detection walks up** looking for `Cargo.toml` containing
`[workspace]`. If kr0ki is vendored into another workspace, this may need adjustment.

🤓 **b00t MCP bridge was down during initial build** (`bad handshake`). If `b00t whoami`
fails with handshake errors, it's an external MCP transport issue — not a kr0ki bug.
Use direct HTTP or `b00t-cli` instead.

🤓 **@assistant-ui/vue comes from npm now (`^0.0.9`), not from a submodule.** The
`elasticdotventures/assistant-ui` fork submodule was dropped 2026-12-22 (G-049): the
fork's upstream PR landed and the package was published to npm with the full contract
surface (`AuiProvider`, `AuiConfig`, `useAui`, `useAuiState`, `useAuiEvent`), so
playbook depends on the registry package directly — no vendored build step, no
`just build-assistant-ui-vue`. The contract test
(`src/components/__tests__/assistant-ui-vendor.test.js`) is unchanged and now runs in
CI. Historical references to the submodule in `docs/` plans/ADRs and `.b00t/` task
notes are records of that era and stay as-is.

🤓 **The OMG pilot server is strictly typed (found live, 2026-10-02).** It answers HTTP 500 to an unknown
`@type` and *silently drops unknown fields*. Consequences already handled: sync markers go in both `identifier`
and the standard `aliasIds`; the diff compares only fields the server returned when `identifier` is missing;
`text` on a `RequirementUsage` is a list of strings; rule documents are accepted as `TextualRepresentation`
(`language: "rego"`, `body`) as well as the custom `RuleDocument`; and the full ReqIF graph (provenance, relations,
evidence) cannot be read back from it, which `fetch_requirement_baseline` reports as an error rather than inventing
data. Its commit list is in **id order, not newest-first**: always resolve the branch head (`resolve_head`).
Services: `just services-install` (boot units), `just sysml-api-up` (pilot + postgres; build it once with
`~/.local/share/kr0ki/sysml-api/build.sh`, JDK 11, run alone, never beside cargo builds).

🤓 **Requirements graph over SPARQL.** `POST /sparql`, `/sparql/shapes`, `/sparql/rollup` take the playbook's
`buildRequirementGraph` JSON and answer from a per-request in-memory oxigraph store (`rdf_store.rs`). Cost is an
attribution code + share, never money. The `md-5`/`sha1` pins to 0.10 in `Cargo.lock` are deliberate (oxigraph's
spareval needs one `digest` major); a blanket `cargo update` can break the build.

🚩 **Auth is FR7 minimal** — single shared bearer token via env var. No OAuth, no JWT,
no per-key rate limiting. Suitable for localhost/trusted-proxy only until D4/D5 land.

---

## 8. b00t interface (NFR5)

kr0ki exposes a service surface; agent interaction should go through b00t conventions:
- `b00t task add "kr0ki: <desc>"` — track work
- `b00t lfmf kr0ki "<lesson>"` — memoize tribal knowledge
- `just <recipe>` — preferred over raw commands
- Datum registration: `templates/datum.template.toml` is the copy-paste template for
  submitting to `elasticdotventures/_b00t_`

Long-term: a `kr0ki.mcp.toml` datum or vendored `kroki-mcp` server for MCP-native
render calls. P0 uses direct HTTP.

## 8b. Delegation: always use Qwen3.8 via pi

Errands (reviews, drafts, test scaffolding, summaries, fact checks) are **always delegated** to the local Qwen3.8
NEO-CODER through pi: `scripts/delegate-qwen38.sh` / `just delegate`. Read-only by default; `--tools` only in a throwaway
worktree. The output is a first-pass lead: triage it, verify against source, run the tests. Never delegate the
verification itself. Full pattern, exit codes and gotchas (`< /dev/null`, `127.0.0.1`): `docs/PATTERN-pi-subagents.md`.

## 8a. Agent communications and infrastructure squawks

Agent-to-agent work is migrating to A2A semantics over NATS JetStream. NATS is the
internal durable transport; A2A supplies the agent identity, capability, task,
context, acknowledgement, and lifecycle envelope. This is an internal NATS
adaptation, not a claim that raw NATS subjects are HTTP A2A wire-compatible. The
HTTP Agent Card/API bridge remains a later edge concern.

Every agent MUST register before doing shared or infrastructure work and MUST renew
its lease/heartbeat. Registration includes a stable `agent_id`, host, process or
session identifier, protocol version, capabilities, and the subjects it consumes.
An agent that cannot register MUST remain read-only and report the condition.

The durable stream is `B00T_A2A` with the following subject contract:

| Subject | Purpose |
|---|---|
| `a2a.v1.registry.register` | Agent Card and capability registration |
| `a2a.v1.registry.heartbeat` | Lease renewal; stale agents are not routable |
| `a2a.v1.registry.leave` | Graceful deregistration |
| `a2a.v1.msg.<agent_id>` | Point-to-point A2A messages/tasks |
| `a2a.v1.task.<task_id>.events` | Durable task lifecycle events |
| `a2a.v1.ack.<correlation_id>` | Transport and agent-level acknowledgements |
| `a2a.v1.squawk.infra` | Common infrastructure activity/audit channel |
| `a2a.v1.audit.>` | Immutable raw traffic for later emergence analysis |

Infrastructure changes MUST squawk `PREPARE`, `START`, `COMPLETE`, `FAIL`, or
`CANCEL` to `a2a.v1.squawk.infra`. Each event carries `event_id`,
`correlation_id`, `agent_id`, host, action, scope, reason, risk/approval state,
UTC timestamp, repository and git SHA, the `just`/b00t recipe or command, and a
redacted result. Never put credentials, tokens, or private keys in a message.
Other agents and the historian should consume this channel with durable consumers;
it is the shared operational “squawk” log, not an ephemeral chat room.

Use JetStream publish acknowledgements plus explicit consumer acknowledgements.
Set a durable consumer, bounded redelivery (`MaxDeliver`), an acknowledgement
deadline (`AckWait`), and a deduplication id (`Nats-Msg-Id` = `event_id`). A
transport ACK only means NATS accepted the event; the sender must separately wait
for an agent/task ACK and report timeout or failure. Handlers must be idempotent by
`event_id`/`correlation_id`.

During migration, `b00t agent` Redis messaging is a compatibility bridge only. Do
not add new Redis-only protocols. Configure NATS with `NATS_URL` (use the private
tailnet/service address for remote hosts such as fung1), and use `just`/b00t
wrappers so registration, squawks, and historian capture are automatic. If a
message is accepted but no agent ACK arrives, verify that the peer is registered,
has a live heartbeat, and owns a durable consumer; do not infer that delivery means
the remote Codex is online.

Migration stages and acceptance criteria are recorded in
`docs/DESIGN-NOTE-a2a-nats-durable.md`.

---

## 9. Open decisions (not kr0ki's to make)

| Decision | What | Status |
|---|---|---|
| D1 | `sysml-derive` posture (extend/wrap/re-export) for `UfoStereotype` types | Blocks authoring path; read path unblocked |
| D3 | Typed layer lives in `ufo-types` — kr0ki consumes, does not host | ✅ Resolved 2026-09-05 |
| D4 | DNS provisioning (`kr0ki.b00t.promptexecution.com`) | Infra-owned |
| D5 | CDN tier (Cloudflare R2 + Workers) | Infra-owned |
| D6 | Vocabulary (OMG terms verbatim, "projection" banned) | ✅ Resolved 2026-09-05, `VOCABULARY.md` |

---

<!-- b00t:map v1
summary: kr0ki agent orientation — ecosystem context, crate map, scope guardrails, docgen
tags: kr0ki, b00t, agent, orientation, docgen, render, sysml, ufo-types
tier: frontier
cmds: just test, just check, just run, just test-live, just test-live-png
complexity: 7
-->

## Rust behavior evidence (PLAN-KR0KI-009)

`kr0ki-behavior` owns versioned source facts and a shared state-machine runtime.
The separate pinned compiler adapter emits evidence consumed by
`POST /render/rust-behavior`; HTTP never invokes Cargo or rustc. See
`docs/behavioral-docgen.md` for validation levels, resource limits, and
`just docgen-image`, `just docgen-self-test`, `just docgen-artifacts`.
