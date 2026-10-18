# Evidence log: b00t ⇄ kr0ki integration core

Plan: `2026-10-18-b00t-kr0ki-integration-core.md`. Host: `sm3llsl1k3s0ld3r` (4 cores, 31 GB, RTX 3090). Every entry names the command and the verbatim observation. Findings from NEO-CODER are leads; each is marked `valid | invalid | duplicate` after Claude checks it against the source.

## T0: baseline (2026-10-18)

| Check | Command | Observation |
|---|---|---|
| tests | `time cargo test -p kr0ki-core -p kr0ki-server` | exit 0; 638 `test … ok` lines; `kr0ki_core` unit tests `319 passed; 0 failed`; real 7m22.169s (user 4m23s) with neo-coder and an errand build contending for CPU |
| fmt | `cargo fmt --all -- --check` | exit 0 |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | exit 0; `Finished dev profile … in 27.58s` (warm cache after the test build; only warning: `profiles for the non root package will be ignored`) |
| delegate smoke | `scripts/delegate-qwen38.sh "Reply with the single word OK"` | output `OK`, exit 0, real 1m43.999s (build was running concurrently) |
| neo-coder health | `curl http://127.0.0.1:8002/health` | `200` |
| GPU | `nvidia-smi -L` | `GPU 0: NVIDIA GeForce RTX 3090` |

### Oxigraph image pin

- Registry tags (ghcr.io anonymous token): 47 semver tags, highest `0.5.11`. Platforms in the `latest` index: `linux/amd64`, `linux/arm64`.
- `0.5.11` resolves to `sha256:7532c1f9aa5f28c0dc6a4243198f7f6144017fab7429bf6c164a89fec9411767` (`docker-content-digest` header).
- Pulled by digest: `podman pull -q ghcr.io/oxigraph/oxigraph@sha256:7532c1f9…` → image id `e3483733db40…`.
- `oxigraph --help` commands: `serve` (read-write), `serve-read-only`, `backup`, `load`, `dump`, `query`, `update`, `optimize`, `convert`.
- `oxigraph serve --help` options seen: `-l/--location <DIR>` (persist; absent means in-memory), `-b/--bind <HOST:PORT>` (default `localhost:7878`), `--cors`, `--union-default-graph`, `--timeout-s <N>`.
- HTTP endpoint names (`/query`, `/update`, `/store`) are **not** in the help text; they are verified live in T7.

### Finding: container memory cap is mandatory on this node

- `podman run --rm <image> --help` failed with `OCI runtime error: crun: error executing hook /usr/local/bin/b00t-limits-hook (exit code: 1)`.
- `/usr/local/bin/b00t-limits-hook` rejects any container without a memory limit unless annotated `b00t.unlimited=ack` (shared-node protocol, written 2026-07-18).
- The same command with `--memory 512m --memory-swap 512m` succeeded.
- Consequence: `b00t-hive-inference-qwen36-35b-a3b-llamacpp.service` (no `--memory`) is rejected by this hook; that is the second failure recorded on 2026-10-17 22:16 after its first failure (`cannot re-exec process to join the existing user namespace`).

### Plan amendments made during T0

1. Pi may run `cargo check` / filtered `cargo test` on a shared `CARGO_TARGET_DIR` (cargo's own lock serializes builds); Claude still runs every gate independently.
2. T1 also adds one `pub(crate) fn into_store(self)` accessor to `rdf_store.rs`.
3. Containers need `--memory` / `--memory-swap` (T7).

## Operational findings (neo-coder, 2026-10-18)

- **Two concurrent pi sessions on a `-np 1` server thrash the prompt cache.** neo-coder log (`print_timing`, `slot release`) showed alternating tasks each re-processing 38-53k-token prompts (about 900 tokens/s, ~45 s per turn) while the T6 and T1 errands ran together; the T1 worktree had no file after 30+ minutes. The T1 errand was killed; errands now run **one at a time**. This is stricter than the plan's "max 2", chosen on evidence. GPU during the load: 217-219 W, 73-76 °C (under the 300 W cap).
- Long pi sessions are exactly the long-context pattern that preceded the Xid 79 events (10-13, 10-17); no Xid or CUDA error has been logged since the cap (checked via `journalctl --user` for the unit).
- `pi -p` prints nothing when `timeout` kills it, so a timed-out errand (exit 124) must be judged from the worktree state, not from its output.

## T6: b00t discovery for pi errands

Errand rounds: round 1 (1500 s, timeout) → fix1 (900 s, timeout) → fix2 (mechanical, exit 0) → review → fix3 (mechanical, exit 0).

| Gate | Command | Observation |
|---|---|---|
| files | `git status --short` | `scripts/b00t-discover.sh`, `scripts/tests/b00t-discover.test.sh`, `scripts/delegate-qwen38.sh` only |
| syntax | `bash -n` ×3 | ok |
| tests | `bash scripts/tests/b00t-discover.test.sh` | `PASS=15 FAIL=0` |
| live hive-status | `scripts/b00t-discover.sh hive-status` | exit 0, prints `HIVE STATUS RAM … CPU 4c` |
| live capabilities | `scripts/b00t-discover.sh capabilities` | exit 0 |
| live whoami | `scripts/b00t-discover.sh whoami` | exit 1 from a worktree: `Error: AGENT.md not found in …/_b00t_`; exit 0 from `~/promptexecution` (`Role: worker`). **b00t's `whoami` resolves `_b00t_/AGENT.md` from the current directory**; the plan's "whoami exits 0" acceptance was environment-dependent, replaced by the two rows above. Grievance candidate. |
| disallowed verb | `scripts/b00t-discover.sh task add x` | exit 2 |
| dry run | `DELEGATE_DRY_RUN=1 scripts/delegate-qwen38.sh --hive hive-status "Summarise RAM."` | context block with real `$ b00t hive status` output, then the prompt |

Defects found in rounds 1-2 by the gate (Claude): `$TMPDIR` unbound under `set -u`; test-only `STUB_*` variables in the production script; a shell syntax error in test 6; assignments that did not reach the command in tests 4 and 5; prompt assembly in the delegate script concatenated without newlines and overwrote the user prompt.

Adversarial review (fresh context, no tools, one request each, 34 s for the Challenger):

| # | Challenger finding | Triage | Evidence |
|---|---|---|---|
| 1 | b00t stderr lost, caller assumes success | invalid | stderr is inherited; `set -e` propagates; live `whoami` printed the error and exited 1 |
| 2, 6 | `wc -l` miscount / off by one | invalid | measured n=1→1, 200→200, 201→201, no trailing newline→1 |
| 3 | PATH is an attack surface | invalid | acceptance A2 requires `PATH="$PATH"`; exploiting it already needs code execution as the user |
| 4 | same-second pointer filename collision | valid (low) | fixed: `-$$` suffix + new test |
| 5 | quoted args with spaces are split | valid (low) | accepted limitation (spec says word-split); documented in the usage comment |
| 7 | `/tmp` fallback symlink race | valid (low) | fixed: mode 700, `umask 077`, refuse symlinked dir + new test |
| 8 | stale test state | invalid | `cleanup_stub` runs before each test |

Spec-mapper: every acceptance item A1-A5 mapped to diff lines; none NONE. Unrequested behaviour noted: the `hive-status`→`hive status` display rewrite (intended, keeps the shown command real).

## T1: graph core types, `GraphBackend`, `MemBackend`

Errand sequence (one pi process at a time): step 1 types (exit 0) → gate found `cargo fmt --check` failing and `validate_query` heuristics → fix1 (1200 s timeout, **no edits made**) → probe of the Oxigraph/spargebra API (scratch crate, deleted) → fix2 mechanical with exact code (exit 0) → step 2 trait + `MemBackend` with the test code supplied (exit 0) → review → fix errand (exit 0).

Plan amendments made during T1: `spargebra = "0.4"` direct dependency (already in the lockfile at 0.4.7; `oxigraph::sparql::Query` is deprecated and `-D warnings` would fail on it).

| Gate (final) | Command | Observation |
|---|---|---|
| files | `git status --short` | `Cargo.lock`, `crates/kr0ki-core/Cargo.toml`, `lib.rs`, `graph/{mod,types,mem}.rs`, `rdf_store.rs` (accessor only, 3 lines) |
| fmt | `cargo fmt --all -- --check` | exit 0 |
| tests | `cargo test -p kr0ki-core graph::` | `38 passed; 0 failed` (includes the 6 earlier `b00t_graph`/`ufo_graph` matches of the filter) |
| regression | `cargo test -p kr0ki-core rdf_store` | `8 passed; 0 failed` |
| clippy | `cargo clippy -p kr0ki-core --all-targets -- -D warnings` | exit 0 |
| panics | non-test `unwrap()`/`expect(` in `graph/mem.rs` | one: `Store::new().expect(..)` |

Defects found by the Claude gate (not by the model's self-report): `cargo fmt` failed although the errand reported it clean; `validate_query` guessed the query form from the first word (`PREFIX … CONSTRUCT …` accepted as a SELECT; `# comment`/`BASE` rejected; update detection by substring).

Adversarial review (fresh context, no tools; Challenger on `mem.rs`+`mod.rs`, Challenger on `types.rs`, Spec-mapper on each):

| Finding | Triage | Evidence |
|---|---|---|
| mem: `term_to_our` unwraps `Iri::new` on store data → panic | **valid (high)** | reproduced: loading `<urn:> <urn:p> <urn:b> .` returns `Ok(1)`, the next select panicked at `mem.rs:42` with `BadIri("urn:")`; fixed by validating every IRI at load (`BadDocument`) and making the conversion fallible; test `load_refuses_iris_the_api_cannot_represent` |
| mem: concurrent `load` races / non-atomic | invalid | Oxigraph `Store` is `Send + Sync`; load parses first and inserts in one transaction (`start_transaction`/`commit`) |
| mem: select re-parses text; load revalidates graph IRI | invalid / harmless | `Select` has a private field, validated at construction; error path is a clean `BadIri` |
| mem: `export(None)` untested, blank-node graphs untested, count semantics | valid (low) | fixed: tests `export_default_graph_returns_the_requirement_triples`, `blank_node_graph_names_are_not_listed`; doc comment on `load` |
| types: size cap bypassed by oversized invalid update | invalid | the size check is the first statement of `validate_query` |
| types: query parsed twice on error | invalid | bounded by `MAX_QUERY_BYTES` (16 KiB) |
| types: `Iri` allows `?` `#` | invalid | legal IRI components |
| types: lang-tagged literal also carries datatype | valid (low) | fixed: `language_tagged_literals_carry_no_datatype` |
| types: no oversized-`Ask` test | valid (low) | fixed: `oversized_ask_is_refused_too` |

Spec-mapper: B5/B6 items mapped to real lines (quoted lines grepped in the source: BOM strip, `start_transaction`, `tx.commit`, row cap, `lines.sort()`, blank-node skip); B1-B4 mapped on `types.rs`. The SERVICE and `from_req_graph` items were not quoted but are pinned by passing tests (`service_federation_makes_no_network_call`, `a_requirements_graph_is_queryable_in_the_default_graph`).

## T2: ontology DSL, typed goals, lowering

Errand sequence: T2 errand with the macro definitions and all test code supplied (exit 0) → Claude gate **failed** (fmt exit 1; clippy 5 × `unused Result`) although the errand reported both clean → fix1 (exit 0) → review → fix2 (exit 0).

| Gate (final) | Command | Observation |
|---|---|---|
| files | `git status --short` | `graph/{ontology,goal}.rs` (new), `graph/mod.rs` (mods + re-exports) |
| fmt | `cargo fmt --all -- --check` | exit 0 |
| tests | `cargo test -p kr0ki-core graph::` | `48 passed; 0 failed` |
| doc-test | `cargo test -p kr0ki-core --doc graph` | `1 passed` (the `compile_fail` test). Reason verified separately: building the same snippet as an example gives `error[E0308]: mismatched types`, i.e. the domain check, not an unresolved import |
| regression | `cargo test -p kr0ki-core rdf_store` | `8 passed` |
| clippy | `cargo clippy -p kr0ki-core --all-targets -- -D warnings` | exit 0, 0 `error` lines |
| panics | non-test `unwrap()`/`expect(` in `goal.rs`, `ontology.rs` | none |

Defects found by the Claude gate and reading the code (not by the model): the self-reported "fmt passes, clippy clean" was false; **`in_graph` wrapped every pattern in the final scope, including goals added before the call** (spec: only goals added after); the `validate_var_name(..).map_err(..)` results were discarded (clippy `-D warnings` error); a missing test for that scoping (added: `in_graph_scopes_only_the_goals_added_after_it`).

Adversarial review (fresh context, no tools):

| Finding | Triage | Evidence |
|---|---|---|
| `predicate_iri::<P>()` "fails to compile", `declared_alignments` "not visible" | invalid | the crate compiles and 48 tests exercise both paths |
| `Var::new` should validate (deferred to select/ask) | invalid | `const fn` cannot return an error; injection is refused at `select`/`ask` and pinned by `a_variable_name_cannot_inject` |
| "unwrap in tests violates C7" | invalid | C7 covers non-test code; grep confirms none |
| empty goal lowers to a vacuous `ASK { }` | valid (low) | fixed: `an_empty_goal_is_refused` |
| duplicate validator functions (Spec-mapper) | valid (low) | fixed: one `fn validate_`remains |
| `absent` uses a blank-node placeholder `_:absentN` rather than `?_absentN` | accepted | semantically equivalent in a pattern, unique per call; `absent_finds_unsatisfied_requirements` runs it end to end |

The Challenger's output contained several self-retracted findings ("No defect here"); it was noisy but every valid finding was independently reproducible or checkable.

Spec-mapper: C1-C7 each mapped to named functions and lines; none NONE.

## T7: pinned Oxigraph container lifecycle

Errand sequence: T7 errand (1200 s timeout; the two scripts existed, `justfile` untouched, the **test script was full of debugging leftovers and called the real script before any stub was installed**) → test rewrite with the harness supplied (exit 0) → review → fix2 (exit 0).

**Process incident (mine).** I ran the model-written test script without reading it first. Because it invoked the real `oxigraph-up.sh up` before installing stubs, it executed the real `podman`, which started the real `kr0ki-oxigraph` container (memory-capped, loopback-only; harmless, and the intended service). Since then I read every model-written test harness before running it, and the T7 test now aborts if the resolved `podman` is not the stub (`ABORT: real podman on PATH`, line 18, before the first call at line 44). Verified: running the final tests leaves the real container's id unchanged.

| Gate (final) | Command | Observation |
|---|---|---|
| files | `git status --short` | `justfile` (3 recipes), `scripts/oxigraph-up.sh`, `scripts/tests/oxigraph-up.test.sh` |
| syntax | `bash -n` ×2 | ok |
| tests | `bash scripts/tests/oxigraph-up.test.sh` | `PASS=9 FAIL=0` |
| recipes | `just --list \| grep -c oxigraph` | `3` |
| live | `just oxigraph-down; just oxigraph-up` | `Oxigraph up: http://127.0.0.1:7878`, exit 0 |
| live query | `POST /query` `ASK {}` with `Accept: application/sparql-results+json` | HTTP 200 `{"head":{},"boolean":true}` |
| status | `just oxigraph-status` | `up ghcr.io/oxigraph/oxigraph@sha256:7532c1f9…`, exit 0 |
| hardening (host `/proc/<pid>/status`) | `CapEff` / `CapBnd` / `NoNewPrivs` | `0000000000000000` / `0000000000000000` / `1`; `podman inspect`: `Memory=2147483648`, `ReadonlyRootfs=true`; `podman port`: `7878/tcp -> 127.0.0.1:7878`; `ss -ltn`: only `127.0.0.1:7878` |

### Endpoint verification (T0 step 3 carry-over), against the live container

| Request | Result |
|---|---|
| `POST /query` `Content-Type: application/sparql-query` | 200, SPARQL JSON |
| `POST /store?graph=urn:kr0ki:graph:probe` `Content-Type: text/turtle` | 201 |
| `POST /query` `SELECT … GRAPH <…probe>` | `{"head":{"vars":["s"]},"results":{"bindings":[{"s":{"type":"uri","value":"urn:a"}}]}}` |
| `GET /store?graph=…` `Accept: application/n-triples` | `<urn:a> <urn:p> <urn:b> .` |
| `DELETE /store?graph=…` | 204 |

### Finding: the server image performs SPARQL federation (SSRF risk)

`POST /query` with `SELECT * WHERE { SERVICE <http://127.0.0.1:1/> { ?s ?p ?o } }` returned HTTP 200 and the container logged `Internal server error while streaming results: The port 1 is not allowed for HTTP(S) because it is dedicated to an other use`. So the server **did** attempt an outbound HTTP request and was stopped only by a built-in port deny list; the image has the http-client feature that the embedded `default-features=false` build lacks. Consequence: the `OxigraphHttp` backend must refuse `SERVICE` before sending a query. Plan amended: T3 also changes `Select::parse`/`Ask::parse` to refuse `SERVICE` patterns, and the T1 MemBackend federation test is updated to the parse-time refusal.

Adversarial review (fresh context):

| Finding | Triage | Evidence |
|---|---|---|
| timeout path (D3 exit 1) never exercised because stub `curl` always succeeds | **valid (med)** | fixed: `KR0KI_OXIGRAPH_WAIT_S` + test `up times out with exit 1` |
| `up` prints the container id from `podman run -d` | valid (low) (Spec-mapper "not called for") | fixed: stdout redirected; test `up prints single banner line` |
| `status` filter matches substrings | invalid | measured: `podman ps --filter 'name=^kr0ki-sysml-p$'` returns nothing while the unanchored form returns `kr0ki-sysml-pg`; the anchors are honoured |
| `podman run` failure unchecked | invalid | script has `set -euo pipefail` (line 3) |
| `down` keeps the volume | invalid | persistence is the purpose; not a spec item |
| env values unvalidated; `up` always recreates | invalid | podman errors clearly; the spec says "first removes any old container" |
| Spec-mapper D5 `NONE` | invalid | my prompt omitted the justfile; D5 verified directly (`just --list` shows 3 recipes) |

## T3: `OxigraphHttp`, `SERVICE` refusal, shared parser, latency harness

Errand sequence (split into three gated steps): T3a (1800 s timeout; Claude gate found `to_ntriples` panicking on named-graph quads, 3 non-test `expect`s, an unused import, fmt failure) → fix (exit 0) → T3b http.rs with helper server and all offline tests supplied (exit 0; **fmt failed again although reported clean**, fixed by running `rustfmt`, token stream verified identical modulo whitespace) → T3c bench harness (exit 0) → review → fix (exit 0).

| Gate (final) | Command | Observation |
|---|---|---|
| fmt | `cargo fmt --all -- --check` | exit 0 |
| tests | `cargo test -p kr0ki-core graph::` | `68 passed; 0 failed; 3 ignored` |
| regression | `cargo test -p kr0ki-core rdf_store` | `8 passed` |
| clippy | `cargo clippy -p kr0ki-core --all-targets -- -D warnings` | exit 0, 0 `error` lines |
| panics | non-test `unwrap()`/`expect(` in `http.rs`, `doc.rs`, `types.rs` | 0 |
| **live contract (G4)** | `KR0KI_TEST_OXIGRAPH=http://127.0.0.1:7878 cargo test -p kr0ki-core graph::http -- --ignored --test-threads=1` | `live_oxigraph_satisfies_the_backend_contract ... ok`, `live_round_trip_keeps_languages_and_datatypes ... ok`, `live_default_graph_export_works ... ok` |

### Benchmark (actual numbers, `cargo run --release -p kr0ki-core --example graph_bench`, HTTP = loopback to the pinned container, one run)

| backend | workload | n | p50 ms | p95 ms | max ms |
|---------|----------|---|--------|--------|--------|
| mem | ask | 200 | 0.019 | 0.021 | 0.041 |
| mem | select100 | 200 | 0.079 | 0.093 | 0.112 |
| mem | load10k | 10 | 28.249 | 34.489 | 34.489 |
| http | ask | 200 | 0.240 | 0.459 | 9.119 |
| http | select100 | 200 | 0.846 | 1.008 | 1.447 |
| http | load10k | 10 | 155.771 | 171.655 | 171.655 |

Release build took 5m41s (`real 5m45s`, user 16m17s) on this 4-core host. Caveats: a single run; neo-coder review requests were being served around the compile; `load10k` times include client-side parse + canonical N-Triples + HTTP + server parse + commit. **Reading:** the HTTP path adds about 0.22 ms to an ASK and 0.77 ms to a 100-row SELECT at p50 (p95 0.46 ms and 1.01 ms); bulk load of 10k triples is about 128 ms slower than in-memory. A faster transport (gRPC/Cap'n Proto/NATS) would need an adapter that embeds the store, and the measured query overhead is below one millisecond, so the numbers do not yet justify it. The owner's latency budget decides.

### Defects found by the Claude gate / probes (not by the model's self-report)

1. `to_ntriples` used `serialize_quad` and panicked for any quad in a named graph (`Only quads in the default graph can be serialized…`) plus three `expect`s.
2. The T1 `MemBackend::load` IRI check skipped literal datatype IRIs (the previous fix round's description claimed otherwise); closed by the shared `parse_document` and test `parse_document_refuses_unrepresentable_iris_everywhere` (`"x"^^<urn:>`).
3. **`OxigraphHttp::export(None)` sent a bare `GET /store`; the live server answers 400** ("not possible to serialize the full RDF dataset using N-Triples"). Neither offline tests nor the T1 contract covered `export(None)`; the contract now asserts it for every backend and a request-line capture test pins `?default`.
4. `rustfmt` check failing after a model run that reported clean (twice in T3).

### Adversarial review (fresh context)

| Finding | Triage | Evidence |
|---|---|---|
| `decode_rows` treats a non-object binding / non-object cell as unbound (silently accepts malformed data) | valid (low) | fixed: `malformed_bindings_are_errors_but_unbound_variables_are_none` |
| base URL with a query string or fragment accepted | valid (low) | fixed: `base_urls_with_query_fragment_or_no_host_are_refused` |
| `finish()` / newline claims for `to_ntriples`, empty input | invalid | each element already ends with `\n`; empty input gives `""` (and the empty-graph export now consistently gives `""` on both backends) |
| 413 body handling "loses context"; per-triple serializer inefficiency | invalid / not a defect | both end in `TooLarge`; efficiency only |
| Spec-mapper (first run) | **discarded** | returned an invented script in a made-up language instead of quoting lines, so it is no evidence; re-run with a strict plain-text format quoted real lines for E1-E3 (e.g. the `to_sse().contains("(service ")` SERVICE check, the `?graph=` query parameter, the 404 handling, the chunked cap) |

Unmapped clauses from the Spec-mapper (percent-encoding, `Unavailable` mapping, 400 vs 413 mapping) were checked directly: `.query(&[("graph", …)])` at three call sites, `Unavailable` at every send/read, and tests `export_of_a_named_graph_percent_encodes_the_iri` / `http_errors_map_to_graph_errors`.

Scope note: the last fix errand also changed `mem.rs` (3 lines: an empty graph exports `""`); `mem.rs` is in T3's file list.

## T4: shapes as `Satisfies<ShapeSpec>`, cross-checked against SPARQL

Errand sequence: T4 errand (1800 s timeout; left `shapes.rs` not compiling) → fix1 with a linear-time iterative Tarjan supplied (1200 s timeout, compiled, 6/7 tests) → fix2 with the corrected `shape_query` supplied (exit 0) → review → fix3 (1200 s timeout, tests added but implementation **not** written) → fix4 mechanical (exit 0).

| Gate (final) | Command | Observation |
|---|---|---|
| files | `git status --short` | `graph/shapes.rs` (new), `graph/mod.rs` (mod + re-export), `graph/ontology.rs` (`Text`, `Id`: 2 lines) |
| fmt | `cargo fmt --all -- --check` | exit 0 |
| tests | `cargo test -p kr0ki-core --lib graph::` | `78 passed; 0 failed; 3 ignored` (10 in `graph::shapes`) |
| regression | `cargo test -p kr0ki-core --lib rdf_store` | `8 passed` |
| clippy | `cargo clippy -p kr0ki-core --all-targets -- -D warnings` | exit 0, 0 `error` lines |
| panics | non-test `unwrap()`/`expect(` in `shapes.rs` | 0 |
| cross-check | `pure_and_sparql_forms_agree_for_every_shape` | passes: for all five shapes, the ids from pure Rust (`violations`) equal the ids from the lowered SPARQL run on `MemBackend`; the test graph mixes `derive` and `derivedFrom` edges, a 2-node cycle, an over-allocation (0.7 + 0.5) and an exact 1.0 (0.6 + 0.4) |

Defects found by the Claude gate (not by the model's self-report): the first errand's cycle detection was a per-node BFS with a convoluted back-trace (did not compile; quadratic on the 20,000-node chain test); the typed goals for `unsatisfied`/`unverified` never bound `?id`, so the SPARQL form returned nothing (the parity test caught it); 6 non-test `unwrap()`; test-only imports in non-test scope (clippy).

**Process incident.** After the timed-out fix3 errand, `cargo test` for the worktree reported `Fresh` and listed no `graph::shapes` tests, though `shapes.rs` had tests: the errand's `cargo` had been killed mid-build, leaving a stale fingerprint. `touch` did not invalidate it. `cargo clean -p kr0ki-core` (it removed 6,955 files, 12.2 GiB of cached artifacts, so other builds recompile once) restored honest results: 8 pass, 2 fail (the two new tests), which then drove fix4. Lesson recorded: after any timed-out errand, rebuild before trusting a "tests pass" or "no tests" reading.

Adversarial review (fresh context):

| Finding | Triage | Evidence |
|---|---|---|
| derivation-cycle SPARQL misses `derive` edges | invalid | the store maps `derive` to `derivedFrom`; the parity test graph mixes both kinds and passes |
| duplicate node ids make pure and SPARQL forms diverge | valid (low) | fixed: `satisfies` returns `Unknown` for duplicate ids (`ill_formed_input_is_unknown_not_a_confident_answer`) |
| NaN / infinite / negative shares give a confident wrong answer | valid (low) | fixed: `Unknown`; a share of 1.5 stays a genuine violation |
| unknown shape name would be reported `Satisfied` (Spec-mapper "NOT REQUIRED: `_ => Vec::new()`") | valid (low-med) | fixed: `an_unknown_shape_is_unknown_not_satisfied` |
| other items | invalid / self-retracted | "threshold inconsistent" retracted in the same answer; edges to unknown nodes are ignored by design (matches the store) |

Spec-mapper (strict format): F1-F4 mapped to quoted lines; F5 `NONE` (a negative requirement, confirmed by grep: 0).

## T5: saved graph views

Errand sequence: T5 errand with all test code supplied (exit 0, passed the gate first time) → review → fix (exit 0).

| Gate (final) | Command | Observation |
|---|---|---|
| files | `git status --short` | `graph/saved_view.rs` (new), `graph/mod.rs` (mod + re-exports) |
| fmt | `cargo fmt --all -- --check` | exit 0 |
| tests | `cargo test -p kr0ki-core --lib graph::saved_view` | `9 passed; 0 failed` (the 6 supplied + 3 added after review) |
| all graph | `cargo test -p kr0ki-core --lib graph::` | `87 passed; 0 failed; 3 ignored` |
| regression | `cargo test -p kr0ki-core --lib rdf_store` | `8 passed` |
| clippy | `cargo clippy -p kr0ki-core --all-targets -- -D warnings` | exit 0, 0 `error` lines |
| panics | non-test `unwrap()`/`expect(` | 0 |

Adversarial review (fresh context):

| Finding | Triage | Evidence |
|---|---|---|
| path traversal through `id` | invalid | `is_valid_view_id` rejects `.` and `/` before any path is built (`ids_are_validated_before_touching_disk`); the finding's own text concedes it is blocked |
| a symlinked `<id>.json` is followed by `get`/`list` | valid (low) | fixed: `symlink_metadata` + regular-file check; test `symlinked_view_files_are_refused` uses a symlink to a *valid* view with a matching id in another directory, so the id-mismatch check cannot mask a missing guard |
| temp file left behind when `write` fails (reader-found: only the `rename` failure path cleaned up) | valid (G3) | fixed; `a_failed_put_leaves_no_temp_file` covers the rename path (a directory named `x.json`), the write path is covered by inspection |
| TOCTOU on `put`, "lost update" | invalid | last-writer-wins is the specified semantics; `concurrent_puts_never_leave_a_partial_file` pins no partial file and one resulting view |
| `list` fails entirely on one corrupt file | invalid (by spec) | G4 specifies `Corrupt`; recorded as a design choice |
| file locking, migration, trailing hyphen, unbounded `list` | invalid | atomic rename means readers never see partial files; trailing hyphen is in the specified pattern; each file is capped at 64 KiB |
| Spec-mapper: only `<valid id>.json` considered by `list` | gap found | the quoted filter was `.json` suffix only; fixed and pinned by `list_only_considers_files_named_after_valid_ids` |
| Spec-mapper "NOT REQUIRED: no `open()` method" | invalid | `open` exists (the interface required it); the list was largely boilerplate |

## T8: `/graph*` and `/views*` routes

Errand sequence: a single T8 errand (2700 s) produced a **different design** from the specification: it added a `graph` field to `AppState`, invented routes `/graph/list` and `/graph/query` instead of `/graph/graphs`, `/graph/select`, `/graph/ask`, never created `router_with_graph`, and its four tests were *replaced* by differently named ones (one described as testing "document size limit" under the name `graph_unreachable_server_returns_502`). I rejected it entirely (worktree reset, nothing kept) and split the task into three narrower errands: (1) standalone `graph_routes.rs` with the tests inside it; (2) wiring (`app.rs`, `gateway.rs`, `main.rs`, appended tests); (3) views + CSV. Every errand's tests were compared token-for-token (ignoring whitespace and commas) with the code I supplied: all identical except one dropped comment line. Step 3 needed a compile-fix errand (a missing `Term` import after a 2700 s timeout) and a second fix errand for real bugs.

| Gate (final, tree cleaned with `cargo clean -p kr0ki-server` before the run because earlier errands had been killed by timeouts) | Command | Observation |
|---|---|---|
| fmt | `cargo fmt --all -- --check` | exit 0 |
| server unit tests | `cargo test -p kr0ki-server --bin kr0ki` | `38 passed; 0 failed`, including `every_registered_route_is_classified_and_every_classification_names_a_real_route` and the 10 `graph_routes` tests |
| server HTTP tests | `cargo test -p kr0ki-server --test http` | `127 passed; 0 failed` (incl. `wired_graph_routes_round_trip_through_the_gateway`, `a_read_only_identity_can_query_but_not_load`, `views_routes_follow_the_read_and_commit_grants`) |
| core lib | `cargo test -p kr0ki-core --lib` | `384 passed; 0 failed; 3 ignored` |
| clippy, whole workspace | `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, 0 `error` lines |
| panics | non-test `unwrap()`/`expect(` in `graph_routes.rs` | 0 |
| files | `git diff --stat` | `app.rs` (+18), `gateway.rs` (+11 rows/scan), `main.rs`, `graph_routes.rs` (new), `tests/http.rs` (append-only); `AppState` untouched |

Defects found by the Claude gate (not by the model's self-report):
1. **`csv_field` quote escaping was a no-op** (`if c == '"' { '"' } else { c }`): an inner double quote was never doubled, so a value like `a","b` broke out of its field (CSV injection / corrupt data). The formula branch also hardcoded `'=` for every leading character, turning `=a,b` into `'==a,b` and dropping `+`/`-`/`@`. Found by `csv_fields_are_quoted_and_formulas_neutralised`; replaced by a 7-line function supplied in the errand.
2. CSV and JSON exports were served as `text/plain`; found by `a_saved_view_runs_and_exports_in_three_formats`.
3. `GraphConfig::with_views` was dead code in the binary (clippy `-D warnings`); `from_env` now uses it.
4. A vacuous extra test (`graph_routes_test_module_is_compiled`) was added by the model; removed.

Adversarial review (fresh context):

| Finding | Triage | Evidence |
|---|---|---|
| request bodies buffered before the 64 KiB check (`views_put`, `/graph/select`, `/graph/ask`) | invalid | axum 0.7.9 caps `Bytes` extraction at `DEFAULT_LIMIT = 2_097_152` (`axum-core-0.4.5/src/ext_traits/request.rs:325`), so nothing larger than 2 MiB is buffered; the 64 KiB check is a tighter second bound (`an_oversized_query_body_is_413`) |
| `;` should also be a CSV formula prefix | invalid | the specified set is the OWASP set (`= + - @ TAB CR`); `;` is locale-specific and not part of it |
| double parse of SELECT/ASK in `views_run`; apostrophe handling; turtle export semantics; JSON content types on errors | invalid | inefficiency only / matches the specification |
| `views_get` leaks the stored view | invalid | the view is the resource; reading it requires the `model.read` grant |
| Spec-mapper (strict format) | H1-H5 each clause mapped to quoted lines | H6 `NONE` (a negative requirement; grep confirms 0). "NOT REQUIRED" lists only response-body choices |

## G8: final fresh-context review of the merged branch (ten chunks of 2-3k tokens each)

Chunks: A `graph/{mod,types}.rs`, B `graph/{mem,doc}.rs`, C `graph/http.rs`, D `graph/{ontology,goal}.rs`, E `graph/shapes.rs`, F `graph/saved_view.rs`, G/H the two halves of `graph_routes.rs`, I the diff of the existing files (`app.rs`, `gateway.rs`, `main.rs`, `rdf_store.rs`, `lib.rs`, `Cargo.toml`, `justfile`, `delegate-qwen38.sh`), J scripts and the bench. Each answered in a fresh pi session with no tools.

| Chunk / finding | Triage | Evidence |
|---|---|---|
| D, E, F: `NONE`; B: no defects found | none | |
| A1: the `SERVICE` refusal checks `parsed.to_sse().contains("(service ")`, a string match on a serialisation | valid (low), **accepted, follow-up** | `Cargo.lock` pins `spargebra 0.4.7` and `service_patterns_are_refused_wherever_they_appear` covers seven positions (plain, SILENT, OPTIONAL, sub-select, UNION, GRAPH, FILTER EXISTS), so a format change fails the build rather than silently dropping the invariant. Follow-up: walk the algebra instead of matching a string |
| **A3: `Rows::to_sparql_json` indexes `self.vars[i]` unguarded** | **valid (low), fixed** | `self.vars.get(i)`; test `rows_with_more_cells_than_variables_do_not_panic` |
| **G5 (`graph_routes`): in-memory queries run synchronously on the async runtime with no deadline** | **valid (medium), fixed** | reproduced by reading `MemBackend::select` (an `async fn` with no await point). Fix: `MemBackend: Clone` + `select_blocking`/`ask_blocking`; handlers run them in `spawn_blocking` under `GraphConfig.deadline` (default 10 s), timeout → `503 graph_unavailable`. Test `a_runaway_query_hits_the_deadline_and_does_not_stall_the_server` |
| G6: error messages expose internal backend URLs | valid (low), fixed | `Unavailable`/`Backend` now carry fixed texts, detail goes to stderr; test `backend_errors_do_not_leak_the_backend_url` |
| C1-C6 (`drop_graph` status handling, unbounded `graphs()`, `truncated` flag, discarded success body, empty `default=` through proxies, non-UTF-8 error bodies) | invalid | each contradicted by the code: non-2xx already maps to `Backend`; results are bounded by `MAX_ROWS` and the 16 MiB response cap; `truncated` is the documented signal; the live server accepts `?default=` (`live_default_graph_export_works`) |
| A2, A4-A6 (trait size contract, `#`/`?` in IRIs, charset, `&'static str`) | invalid | size is enforced inside `parse_document` for every backend; `#`/`?` are legal IRI characters; non-UTF-8 bodies fail to parse (fail closed) |
| G1-G4 (CSV apostrophe "not standard", "unbounded graph load", chunked bodies, IRI scheme SSRF) | invalid | the leading apostrophe is the standard neutralisation for `= + - @ TAB CR`; `/graph/load` has `DefaultBodyLimit::max(MAX_DOC_BYTES + 1024)` (quoted by the Spec-mapper); a graph IRI is only a name, never dereferenced by either backend |
| H1-H6 (path traversal in `/views/:id`, unbounded selects, no `views_put` limit, CSV unquoted, get-then-run race, header injection) | invalid | `is_valid_view_id` rejects `.` and `/` before any path is built; selects are capped by `MAX_ROWS` and the response cap; axum caps `Bytes` at 2 MiB; the race is benign; a body is not a header |
| **I (the diff of existing files)** | **discarded: fabricated** | the answer cites `req.json::<Value>()`, `self.views_dir.join(&view_id)` and `fs::write(..)`, none of which exists in that diff; the model did not read the input, so it is no evidence |
| J: bench `unwrap`s; `ASK {}` readiness probe trivial; `b00t-discover.sh` buffers unbounded output | low, accepted | the example `expect`s only on its own setup; the probe checks HTTP + SPARQL execution, which is what readiness means here; output is bounded by the 30 s timeout and held in memory once |
| **J: other containers on the default podman network can reach the unauthenticated Oxigraph port** | valid (low, infra), **accepted, follow-up** | the server binds `0.0.0.0` inside its container so the loopback-only host mapping can work; any container on the same network can reach `:7878` (read-write API, no auth). Follow-up: a dedicated podman network for the container |

### Process finding: the same fix needed a specification correction

My first version of the runaway-query test (400 triples, three-pattern cross join) took 64 s: the server correctly answered 503 at the deadline, but the abandoned blocking thread kept evaluating and the tokio test runtime waits for it on shutdown, in two test binaries. Measured throughput was about 1M solutions/s, so the test was resized (150 triples, 50 ms deadline): 3.7 s, same assertions.

## Final merge gate (definitive run on HEAD `44a876b`, 2026-10-18)

| Gate | Command | Observation |
|---|---|---|
| G1 | `cargo fmt --all -- --check` | exit 0 |
| G2 | `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, 0 `error` lines |
| G3 | `cargo test --workspace` | exit 0; **968 passed, 0 failed, 25 ignored**; `real 7m22.994s` (T0 baseline for `kr0ki-core` + `kr0ki-server`: 638 passing tests, fmt/clippy clean) |
| G3b | removed test attributes vs `main` | `git diff main...HEAD -U0 \| grep -cE '^-.*#\[(tokio::)?test\]'` = 0; only 7 lines were removed from existing files, all wiring/usage text (`main.rs` ×4, `delegate-qwen38.sh` ×3) |
| G4 | `KR0KI_TEST_OXIGRAPH=http://127.0.0.1:7878 cargo test -p kr0ki-core --lib graph::http -- --ignored --test-threads=1` | `live_oxigraph_satisfies_the_backend_contract`, `live_round_trip_keeps_languages_and_datatypes`, `live_default_graph_export_works`: `3 passed; 0 failed` against the pinned container |
| G5 | `bash scripts/tests/b00t-discover.test.sh`; `bash scripts/tests/oxigraph-up.test.sh` | `PASS=15 FAIL=0`; `PASS=9 FAIL=0` |
| G6 | `git diff --name-only main...HEAD` | 27 files, all in the plan's file table or its documented amendments; no stray files |
| G7 | this file | every NEO-CODER finding has a triage entry; the T3 benchmark output is recorded |
| G8 | ten fresh-context chunks | triaged above; 3 valid findings fixed, 2 valid-low findings accepted with a documented follow-up, 1 chunk discarded as fabricated |

### Merge decision

Zero valid findings are open *except two explicitly accepted, low-severity follow-ups*, which are the owner's to re-rank:
1. The `SERVICE` refusal matches a serialisation string (`to_sse()`); it is pinned by `Cargo.lock` and a seven-position test. Follow-up: walk the algebra.
2. The Oxigraph container is reachable from other containers on the default podman network (unauthenticated read-write). Follow-up: a dedicated podman network.

Not merged and not claimed: pushing, a PR, the stream bridge, the evidence bridge, pi using b00t as a live tool, conformant SHACL, and the budget layer (see "Not in this plan"). The Oxigraph container started during testing (`kr0ki-oxigraph`, pinned digest) is left running.
