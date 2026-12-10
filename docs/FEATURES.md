# OxidOWL v3.0.0 — Features

Oxidowl has been significantly enhanced with improvements that bring it up to competitive standards with major OWL reasoners while adding unique capabilities.

## Datatype, syntax and query boundaries

| Area | Behaviour |
|---|---|
| Unknown datatypes | The core reasoner and CLI are **strict** by default — an unrecognised datatype IRI or facet is a hard error (CLI exits non-zero without a verdict), matching HermiT's default `Configuration`. The OWLAPI `OWLReasonerFactory` path instead **ignores** unknown datatypes: membership is treated as arbitrary (no verdict is invented) and one warning is emitted per IRI, matching HermiT's factory. `reasoning.ignore_unsupported_datatypes` selects the ignore mode; the opt-in hypertableau engine declines and falls back to the strict engine. |
| Functional Syntax inverses | `ObjectInverseOf` parses in every object-property-expression position (for example `FunctionalObjectProperty(ObjectInverseOf(:p))`); an inverse expression inside `Declaration(ObjectProperty(...))` stays invalid, as OWL 2 requires. |
| `getDifferentIndividuals` | Complete by default: `performance.max_disjoint_individual_pair_checks` defaults to `0` (unlimited). A positive bound is a safety valve that warns and increments a truncation counter instead of silently truncating the answer. |
| `getUnsatisfiableClasses` | Complete by default: `performance.max_unsat_api_checks` defaults to `0` (unlimited), independent of the classification sweep budgets. Classes already proved bottom by the published hierarchy are included for free, `owl:Nothing` is always included, and the rest are probed. A positive bound warns, increments a truncation counter and returns a signalled subset instead of silently truncating the answer. |
| Inconsistent ontologies | Reasoning queries fail by default with `Inconsistent ontology: this query cannot be answered` (HermiT parity): the OWL API query methods, core `classify` / `realize` and conjunctive queries. `is_consistent` still answers `false` and explanations still work. `reasoning.throw_inconsistent_ontology_exception` (default **true**) set to `false` restores vacuous/ex-falso answers on all of them. CLI/core entailment checking (`-E`) is a deliberate exception that stays ex-falso to match the W3C `WebOnt-I5.8-010` case on both engines; OWL API `isEntailed` throws. |
| OWLAPI equivalence nodes | The OWLAPI reasoner returns **equivalence-class nodes**: top/bottom class nodes include all equivalents (the bottom node includes every unsatisfiable class), a named class is always in its own node, an anonymous expression with no named equivalents returns an empty node, and property top/bottom nodes include equivalents. Node grouping is order-independent. |
| Complex sub/super queries | `getSubClasses` / `getSuperClasses` accept **complex class expressions** via on-demand named-signature probes (typed cached check → full entailment oracle); `direct = true` filters intermediates, and `ce ≡ owl:Thing` / `ce ≡ owl:Nothing` short-circuits. `performance.max_hierarchy_probe_candidates` defaults to `0` (unlimited); a positive bound warns and returns a lower bound, never an unsound answer. |
| `direct` for domains/ranges | Object/data property domain and range queries honour `direct`: declared edges for `true`, the inherited closure for `false`. |
| Entailment capability | `isEntailmentCheckingSupported` matches `isEntailed` on all 38 axiom types; `HasKey` and `DatatypeDefinition` are advertised because they are answered. |

## EL Profile Optimization

For ontologies that conform to the OWL 2 EL profile, Oxidowl provides specialized polynomial-time reasoning. `Reasoner.classify()` **auto-detects** EL-conforming ontologies and can invoke the EL reasoner automatically; the observed speedup over full tableau classification is workload-dependent (up to ~100× on suitable inputs, not a general guarantee):

```rust
use oxidowl::{
    profiles::el_reasoner::ELReasoner,
    config::ReasonerConfig,
    ontology::Ontology,
};

// The main Reasoner auto-detects EL profiles:
//   reasoner.classify() → EL reasoner (if EL-conformant) else full tableau

// Or use the EL reasoner directly:
let mut el_reasoner = ELReasoner::new(ReasonerConfig::default());
el_reasoner.initialize(&ontology)?;
let classification = el_reasoner.classify()?;

println!("EL classification completed in polynomial time!");
```

## Explanation support (library, heuristic)

Explanation generation is a **library-only** extra. The reasoner can return a
heuristic set of supporting axioms for an entailment (`explain_entailment`) and
a hitting-set / black-box style justification (`JustificationComputer`). These
are heuristics, not proof certificates: no minimality, completeness or
proof-certificate guarantee is made for the returned sets. There is no
explanation CLI command, and the REST `/explain` endpoint is a **stub** that
returns an empty justification list. Formats are plain text, HTML, JSON and
Manchester syntax; there is no natural-language or proof-tree export.

See [Theory and verification of non-HermiT extras](EXTRAS.md) for the full
scope and verification status of this and other extras.

## Multi-Protocol Server Support

Run Oxidowl as a server with multiple protocol interfaces. **Note:** By default, the reasoner runs without servers. Use the `--enable-server` flags to start web services.

**OWLlink status:** OWLlink is **not a conforming implementation**. The CLI
OWLlink server command is currently commented out, the `server`-feature HTTP
route is experimental, and the OWLlink file parser is substring-based and does
**not** load an ontology or deserialize requests. The flags and example below
are retained for API compatibility; do not rely on them as a working protocol.

### Starting the Server

```bash
# Start REST API server on default port (8080)
oxidowl --enable-server ontology.owl

# Start on a custom port
oxidowl --enable-server --server-port 9090 ontology.owl

# OWLlink flag exists; the CLI OWLlink server command is currently disabled
# (experimental HTTP route only — see the status note above)

# Start SPARQL endpoint
oxidowl --enable-sparql --sparql-port 8082 ontology.owl

# Combined flags (the OWLlink part is disabled; REST/SPARQL are experimental)
oxidowl --enable-server --server-port 8080 \
        --enable-owllink --owllink-port 8081 \
        --enable-sparql --sparql-port 8082 \
        ontology.owl

# Bind to all interfaces (for remote access).
# WARNING: a non-loopback bind FAILS CLOSED unless OXIDOWL_AUTH_TOKEN is set;
# with the token set, every REST/OWLlink/SPARQL route requires a bearer token.
oxidowl --enable-server --server-bind 0.0.0.0 --server-port 8080 ontology.owl
```

#### Environment variables (`OXIDOWL_*`)

| Variable | Default | Effect |
|---|---|---|
| `OXIDOWL_AUTH_TOKEN` | unset | unset → loopback-only binds; **required for any non-loopback bind** and enables bearer auth on all server routes |
| `OXIDOWL_ALLOWED_ORIGINS` | unset (no cross-origin grants) | comma-separated CORS origin allowlist — never `*` |
| `OXIDOWL_SPARQL_QUERY_TIMEOUT_SECS` | `10` | SPARQL query timeout |
| `OXIDOWL_SPARQL_MAX_ROWS` | `10000` | SPARQL result row cap |
| `OXIDOWL_HYPER` | unset (= traditional) | `1`/`true` opts into the experimental hypertableau engine |

See `SECURITY.md` for the full security posture.

### SPARQL Endpoint

```bash
# Query via SPARQL (using oxigraph integration)
curl -X POST http://localhost:8081/sparql \
  -H "Content-Type: application/sparql-query" \
  -d "SELECT ?class WHERE { ?class a owl:Class }"
```

### OWLlink Protocol (demo only — not conforming)

The example shows the intended request shape, not a supported protocol exchange:

```xml
<!-- OWLlink request -->
<RequestMessage xmlns="http://www.owllink.org/owllink#">
    <CreateKB kb="medical" />
    <LoadOntology kb="medical">
        <IRI>http://example.org/medical.owl</IRI>
    </LoadOntology>
    <IsConsistent kb="medical" />
</RequestMessage>
```

### REST API

```bash
# Check consistency via REST API
curl -X GET http://localhost:8082/api/v1/consistency

# Perform classification
curl -X POST http://localhost:8082/api/v1/classify

# Get explanations (stub — returns an empty justification list)
curl -X POST http://localhost:8082/api/v1/explain \
  -H "Content-Type: application/json" \
  -d '{"inference_type": "subsumption", "axiom": "Human \u2286 Animal"}'
```

**Stub endpoints:** `/explain` returns an empty justification list,
`/entailment` returns `entailed: false` with a not-implemented note, and
`/sameIndividuals` / `/differentIndividuals` return fixed empty lists. The
library API and the CLI consistency/query commands are the real reasoning paths.

### Library Usage with Server

```rust
use oxidowl::{Reasoner, ReasonerConfig, OntologyFormat};

#[cfg(feature = "server")]
#[tokio::main]
async fn main() -> oxidowl::Result<()> {
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology_from_file("ontology.owl", OntologyFormat::Auto)?;

    // Start server on port 8080
    let mut server_manager = reasoner.start_server_on_port(8080).await?;

    println!("Server running on http://127.0.0.1:8080");

    // Wait for Ctrl+C
    tokio::signal::ctrl_c().await.unwrap();

    // Stop servers gracefully
    server_manager.stop_all().await?;
    Ok(())
}
```

See [examples/server_example.rs](../examples/server_example.rs) for a complete example.

## Advanced Import Resolution

Handle complex ontology imports with sophisticated resolution:

```rust
use oxidowl::import::resolver::{ImportResolver, ImportResolverConfig};

let config = ImportResolverConfig {
    base_directories: vec![
        PathBuf::from("./ontologies"),
        PathBuf::from("./imports"),
    ],
    allow_remote: true,
    max_depth: 10,
};

let resolver = ImportResolver::new().with_config(config);

// Add IRI mappings for local resolution
resolver.add_iri_mapping(
    "http://purl.obolibrary.org/obo/go.owl".to_string(),
    "./local-cache/go.owl".to_string(),
).await?;

// Load ontology with all imports resolved
let imported_ontology = resolver
    .load_with_imports("http://example.org/my-ontology.owl", None)
    .await?;
```

## Configuration

Oxidowl supports extensive configuration options:

```rust
use oxidowl::config::{ReasonerConfig, TableauAlgorithm};

let config = ReasonerConfig {
    reasoning: ReasoningConfig {
        tableau_algorithm: TableauAlgorithm::Traditional,
        timeout: Some(std::time::Duration::from_secs(300)),
        ..Default::default()
    },
    ..Default::default()
};
```

### Import / local-path posture

The `[import]` section (`oxidowl::config::ImportConfig`) controls how document-declared
`owl:imports` may reach the network and the filesystem:

```toml
[import]
allow_remote_imports = false   # default-deny for http(s) imports (opt in explicitly)
import_timeout_secs = 30
import_max_bytes = 16777216    # streaming response cap
import_max_redirects = 3       # each hop re-validated (scheme/host/IP + DNS pinning)
local_root = "/srv/ontologies" # optional local-path confinement
```

- **`allow_remote_imports` (default `false`)** — remote imports are denied before any DNS
  query or socket; when opted in, every hop is guarded (scheme allowlist, hostname/IP
  blocklist, DNS pinning against rebinding, manual redirect revalidation, timeout,
  streaming byte cap).
- **`local_root` (default unset) — the local-path decision.**  *Unset* = **local-CLI trust**:
  a `file://`, absolute or relative path declared by a document is read as-is, which is
  the historical behaviour and is right for an operator-driven CLI.  *Set* = **service
  posture**: every local path is canonicalized (resolving `..` and symlinks) and must live
  under the canonicalized root, otherwise the import fails with a clear error before the
  file is opened (fail-closed if the root itself cannot be canonicalized).  It applies to
  `ImportManager`, `ImportResolver`, `OntologyLoader` (import closure + explicit
  `load_file`/`load_gzip`/`load_xz`) and to `FileDocumentSource::with_local_root` /
  `GzipDocumentSource::with_local_root`.

## SHACL Validation

Oxidowl implements a **subset** of [W3C SHACL](https://www.w3.org/TR/shacl/):
SHACL Core constraints plus a SELECT-based SHACL-SPARQL subset, backed by the
embedded Oxigraph SPARQL store. `sh:entailment` is not supported, and no W3C
SHACL conformance-suite score is claimed. See [SHACL.md](SHACL.md) for the
implemented constraint list.

```rust
use oxidowl::validation::shacl::ShaclValidator;

let shapes_ttl = r#"
  @prefix sh:  <http://www.w3.org/ns/shacl#> .
  @prefix ex:  <http://example.org/> .
  @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .

  ex:PersonShape a sh:NodeShape ;
    sh:targetClass ex:Person ;
    sh:property [
      sh:path     ex:name ;
      sh:datatype xsd:string ;
      sh:minCount 1 ;
    ] .
"#;

let data_ttl = r#"
  @prefix ex: <http://example.org/> .
  ex:Alice a ex:Person ; ex:name "Alice" .
  ex:Bob   a ex:Person .   # missing ex:name — violation
"#;

let mut validator = ShaclValidator::new(shapes_ttl, data_ttl)?;
let report = validator.validate()?;

println!("conforms: {}", report.conforms);
for result in &report.results {
    println!("  violation at: {:?}", result.focus_node);
}
```

### Supported SHACL Constraints

| Category | Constraints |
|---|---|
| Value type | `sh:class`, `sh:datatype`, `sh:nodeKind` |
| Cardinality | `sh:minCount`, `sh:maxCount` |
| Value range | `sh:minExclusive/Inclusive`, `sh:maxExclusive/Inclusive` |
| String-based | `sh:minLength`, `sh:maxLength`, `sh:pattern`, `sh:languageIn`, `sh:uniqueLang` |
| Property pair | `sh:equals`, `sh:disjoint`, `sh:lessThan`, `sh:lessThanOrEquals` |
| Logical | `sh:not`, `sh:and`, `sh:or`, `sh:xone` |
| Shape-based | `sh:node`, `sh:qualifiedValueShape` |
| Other | `sh:closed`, `sh:hasValue`, `sh:in` |
| SPARQL | `sh:sparql` SELECT-based constraints |

All five W3C target types are supported: `sh:targetClass`, `sh:targetNode`, `sh:targetSubjectsOf`, `sh:targetObjectsOf`, and implicit class targets.

See [SHACL.md](SHACL.md) for the full constraint reference and architecture overview.

## OWL 2 Profile Reasoning

Oxidowl ships specialised reasoners and validators for all four OWL 2 sub-profiles, allowing ontologies to opt into lighter-weight reasoning engines when the full DL semantics are not required:

| Profile | Complexity | Implementation |
|---|---|---|
| OWL 2 EL | Polynomial time | `ELReasoner` — completion-rule saturation |
| OWL 2 QL | Polynomial query answering | `QLValidator` — conjunctive query rewriting |
| OWL 2 RL | Polynomial materialisation | `RLReasoner` — forward-chaining materialisation |
| OWL 2 DL | ExpTime-complete | Default traditional tableau (`OXIDOWL_HYPER=1` opts into the hypertableau; `ProfileOptimised` selects EL/RL/QL with guards + fallback) |

The specialised engines are **opt-in** via `ProfileOptimised`. Selection
requires both profile conformance and a default-deny axiom-coverage guard;
uncovered axioms fall back to the general tableau, and consistency may be
proved by a canonical one-element model. These engines are based on the W3C
OWL 2 Profiles specifications, but are **not** HermiT-complete and are **not**
certified by a W3C profile conformance suite. On some ontologies the RL engine
may publish a larger class hierarchy than the general engine; this difference
is documented rather than treated as a conformance claim.

### OWL 2 RL Reasoner

```rust
use oxidowl::profiles::rl_reasoner::RLReasoner;
use oxidowl::config::ReasonerConfig;

let mut rl_reasoner = RLReasoner::new(ReasonerConfig::default());
rl_reasoner.load_axioms(ontology.axioms())?;
let classification = rl_reasoner.classify().await?;
println!("RL materialisation complete — {} facts inferred",
         classification.hierarchy.len());
```

### Profile Validation

```rust
use oxidowl::profiles::{ProfileValidator, OWL2Profile};

// Validate that an ontology conforms to a specific profile
let report = ontology.validate_profile(OWL2Profile::EL)?;
if !report.is_valid() {
    for violation in report.violations() {
        eprintln!("Profile violation: {:?}", violation);
    }
}
```

## Distributed reasoning (experimental stubs)

The distributed modules expose an API skeleton for splitting work and
aggregating results. **Discovery and fault tolerance are stubs**, there is no
CLI or server surface, and no correctness or failure-recovery guarantee is
made for this path. Use the supported single-process reasoner for actual
reasoning tasks; see [Theory and verification of non-HermiT extras](EXTRAS.md).

## SPARQL UPDATE

Oxidowl supports dynamic ontology mutation via SPARQL `INSERT DATA` and `DELETE DATA` operations, proxied through the embedded Oxigraph store:

```rust
// INSERT DATA — add class assertions at runtime
let insert = r#"
    INSERT DATA {
        <http://example.org/John> rdf:type <http://example.org/Person> .
        <http://example.org/John> <http://example.org/age> "30" .
    }
"#;
reasoner.execute_sparql_query(insert)?;

// DELETE DATA — retract triples
let delete = r#"
    DELETE DATA {
        <http://example.org/John> <http://example.org/age> "30" .
    }
"#;
reasoner.execute_sparql_query(delete)?;
```

See [examples/sparql_update_example.rs](../examples/sparql_update_example.rs) for complete usage.

## ABox Reasoning and `member()` Queries

Oxidowl performs full **OWL DL ABox classification**: given a set of individuals and a TBox, it can determine whether each individual is a member of any class expression — including complex expressions defined via `owl:equivalentClass`, `owl:someValuesFrom`, `owl:intersectionOf`, `owl:unionOf`, and `owl:hasValue`.

This enables the `member(classExpr)` pattern used in SMOL/SPARQL rule engines:

```rust
use oxidowl::ontology::{ClassExpression, Individual, NamedIndividual, IRI};
use oxidowl::ReasoningService;

// Build class expression: domain:Overloaded (defined in TBox via equivalentClass + someValuesFrom)
let overloaded = ClassExpression::class(IRI::new("http://example.org/Overloaded"));

// Build individual reference
let server = Individual::named("http://example.org/server1");

// OWL DL membership query: is server \u2208 Overloaded?
// This unfolds owl:equivalentClass chains and checks owl:someValuesFrom restrictions
let is_overloaded = reasoning_service.is_member_of(&server, &overloaded).await?;
println!("Server is overloaded: {is_overloaded}");

// Equivalent call via is_instance_of
let also_overloaded = reasoning_service.is_instance_of(&server, &overloaded).await?;

// Get all instances of a class expression (runs over every ABox individual)
let overloaded_servers = reasoning_service.get_instances(&overloaded, false).await?;
println!("Overloaded servers: {}", overloaded_servers.len());
```

### How Instance Membership Is Decided

The checker applies these strategies in order, falling through to the tableau only when earlier stages cannot determine the answer:

| Step | What is checked |
|---|---|
| 1 | Explicit `owl:ClassAssertion` for the target class |
| 2 | Subclass hierarchy — asserted type \u2286 target |
| 3 | `owl:equivalentClass` unfolding — evaluate complex expression against the ABox |
| 4 | Transitive `owl:subClassOf` chains up through the hierarchy |
| Fallback | Full tableau expansion via `check_instance` |

**Step 3** supports the following complex constructors in equivalent-class definitions:

| Constructor | Semantics |
|---|---|
| `owl:intersectionOf` | All operands must be satisfied (conjunction) |
| `owl:unionOf` | At least one operand must be satisfied (disjunction) |
| `owl:someValuesFrom` | \u2265 1 role-filler satisfying the restriction class |
| `owl:hasValue` | Role-filler equals the specified individual |
| `xsd:DataSomeValuesFrom` | \u2265 1 data property value satisfying the datatype |
| `xsd:DataHasValue` | Data property value equals the specified literal |

This means ontologies where a class `C` is defined as:
```turtle
:Overloaded owl:equivalentClass [
    owl:intersectionOf (
        :Server
        [ owl:onProperty :hasLoad ;
          owl:someValuesFrom :HighLoad ]
    )
] .
```
will correctly classify individual `server1` as `:Overloaded` if it has:
- an explicit `rdf:type :Server` assertion, **and**
- an `:hasLoad` property pointing to an individual typed as `:HighLoad`.

## ML-Enhanced Query Engine

The advanced conjunctive query engine can use a Candle-backed optimizer to
predict join orderings, pruning strategies and execution priorities at runtime.
This is a **performance heuristic**, library-only and smoke-tested; it is not a
validated reasoning capability and does not change verdicts:

```rust
use oxidowl::query::advanced::{AdvancedExecutionEngine, AdvancedExecutionConfig};
use oxidowl::query::advanced::execution_engine::{ExecutionConstraints, ExecutionPriority};

let config = AdvancedExecutionConfig::default();
let engine = AdvancedExecutionEngine::new(ontology_arc, reasoning.clone(), config);

let constraints = ExecutionConstraints {
    max_execution_time: Some(Duration::from_secs(10)),
    min_confidence: Some(0.8),
    priority: ExecutionPriority::High,
    ..Default::default()
};

let result = engine.execute(query, constraints).await?;
println!("Executed {} atoms with {} joins", result.atom_count, result.join_count);
```

Enable with the `ml` feature flag:

```toml
oxidowl = { version = "1.0", features = ["ml"] }
```

## Updates and classification

Ontology updates are handled by a **full recompute**. Classification is
correct but not incremental: no changed-concept delta is published and no
incremental-classification API is exposed. Internal dependency-tracking helpers
exist, but they do not provide an incremental reasoning path.

## Formats and mapping limits

"Stable" for the supported syntaxes means ontology **loading and
serialization** (Turtle, RDF/XML, N-Triples, JSON-LD, Functional Syntax,
Manchester syntax and others — see [Supported Formats](../README.md#supported-formats)).
The RDF-to-OWL mapping is **lossy for some constructs**: not every RDF graph
shape round-trips into an equivalent OWL 2 DL ontology. The exact supported and
lossy cases are documented in [RDF_COMPATIBILITY.md](RDF_COMPATIBILITY.md).

## Formal Verification with Kani

Oxidowl ships Kani proof harnesses that can be run with `cargo kani` to verify critical memory-safety and correctness properties of the core algorithms:

```bash
# Run all Kani proof harnesses (requires kani installed)
cargo kani

# Enable the kani feature manually
cargo build --features kani
```

The harnesses cover tableau expansion rules, blocking checks, and cache invariants. See the `src/proofs/` directory for the full set of proofs.

## Advanced Cache Strategies

Oxidowl provides a tunable multi-strategy cache layer for blocking candidates, subsumption results, and classification outcomes:

```rust
use oxidowl::cache_strategies::{LRUCache, LFUCache, EvictionStrategy};

// Choose an eviction policy suited to your workload
let mut cache = LRUCache::new(10_000);                  // Recency-based
let mut cache = LFUCache::with_strategy(                 // Frequency-based
    EvictionStrategy::LRUFU, 10_000);

// TTL-based expiry for time-sensitive data
let mut ttl_cache = LRUCache::with_ttl(1_000, Duration::from_secs(60));
```

### Available Eviction Strategies

| Strategy | Description |
|---|---|
| `LRU` | Evict least-recently-used entries |
| `LFU` | Evict least-frequently-used entries |
| `LRUFU` | Combine recency and frequency scoring |
| `SizeBased` | Evict when aggregate byte size exceeds limit |
| `TTL` | Evict entries older than a time-to-live threshold |

## Observability

Prometheus metrics can be exported from the server or written to a textfile by
batch runs. Metrics are opt-in via the `metrics` Cargo feature (the `server`
feature implies it; the default build does not).

| Feature | Status | Notes |
|---|---|---|
| Prometheus metrics export | **Stable (opt-in)** | 30 frozen families: reasoning counters and gauges projected from cumulative statistics at scrape time, boundary operation durations, errors by bounded kind, last-success, last-loaded-ontology gauges and process metrics recorded when they happen, plus the two monitor families from runtime monitoring. Authenticated top-level `GET /metrics` with the `server` feature; atomic textfile via `--metrics-file` (POSIX atomicity only) or `[observability] textfile_path`. Label values come from a fixed vocabulary — no ontology data is ever a label. See [OBSERVABILITY.md](OBSERVABILITY.md) for the contract, examples, alerts and limits, and [grafana/oxidowl-dashboard.json](grafana/oxidowl-dashboard.json) for a ready-to-import dashboard. |

## Runtime monitoring (opt-in)

| Feature | Status | Notes |
|---|---|---|
| Runtime monitoring (opt-in) | **Opt-in** | Watches boundary operations, memory samples and consistency verdicts against five built-in rules (slow operation >1000 ms, error burst >2 in 10, high memory >1 GiB, inconsistency, missed success) with an operator spec override. Enabled by `--features runtime-monitoring` (implies `metrics`; not in the default build), `[observability.runtime_monitoring]` (`enabled`, `spec_path`), `--monitor-spec <PATH>` (implies enabled) or disabled by `--no-runtime-monitoring` (authoritative in any flag order). No verdict change (W3C 532/532 with the feature). Violations → `oxidowl_monitor_violations_total` with static built-in labels or `custom` (the operator's rule name appears only in logs); channel overflow → `oxidowl_monitor_events_dropped_total`, which has no numeric series until the first drop. Spec-author caps: 256 KiB, 32 nesting depth, 128 `if`, 2000 tokens, window ≤10000, `include` forbidden. Limits: fail-open is not absolute under a `panic = "abort"` release profile; the fixed caps are tied to the bundled specification engine (an upgrade requires re-running the adversarial probes). See [OBSERVABILITY.md](OBSERVABILITY.md#runtime-monitoring). |
