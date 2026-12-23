# b00t ⇄ kr0ki Integration Core Implementation Plan (rev 2)

> **For agentic workers:** this plan is executed by the pi harness driving the local NEO-CODER (`scripts/delegate-qwen38.sh`), not by a Claude sub-agent. The protocol below replaces superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One typed, backend-agnostic graph surface in kr0ki that holds requirements and b00t's ontology side by side in a persistent store, validates against shapes, and saves and exports named views.

**Architecture:** A `GraphBackend` trait (liberal in what it accepts, deterministic in what it emits) with two implementations: the existing in-memory Oxigraph, and a client for the prebuilt Oxigraph server container (persistent, RocksDB inside the image, so nothing is compiled here). Ontology terms are zero-sized marker types declared by a `macro_rules!` DSL; typed goals lower to SPARQL the way rustc lowers traits to logic (`~/.b00t/learn/rustc-lowering-to-logic.md`); shapes are `ufo_types::satisfies::Satisfies<ShapeSpec>` impls with the three-valued `Disposition`, cross-checked against their lowered SPARQL form.

**Tech Stack:** Rust (`oxigraph 0.5` default-features=false for the embedded backend, `reqwest 0.12` rustls already in the workspace, `ufo-types` rev `1846e6f` already a dependency, `macro_rules!`), Podman, `ghcr.io/oxigraph/oxigraph` (linux/amd64 and linux/arm64 confirmed from the registry manifest), bash, pi + NEO-CODER on `127.0.0.1:8002`.

**Spec:** none standalone. Decisions come from the 2026-10-18 conversation plus `docs/PLAN-KR0KI-008-sysmlv2-projects-requirements.md` (D1, D3), `docs/evaluations/EVAL-rdf-stores-2026-10-01.md`, `docs/DESIGN-NOTE-a2a-nats-durable.md`, `docs/PATTERN-pi-subagents.md`, and these b00t patterns being adapted rather than reinvented: `DatumStore` + `DatumQuery` (`b00t-cli/src/datum_store.rs`: swappable backends, `#[must_use]` goal builder, Postel's-Law comment at `validate_references`), `Satisfies<C>`/`Disposition`/`SatisfiesResult` (`ufo-types/src/satisfies.rs`), and the trait-object layout skill (`_b00t_/rust-trait-object-layout.skill.tomllm`).

## Global Constraints

- **Static dispatch.** `GraphBackend` methods return `impl Future<Output = …> + Send` (not `dyn`). The server selects a backend with a two-variant enum that delegates. No `Box<dyn GraphBackend>`.
- SPARQL stays read-only: only `SELECT` and `ASK` are ever sent through `select`/`ask`. Caps: `MAX_QUERY_BYTES = 16 * 1024`, `MAX_ROWS = 10_000`, `MAX_NODES = 50_000`, `MAX_DOC_BYTES = 4 * 1024 * 1024`.
- `SERVICE` (federation) must never make a network call from either backend.
- Existing `/sparql*` routes and `rdf_store::RdfStore` keep their behaviour; new code is additive.
- Cost stays an attribution code and share, never money (PLAN-008 D3).
- New HTTP routes are listed in `gateway::ROUTES` (unlisted ones require `admin`): reads `model.read`, writes `model.commit`.
- The Oxigraph container binds `127.0.0.1` only and is pinned by digest; kr0ki is its only client. Reader/writer separation is deferred.
- Every implementation edit is made by NEO-CODER through pi. No fallback to any other model provider (grievance G-018). If `/health` is not 200 or `nvidia-smi -L` fails, stop and report.
- At most **2** pi processes at once and **1** `cargo` at a time. NEO-CODER runs `-np 1`, so concurrent requests queue.
- Errand prompts are about 3k tokens or less and carry every fact they need. Pi never runs `podman`. Pi may run `cargo check -p <crate>` and `cargo test -p <crate> <filter>` for compile feedback, but only with `CARGO_TARGET_DIR=/home/brianh/promptexecution/kr0ki/target` (one shared target directory, so cargo's own build lock keeps it to one build at a time). Claude runs every gate, every container and every live test independently. (Amended during T0: blind edits plus a Claude-only compile loop would multiply slow neo-coder rounds.)
- Containers started on this node need `--memory` (and `--memory-swap`) or the `b00t-limits-hook` rejects them (verified in T0; this is also why `b00t-hive-inference-qwen36-35b-a3b-llamacpp.service` failed at boot).
- Verification is never delegated. NEO-CODER findings are leads, triaged by Claude against the source.
- Nothing is pushed or opened as a PR without the user's confirmation.

## Review Focus

Each line is pinned by a named test in the owning task.

1. A graph or predicate IRI containing `>`, a space or a quote must be refused before it reaches any query text (T1, T2).
2. A document that fails to parse midway must leave the store unchanged, on both backends (T1, T3).
3. `SERVICE <http://127.0.0.1:1/>` must not make a network call (T1, T3).
4. The Oxigraph container being down must surface as `GraphError::Unavailable` within the timeout, never as a hang or a panic (T3).
5. A saved-view id such as `../x`, `A`, `""` or 64+ characters must not reach the filesystem, and CSV export of a cell with a comma, quote, newline or leading `=`, `+`, `-`, `@` must be quoted and neutralised (T5, T8).

## Execution Protocol

Branch `feat/b00t-integration-core` from `main`. Task `N` runs in `git worktree add .worktrees/int-tN -b int/tN feat/b00t-integration-core`.

For each task:

1. **Errand.** Claude writes `errands/tN.md` (this task's text plus the signatures it consumes) and runs `scripts/delegate-qwen38.sh --tools -C .worktrees/int-tN -t 900 -f errands/tN.md -o errands/tN.out`. Preflight: `/health` is 200 and `nvidia-smi -L` exits 0.
2. **Gate (Claude, deterministic).** Each prints PASS: `git diff --name-only` is a subset of the task's `Files:`; `cargo fmt --all -- --check` exits 0; `cargo clippy -p <crate> --all-targets -- -D warnings` exits 0; the task's named tests exist and pass; previously passing tests in that crate still pass.
3. **Adversarial review (fresh context, twice).** Two new `delegate-qwen38.sh` calls, no `--tools`, no history, each given only the acceptance text and `git diff`: a *Challenger* ("find defects: wrong behaviour, missing test, unsafe input; cite file:line; no praise") and a *Spec-mapper* ("for each acceptance bullet quote the diff line that implements it, or say NONE").
4. **Triage.** Claude checks each finding against the source and logs `valid | invalid | duplicate` with evidence in `docs/superpowers/plans/2026-10-18-b00t-kr0ki-integration-core.evidence.md`.
5. **Fix loop.** Valid findings go to a *new* errand (finding plus the file region only), then back to step 2. Maximum 3 rounds per task, then stop and ask the user.
6. **Merge the task** into `feat/b00t-integration-core` with `--no-ff` when the gate passes and no valid finding is open.

**Schedule (max 2 at once):** A: T1 ∥ T6. B: T2 ∥ T7. C: T3 ∥ T4. D: T5. E: T8. No time estimate is given; T0 measures real build and test times.

## File Structure

| File | Responsibility | Tasks |
|---|---|---|
| `crates/kr0ki-core/src/graph/{mod,types,mem}.rs` | `Iri`, `Term`, `Format`, `Rows`, `GraphError`, `Select`/`Ask`, `GraphBackend`, `MemBackend`, shared contract test | T1 |
| `crates/kr0ki-core/src/graph/{ontology,goal}.rs` | `ontology!`/`align!` macros, vocabularies (`req`, `b00t`), `GoalBuilder`, lowering | T2 |
| `crates/kr0ki-core/src/graph/http.rs`, `examples/graph_bench.rs` | `OxigraphHttp` backend, latency harness | T3 |
| `crates/kr0ki-core/src/graph/shapes.rs` | the five shapes as `Satisfies<ShapeSpec>` plus lowered queries | T4 |
| `crates/kr0ki-core/src/graph/saved_view.rs` | file-backed saved graph views | T5 |
| `scripts/b00t-discover.sh`, `scripts/tests/b00t-discover.test.sh`, `scripts/delegate-qwen38.sh` | read-only b00t discovery for pi | T6 |
| `scripts/oxigraph-up.sh`, `justfile` | pinned Oxigraph container lifecycle | T7 |
| `crates/kr0ki-server/src/{graph_routes,app,gateway}.rs`, `tests/graph_routes.rs` | `/graph*` and `/views*` routes | T8 |

---

### Task 0: Baseline, pin, preflight (Claude only)

**Files:** Create `docs/superpowers/plans/2026-10-18-b00t-kr0ki-integration-core.evidence.md`.

- [ ] **Step 1:** `git switch -c feat/b00t-integration-core main`, add this plan, commit.
- [ ] **Step 2:** Run `time cargo test -p kr0ki-core -p kr0ki-server`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`. Record verbatim counts and wall time as the baseline.
- [ ] **Step 2b (optional, only if beneficial):** if the Step 2 wall time makes the review loops impractical, repeat the `kr0ki-core` test build twice with a local, uncommitted `.cargo/config.toml` (mold linker + sccache wrapper, copied from `~/.b00t/.cargo/config.toml`; both are installed) and record cold and warm times next to the baseline. Keep the file only if the warm time is measurably lower; otherwise delete it. No `xtask`, `cargo-make` or other build tool is added; tasks stay `just` recipes.
- [ ] **Step 3:** Resolve `ghcr.io/oxigraph/oxigraph:<latest semver tag>` to an `@sha256` digest via the registry API; `podman pull` it by digest; record `podman run --rm <digest> --help` and the `serve` subcommand help verbatim. Confirm the `/query`, `/store` and `/update` endpoint names before T3 relies on them.
- [ ] **Step 4:** `scripts/delegate-qwen38.sh "Reply with the single word OK"` exits 0 with `OK`.
- [ ] **Step 5:** Commit the evidence file.

### Task 1: Graph core types, `GraphBackend`, `MemBackend`

**Files:** Create `crates/kr0ki-core/src/graph/{mod,types,mem}.rs`; Modify `crates/kr0ki-core/src/lib.rs` (`pub mod graph;`) and `crates/kr0ki-core/src/rdf_store.rs` (one `pub(crate) fn into_store(self) -> oxigraph::store::Store` accessor and nothing else, so `MemBackend::from_req_graph` can reuse `RdfStore::from_graph`). Also `crates/kr0ki-core/Cargo.toml` and `Cargo.lock`: add `spargebra = "0.4"` (already in the lockfile at 0.4.7 as Oxigraph's own parser; `oxigraph::sparql::Query` is deprecated, and `spargebra::Query` gives the query form without text heuristics). Amended during T1: a text-based form check passed `PREFIX … CONSTRUCT …` as a SELECT.

**Interfaces:**
- Produces:
  ```rust
  pub struct Iri(/* validated */);            // Iri::new(&str) -> Result<Iri, GraphError>; absolute; rejects whitespace and < > " { } | \ ^ `
  pub enum Term { Iri(Iri), Blank(String), Literal { value: String, datatype: Option<Iri>, lang: Option<String> } }
  pub enum Format { Turtle, NTriples }       // Format::from_media_type(&str) -> Option<Format>
  pub struct Rows { pub vars: Vec<String>, pub rows: Vec<Vec<Option<Term>>>, pub truncated: bool }  // Rows::to_sparql_json() -> serde_json::Value, same shape as RdfStore::query
  pub enum GraphError { BadIri(String), BadDocument(String), TooLarge { what: &'static str, limit: usize }, NotReadOnly, Query(String), Unavailable(String), Backend(String) }
  pub struct Select(String); pub struct Ask(String);   // only via Select::parse(&str) / Ask::parse(&str): size cap, SELECT/ASK only
  pub trait GraphBackend: Send + Sync {
      fn load(&self, graph: &Iri, format: Format, body: &[u8]) -> impl Future<Output = Result<usize, GraphError>> + Send;
      fn select(&self, q: &Select) -> impl Future<Output = Result<Rows, GraphError>> + Send;
      fn ask(&self, q: &Ask) -> impl Future<Output = Result<bool, GraphError>> + Send;
      fn export(&self, graph: Option<&Iri>) -> impl Future<Output = Result<String, GraphError>> + Send; // sorted N-Triples; None = default graph
      fn graphs(&self) -> impl Future<Output = Result<Vec<Iri>, GraphError>> + Send;                      // sorted
  }
  pub struct MemBackend { /* wraps oxigraph::store::Store */ }  // MemBackend::new(), MemBackend::from_req_graph(&ReqGraph)
  #[cfg(test)] pub async fn backend_contract<B: GraphBackend>(b: &B);  // the shared behaviour spec every backend must pass
  ```
  Postel's Law lives in the types: inputs are accepted liberally (`from_media_type` ignores case and `; charset=…`; documents may carry a BOM or CRLF) and normalised; outputs are conservative (sorted, deterministic, capped).

- [ ] **Step 1: Write the failing tests** (in `mem.rs`, calling `backend_contract(&MemBackend::new())` plus these):
  - `iri_rejects_injection`: `Iri::new("urn:x> . DROP")`, `""` and `"has space"` give `GraphError::BadIri`.
  - `media_types_are_read_liberally`: `Format::from_media_type("TEXT/Turtle; charset=UTF-8") == Some(Format::Turtle)`; `"application/n-triples"` gives `NTriples`; `"image/png"` gives `None`.
  - `load_goes_to_a_named_graph_and_is_atomic`: valid Turtle returns its triple count and shows only under `GRAPH <g>`; Turtle with a malformed second statement gives `BadDocument` and `graphs()` / triple count are unchanged; a BOM + CRLF document loads; `MAX_DOC_BYTES + 1` gives `TooLarge`.
  - `export_is_deterministic`: two exports of one graph are byte-equal and sorted; export then load into a fresh `MemBackend` yields the same triple count.
  - `select_and_ask_parse_only_read_queries`: `Select::parse("CONSTRUCT …")` gives `NotReadOnly`; `"SELEC"` gives `Query`; 16 KiB + 1 gives `TooLarge`.
  - `service_federation_makes_no_network_call`: a `SERVICE <http://127.0.0.1:1/>` select returns `Err(GraphError::Query(_))` in under 2 seconds.
  - `a_requirements_graph_is_queryable_in_the_default_graph`: `from_req_graph` of the existing `rdf_store` test graph answers `SELECT ?s WHERE { ?s a <urn:kr0ki:req#Requirement> }` with 3 rows.
- [ ] **Step 2:** `cargo test -p kr0ki-core graph::`; expect FAIL.
- [ ] **Step 3:** Implement. Reuse the node and row caps and `term_json` logic from `rdf_store.rs`; parse the whole document into quads before inserting any. If the pinned Oxigraph does not already refuse `SERVICE`, install an always-erroring service handler (use the API of the pinned version).
- [ ] **Step 4:** Same command; all new tests pass and `cargo test -p kr0ki-core rdf_store` still passes unchanged.
- [ ] **Step 5:** Commit `feat(graph): GraphBackend, typed terms, MemBackend`.

### Task 2: Ontology macro, typed goals, lowering

**Files:** Create `crates/kr0ki-core/src/graph/ontology.rs`, `crates/kr0ki-core/src/graph/goal.rs`; Modify `graph/mod.rs`.

**Interfaces:**
- Consumes: `Iri`, `Select`, `Ask`, `GraphError` (T1).
- Produces:
  ```rust
  pub trait Class    { const IRI: &'static str; }
  pub trait Property { type Domain: Class; type Range: Class; const IRI: &'static str; }
  macro_rules! ontology { (mod $m:ident, ns = $ns:literal; $(class $c:ident;)* $(prop $p:ident : $d:ident -> $r:ident;)*) => { … } }
  macro_rules! align    { ($a:path == $b:path) => { … } }       // registers an owl:equivalentProperty pair
  pub mod req  { /* Requirement; DerivedFrom, DependsOn, SatisfiedBy … : Requirement -> Requirement */ }   // ns "urn:kr0ki:req#"
  pub mod b00t { /* Datum; DependsOn: Datum -> Datum */ }                                                     // ns B00T_NS
  pub const B00T_NS: &str = "http://b00t.promptexecution.com/ontology#";
  pub fn alignments() -> &'static [(&'static str, &'static str)];     // from align!, the single source of truth
  pub fn alignment_turtle() -> String;                                 // owl:equivalentProperty triples, sorted
  pub struct Var<C: Class>(&'static str);
  #[must_use = "call .select(..) or .ask()"] pub struct GoalBuilder { /* conjunction only */ }
  impl GoalBuilder {
      pub fn new() -> Self;
      pub fn is<C: Class>(self, v: &Var<C>) -> Self;
      pub fn has<P: Property>(self, s: &Var<P::Domain>, o: &Var<P::Range>) -> Self;       // lowered with its aligned alternatives as (<p>|<q>)
      pub fn has_plus<P: Property>(self, s: &Var<P::Domain>, o: &Var<P::Range>) -> Self; // transitive
      pub fn absent<P: Property>(self, s: &Var<P::Domain>) -> Self;                       // FILTER NOT EXISTS
      pub fn in_graph(self, g: &Iri) -> Self;                                             // scopes the following goals
      pub fn select(self, vars: &[&'static str]) -> Result<Select, GraphError>;
      pub fn ask(self) -> Result<Ask, GraphError>;
  }
  ```
  Closed connective set, as in the lowering doc: conjunction, graph scoping, transitive closure, absence. No user-written disjunction; alternatives appear only through `align!` expansion. `align!(b00t::DependsOn == req::DependsOn)` is the only alignment declared now (it is the only b00t term seen in a real fixture, `tests/b00t_graph_live.rs`).

- [ ] **Step 1: Write the failing tests:**
  - `ontology_macro_declares_marker_types`: `req::Requirement::IRI == "urn:kr0ki:req#Requirement"`; `<b00t::DependsOn as Property>::IRI == format!("{B00T_NS}dependsOn")`.
  - `alignments_are_symmetric_in_lowering`: lowering `has::<req::DependsOn>` contains both `<urn:kr0ki:req#dependsOn>` and `<…ontology#dependsOn>` as `(<a>|<b>)`.
  - `alignment_turtle_round_trips`: loading `alignment_turtle()` into a `MemBackend` gives 1 triple.
  - `goals_cross_graphs`: `from_req_graph` with edge `R2 → R1` of kind `dependsOn`, plus `<…#datum/rust.cli> b00t:dependsOn <…#datum/cargo.cli>` loaded into `urn:kr0ki:graph:b00t`; a goal using `has::<req::DependsOn>` with no `in_graph` returns exactly the default-graph row (`R2 → R1`); the same goal after `.in_graph(urn:kr0ki:graph:b00t)` returns exactly the b00t row (`rust.cli → cargo.cli`), matched through the alignment.
  - `absence_and_closure_lower_correctly`: `absent::<req::SatisfiedBy>` yields `FILTER NOT EXISTS`; `has_plus::<req::DerivedFrom>` yields `+`.
  - `a_variable_name_cannot_inject`: `select(&["x } DROP"])` gives `Err(GraphError::Query(_))`.
  - Doc-tests marked `compile_fail`: `has::<req::DependsOn>` with a `Var<b00t::Datum>` does not compile (domain mismatch).
- [ ] **Step 2:** `cargo test -p kr0ki-core graph::`; expect FAIL.
- [ ] **Step 3:** Implement with declarative macros only (no proc-macro crate). Lowering is a pure function of the builder state.
- [ ] **Step 4:** Same command; expect pass, including the `compile_fail` doc-tests.
- [ ] **Step 5:** Commit `feat(graph): ontology DSL and typed goals lowered to SPARQL`.

### Task 3: `OxigraphHttp` backend and latency harness

**Files:** Create `crates/kr0ki-core/src/graph/http.rs`, `crates/kr0ki-core/examples/graph_bench.rs`; Create `graph/doc.rs` (shared document parser: BOM, size cap, every IRI incl. literal datatypes checked, canonical N-Triples for the wire); Modify `graph/mod.rs`, `graph/mem.rs` (use it) and `graph/types.rs` (refuse `SERVICE` patterns in `Select::parse`/`Ask::parse`: **found live in T7, the Oxigraph server image performs federation**, so a `SERVICE` query would make the container send outbound HTTP; update `service_federation_makes_no_network_call` in `mem.rs` to expect the parse-time refusal).

**Interfaces:**
- Consumes: the `GraphBackend` trait and `backend_contract` (T1), the endpoint names recorded in T0.
- Produces: `pub struct OxigraphHttp`; `OxigraphHttp::new(base: &str, timeout: Duration) -> Result<Self, GraphError>` (uses the workspace `reqwest`, rustls). Maps `load` to the store endpoint with the graph parameter and `Content-Type`, `select`/`ask` to the query endpoint with `Accept: application/sparql-results+json`, `export` to the store endpoint with `Accept: application/n-triples` (sorted client-side), `graphs` to a `SELECT DISTINCT ?g` query. Connection failure or timeout gives `GraphError::Unavailable`.

- [ ] **Step 1: Write the failing tests:** offline `unreachable_server_is_unavailable_within_the_timeout` (point at `http://127.0.0.1:1`, 500 ms timeout, expect `Unavailable` in under 2 s, no panic); `response_over_max_rows_is_marked_truncated` against a local test server; and, `#[ignore]` unless `KR0KI_TEST_OXIGRAPH` is set, `backend_contract(&OxigraphHttp::new(&url, …)?)` plus `service_federation_makes_no_network_call`.
- [ ] **Step 2:** `cargo test -p kr0ki-core graph::http`; expect FAIL.
- [ ] **Step 3:** Implement. `examples/graph_bench.rs` prints p50, p95 and max milliseconds over 200 runs each for ASK, a 100-row SELECT, and a 10,000-triple Turtle load, for `MemBackend` and (if `KR0KI_TEST_OXIGRAPH` is set) `OxigraphHttp`.
- [ ] **Step 4:** Offline tests pass. With the T7 container up, Claude runs `KR0KI_TEST_OXIGRAPH=http://127.0.0.1:7878 cargo test -p kr0ki-core graph::http -- --ignored` and the bench; both outputs are recorded verbatim in the evidence file.
- [ ] **Step 5:** Commit `feat(graph): OxigraphHttp backend and bench harness`.

### Task 4: Shapes as `Satisfies<ShapeSpec>`, cross-checked against SPARQL

**Files:** Create `crates/kr0ki-core/src/graph/shapes.rs`; Modify `graph/mod.rs` and `graph/ontology.rs` (add `class Text` and `prop Id: Requirement -> Text = "id"` to `req` so the shape queries can select requirement ids through typed goals).

**Interfaces:**
- Consumes: `ReqGraph`, `ReqNode` (existing `rdf_store`), `Satisfies`, `SatisfiesResult`, `Disposition` from `ufo_types::satisfies`, goals and lowering (T2), `MemBackend` (T1).
- Produces:
  ```rust
  pub enum Severity { Info, Warning, Error }
  pub struct ShapeSpec { pub name: &'static str, pub severity: Severity, pub message: &'static str }
  pub const SHAPES: &[ShapeSpec];   // the five existing names, severities and messages, same order
  pub fn violations(g: &ReqGraph, shape: &ShapeSpec) -> Vec<String>;   // sorted requirement ids, pure Rust
  impl Satisfies<ShapeSpec> for ReqGraph { fn satisfies(&self, c: &ShapeSpec) -> SatisfiesResult; }
  pub fn shape_query(shape: &ShapeSpec) -> Select;                     // the lowered SPARQL form
  ```
  `unsatisfied`, `unverified`, `unattributed` and `derivation-cycle` are built with `GoalBuilder` (`absent`, `has_plus`); `over-allocated` uses `Select::parse` with the existing query text. `satisfies` returns `Satisfied`, `Violated { reason }` listing the ids, or `Unknown` when `nodes.len() > MAX_NODES`.

- [ ] **Step 1: Write the failing tests:** `shapes_match_the_existing_rule_pack` (names, severities, messages, order equal to `rdf_store::SHAPES`); `pure_and_sparql_forms_agree` (for the existing test graph, `violations(g, s)` equals the ids returned by `MemBackend::select(&shape_query(s))` for all five shapes: unsatisfied `["R2","R3"]`, unverified `["R2","R3"]`, unattributed `["R3"]`, over-allocated `["R2"]`, derivation-cycle `[]`); `disposition_is_three_valued` (a satisfied graph gives `Satisfied`, a violating one `Violated` with the ids in `reason`, an over-cap graph `Unknown`); `results_are_deterministic` (same input twice gives equal `SatisfiesResult`).
- [ ] **Step 2:** `cargo test -p kr0ki-core graph::shapes`; expect FAIL.
- [ ] **Step 3:** Implement. Leave `rdf_store::check_shapes` untouched.
- [ ] **Step 4:** Same command; expect pass.
- [ ] **Step 5:** Commit `feat(graph): shapes as Satisfies impls with SPARQL cross-check`.

### Task 5: Saved graph views

**Files:** Create `crates/kr0ki-core/src/graph/saved_view.rs`; Modify `graph/mod.rs`.

**Interfaces:**
- Consumes: `Select`, `Ask`, `Iri` (T1).
- Produces: `pub struct GraphView { pub id: String, pub name: String, pub query: String, pub graphs: Vec<Iri> }` (named `GraphView` on purpose, so it is not confused with `ufo_types::view_definition::ViewDefinition`, which exposes SysML elements by id); `pub enum ViewError { InvalidId(String), InvalidQuery(String), Io(String) }`; `pub struct ViewStore` with `open(dir) -> Result<Self, ViewError>`, `put(&GraphView)`, `get(&str) -> Result<Option<GraphView>, ViewError>`, `list() -> Result<Vec<GraphView>, ViewError>` (sorted by id, ignores `*.tmp`), `delete(&str) -> Result<bool, ViewError>`. A valid id matches `^[a-z0-9][a-z0-9-]{0,62}$`; one `<id>.json` per view, written to a temp file then renamed.

- [ ] **Step 1: Write the failing tests:** `put_get_list_delete_round_trip`; `ids_are_validated_before_touching_disk` (table `"../x"`, `"A"`, `""`, 64 chars, `"a/b"`, `"a.json"` each give `InvalidId` and the directory is unchanged); `a_non_select_query_is_refused`; `list_ignores_temp_files`; `concurrent_puts_never_leave_a_partial_file` (two threads × 50 puts to one id, then `get` parses and `list` has one item).
- [ ] **Step 2:** `cargo test -p kr0ki-core graph::saved_view`; expect FAIL.
- [ ] **Step 3:** Implement per the interface.
- [ ] **Step 4:** Same command; expect pass.
- [ ] **Step 5:** Commit `feat(graph): file-backed saved views`.

### Task 6: Read-only b00t discovery for the pi harness

**Files:** Create `scripts/b00t-discover.sh`, `scripts/tests/b00t-discover.test.sh`; Modify `scripts/delegate-qwen38.sh` (56 lines today).

**Interfaces:**
- Produces: `scripts/b00t-discover.sh <verb> [args…]` with the allowlist below; any other verb exits 2 without calling b00t. Binary `${B00T_BIN:-b00t}`, run under `env -i PATH="$PATH" HOME="$HOME"`, `</dev/null`, `timeout ${B00T_DISCOVER_TIMEOUT:-30}`. Output over 200 lines is written to `${XDG_RUNTIME_DIR:-/tmp}/kr0ki-discover/<utc>-<verb>.txt` and replaced on stdout by one line `OUTPUT-POINTER <path> lines=<n>`.

  | verb | runs |
  |---|---|
  | `whoami` | `b00t whoami` |
  | `capabilities` | `b00t capabilities` |
  | `learn <topic>` | `b00t learn <topic>` |
  | `ontology sparql …` / `ontology query …` / `ontology find-agent …` | `b00t ontology <same> …` |
  | `hive-status` | `b00t hive status` |
  | `hive-list` | `b00t hive list` |

  `delegate-qwen38.sh` gains repeatable `--hive <verb>` and `DELEGATE_DRY_RUN=1` (print the final prompt, do not call pi). With `--hive`, the prompt starts `=== HIVE CONTEXT (verbatim from b00t; observed <UTC>) ===`, then each `$ b00t <args>` line with its verbatim output, then `=== END HIVE CONTEXT ===`, then the user prompt. Pi stays `--no-tools`.

- [ ] **Step 1: Write the failing test script** (plain bash, stub `b00t` via `B00T_BIN` that echoes argv and optionally env): allowed verbs call the stub with exactly the table's argv; `task add x` exits 2 and the stub is not called; `ontology update` exits 2 while `ontology sparql --subject x --predicate all` exits 0; 250 stub lines become one `OUTPUT-POINTER` line and the file has 250 lines; `GH_TOKEN=secret` in the caller is absent from the stub's environment; a stub that sleeps 5 with `B00T_DISCOVER_TIMEOUT=1` exits 124; with `DELEGATE_DRY_RUN=1 … --hive whoami "PROMPT"` the context block precedes `PROMPT` and records `$ b00t whoami`.
- [ ] **Step 2:** `bash scripts/tests/b00t-discover.test.sh`; expect FAIL.
- [ ] **Step 3:** Implement both scripts; keep existing delegate flags, exit codes and `</dev/null` unchanged.
- [ ] **Step 4:** Rerun the test script (expect PASS), then `scripts/b00t-discover.sh whoami` (expect exit 0).
- [ ] **Step 5:** Commit `feat(scripts): read-only b00t discovery for pi errands`.

### Task 7: Pinned Oxigraph container lifecycle

**Files:** Create `scripts/oxigraph-up.sh`; Modify `justfile` (recipes `oxigraph-up`, `oxigraph-down`, `oxigraph-status`).

**Interfaces:** `scripts/oxigraph-up.sh [up|down|status]`. It reads the image digest recorded in T0 from a constant at the top of the script. It starts the container with `--read-only --cap-drop=ALL --security-opt no-new-privileges --tmpfs /tmp -v kr0ki-oxigraph-data:/data:U -p 127.0.0.1:7878:7878`, the `serve` arguments recorded in T0, and a health wait. Follow the conventions of `scripts/sysml-api-up.sh`. `status` prints `up` or `down` and the digest, exit 0 or 1.

- [ ] **Step 1: Write the failing check script** `scripts/tests/oxigraph-up.test.sh` with a `podman` stub on `PATH`: `up` issues one `podman run` containing every hardening flag above and the pinned `@sha256:` reference (and never `:latest`); `down` issues `podman stop`; `status` exits 1 when the stub reports no container.
- [ ] **Step 2:** `bash scripts/tests/oxigraph-up.test.sh`; expect FAIL.
- [ ] **Step 3:** Implement the script and the three `just` recipes.
- [ ] **Step 4:** The stub test passes. Claude then runs `just oxigraph-up`, then `curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/sparql-query' --data 'ASK {}' http://127.0.0.1:7878/query` (expect `200`), then `just oxigraph-status`.
- [ ] **Step 5:** Commit `feat(ops): pinned Oxigraph container lifecycle`.

### Task 8: `/graph*` and `/views*` routes

**Files:** Create `crates/kr0ki-server/src/graph_routes.rs`; Modify `crates/kr0ki-server/src/app.rs` (module via `#[path]`, `router_with_graph`, one `.merge`), `crates/kr0ki-server/src/gateway.rs` (`ROUTES` and the route-scan test), `crates/kr0ki-server/src/main.rs` (read the graph config at startup, fail fast), `crates/kr0ki-server/tests/http.rs` (append-only: the new tests reuse its helpers; a separate test file would have had to duplicate `AppState` construction). Amended during T8: the persistent backend means `run`/`export` use the configured backend, not a request-supplied graph, so they are `GET`; requirements graphs stay on the per-request `/sparql*` routes.

**Interfaces:**
- Consumes: `GraphBackend`, `MemBackend`, `OxigraphHttp`, `GoalBuilder`-lowered `Select`/`Ask`, `ShapeSpec`/`violations`, `ViewStore`/`GraphView`.
- Produces: `enum Graph { Mem(MemBackend), Http(OxigraphHttp) }` implementing `GraphBackend` by delegation, selected by `KR0KI_GRAPH_URL` (set means `Http`, unset means `Mem`). Saved views live in `KR0KI_VIEWS_DIR`; when unset the `/views*` routes return `501 {"error":"views_dir_unset"}`. Routes (grant in brackets):
  - `POST /graph/load?graph=<iri>` with `Content-Type` [`model.commit`]
  - `GET /graph/graphs` [`model.read`]
  - `POST /graph/select`, `POST /graph/ask` body `{query}` [`model.read`]
  - `PUT /views/:id`, `DELETE /views/:id` [`model.commit`]; `GET /views`, `GET /views/:id` [`model.read`]
  - `POST /views/:id/run` and `POST /views/:id/export?format=sparql-json|csv|turtle` [`model.read`]; `turtle` is sorted N-Triples-compatible Turtle of the first listed graph
  - `GraphError` maps to HTTP: `BadIri`/`BadDocument`/`Query`/`NotReadOnly` 400, `TooLarge` 413, `Unavailable` 503, `Backend` 502.

- [ ] **Step 1: Write the failing tests** (harness and identities as in `tests/http.rs:2631 sparql_routes_answer_over_the_requirements_graph`; backend `Mem` offline): `load_then_select_round_trips`; `unavailable_backend_is_503`; `view_lifecycle_put_get_list_delete`; `run_returns_the_same_rows_as_graph_select`; `export_sparql_json_csv_and_turtle`; `traversal_ids_are_400_and_write_nothing_outside_the_dir`; `a_read_only_identity_can_select_but_not_load` (403); `views_dir_unset_is_501`; `every_graph_route_is_classified_in_the_gateway`; `csv_cells_are_quoted_and_formulas_neutralised` (cell `a,"b"\nc` is RFC 4180-quoted; `=1+1` is exported as `'=1+1`). With the T7 container up, Claude also runs the same load/select tests with `KR0KI_GRAPH_URL` set.
- [ ] **Step 2:** `cargo test -p kr0ki-server --test graph_routes`; expect FAIL.
- [ ] **Step 3:** Implement. Keep `app.rs` changes to registration; reuse the 4 MiB body cap and 10 s deadline from `with_rdf_store`.
- [ ] **Step 4:** Same command, then `cargo test -p kr0ki-server --test http sparql` (no regression); expect pass.
- [ ] **Step 5:** Commit `feat(graph): /graph and /views routes`.

---

## Merge Gate (Claude decides; deterministic)

All must print PASS on `feat/b00t-integration-core`:

- G1 `cargo fmt --all -- --check` exits 0.
- G2 `cargo clippy --workspace --all-targets -- -D warnings` is no worse than the T0 baseline and exits 0 for touched crates.
- G3 `cargo test --workspace` passes every baseline-passing test plus every test named in T1–T8.
- G4 `backend_contract` passes for both `MemBackend` and, with the container up, `OxigraphHttp` (command and verbatim output in the evidence file).
- G5 `bash scripts/tests/b00t-discover.test.sh` and `bash scripts/tests/oxigraph-up.test.sh` exit 0.
- G6 `git diff --name-only main...HEAD` is a subset of the File Structure table plus this plan and its evidence file.
- G7 The evidence file shows every finding triaged, none open as valid, and the T3 bench output recorded.
- G8 A final fresh-context NEO-CODER review of the whole diff, fed in per-task chunks of about 3k tokens, yields no valid finding after triage.

On pass: local `git merge --no-ff feat/b00t-integration-core` into `main`. Pushing and opening a PR are not covered.

## Not in this plan (decisions needed first)

- **A faster transport.** The prebuilt Oxigraph server speaks only the SPARQL protocol over HTTP, so gRPC, Cap'n Proto or NATS for queries would need an adapter that embeds the store (and therefore compiles RocksDB in a container layer). T3's bench produces the numbers; the trait boundary means such a backend can be added later without touching callers. NATS belongs on the change-feed instead (stream bridge).
- **Stream bridge** over b00t's authenticated NATS transport (`pipeline_auth.rs`, `pipeline_nats.rs`) using the subjects in `DESIGN-NOTE-a2a-nats-durable.md`.
- **Evidence bridge** between kr0ki's assurance thread (worktrees `a93`, `assurance-thread`; unmerged) and b00t gate evidence.
- **Pi using b00t directly** (a pi tool or `pi-mcp-adapter` to a b00t MCP); T6 injects facts instead. A live tool is new b00t machinery and needs an essentiality trigger (REQ-013).
- **Linking `GraphView` to `ufo_types::view_definition::ViewDefinition`**, conformant SHACL (rudof), enumerating the real `b00t:` vocabulary with `b00t ontology sparql`, a reader/writer split for the Oxigraph server, and the budget layer (PLAN-008 D3).
