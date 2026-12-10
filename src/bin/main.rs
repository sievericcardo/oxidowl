//! Main executable for the Oxidowl reasoner
//!
//! This binary provides a command-line interface
// supporting all major reasoning tasks and server modes.

// Mirror the library keep-list: these lints encode intentional CLI/design
// decisions and cannot be inherited from the library crate.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::missing_errors_doc,
    clippy::unnecessary_wraps,
    clippy::unused_self,
    clippy::unused_async,
    clippy::match_same_arms,
    clippy::format_push_string,
    clippy::needless_pass_by_value,
    clippy::struct_excessive_bools,
    clippy::self_only_used_in_recursion,
    clippy::ref_option,
    clippy::inline_always,
    clippy::struct_field_names,
    clippy::too_many_lines, // complex domain logic (tableau/parsers); splitting these is high-risk
    clippy::large_enum_variant
)]

use clap::{Parser, Subcommand, ValueEnum};
use oxidowl::{
    Result,
    config::ReasonerConfig,
    core::reasoner::Reasoner,
    ontology::OntologyFormat,
    ontology::properties::{DataPropertyHierarchy, ObjectPropertyHierarchy},
    ontology::{DataPropertyExpression, ObjectPropertyExpression},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(feature = "metrics")]
use oxidowl::observability::{
    Label, LabelKey, Registry, accumulated_statistics, finish_operation, init_process_clock,
    install_global_registry, project_statistics, record_ontology_gauges, sample_process_metrics,
    textfile::write_atomic,
};
#[cfg(feature = "metrics")]
use std::sync::{Mutex, PoisonError};

/// Wrap one batch-CLI boundary call. Without `metrics` it is exactly the
/// original call — no clock, no handle, no code on the default path.
macro_rules! observed_call {
    ($label:ident, $call:expr) => {{
        #[cfg(feature = "metrics")]
        {
            let started = std::time::Instant::now();
            let result = $call;
            finish_operation(
                oxidowl::observability::OperationLabel::$label,
                started,
                &result,
            );
            result
        }
        #[cfg(not(feature = "metrics"))]
        {
            let _ = stringify!($label);
            $call
        }
    }};
}

/// Batch load boundary: time the load, then set the ontology gauges from the
/// last successfully loaded ontology. Failures never move the gauges.
#[cfg(feature = "metrics")]
fn observed_load(reasoner: &mut Reasoner, path: &Path, format: OntologyFormat) -> Result<()> {
    let started = std::time::Instant::now();
    let result = reasoner.load_ontology_from_file(path, format);
    finish_operation(
        oxidowl::observability::OperationLabel::Load,
        started,
        &result,
    );
    if result.is_ok()
        && let Some(ontology) = reasoner.get_ontology()
        && let Ok(guard) = ontology.read()
    {
        record_ontology_gauges(&guard);
    }
    result
}

#[cfg(not(feature = "metrics"))]
fn observed_load(reasoner: &mut Reasoner, path: &Path, format: OntologyFormat) -> Result<()> {
    reasoner.load_ontology_from_file(path, format)
}

/// Batch consistency boundary: report the verdict to the runtime monitor
/// without changing it. Without the feature this is the plain call.
#[cfg(feature = "runtime-monitoring")]
fn observed_consistency(reasoner: &Reasoner) -> Result<bool> {
    let result = reasoner.is_consistent();
    if let Ok(consistent) = &result {
        oxidowl::observability::monitor::emit_consistency_result(*consistent);
    }
    result
}

#[cfg(not(feature = "runtime-monitoring"))]
fn observed_consistency(reasoner: &Reasoner) -> Result<bool> {
    reasoner.is_consistent()
}

/// Batch-mode metrics exporter, installed only when collection is active.
///
/// `enabled = false` is a true no-op: no registry is created and no file is
/// written. An explicit `--metrics-file` overrides `enabled = false` (the CLI
/// flag is an intentional, documented opt-in).
#[cfg(feature = "metrics")]
struct BatchMetrics {
    path: PathBuf,
    registry: Arc<Registry>,
    contract: Option<Mutex<oxidowl::observability::ContractMetrics>>,
}

#[cfg(feature = "metrics")]
impl BatchMetrics {
    fn install(config: &oxidowl::config::ReasonerConfig) -> Option<Self> {
        if !config.observability.enabled {
            return None;
        }
        let path = config.observability.textfile_path.clone()?;
        // The process-wide recorder must write into this same registry.
        let registry = install_global_registry();
        let contract = match registry.install_contract() {
            Ok(handles) => Some(Mutex::new(handles)),
            Err(error) => {
                eprintln!(
                    "warn: metrics contract unavailable, exporting without projections: {error}"
                );
                None
            }
        };
        // Set once at exporter startup; the value is a &'static str. Never
        // panic: a scraped process must stay alive even if the table changes.
        if let Some(build_info) = registry.gauge("oxidowl_build_info") {
            build_info.set(
                &[Label::new(LabelKey::Version, env!("CARGO_PKG_VERSION"))],
                1.0,
            );
        }
        Some(Self {
            path,
            registry,
            contract,
        })
    }

    /// Called once after a batch command finishes, on both success and failure.
    /// A write error emits one stderr line and never changes the exit code.
    fn finish(&self) {
        let statistics = accumulated_statistics();
        if let Some(contract) = &self.contract {
            let mut handles = contract.lock().unwrap_or_else(PoisonError::into_inner);
            // Sampled before the write, like a scrape: the file reflects this
            // process's RSS/CPU/start time at export time.
            sample_process_metrics(&handles);
            project_statistics(&statistics, &mut handles);
        }
        if let Err(error) = write_atomic(&self.path, &self.registry) {
            eprintln!("warn: metrics textfile not written: {error}");
        }
    }
}

/// Options controlling what steps are performed in full reasoning.
struct FullReasoningOptions {
    skip_classification: bool,
    skip_object_properties: bool,
    skip_data_properties: bool,
    skip_consistency: bool,
    skip_pretty_print: bool,
}
use tracing::{Level, error, info};
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Parser)]
#[command(name = "oxidowl")]
#[command(about = "A tableau-based reasoner for the Description Logic SROIQV(D)")]
#[command(version = oxidowl::VERSION)]
#[command(author = "Team Oxidowl")]
#[command(long_about = None)]
struct Cli {
    /// Input ontology files
    #[arg(value_name = "FILE")]
    input: Vec<PathBuf>,

    /// Configuration file
    #[arg(long)]
    config: Option<PathBuf>,

    /// Timeout in seconds for reasoning tasks (no timeout by default)
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,

    /// Memory cap for reasoning tasks in MB (0 = unlimited; overrides
    /// `reasoning.max_memory_mb` from the config file)
    #[arg(long, value_name = "MB")]
    max_memory_mb: Option<u64>,

    /// Verbose output
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,

    /// Quiet mode (suppress non-error output)
    #[arg(short, long)]
    quiet: bool,

    /// Load ontologies (similar to `HermiT`'s -l)
    #[arg(short = 'l', long)]
    load: bool,

    /// Perform class classification (similar to `HermiT`'s -c)
    #[arg(short = 'c', long)]
    classify: bool,

    /// Classify object properties (similar to `HermiT`'s -O)
    #[arg(short = 'O', long)]
    classify_object_properties: bool,

    /// Classify data properties (similar to `HermiT`'s -D)
    #[arg(short = 'D', long)]
    classify_data_properties: bool,

    /// Check consistency (similar to `HermiT`'s -k)
    #[arg(short = 'k', long)]
    consistency: bool,

    /// Pretty print the hierarchy (similar to `HermiT`'s -P)
    #[arg(short = 'P', long)]
    pretty_print: bool,

    /// Only check direct relationships (similar to `HermiT`'s -d)
    #[arg(short = 'd', long)]
    direct: bool,

    /// Output file for results
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Input format
    #[arg(short, long, value_enum)]
    format: Option<InputFormat>,

    /// Default namespace for entity resolution
    #[arg(short, long)]
    namespace: Option<String>,

    /// Get subclasses of a class (similar to `HermiT`'s -s)
    #[arg(short = 's', long, value_name = "CLASS")]
    subclasses: Option<String>,

    /// Get superclasses of a class (similar to `HermiT`'s -S)
    #[arg(short = 'S', long, value_name = "CLASS")]
    superclasses: Option<String>,

    /// Get equivalent classes of a class (similar to `HermiT`'s -e)
    #[arg(short = 'e', long, value_name = "CLASS")]
    equivalent_classes: Option<String>,

    /// Get unsatisfiable classes (similar to `HermiT`'s -U)
    #[arg(short = 'U', long)]
    unsatisfiable_classes: bool,

    /// Check entailment (similar to `HermiT`'s --checkEntailment): the value
    /// is the *premise* file, the positional input file is the *conclusion*.
    /// Prints a per-axiom verdict and exits 0 iff every conclusion axiom is
    /// entailed by the premise, 1 otherwise.
    #[arg(long, value_name = "PREMISE_FILE")]
    check_entailment: Option<PathBuf>,

    /// Print available prefixes (similar to `HermiT`'s --print-prefixes)
    #[arg(long)]
    print_prefixes: bool,

    /// Dump DL clauses (similar to `HermiT`'s --dump-clauses)
    #[arg(long)]
    dump_clauses: bool,

    /// Enable web server for OWLlink/SPARQL/REST API
    #[arg(long)]
    enable_server: bool,

    /// Server port (default: 8080)
    #[arg(long, value_name = "PORT")]
    server_port: Option<u16>,

    /// Server bind address (default: 127.0.0.1)
    #[arg(long, value_name = "ADDRESS")]
    server_bind: Option<String>,

    /// Write a Prometheus textfile for node_exporter after a batch command
    /// (and at server startup/shutdown). Implies metrics collection even when
    /// `[observability] enabled = false`. Available only with `--features metrics`.
    #[cfg(feature = "metrics")]
    #[arg(long, value_name = "PATH")]
    metrics_file: Option<PathBuf>,

    /// Override the built-in RTLOla spec with an operator file. Available only
    /// with `--features runtime-monitoring`; implies monitoring is enabled.
    #[cfg(feature = "runtime-monitoring")]
    #[arg(long, value_name = "PATH")]
    monitor_spec: Option<PathBuf>,

    /// Keep the runtime monitor off even when the feature and config enable it.
    #[cfg(feature = "runtime-monitoring")]
    #[arg(long)]
    no_runtime_monitoring: bool,

    /// Enable `OWLlink` server
    #[arg(long)]
    enable_owllink: bool,

    /// `OWLlink` server port (default: 8081)
    #[arg(long, value_name = "PORT")]
    owllink_port: Option<u16>,

    /// Enable SPARQL server
    #[arg(long)]
    enable_sparql: bool,

    /// SPARQL server port (default: 8082)
    #[arg(long, value_name = "PORT")]
    sparql_port: Option<u16>,

    /// RDF version to use (default: auto-detect)
    #[arg(long, value_enum)]
    rdf_version: Option<RdfVersion>,

    /// Strict RDF 1.1 mode (reject RDF-star and RDF 1.2 features)
    #[arg(long)]
    strict_rdf11: bool,

    /// Export format version for output
    #[arg(long, value_enum)]
    export_format_version: Option<RdfVersion>,

    /// Convert RDF 1.1 reification patterns to RDF-star quoted triples
    #[arg(long)]
    convert_reification: bool,

    /// Downgrade to RDF 1.1 for legacy export (may lose information)
    #[arg(long)]
    downgrade_to_rdf11: bool,

    /// Use legacy subcommand mode (for backward compatibility)
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Clone)]
enum Commands {
    /// Parse and preprocess ontologies (legacy mode)
    Load {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Full reasoning suite (legacy mode)
    FullReasoning {
        /// Input ontology files
        #[arg(value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,

        /// Skip class classification
        #[arg(long)]
        skip_classification: bool,

        /// Skip object property classification  
        #[arg(long)]
        skip_object_properties: bool,

        /// Skip data property classification
        #[arg(long)]
        skip_data_properties: bool,

        /// Skip consistency check
        #[arg(long)]
        skip_consistency: bool,

        /// Skip pretty printing
        #[arg(long)]
        skip_pretty_print: bool,

        /// Only check direct relationships
        #[arg(short = 'd', long)]
        direct: bool,
    },

    /// Check ontology consistency (similar to `HermiT`'s -k)
    Consistency {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,

        /// Class IRI to check for satisfiability (default: check overall consistency)
        #[arg(short = 'x', long, value_name = "IRI")]
        class_iri: Option<String>,
    },

    /// Perform ontology classification (similar to `HermiT`'s -c)
    Classification {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Default namespace for entity resolution
        #[arg(short, long, value_name = "NAMESPACE")]
        namespace: Option<String>,

        /// Output file for class hierarchy
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,

        /// Pretty print the hierarchy with proper indentation (similar to `HermiT`'s -P)
        #[arg(short = 'P', long)]
        pretty_print: bool,
    },

    /// Classify object properties (similar to `HermiT`'s -O)
    ClassifyObjectProperties {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Output file for object property hierarchy
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,

        /// Pretty print the hierarchy (similar to `HermiT`'s -P)
        #[arg(short = 'P', long)]
        pretty_print: bool,
    },

    /// Classify data properties (similar to `HermiT`'s -D)
    ClassifyDataProperties {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Output file for data property hierarchy
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,

        /// Pretty print the hierarchy (similar to `HermiT`'s -P)
        #[arg(short = 'P', long)]
        pretty_print: bool,
    },

    /// Check class satisfiability
    Satisfiability {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Class IRI to check
        #[arg(short = 'x', long, value_name = "IRI")]
        class_iri: String,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Get subclasses of a class (similar to `HermiT`'s -s)
    Subclasses {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Class IRI to get subclasses for
        #[arg(short = 'x', long, value_name = "IRI")]
        class_iri: String,

        /// Return only direct subclasses (similar to `HermiT`'s -d)
        #[arg(short = 'd', long)]
        direct: bool,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Get superclasses of a class (similar to `HermiT`'s -S)
    Superclasses {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Class IRI to get superclasses for
        #[arg(short = 'x', long, value_name = "IRI")]
        class_iri: String,

        /// Return only direct superclasses (similar to `HermiT`'s -d)
        #[arg(short = 'd', long)]
        direct: bool,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Get equivalent classes of a class (similar to `HermiT`'s -e)
    EquivalentClasses {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Class IRI to get equivalent classes for
        #[arg(short = 'x', long, value_name = "IRI")]
        class_iri: String,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Get unsatisfiable classes (similar to `HermiT`'s -U)
    UnsatisfiableClasses {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Check entailment between premise and conclusion ontologies (similar to `HermiT`'s --checkEntailment):
    /// premise ⊨ conclusion holds iff *every* axiom of the conclusion is
    /// entailed by the premise. Prints a per-axiom verdict; exits 0 iff all
    /// axioms are entailed, 1 otherwise.
    CheckEntailment {
        /// Premise ontology file (similar to `HermiT`'s --premise)
        #[arg(long, value_name = "FILE")]
        premise: PathBuf,

        /// Conclusion ontology file (similar to `HermiT`'s --conclusion)
        #[arg(long, value_name = "FILE")]
        conclusion: PathBuf,

        /// Output file for results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Print available prefixes (similar to `HermiT`'s --print-prefixes)
    PrintPrefixes {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Dump DL clauses (similar to `HermiT`'s --dump-clauses)
    DumpClauses {
        /// Input ontology files
        #[arg(short, long, value_name = "FILE")]
        input: Vec<PathBuf>,

        /// Output file for DL clauses
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,

        /// Pretty print the clauses
        #[arg(short = 'P', long)]
        pretty_print: bool,
    },

    /// Perform individual realisation (alias: instantiation, realization)
    #[command(alias = "instantiation", alias = "realization")]
    Realisation {
        /// Input ontology file
        #[arg(short, long, value_name = "FILE")]
        input: PathBuf,

        /// Output file for realisation results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Execute DL query
    Query {
        /// Input ontology file
        #[arg(short, long, value_name = "FILE")]
        input: PathBuf,

        /// DL query string (Manchester Syntax)
        #[arg(short, long, value_name = "QUERY")]
        query: String,

        /// Default namespace for query parsing
        #[arg(short, long, value_name = "NAMESPACE")]
        namespace: Option<String>,

        /// Output file for query results
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Input format
        #[arg(short, long, value_enum)]
        format: Option<InputFormat>,
    },

    /// Process `OWLlink` request file
    OwlLinkFile {
        /// Input `OWLlink` request file
        #[arg(short, long, value_name = "FILE")]
        input: PathBuf,

        /// Output `OWLlink` response file
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },

    /*
    /*
    /// Start OWLlink HTTP server
    OwlLinkServer {
        /// Port to listen on
        #[arg(short, long, default_value = "8080")]
        port: u16,

        /// Bind address
        #[arg(short, long, default_value = "127.0.0.1")]
        bind: String,
    },
    */
    */
    /// Process SPARQL file
    SparqlFile {
        /// Input SPARQL file
        #[arg(short, long, value_name = "FILE")]
        sparql: PathBuf,

        /// Input ontology file
        #[arg(short, long, value_name = "FILE")]
        input: Option<PathBuf>,

        /// Output results file
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /*
    /*
    /// Start SPARQL HTTP server
    SparqlServer {
        /// Port to listen on
        #[arg(short, long, default_value = "8080")]
        port: u16,

        /// Bind address
        #[arg(short, long, default_value = "127.0.0.1")]
        bind: String,
    },
    */
    */
}

#[derive(ValueEnum, Clone, Debug)]
enum InputFormat {
    /// OWL 2 XML format
    OwlXml,
    /// OWL 2 Functional Syntax
    Functional,
    /// RDF/XML format
    RdfXml,
    /// Turtle format
    Turtle,
    /// N-Triples format
    NTriples,
    /// Manchester Syntax
    Manchester,
    /// Auto-detect format
    Auto,
}

impl From<InputFormat> for OntologyFormat {
    fn from(format: InputFormat) -> Self {
        match format {
            InputFormat::OwlXml => OntologyFormat::OwlXml,
            InputFormat::Functional => OntologyFormat::Functional,
            InputFormat::RdfXml => OntologyFormat::RdfXml,
            InputFormat::Turtle => OntologyFormat::Turtle,
            InputFormat::NTriples => OntologyFormat::NTriples,
            InputFormat::Manchester => OntologyFormat::Manchester,
            InputFormat::Auto => OntologyFormat::Auto,
        }
    }
}

/// RDF version specification
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq, Default)]
enum RdfVersion {
    /// RDF 1.1 (no RDF-star or RDF 1.2 features)
    #[value(name = "1.1")]
    Rdf11,
    /// RDF 1.2 (includes all new features)
    #[value(name = "1.2")]
    Rdf12,
    /// RDF-star (quoted triples)
    #[value(name = "star")]
    RdfStar,
    /// Auto-detect based on ontology content (default)
    #[value(name = "auto")]
    #[default]
    Auto,
}

// Main entry point - spawns execution on a thread with large stack for deeply nested ontologies
fn main() -> Result<()> {
    // Earliest observability init: the process-start approximation is taken
    // once here, before any reasoning or server work. No-op without metrics.
    #[cfg(feature = "metrics")]
    init_process_clock();
    // Stack size of 32 MB to handle deeply nested class expressions in functional syntax
    // Default stack size is typically 2MB on macOS/Linux and 1MB on Windows
    const STACK_SIZE: usize = 32 * 1024 * 1024; // 32 MB

    std::thread::Builder::new()
        .stack_size(STACK_SIZE)
        .spawn(run_with_tokio)
        .expect("Failed to spawn main thread")
        .join()
        .expect("Main thread panicked")
}

#[tokio::main]
async fn run_with_tokio() -> Result<()> {
    let cli = Cli::parse();

    // Determine if we're in HermiT mode (using individual flags vs subcommands)
    let is_hermit_mode = cli.command.is_none()
        && (cli.classify
            || cli.classify_object_properties
            || cli.classify_data_properties
            || cli.consistency
            || cli.load
            || cli.unsatisfiable_classes
            || cli.subclasses.is_some()
            || cli.superclasses.is_some()
            || cli.equivalent_classes.is_some());

    // In HermiT mode with no explicit verbosity, suppress INFO logs for cleaner output
    let effective_quiet = cli.quiet || (is_hermit_mode && cli.verbose == 0);

    // Setup logging
    setup_logging(cli.verbose, effective_quiet);

    // Print version information (only if not in quiet HermiT mode)
    if !effective_quiet {
        println!("{}", oxidowl::version_info());
        println!("Starting Oxidowl ...");
    }

    // Load configuration
    let config = load_configuration(cli.config.as_deref())?;

    // Apply CLI server overrides to config
    let mut config = config;
    let server_enabled = cli.enable_server || cli.enable_owllink || cli.enable_sparql;

    if cli.enable_server {
        config.server.enable(oxidowl::config::ServerFeature::Server);
    }
    if let Some(port) = cli.server_port {
        config.server.port = port;
        config.server.rest_api_port = port;
    }
    if let Some(bind) = &cli.server_bind {
        config.server.bind_address = bind.clone();
    }
    if cli.enable_owllink {
        config
            .server
            .enable(oxidowl::config::ServerFeature::OWLlink);
    }
    if let Some(port) = cli.owllink_port {
        config.server.owllink_port = port;
    }
    if cli.enable_sparql {
        config.server.enable(oxidowl::config::ServerFeature::SPARQL);
    }
    if let Some(port) = cli.sparql_port {
        config.server.sparql_port = port;
    }

    // An explicit --metrics-file is an intentional opt-in: it wins over
    // `[observability] enabled = false` and sets the textfile target.
    #[cfg(feature = "metrics")]
    if let Some(path) = &cli.metrics_file {
        config.observability.textfile_path = Some(path.clone());
        config.observability.enabled = true;
    }

    // Runtime-monitoring overrides have fixed precedence: an explicit spec
    // opts in, but `--no-runtime-monitoring` is authoritative and applied last
    // regardless of flag order. An empty path is rejected before any
    // filesystem call, the same rule as config validation.
    #[cfg(feature = "runtime-monitoring")]
    config
        .observability
        .runtime_monitoring
        .apply_cli_overrides(cli.monitor_spec.clone(), cli.no_runtime_monitoring)?;

    // Apply CLI timeout override
    if let Some(timeout_secs) = cli.timeout {
        config.reasoning.timeout = Some(Duration::from_secs(timeout_secs));
    }

    // Apply CLI memory-cap override: `--max-memory-mb 0` = unlimited (None),
    // any positive value overrides `reasoning.max_memory_mb` from the config.
    if let Some(max_memory_mb) = cli.max_memory_mb {
        config.reasoning.max_memory_mb = if max_memory_mb == 0 {
            None
        } else {
            Some(max_memory_mb)
        };
    }

    // If server is enabled, run in server mode
    if server_enabled {
        return run_server_mode(config, effective_quiet).await;
    }

    // Batch-mode exporter: no registry at all when collection is disabled.
    #[cfg(feature = "metrics")]
    let batch_metrics = BatchMetrics::install(&config);

    // The monitor thread starts only after config load and registry install.
    // Fail-open statuses simply leave `batch_monitor` as `None`; reasoning is
    // unaffected either way.
    //
    // Quiet CLI runs (including implicit quiet in HermiT-style flag mode) set
    // the log level to ERROR, so the monitor's fail-open warning would be
    // invisible. In that case start silently and print one short operator-facing
    // stderr line here; non-quiet runs keep the existing tracing warning and do
    // not print a second diagnostic (`--no-runtime-monitoring` and a disabled
    // feature return `Disabled`, so neither path says anything).
    #[cfg(feature = "runtime-monitoring")]
    let monitor_start = if effective_quiet {
        oxidowl::observability::monitor::start_silent(&config.observability)
    } else {
        oxidowl::observability::monitor::start(&config.observability)
    };
    #[cfg(feature = "runtime-monitoring")]
    if effective_quiet
        && let oxidowl::observability::monitor::MonitorStart::Failed(reason) = &monitor_start
    {
        eprintln!(
            "warning: runtime monitoring disabled: {}",
            monitor_failure_line(reason)
        );
    }
    // Keep this before `into_sink()` consumes the status: only a monitor that
    // actually started can fail later on its own thread. A start-time `Failed`
    // was already reported above, and `--no-runtime-monitoring` returns
    // `Disabled`, so neither path may produce a second line below.
    #[cfg(feature = "runtime-monitoring")]
    let monitor_running = matches!(
        &monitor_start,
        oxidowl::observability::monitor::MonitorStart::Running(_)
    );
    #[cfg(feature = "runtime-monitoring")]
    let batch_monitor = monitor_start.into_sink();

    // Execute command
    let start_time = Instant::now();
    let result = if let Some(command) = &cli.command {
        // Legacy subcommand mode for backward compatibility
        execute_command(command.clone(), config).await
    } else {
        // New HermiT-style flag mode
        execute_hermit_style_flags(cli, config)
    };
    let elapsed = start_time.elapsed();

    // Flush the monitor before the textfile write so late violations are
    // included. Shutdown is bounded; it never changes the reasoning result.
    #[cfg(feature = "runtime-monitoring")]
    if let Some(monitor) = batch_monitor {
        monitor.shutdown();
    }

    // Failures inside the monitor thread happen after `start` returned
    // `Running` (thread setup, or an evaluation error that disables it).
    // Quiet runs filter the tracing warning at ERROR level, so drain the
    // single recorded reason now that the thread has joined and print one
    // flattened stderr line. Non-quiet runs keep the warning emitted at
    // failure time; draining also prevents a duplicate there. The reason is
    // used verbatim (re-flattened by `monitor_failure_line`) and the exit
    // status below is untouched.
    #[cfg(feature = "runtime-monitoring")]
    let runtime_failure = oxidowl::observability::monitor::take_runtime_failure();
    #[cfg(feature = "runtime-monitoring")]
    if effective_quiet
        && monitor_running
        && let Some(reason) = runtime_failure
    {
        eprintln!(
            "warning: runtime monitoring disabled: {}",
            monitor_failure_line(&reason)
        );
    }

    // Refresh the textfile after the command, whether reasoning succeeded or
    // failed. Metrics failures are warnings only and cannot change the exit code.
    #[cfg(feature = "metrics")]
    if let Some(exporter) = &batch_metrics {
        exporter.finish();
    }

    match result {
        Ok(()) => {
            if !effective_quiet {
                info!("Operation completed successfully in {:?}", elapsed);
                println!("Stopping Oxidowl ...");
            }
            Ok(())
        }
        Err(e) => {
            error!("Operation failed: {}", e);
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(feature = "server")]
async fn run_server_mode(config: ReasonerConfig, quiet: bool) -> Result<()> {
    use std::sync::Arc;

    if !quiet {
        println!("Starting Oxidowl in server mode...");
    }

    // Observability is a true no-op when disabled: no registry, no route, no
    // textfile. `server` implies `metrics`, so this code is always compiled in
    // a server build but guarded at runtime by the config switch.
    #[cfg(feature = "metrics")]
    let registry = if config.observability.enabled {
        let installed = install_global_registry();
        match installed.install_contract() {
            Ok(_) => {
                // `build_info` is set once at startup, from a &'static str.
                // No panic on a missing family: fail open instead.
                if let Some(build_info) = installed.gauge("oxidowl_build_info") {
                    build_info.set(
                        &[Label::new(LabelKey::Version, env!("CARGO_PKG_VERSION"))],
                        1.0,
                    );
                }
                Some(installed)
            }
            Err(error) => {
                eprintln!("warn: metrics registry unavailable, /metrics stays disabled: {error}");
                None
            }
        }
    } else {
        None
    };

    // Monitor starts after config load and registry install. Any rejection is
    // already logged by `start`; a failed start leaves reasoning untouched.
    #[cfg(feature = "runtime-monitoring")]
    let server_monitor = oxidowl::observability::monitor::start(&config.observability).into_sink();

    // Create a basic ontology and reasoning service
    let ontology = oxidowl::Ontology::new();
    let reasoning_service = Arc::new(oxidowl::reasoning::ReasoningService::new(
        ontology,
        config.clone(),
    )?);

    // Create and start server manager
    #[cfg(feature = "metrics")]
    let server_manager =
        oxidowl::server::ServerManager::new(config.server.clone(), reasoning_service)
            .with_observability(config.observability.clone());
    #[cfg(feature = "metrics")]
    let server_manager = match registry {
        Some(registry) => server_manager.with_metrics(registry),
        None => server_manager,
    };
    #[cfg(not(feature = "metrics"))]
    let server_manager =
        oxidowl::server::ServerManager::new(config.server.clone(), reasoning_service);
    let mut server_manager = server_manager;

    server_manager.start_all().await?;

    if !quiet {
        let status = server_manager.get_status();
        println!("Server started successfully!");
        println!("  Running servers: {}", status.running_servers);
        if status.owllink_enabled {
            println!(
                "  OWLlink server: http://{}:{}",
                config.server.bind_address, config.server.owllink_port
            );
        }
        if status.sparql_enabled {
            println!(
                "  SPARQL server: http://{}:{}",
                config.server.bind_address, config.server.sparql_port
            );
        }
        if status.rest_api_enabled {
            println!(
                "  REST API: http://{}:{}",
                config.server.bind_address, config.server.rest_api_port
            );
        }
        println!("\nPress Ctrl+C to stop the server...");
    }

    // Wait for Ctrl+C
    tokio::signal::ctrl_c()
        .await
        .map_err(|e| oxidowl::Error::io(format!("Failed to listen for shutdown signal: {}", e)))?;

    if !quiet {
        println!("\nShutting down servers...");
    }

    server_manager.stop_all().await?;

    // Stop the monitor thread with a bounded join before returning.
    #[cfg(feature = "runtime-monitoring")]
    if let Some(monitor) = server_monitor {
        monitor.shutdown();
    }

    if !quiet {
        println!("Servers stopped successfully.");
    }

    Ok(())
}

#[cfg(not(feature = "server"))]
async fn run_server_mode(_config: ReasonerConfig, _quiet: bool) -> Result<()> {
    Err(oxidowl::Error::config(
        "Server mode requires the 'server' feature to be enabled. Recompile with --features server"
            .to_string(),
    ))
}

fn execute_hermit_style_flags(cli: Cli, config: ReasonerConfig) -> Result<()> {
    // Check if no input files provided and no help flags
    if cli.input.is_empty() && !cli.print_prefixes && !cli.dump_clauses {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    // Validate that at least one operation flag is specified
    let has_operation = cli.load
        || cli.classify
        || cli.classify_object_properties
        || cli.classify_data_properties
        || cli.consistency
        || cli.unsatisfiable_classes
        || cli.subclasses.is_some()
        || cli.superclasses.is_some()
        || cli.equivalent_classes.is_some()
        || cli.check_entailment.is_some()
        || cli.print_prefixes
        || cli.dump_clauses;

    if !has_operation {
        return Err(oxidowl::Error::io(
            "No operation specified. Use flags like -c, -O, -D, -k, -l, etc.".to_string(),
        ));
    }

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = cli.format.map_or(OntologyFormat::Auto, Into::into);

    // Step 1: Load ontologies if any operation requires it
    if !cli.input.is_empty()
        && (cli.load
            || cli.classify
            || cli.classify_object_properties
            || cli.classify_data_properties
            || cli.consistency
            || cli.unsatisfiable_classes
            || cli.subclasses.is_some()
            || cli.superclasses.is_some()
            || cli.equivalent_classes.is_some())
    {
        if !cli.quiet {
            println!("Loading {} ontology file(s)...", cli.input.len());
        }

        for file in &cli.input {
            info!("Loading ontology: {}", file.display());
            info!("Loading ontology from: {}", file.display());
            let start = Instant::now();
            observed_load(&mut reasoner, file.as_path(), ontology_format)?;
            let elapsed = start.elapsed();
            info!("Ontology loaded in {:?}", elapsed);
        }

        if !cli.quiet {
            println!("Ontology loading completed");

            // Display axiom counts by type
            if let Some(ontology) = reasoner.get_ontology() {
                let ontology_guard = ontology.read().map_err(|e| {
                    oxidowl::Error::reasoning(format!("Failed to read ontology: {e}"))
                })?;
                let axiom_counts = ontology_guard.count_axioms_by_type();

                // Sort by axiom type name for consistent output
                let mut sorted_counts: Vec<_> = axiom_counts.iter().collect();
                sorted_counts.sort_by_key(|(axiom_type, _)| format!("{axiom_type:?}"));

                for (axiom_type, count) in sorted_counts {
                    println!("{axiom_type:?}:{count}");
                }
            }
        }
    }

    // Step 2: Consistency checking (-k)
    if cli.consistency {
        if !cli.quiet {
            println!("Checking consistency...");
        }
        let is_consistent = observed_call!(Consistency, observed_consistency(&reasoner))?;

        if is_consistent {
            if !cli.quiet {
                println!("✓ Consistency check: CONSISTENT");
            }
            // Always show HermiT-style satisfiability statement
            println!("http://www.w3.org/2002/07/owl#Thing is satisfiable.");
        } else if !cli.quiet {
            println!("✗ Consistency check: INCONSISTENT");
        }

        if cli.output.is_some() {
            // Save consistency result to file if output specified
            if let Some(output_path) = &cli.output {
                let result = if is_consistent {
                    "consistent"
                } else {
                    "inconsistent"
                };
                fs::write(output_path, result)?;
                if !cli.quiet {
                    println!("Consistency result saved to {}", output_path.display());
                }
            }
        }
    }

    // Step 3: Class classification (-c)
    let mut class_hierarchy = None;
    if cli.classify {
        if !cli.quiet {
            println!("Performing class classification...");
        }
        let hierarchy = observed_call!(Classify, reasoner.classify())?;

        if !cli.quiet {
            println!("✓ Class classification completed");
            println!();
        }

        // Always print the hierarchy results when classification is performed (HermiT-style)
        let mut stdout = std::io::stdout();
        hierarchy.write_hermit_style_hierarchy(&mut stdout)?;

        class_hierarchy = Some(hierarchy);
    }

    // Step 4: Object property classification (-O)
    let mut obj_prop_hierarchy = None;
    if cli.classify_object_properties {
        if !cli.quiet {
            println!("Performing object property classification...");
        }
        let classification = reasoner.classify_object_properties()?;

        if !cli.quiet {
            println!("✓ Object property classification completed");
        }

        // Convert classification result to ObjectPropertyHierarchy
        if let Some(hierarchy_map) = classification.object_property_hierarchy {
            let mut hierarchy = ObjectPropertyHierarchy::new();

            // Add all properties from the classification result
            for prop_expr in hierarchy_map.keys() {
                if let ObjectPropertyExpression::ObjectProperty(prop) = prop_expr {
                    hierarchy.add_property(prop.clone());
                }
            }

            // Add sub/super property relationships
            for (prop_expr, super_props) in &hierarchy_map {
                if let ObjectPropertyExpression::ObjectProperty(prop) = prop_expr {
                    for super_prop_expr in super_props {
                        if let ObjectPropertyExpression::ObjectProperty(super_prop) =
                            super_prop_expr
                        {
                            hierarchy.add_property(super_prop.clone());
                            let prop_iri = prop.iri.clone();
                            let super_iri = super_prop.iri.clone();
                            hierarchy.add_sub_property(&super_iri, &prop_iri);
                        }
                    }
                }
            }

            obj_prop_hierarchy = Some(hierarchy);
        }
    }

    // Step 5: Data property classification (-D)
    let mut data_prop_hierarchy = None;
    if cli.classify_data_properties {
        if !cli.quiet {
            println!("Performing data property classification...");
        }
        let classification = reasoner.classify_data_properties()?;

        if !cli.quiet {
            println!("✓ Data property classification completed");
        }

        if !cli.quiet {
            println!("Data property classification completed");
        }

        // Convert classification result to DataPropertyHierarchy
        if let Some(hierarchy_map) = classification.data_property_hierarchy {
            let mut hierarchy = DataPropertyHierarchy::new();

            // Add all properties from the classification result
            for prop_expr in hierarchy_map.keys() {
                let DataPropertyExpression::DataProperty(prop) = prop_expr;
                // Convert ontology::DataProperty to properties::DataProperty
                let properties_prop = oxidowl::ontology::properties::DataProperty {
                    iri: prop.iri.clone(),
                };
                hierarchy.add_property(properties_prop);
            }

            // Add sub/super property relationships
            for (prop_expr, super_props) in &hierarchy_map {
                let DataPropertyExpression::DataProperty(prop) = prop_expr;
                for super_prop_expr in super_props {
                    let DataPropertyExpression::DataProperty(super_prop) = super_prop_expr;
                    // Convert ontology::DataProperty to properties::DataProperty
                    let properties_super_prop = oxidowl::ontology::properties::DataProperty {
                        iri: super_prop.iri.clone(),
                    };
                    hierarchy.add_property(properties_super_prop);
                    let prop_iri = prop.iri.clone();
                    let super_iri = super_prop.iri.clone();
                    hierarchy.add_sub_property(&super_iri, &prop_iri);
                }
            }

            data_prop_hierarchy = Some(hierarchy);
        }
    }

    // Step 6: Output results (-P for pretty print)
    if cli.pretty_print || cli.output.is_some() {
        if let Some(output_path) = &cli.output {
            // Save to file
            if let Some(hierarchy) = &class_hierarchy {
                if cli.pretty_print {
                    hierarchy.save_to_file_pretty_print(output_path)?;
                    println!(
                        "Class hierarchy saved to {} with pretty printing",
                        output_path.display()
                    );
                } else {
                    hierarchy.save_to_file(output_path)?;
                    println!("Class hierarchy saved to {}", output_path.display());
                }
            }
            if let Some(hierarchy) = &obj_prop_hierarchy {
                let prop_output = output_path.with_file_name(format!(
                    "{}_object_properties.txt",
                    output_path
                        .file_stem()
                        .expect("Failed to get file stem from output path")
                        .to_string_lossy()
                ));
                hierarchy.save_to_file(&prop_output)?;
                println!(
                    "Object property hierarchy saved to {}",
                    prop_output.display()
                );
            }
            if let Some(hierarchy) = &data_prop_hierarchy {
                let prop_output = output_path.with_file_name(format!(
                    "{}_data_properties.txt",
                    output_path
                        .file_stem()
                        .expect("Failed to get file stem from output path")
                        .to_string_lossy()
                ));
                hierarchy.save_to_file(&prop_output)?;
                println!("Data property hierarchy saved to {}", prop_output.display());
            }
        } else {
            // Print to stdout
            if let Some(hierarchy) = &class_hierarchy {
                if cli.pretty_print {
                    println!("\n=== CLASS HIERARCHY (HermiT-style output) ===");
                    hierarchy.write_hermit_style_hierarchy(&mut std::io::stdout().lock())?;
                } else {
                    println!("\n=== CLASS HIERARCHY ===");
                    // Simple hierarchy display
                    for (class_name, superclasses) in &hierarchy.hierarchy {
                        let class_str = format_class_expression(class_name);
                        println!("{class_str}");
                        for superclass in superclasses {
                            println!("  ⊑ {}", format_class_expression(superclass));
                        }
                    }
                }
            }
            if let Some(hierarchy) = &obj_prop_hierarchy {
                println!("\n=== OBJECT PROPERTY HIERARCHY ===");
                display_object_property_hierarchy(hierarchy);
            }
            if let Some(hierarchy) = &data_prop_hierarchy {
                println!("\n=== DATA PROPERTY HIERARCHY ===");
                display_data_property_hierarchy(hierarchy);
            }
        }
    }

    // Handle specific query operations
    if let Some(class_name) = cli.subclasses {
        // Convert string to ClassExpression
        let iri = oxidowl::ontology::IRI::new(&class_name);
        let class = oxidowl::ontology::Class::new(iri);
        let class_expr = oxidowl::ontology::ClassExpression::Class(class);

        if let Ok(subclasses) = reasoner.get_subclasses(&class_expr, false) {
            println!("Subclasses of {class_name}:");
            for subclass in subclasses {
                println!("  {subclass}");
            }
        } else {
            println!("Could not retrieve subclasses for {class_name}");
        }
    }

    if let Some(class_name) = cli.superclasses {
        // Convert string to ClassExpression
        let iri = oxidowl::ontology::IRI::new(&class_name);
        let class = oxidowl::ontology::Class::new(iri);
        let class_expr = oxidowl::ontology::ClassExpression::Class(class);

        if let Ok(superclasses) = reasoner.get_superclasses(&class_expr, false) {
            println!("Superclasses of {class_name}:");
            for superclass in superclasses {
                println!("  {superclass}");
            }
        } else {
            println!("Could not retrieve superclasses for {class_name}");
        }
    }

    if let Some(class_name) = cli.equivalent_classes {
        // Convert string to ClassExpression
        let iri = oxidowl::ontology::IRI::new(&class_name);
        let class = oxidowl::ontology::Class::new(iri);
        let class_expr = oxidowl::ontology::ClassExpression::Class(class);

        if let Ok(equivalent_classes) = reasoner.get_equivalent_classes(&class_expr) {
            println!("Equivalent classes of {class_name}:");
            for equivalent_class in equivalent_classes {
                println!("  {equivalent_class}");
            }
        } else {
            println!("Could not retrieve equivalent classes for {class_name}");
        }
    }

    if cli.unsatisfiable_classes {
        let unsatisfiable_classes = reasoner.get_unsatisfiable_classes()?;
        println!("Unsatisfiable classes:");
        for class in unsatisfiable_classes {
            println!("  {}", format_class_expression(&class));
        }
    }

    if let Some(premise_file) = cli.check_entailment {
        if cli.input.len() != 1 {
            return Err(oxidowl::Error::io(
                "Entailment checking requires exactly one conclusion file as input".to_string(),
            ));
        }
        let conclusion_file = &cli.input[0];

        println!(
            "Checking entailment of {} against {}...",
            conclusion_file.display(),
            premise_file.display()
        );

        // HermiT semantics: the `--checkEntailment` value is the *premise*,
        // the positional input file is the *conclusion*. Load the premise
        // into the reasoner (resolving its owl:imports closure) …
        observed_load(&mut reasoner, &premise_file, ontology_format)?;

        // … and check every axiom of the conclusion against it.
        let conclusion = match oxidowl::ontology::Ontology::from_file(conclusion_file, None) {
            Ok(o) => o,
            Err(e) => {
                println!("Error loading conclusion ontology: {e}");
                return Err(e);
            }
        };
        let Some(onto_ref) = reasoner.get_ontology().cloned() else {
            println!("No ontology loaded in reasoner for entailment checking");
            return Err(oxidowl::Error::io(
                "Premise ontology could not be loaded for entailment checking".to_string(),
            ));
        };
        let mut stats = oxidowl::core::reasoner::statistics::ReasoningStatistics::new();
        let mut all_entailed = true;
        for axiom in conclusion.axioms() {
            match reasoner.check_entailment(axiom, &onto_ref, &mut stats) {
                Ok(true) => println!("  Entailed: {axiom:?}"),
                Ok(false) => {
                    println!("  Not entailed: {axiom:?}");
                    all_entailed = false;
                }
                Err(e) => {
                    println!("  Error checking entailment: {e}");
                    all_entailed = false;
                }
            }
        }
        if all_entailed {
            println!(
                "Entailment holds: all axioms in {} are entailed by {}",
                conclusion_file.display(),
                premise_file.display()
            );
        } else {
            println!(
                "Entailment does NOT hold between {} and {}",
                premise_file.display(),
                conclusion_file.display()
            );
            // HermiT parity: exit code 1 when not every conclusion axiom is
            // entailed (0 iff all are entailed). Returning Err (rather than a
            // direct process::exit) also lets the batch metrics exporter run
            // on this failure path; the caller still exits 1.
            return Err(oxidowl::Error::reasoning(
                "Entailment does not hold".to_string(),
            ));
        }
    }

    if cli.print_prefixes {
        let prefixes = reasoner.get_prefixes()?;
        println!("Available prefixes:");
        for (prefix, iri) in prefixes {
            println!("  {prefix} = {iri}");
        }
    }

    if cli.dump_clauses {
        let clauses = reasoner.dump_dl_clauses()?;
        if cli.pretty_print {
            println!("DL Clauses (pretty printed):");
            println!("  Deterministic clauses:");
            for clause in &clauses.deterministic_clauses {
                println!("    {clause:#}");
            }
            println!("  Disjunctive clauses:");
            for clause in &clauses.disjunctive_clauses {
                println!("    {clause:#}");
            }
        } else {
            println!("DL Clauses:");
            println!("  Deterministic clauses:");
            for clause in &clauses.deterministic_clauses {
                println!("    {clause}");
            }
            println!("  Disjunctive clauses:");
            for clause in &clauses.disjunctive_clauses {
                println!("    {clause}");
            }
        }
    }

    Ok(())
}

/// Collapse a fail-open reason into one bounded, operator-facing stderr line.
/// The monitor's reasons are already written for operators; flattening any
/// embedded newline and bounding the length keeps a parser snippet from
/// turning one diagnostic into several lines or dumping the spec text.
#[cfg(feature = "runtime-monitoring")]
fn monitor_failure_line(reason: &str) -> String {
    const MAX_REASON_CHARS: usize = 200;
    let flat = reason.replace(['\r', '\n'], " ");
    if flat.chars().count() <= MAX_REASON_CHARS {
        flat
    } else {
        let mut shortened: String = flat.chars().take(MAX_REASON_CHARS).collect();
        shortened.push_str("...");
        shortened
    }
}

fn setup_logging(verbosity: u8, quiet: bool) {
    let level = if quiet {
        Level::ERROR
    } else {
        match verbosity {
            0 => Level::INFO,
            1 => Level::DEBUG,
            _ => Level::TRACE,
        }
    };

    let filter = EnvFilter::builder()
        .with_default_directive(level.into())
        .from_env_lossy();

    tracing_subscriber::registry()
        .with(fmt::layer().with_target(false))
        .with(filter)
        .init();
}

fn load_configuration(config_path: Option<&std::path::Path>) -> Result<ReasonerConfig> {
    if let Some(path) = config_path {
        info!("Loading configuration from: {}", path.display());
        ReasonerConfig::load_from_file(path)
    } else {
        Ok(ReasonerConfig::default())
    }
}

/// Helper function to extract class names from complex class expressions
fn extract_class_names_from_expression(expr: &oxidowl::ontology::ClassExpression) -> String {
    match expr {
        oxidowl::ontology::ClassExpression::Class(class) => {
            // Extract just the class name from the IRI
            let iri_str = class.iri.to_string();
            if let Some(name) = iri_str.split('#').next_back() {
                name.to_string()
            } else if let Some(name) = iri_str.split('/').next_back() {
                name.to_string()
            } else {
                iri_str
            }
        }
        oxidowl::ontology::ClassExpression::ObjectUnionOf(union_classes) => {
            let class_names: Vec<String> = union_classes
                .iter()
                .map(extract_class_names_from_expression)
                .collect();
            class_names.join(" or ")
        }
        oxidowl::ontology::ClassExpression::ObjectIntersectionOf(intersection_classes) => {
            let class_names: Vec<String> = intersection_classes
                .iter()
                .map(extract_class_names_from_expression)
                .collect();
            class_names.join(" and ")
        }
        _ => format!("{expr:?}"),
    }
}

/// Serialise a [`oxidowl::query::QueryResult`] as the CLI's JSON document.
///
/// Emits **every** field the query actually produced — `classes`, `instances`
/// and/or `satisfiable` — so instance queries (and satisfiability queries) no
/// longer fall into the `"No results"` branch (B2: `execute_dl_query` used to
/// look at `result.classes` only).  `classes` keeps its historical shape (an
/// array of readable class names), instances are emitted as
/// `[{"iri": …}, …]`.  `"result": "No results"` is only produced when none of
/// the three result fields is present.
fn format_dl_query_json(query: &str, result: &oxidowl::query::QueryResult) -> String {
    use serde_json::Value;

    // Fields are emitted in the documented order (`query`, result fields,
    // `execution_time`); every value goes through `serde_json::Value` so the
    // document is always correctly escaped.
    let mut fields: Vec<String> = Vec::with_capacity(4);
    fields.push(format!("\"query\":{}", Value::String(query.to_string())));

    if let Some(classes) = &result.classes {
        let names: Vec<Value> = classes
            .iter()
            .map(|class| Value::String(extract_class_names_from_expression(class)))
            .collect();
        fields.push(format!("\"classes\":{}", Value::Array(names)));
    }

    if let Some(instances) = &result.instances {
        let entries: Vec<Value> = instances
            .iter()
            .map(|individual| {
                let mut entry = serde_json::Map::new();
                entry.insert("iri".to_string(), Value::String(individual.to_string()));
                Value::Object(entry)
            })
            .collect();
        fields.push(format!("\"instances\":{}", Value::Array(entries)));
    }

    if let Some(satisfiable) = result.satisfiable {
        fields.push(format!("\"satisfiable\":{satisfiable}"));
    }

    if fields.len() == 1 {
        // Nothing but `query` — the engine produced no answer at all.
        fields.push(format!(
            "\"result\":{}",
            Value::String("No results".to_string())
        ));
    }

    fields.push(format!(
        "\"execution_time\":{}",
        Value::String(format!("{:?}", result.execution_time))
    ));

    format!("{{{}}}", fields.join(","))
}

async fn execute_command(command: Commands, config: ReasonerConfig) -> Result<()> {
    match command {
        Commands::Load {
            input,
            output,
            format,
        } => execute_load(&input, output, format, config),
        Commands::FullReasoning {
            input,
            output,
            format,
            skip_classification,
            skip_object_properties,
            skip_data_properties,
            skip_consistency,
            skip_pretty_print,
            direct: _,
        } => execute_full_reasoning(
            &input,
            output,
            format,
            &FullReasoningOptions {
                skip_classification,
                skip_object_properties,
                skip_data_properties,
                skip_consistency,
                skip_pretty_print,
            },
            config,
        ),
        Commands::Consistency {
            input,
            output,
            format,
            class_iri,
        } => execute_consistency_check(&input, output, format, class_iri, config),
        Commands::Classification {
            input,
            namespace,
            output,
            format,
            pretty_print,
        } => execute_classification(
            &input,
            namespace.as_deref(),
            output,
            format,
            pretty_print,
            config,
        ),
        Commands::ClassifyObjectProperties {
            input,
            output,
            format,
            pretty_print,
        } => execute_object_property_classification(&input, output, format, pretty_print, config),
        Commands::ClassifyDataProperties {
            input,
            output,
            format,
            pretty_print,
        } => execute_data_property_classification(&input, output, format, pretty_print, config),
        Commands::Satisfiability {
            input,
            class_iri,
            output,
            format,
        } => execute_satisfiability_check(&input, &class_iri, output, format, config),
        Commands::Subclasses {
            input,
            class_iri,
            direct,
            output,
            format,
        } => execute_subclasses_query(&input, &class_iri, direct, output, format, config),
        Commands::Superclasses {
            input,
            class_iri,
            direct,
            output,
            format,
        } => execute_superclasses_query(&input, &class_iri, direct, output, format, config),
        Commands::EquivalentClasses {
            input,
            class_iri,
            output,
            format,
        } => execute_equivalent_classes_query(&input, &class_iri, output, format, config),
        Commands::UnsatisfiableClasses {
            input,
            output,
            format,
        } => execute_unsatisfiable_classes_query(&input, output, format, config),
        Commands::CheckEntailment {
            premise,
            conclusion,
            output,
            format,
        } => execute_entailment_check(&premise, &conclusion, output, format, &config),
        Commands::PrintPrefixes { input, format } => execute_print_prefixes(&input, format, config),
        Commands::DumpClauses {
            input,
            output,
            format,
            pretty_print,
        } => execute_dump_clauses(&input, output, format, pretty_print, config),
        Commands::Realisation {
            input,
            output,
            format,
        } => execute_realisation(&input, output, format, config),
        Commands::Query {
            input,
            query,
            namespace,
            output,
            format: _,
        } => {
            let input_str = input
                .to_str()
                .ok_or_else(|| oxidowl::Error::io("Invalid input path encoding".to_string()))?;

            let output_str = output
                .as_ref()
                .map(|p| {
                    p.to_str().ok_or_else(|| {
                        oxidowl::Error::io("Invalid output path encoding".to_string())
                    })
                })
                .transpose()?;

            execute_dl_query(
                input_str,
                &query,
                namespace.as_deref(),
                output_str,
                "json", // Always use JSON for now
                config,
            )
            .await
        }
        Commands::OwlLinkFile { input, output } => execute_owllink_file(&input, output, config),
        /*
        /*
        Commands::OwlLinkServer { port, bind } => {
            execute_owllink_server(port, bind, config).await
        }
        */
        */
        Commands::SparqlFile {
            sparql,
            input,
            output,
        } => execute_sparql_file(&sparql, input, output, config), /*
                                                                  /*
                                                                  Commands::SparqlServer { port, bind } => {
                                                                      execute_sparql_server(port, bind, config).await
                                                                  }
                                                                  */
                                                                  */
    }
}

fn execute_full_reasoning(
    input: &[PathBuf],
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    options: &FullReasoningOptions,
    config: ReasonerConfig,
) -> Result<()> {
    let FullReasoningOptions {
        skip_classification,
        skip_object_properties,
        skip_data_properties,
        skip_consistency,
        skip_pretty_print,
    } = *options;
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    println!(
        "Performing full reasoning suite (HermiT-style) on {} file(s)",
        input.len()
    );

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Step 1: Load ontologies (-l equivalent)
    info!("Step 1: Loading ontologies...");
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }
    println!("Ontology loading completed");

    // Step 2: Consistency check (-k equivalent)
    if !skip_consistency {
        info!("Step 2: Checking consistency...");
        let consistency_result = observed_call!(Consistency, observed_consistency(&reasoner))?;
        println!(
            "Consistency check: {}",
            if consistency_result {
                "CONSISTENT"
            } else {
                "INCONSISTENT"
            }
        );

        // Check owl:Thing satisfiability like HermiT does
        let owl_thing_iri = oxidowl::ontology::IRI::owl_thing();
        let owl_thing_class = oxidowl::ontology::Class::new(owl_thing_iri);
        let owl_thing_expr = oxidowl::ontology::ClassExpression::Class(owl_thing_class);
        let owl_thing_satisfiable = reasoner.is_class_satisfiable(&owl_thing_expr)?;
        println!(
            "http://www.w3.org/2002/07/owl#Thing is {}.",
            if owl_thing_satisfiable {
                "satisfiable"
            } else {
                "unsatisfiable"
            }
        );
    }

    // Step 3: Classification (-c equivalent)
    let class_hierarchy = if skip_classification {
        None
    } else {
        info!("Step 3: Performing class classification...");
        let hierarchy = observed_call!(Classify, reasoner.classify())?;
        println!("Class classification completed");
        Some(hierarchy)
    };

    // Step 4: Object property classification (-O equivalent)
    let _object_property_hierarchy = if skip_object_properties {
        None
    } else {
        info!("Step 4: Performing object property classification...");
        let obj_hierarchy = reasoner.classify_object_properties()?;
        println!("Object property classification completed");
        Some(obj_hierarchy)
    };

    // Step 5: Data property classification (-D equivalent)
    let _data_property_hierarchy = if skip_data_properties {
        None
    } else {
        info!("Step 5: Performing data property classification...");
        let data_hierarchy = reasoner.classify_data_properties()?;
        println!("Data property classification completed");
        Some(data_hierarchy)
    };

    // Step 6: Output results with pretty printing (-P equivalent)
    if let Some(output_path) = output {
        if let Some(hierarchy) = &class_hierarchy {
            if skip_pretty_print {
                hierarchy.save_to_file(&output_path)?;
                println!("Results saved to {}", output_path.display());
            } else {
                hierarchy.save_to_file_pretty_print(&output_path)?;
                println!(
                    "Results saved to {} with pretty printing",
                    output_path.display()
                );
            }
        }
    } else if let Some(hierarchy) = &class_hierarchy
        && !skip_pretty_print
    {
        println!("\n=== CLASS HIERARCHY (HermiT-style output) ===");
        // Print to stdout using HermiT format
        hierarchy.write_hermit_style_hierarchy(&mut std::io::stdout().lock())?;
    }

    println!("\nFull reasoning suite completed successfully");
    Ok(())
}

fn execute_load(
    input: &[PathBuf],
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!("Loading and preprocessing {} file(s)", input.len());

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    info!("Ontology loading completed successfully");

    if let Some(output_path) = output {
        // Save basic ontology information
        let info = format!(
            "Ontology loaded successfully\nFiles processed: {}\nLoading completed",
            input.len()
        );
        fs::write(output_path, info)?;
    } else {
        println!(
            "Ontology loading completed. {} files processed.",
            input.len()
        );
    }

    Ok(())
}

fn execute_consistency_check(
    input: &[PathBuf],
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    class_iri: Option<String>,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!("Performing consistency check on {} file(s)", input.len());

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let result = if let Some(class_iri) = class_iri {
        info!("Checking satisfiability of class: {}", class_iri);
        let iri = oxidowl::ontology::IRI::new(&class_iri);
        let class = oxidowl::ontology::Class::new(iri);
        let class_expr = oxidowl::ontology::ClassExpression::Class(class);
        reasoner.is_class_satisfiable(&class_expr)?
    } else {
        info!("Checking overall ontology consistency");
        observed_call!(Consistency, observed_consistency(&reasoner))?
    };

    info!("Consistency check result: {}", result);

    if let Some(output_path) = output {
        let result_text = if result { "consistent" } else { "inconsistent" };
        fs::write(output_path, result_text)?;
    } else {
        println!(
            "Result: {}",
            if result { "consistent" } else { "inconsistent" }
        );
    }

    Ok(())
}

fn execute_classification(
    input: &[PathBuf],
    namespace: Option<&str>,
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    pretty_print: bool,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!("Performing classification on {} file(s)", input.len());

    if let Some(ns) = namespace {
        info!("Using default namespace: {}", ns);
    }

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let hierarchy = observed_call!(Classify, reasoner.classify())?;

    info!("Classification completed");

    if let Some(output_path) = output {
        if pretty_print {
            hierarchy.save_to_file_pretty_print(output_path)?;
        } else {
            hierarchy.save_to_file(output_path)?;
        }
    } else {
        println!("Classification completed. Use -o to save results.");
        if pretty_print {
            println!("\nClass Hierarchy:");
            print_hierarchy_pretty(&hierarchy);
        }
    }

    Ok(())
}

fn execute_satisfiability_check(
    input: &[PathBuf],
    class_iri: &str,
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!("Checking satisfiability of class: {}", class_iri);

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let iri = oxidowl::ontology::IRI::new(class_iri);
    let class = oxidowl::ontology::Class::new(iri);
    let class_expr = oxidowl::ontology::ClassExpression::Class(class);
    let is_satisfiable = reasoner.is_class_satisfiable(&class_expr)?;

    info!("Satisfiability result: {}", is_satisfiable);

    if let Some(output_path) = output {
        let result = if is_satisfiable {
            "satisfiable"
        } else {
            "unsatisfiable"
        };
        fs::write(output_path, result)?;
    } else {
        println!(
            "Result: {}",
            if is_satisfiable {
                "satisfiable"
            } else {
                "unsatisfiable"
            }
        );
    }

    Ok(())
}

async fn execute_dl_query(
    ontology_file: &str,
    query: &str,
    namespace: Option<&str>,
    output_file: Option<&str>,
    format: &str,
    config: ReasonerConfig,
) -> Result<()> {
    // Create reasoner and load ontology
    let mut reasoner = Reasoner::new(config.clone())?;
    observed_load(
        &mut reasoner,
        std::path::Path::new(ontology_file),
        OntologyFormat::Auto,
    )?;

    // Get the ontology from the reasoner
    let ontology = reasoner
        .get_ontology()
        .ok_or_else(|| oxidowl::Error::io("No ontology loaded".to_string()))?;

    // Create reasoning service and query engine
    let ontology_clone = ontology
        .read()
        .map_err(|_| oxidowl::Error::io("Failed to acquire ontology read lock".to_string()))?
        .clone();
    let reasoning_service = Arc::new(oxidowl::reasoning::ReasoningService::new(
        ontology_clone,
        config,
    )?);

    // Create query engine with optional namespace
    let query_engine = if let Some(ns) = namespace {
        oxidowl::query::DLQueryEngine::new_with_namespace(reasoning_service, ns.to_string())
    } else {
        // Try to auto-detect namespace from ontology IRI, fallback to default
        let ontology_guard = ontology
            .read()
            .map_err(|_| oxidowl::Error::io("Failed to acquire ontology read lock".to_string()))?;
        let default_namespace = ontology_guard.get_iri().map_or_else(
            || "http://example.org/ontology#".to_string(),
            |iri| {
                let iri_str = iri.as_str();
                if iri_str.ends_with('#') || iri_str.ends_with('/') {
                    iri_str.to_string()
                } else {
                    format!("{iri_str}#")
                }
            },
        );

        oxidowl::query::DLQueryEngine::new_with_namespace(reasoning_service, default_namespace)
    };

    // Execute the query
    let result = query_engine.execute_query(query).await?;

    // Format and output the result
    let output = match format {
        // JSON: emit whichever result fields the query produced (`classes`,
        // `instances`, `satisfiable`) — never drop instance/satisfiability
        // answers into the "No results" branch (B2).
        "json" => format_dl_query_json(query, &result),
        "text" => format!("{result}"), // Use Display format instead of Debug
        _ => {
            return Err(oxidowl::Error::io(
                "Unsupported format. Use 'json' or 'text'".to_string(),
            ));
        }
    };

    // Write to file or stdout
    if let Some(file_path) = output_file {
        std::fs::write(file_path, output)?;
        println!("Query result saved to {file_path}");
    } else {
        println!("{output}");
    }

    Ok(())
}

fn execute_realisation(
    input: &Path,
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    config: ReasonerConfig,
) -> Result<()> {
    info!("Performing realisation on: {}", input.display());

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    observed_load(&mut reasoner, input, ontology_format)?;

    let realisation = observed_call!(Realize, reasoner.realize())?;

    info!("Realisation completed");

    if let Some(output_path) = output {
        realisation.save_to_file(output_path)?;
    } else {
        println!("Realisation completed. Use -o to save results.");
    }

    Ok(())
}

fn execute_owllink_file(
    input: &Path,
    output: Option<PathBuf>,
    config: ReasonerConfig,
) -> Result<()> {
    info!("Processing OWLlink file: {}", input.display());

    // Payload guards (size + XML nesting depth) before any deserialisation:
    // the file mode is an unauthenticated input path, so it gets the same
    // limits as the HTTP server (see oxidowl::server_guards).
    let max_request_size = config.server.max_request_size;
    oxidowl::server_guards::ensure_payload_within_limit(
        fs::metadata(input)?.len(),
        max_request_size,
        "OWLlink request file",
    )?;
    let owllink_content = fs::read_to_string(input)?;
    oxidowl::server_guards::check_owllink_payload(&owllink_content, max_request_size)?;
    let mut reasoner = Reasoner::new(config)?;

    // Process OWLlink request
    let response = reasoner.process_owllink_request(&owllink_content)?;

    if let Some(output_path) = output {
        fs::write(output_path, response)?;
    } else {
        println!("{response}");
    }

    Ok(())
}

/*
/*
async fn execute_owllink_server(
    port: u16,
    bind: String,
    config: ReasonerConfig,
) -> Result<()> {
    info!("Starting OWLlink server on {}:{}", bind, port);

    let server = OwlLinkServer::new(config)?;
    server.start(&bind, port).await?;

    Ok(())
}
*/
*/

fn execute_sparql_file(
    sparql: &Path,
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    config: ReasonerConfig,
) -> Result<()> {
    info!("Processing SPARQL file: {}", sparql.display());

    let sparql_content = fs::read_to_string(sparql)?;
    let mut reasoner = Reasoner::new(config)?;

    // Load ontology if provided
    if let Some(ontology_file) = input {
        observed_load(&mut reasoner, &ontology_file, OntologyFormat::Auto)?;
    }

    // Execute SPARQL query
    let results = reasoner.execute_sparql_query(&sparql_content)?;

    if let Some(output_path) = output {
        fs::write(output_path, results)?;
    } else {
        println!("{results}");
    }

    Ok(())
}

fn execute_object_property_classification(
    input: &[PathBuf],
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    pretty_print: bool,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!(
        "Performing object property classification on {} file(s)",
        input.len()
    );

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let property_hierarchy = reasoner.classify_object_properties()?;

    info!("Object property classification completed");

    if let Some(output_path) = output {
        if pretty_print {
            property_hierarchy.save_to_file_pretty_print(output_path)?;
        } else {
            property_hierarchy.save_to_file(output_path)?;
        }
    } else {
        println!("Object property classification completed. Use -o to save results.");
        if pretty_print {
            println!("\nObject Property Hierarchy:");
            print_property_hierarchy_pretty(&property_hierarchy);
        }
    }

    Ok(())
}

fn execute_data_property_classification(
    input: &[PathBuf],
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    pretty_print: bool,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!(
        "Performing data property classification on {} file(s)",
        input.len()
    );

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let property_hierarchy = reasoner.classify_data_properties()?;

    info!("Data property classification completed");

    if let Some(output_path) = output {
        if pretty_print {
            property_hierarchy.save_to_file_pretty_print(output_path)?;
        } else {
            property_hierarchy.save_to_file(output_path)?;
        }
    } else {
        println!("Data property classification completed. Use -o to save results.");
        if pretty_print {
            println!("\nData Property Hierarchy:");
            print_property_hierarchy_pretty(&property_hierarchy);
        }
    }

    Ok(())
}

fn execute_subclasses_query(
    input: &[PathBuf],
    class_iri: &str,
    direct: bool,
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!(
        "Getting {}subclasses of: {}",
        if direct { "direct " } else { "" },
        class_iri
    );

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let class_expr = oxidowl::ontology::ClassExpression::Class(oxidowl::ontology::Class {
        iri: oxidowl::ontology::IRI::new(class_iri).to_url()?.into(),
    });

    let subclasses = reasoner.get_subclasses(&class_expr, direct)?;

    info!("Found {} subclasses", subclasses.len());

    let result = format_class_list(&subclasses);

    if let Some(output_path) = output {
        fs::write(output_path, result)?;
    } else {
        println!("Subclasses of {class_iri}:");
        for class in &subclasses {
            println!("  {}", format_class_expression(class));
        }
    }

    Ok(())
}

fn execute_superclasses_query(
    input: &[PathBuf],
    class_iri: &str,
    direct: bool,
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!(
        "Getting {}superclasses of: {}",
        if direct { "direct " } else { "" },
        class_iri
    );

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let class_expr = oxidowl::ontology::ClassExpression::Class(oxidowl::ontology::Class {
        iri: oxidowl::ontology::IRI::new(class_iri).to_url()?.into(),
    });

    let superclasses = reasoner.get_superclasses(&class_expr, direct)?;

    info!("Found {} superclasses", superclasses.len());

    let result = format_class_list(&superclasses);

    if let Some(output_path) = output {
        fs::write(output_path, result)?;
    } else {
        println!("Superclasses of {class_iri}:");
        for class in &superclasses {
            println!("  {}", format_class_expression(class));
        }
    }

    Ok(())
}

fn execute_equivalent_classes_query(
    input: &[PathBuf],
    class_iri: &str,
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!("Getting equivalent classes of: {}", class_iri);

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let class_expr = oxidowl::ontology::ClassExpression::Class(oxidowl::ontology::Class {
        iri: oxidowl::ontology::IRI::new(class_iri).to_url()?.into(),
    });

    let equivalent_classes = reasoner.get_equivalent_classes(&class_expr)?;

    info!("Found {} equivalent classes", equivalent_classes.len());

    let result = format_class_list(&equivalent_classes);

    if let Some(output_path) = output {
        fs::write(output_path, result)?;
    } else {
        println!("Equivalent classes of {class_iri}:");
        for class in &equivalent_classes {
            println!("  {}", format_class_expression(class));
        }
    }

    Ok(())
}

fn execute_unsatisfiable_classes_query(
    input: &[PathBuf],
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!("Finding unsatisfiable classes");

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let unsatisfiable_classes = reasoner.get_unsatisfiable_classes()?;

    info!(
        "Found {} unsatisfiable classes",
        unsatisfiable_classes.len()
    );

    let result = format_class_list(&unsatisfiable_classes);

    if let Some(output_path) = output {
        fs::write(output_path, result)?;
    } else {
        println!("Unsatisfiable classes:");
        for class in &unsatisfiable_classes {
            println!("  {}", format_class_expression(class));
        }
    }

    Ok(())
}

fn execute_entailment_check(
    premise: &Path,
    conclusion: &Path,
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    config: &ReasonerConfig,
) -> Result<()> {
    info!(
        "Checking entailment: {} |= {}",
        premise.display(),
        conclusion.display()
    );

    let mut reasoner = Reasoner::new(config.clone())?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load the premise ontology into the reasoner (resolving its
    // owl:imports closure) and the conclusion ontology to check against it.
    info!("Loading premise ontology from: {}", premise.display());
    observed_load(&mut reasoner, premise, ontology_format)?;

    info!("Loading conclusion ontology from: {}", conclusion.display());
    let conclusion_ontology = oxidowl::ontology::Ontology::from_file(
        conclusion, None, // Auto-detect format based on file extension
    )?;

    let Some(onto_ref) = reasoner.get_ontology().cloned() else {
        return Err(oxidowl::Error::io(
            "Premise ontology could not be loaded for entailment checking".to_string(),
        ));
    };

    // HermiT `--premise/--conclusion` semantics: premise ⊨ conclusion holds
    // iff *every* axiom of the conclusion is entailed by the premise. Print a
    // per-axiom verdict; the process exits 0 iff all axioms are entailed.
    let mut stats = oxidowl::core::reasoner::statistics::ReasoningStatistics::new();
    let mut all_entailed = true;
    for axiom in conclusion_ontology.axioms() {
        match reasoner.check_entailment(axiom, &onto_ref, &mut stats) {
            Ok(true) => println!("Entailed: {axiom:?}"),
            Ok(false) => {
                println!("Not entailed: {axiom:?}");
                all_entailed = false;
            }
            Err(e) => {
                println!("Error checking entailment for {axiom:?}: {e}");
                all_entailed = false;
            }
        }
    }

    info!("Entailment result: {}", all_entailed);

    let result = if all_entailed {
        "entails"
    } else {
        "does not entail"
    };

    if let Some(output_path) = output {
        fs::write(output_path, result)?;
    }
    println!(
        "Result: {} {} {}",
        premise.display(),
        result,
        conclusion.display()
    );

    if !all_entailed {
        // HermiT parity: exit code 1 when the conclusion is not entailed.
        // Err keeps the exit code while allowing the batch metrics exporter
        // to finish on this failure path.
        return Err(oxidowl::Error::reasoning(
            "Entailment does not hold".to_string(),
        ));
    }

    Ok(())
}

fn execute_print_prefixes(
    input: &[PathBuf],
    format: Option<InputFormat>,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!("Printing available prefixes");

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    let prefixes = reasoner.get_prefixes()?;

    println!("Available prefixes:");
    for (prefix, iri) in &prefixes {
        println!("  {prefix} = {iri}");
    }

    Ok(())
}

fn execute_dump_clauses(
    input: &[PathBuf],
    output: Option<PathBuf>,
    format: Option<InputFormat>,
    _pretty_print: bool,
    config: ReasonerConfig,
) -> Result<()> {
    if input.is_empty() {
        return Err(oxidowl::Error::io("No input files provided".to_string()));
    }

    info!("Dumping DL clauses");

    let mut reasoner = Reasoner::new(config)?;
    let ontology_format = format.map_or(OntologyFormat::Auto, Into::into);

    // Load multiple ontologies if provided
    for file in input {
        info!("Loading ontology: {}", file.display());
        observed_load(&mut reasoner, file.as_path(), ontology_format)?;
    }

    // Generate DL clauses
    let clause_set = reasoner.dump_dl_clauses()?;

    // Output clauses
    if let Some(output_file) = output {
        clause_set.save_to_file(&output_file)?;
        info!("DL clauses saved to: {}", output_file.display());
    } else {
        // Print to stdout
        let output_str = clause_set.to_hermit_format();
        println!("{output_str}");
    }

    println!("DL clause generation completed:");
    println!(
        "  Deterministic clauses: {}",
        clause_set.statistics.deterministic_clause_count
    );
    println!(
        "  Disjunctive clauses: {}",
        clause_set.statistics.disjunctive_clause_count
    );
    println!(
        "  ABox facts: {}",
        clause_set.statistics.positive_fact_count + clause_set.statistics.negative_fact_count
    );

    Ok(())
}

// Helper functions for formatting output

fn print_hierarchy_pretty(hierarchy: &oxidowl::core::reasoner::ClassificationResult) {
    use std::collections::{BTreeSet, HashMap, HashSet};

    /// Print one node and its subtree.
    ///
    /// `path` holds the ancestors of the current branch (a revisit is a real
    /// cycle and keeps the `[cycle detected]` marker), `printed` every node
    /// already shown (a diamond — a class with two direct superclasses — is
    /// printed once, silently, instead of being reported as a cycle).
    fn print_tree(
        node: &str,
        children_map: &HashMap<String, BTreeSet<String>>,
        prefix: &str,
        is_last: bool,
        path: &mut HashSet<String>,
        printed: &mut HashSet<String>,
    ) {
        if path.contains(node) {
            println!(
                "{}{}  {} [cycle detected]",
                prefix,
                if is_last { "└── " } else { "├── " },
                node
            );
            return;
        }
        if !printed.insert(node.to_string()) {
            // Already rendered under another (direct) superclass.
            return;
        }
        path.insert(node.to_string());

        // Print current node
        println!(
            "{}{}{}",
            prefix,
            if is_last { "└── " } else { "├── " },
            node
        );

        // Print children
        if let Some(children) = children_map.get(node) {
            let child_count = children.len();
            for (idx, child) in children.iter().enumerate() {
                let is_last_child = idx == child_count - 1;
                let new_prefix = format!("{}{}   ", prefix, if is_last { " " } else { "│" });
                print_tree(
                    child,
                    children_map,
                    &new_prefix,
                    is_last_child,
                    path,
                    printed,
                );
            }
        }

        path.remove(node);
    }

    let mut all_classes: HashSet<String> = HashSet::new();
    // parent → direct children (Hasse diagram of the stored closure)
    let mut children_map: HashMap<String, BTreeSet<String>> = HashMap::new();
    // classes that have at least one *direct* superclass
    let mut has_superclass: HashSet<String> = HashSet::new();

    // Populate the hierarchy structure
    for (class, superclasses) in &hierarchy.hierarchy {
        let class_str = format_class_expression(class);
        all_classes.insert(class_str.clone());

        // `hierarchy` stores the full transitive closure, so an edge
        // `class → superclass` is *direct* only when no other superclass of
        // `class` already reaches it.  Without this Hasse reduction a class
        // with `A ⊑ B`, `A ⊑ C` (and `B ⊑ C`) is rendered twice — once per
        // path — which the old output reported as `[cycle detected]`.
        let mut indirect: HashSet<String> = HashSet::new();
        for intermediate in superclasses {
            let intermediate_str = format_class_expression(intermediate);
            if intermediate_str == class_str {
                continue;
            }
            if let Some(intermediate_supers) = hierarchy.hierarchy.get(intermediate) {
                indirect.extend(intermediate_supers.iter().map(format_class_expression));
            }
        }

        for superclass in superclasses {
            let super_str = format_class_expression(superclass);
            all_classes.insert(super_str.clone());

            // Skip reflexive and transitive edges.
            if super_str == class_str || indirect.contains(&super_str) {
                continue;
            }

            // Map parent -> child
            children_map
                .entry(super_str.clone())
                .or_default()
                .insert(class_str.clone());
            has_superclass.insert(class_str.clone());
        }
    }

    // Root classes: no *direct* superclass.
    let mut roots: BTreeSet<String> = all_classes
        .iter()
        .filter(|c| !has_superclass.contains(*c))
        .cloned()
        .collect();

    // The hierarchy stores *strict* superclasses only — a root never lists
    // `owl:Thing` unless it was told — so when `owl:Thing` is part of the
    // hierarchy every other root is hung under it.  Otherwise the print stops
    // at a childless `Thing` and the whole hierarchy looks empty (B1 CLI
    // symptom).
    if all_classes.contains("Thing") {
        let thing_children = children_map.entry("Thing".to_string()).or_default();
        for root in &roots {
            if root != "Thing" {
                thing_children.insert(root.clone());
            }
        }
        roots.clear();
        roots.insert("Thing".to_string());
    }

    // Safety net: a strongly-connected component with no edge towards a root
    // is unreachable from the forest above — surface it as an extra root so
    // every class is printed exactly once.
    {
        let mut reachable: HashSet<String> = HashSet::new();
        let mut stack: Vec<&str> = roots.iter().map(String::as_str).collect();
        while let Some(node) = stack.pop() {
            if !reachable.insert(node.to_string()) {
                continue;
            }
            if let Some(children) = children_map.get(node) {
                stack.extend(children.iter().map(String::as_str));
            }
        }
        for class in &all_classes {
            if !reachable.contains(class) {
                roots.insert(class.clone());
            }
        }
    }

    // Statistics
    println!("=== Class Hierarchy ===");
    println!("Total classes: {}", all_classes.len());
    println!("Root classes: {}", roots.len());
    println!();

    // Print the tree starting from roots (one shared `printed` set so a class
    // shown under one root is never repeated under another).
    let mut printed = HashSet::new();
    for root in &roots {
        print_tree(
            root,
            &children_map,
            "",
            true,
            &mut HashSet::new(),
            &mut printed,
        );
    }
}

fn print_property_hierarchy_pretty(
    hierarchy: &oxidowl::core::reasoner::PropertyClassificationResult,
) {
    // Enhanced property hierarchy printing
    println!("=== Property Hierarchy ===");

    let has_object_props = hierarchy
        .object_property_hierarchy
        .as_ref()
        .is_some_and(|h| !h.is_empty());
    let has_data_props = hierarchy
        .data_property_hierarchy
        .as_ref()
        .is_some_and(|h| !h.is_empty());

    if !has_object_props && !has_data_props {
        println!("No properties found in the ontology.");
        return;
    }

    if let Some(object_properties) = &hierarchy.object_property_hierarchy
        && !object_properties.is_empty()
    {
        println!("\n--- Object Properties ---");
        for (property, superproperties) in object_properties {
            println!("• {}", format_object_property_expression(property));

            if !superproperties.is_empty() {
                println!("  Super properties:");
                for super_prop in superproperties {
                    println!("    ⊑ {}", format_object_property_expression(super_prop));
                }
            }

            println!();
        }
    }

    if let Some(data_properties) = &hierarchy.data_property_hierarchy
        && !data_properties.is_empty()
    {
        println!("--- Data Properties ---");
        for (property, superproperties) in data_properties {
            println!("• {}", format_data_property_expression(property));

            if !superproperties.is_empty() {
                println!("  Super properties:");
                for super_prop in superproperties {
                    println!("    ⊑ {}", format_data_property_expression(super_prop));
                }
            }

            println!();
        }
    }
}

fn format_object_property_expression(expr: &oxidowl::ontology::ObjectPropertyExpression) -> String {
    match expr {
        oxidowl::ontology::ObjectPropertyExpression::ObjectProperty(prop) => {
            let iri_str = prop.iri.to_string();
            if let Some(name) = iri_str.split('#').next_back() {
                name.to_string()
            } else if let Some(name) = iri_str.split('/').next_back() {
                name.to_string()
            } else {
                iri_str
            }
        }
        oxidowl::ontology::ObjectPropertyExpression::InverseObjectProperty(prop) => {
            format!(
                "ObjectInverseOf({})",
                format_object_property(
                    &oxidowl::ontology::ObjectPropertyExpression::ObjectProperty(prop.clone())
                )
            )
        }
        oxidowl::ontology::ObjectPropertyExpression::PropertyChain(chain) => {
            let chain_parts: Vec<String> = chain
                .iter()
                .map(format_object_property_expression)
                .collect();
            format!("PropertyChain({})", chain_parts.join(" ∘ "))
        }
    }
}

fn format_data_property_expression(expr: &oxidowl::ontology::DataPropertyExpression) -> String {
    match expr {
        oxidowl::ontology::DataPropertyExpression::DataProperty(prop) => {
            let iri_str = prop.iri.to_string();
            if let Some(name) = iri_str.split('#').next_back() {
                name.to_string()
            } else if let Some(name) = iri_str.split('/').next_back() {
                name.to_string()
            } else {
                iri_str
            }
        }
    }
}

fn format_object_property(expr: &oxidowl::ontology::ObjectPropertyExpression) -> String {
    format_object_property_expression(expr)
}

fn format_class_expression(expr: &oxidowl::ontology::ClassExpression) -> String {
    match expr {
        oxidowl::ontology::ClassExpression::Class(class) => {
            let iri_str = class.iri.to_string();
            if let Some(name) = iri_str.split('#').next_back() {
                name.to_string()
            } else if let Some(name) = iri_str.split('/').next_back() {
                name.to_string()
            } else {
                iri_str
            }
        }
        _ => format!("{expr:?}"),
    }
}

fn format_class_list(classes: &[oxidowl::ontology::ClassExpression]) -> String {
    classes
        .iter()
        .map(format_class_expression)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Display object property hierarchy
fn display_object_property_hierarchy(
    hierarchy: &oxidowl::ontology::properties::ObjectPropertyHierarchy,
) {
    println!("Top Object Properties:");
    // Find top properties (those with no super properties)
    for property in hierarchy.all_properties() {
        let property_iri = property.iri.clone();
        if hierarchy
            .get_super_properties(&property_iri)
            .is_none_or(std::collections::HashSet::is_empty)
        {
            let property_expr =
                oxidowl::ontology::ObjectPropertyExpression::ObjectProperty(property.clone());
            display_object_property_subtree(hierarchy, &property_expr, 0);
        }
    }
}

/// Display data property hierarchy
fn display_data_property_hierarchy(
    hierarchy: &oxidowl::ontology::properties::DataPropertyHierarchy,
) {
    println!("Top Data Properties:");
    // Find top properties (those with no super properties)
    for property in hierarchy.all_properties() {
        let property_iri = &property.iri;
        if hierarchy
            .get_super_properties(property_iri)
            .is_none_or(std::collections::HashSet::is_empty)
        {
            // Convert properties::DataProperty to ontology::DataProperty
            let ontology_property = oxidowl::ontology::DataProperty {
                iri: property.iri.clone(),
            };
            let property_expr =
                oxidowl::ontology::DataPropertyExpression::DataProperty(ontology_property);
            display_data_property_subtree(hierarchy, &property_expr, 0);
        }
    }
}

/// Display object property subtree with indentation
fn display_object_property_subtree(
    hierarchy: &oxidowl::ontology::properties::ObjectPropertyHierarchy,
    property: &oxidowl::ontology::ObjectPropertyExpression,
    depth: usize,
) {
    let indent = "  ".repeat(depth);
    println!(
        "{}- {}",
        indent,
        format_object_property_expression(property)
    );

    // Extract IRI from property expression to get sub-properties
    if let oxidowl::ontology::ObjectPropertyExpression::ObjectProperty(obj_prop) = property {
        let property_iri = obj_prop.iri.clone();
        if let Some(sub_props) = hierarchy.get_sub_properties(&property_iri) {
            for sub_prop_iri in sub_props {
                // Convert IRI back to ObjectPropertyExpression for recursion
                if let Some(sub_obj_prop) = hierarchy.all_properties().find(|p| {
                    let p_iri = p.iri.clone();
                    &p_iri == sub_prop_iri
                }) {
                    let sub_expr = oxidowl::ontology::ObjectPropertyExpression::ObjectProperty(
                        sub_obj_prop.clone(),
                    );
                    display_object_property_subtree(hierarchy, &sub_expr, depth + 1);
                }
            }
        }
    }
}

/// Display data property subtree with indentation
fn display_data_property_subtree(
    hierarchy: &oxidowl::ontology::properties::DataPropertyHierarchy,
    property: &oxidowl::ontology::DataPropertyExpression,
    depth: usize,
) {
    let indent = "  ".repeat(depth);
    println!("{}- {}", indent, format_data_property_expression(property));

    // Extract IRI from property expression to get sub-properties
    let oxidowl::ontology::DataPropertyExpression::DataProperty(data_prop) = property;
    let property_iri = &data_prop.iri;
    if let Some(sub_props) = hierarchy.get_sub_properties(property_iri) {
        for sub_prop_iri in sub_props {
            // Convert IRI back to DataPropertyExpression for recursion
            if let Some(sub_data_prop) = hierarchy.all_properties().find(|p| &p.iri == sub_prop_iri)
            {
                // Convert properties::DataProperty to ontology::DataProperty
                let ontology_sub_prop = oxidowl::ontology::DataProperty {
                    iri: sub_data_prop.iri.clone(),
                };
                let sub_expr =
                    oxidowl::ontology::DataPropertyExpression::DataProperty(ontology_sub_prop);
                display_data_property_subtree(hierarchy, &sub_expr, depth + 1);
            }
        }
    }
}

/*
/*
async fn execute_sparql_server(
    port: u16,
    bind: String,
    config: ReasonerConfig,
) -> Result<()> {
    info!("Starting SPARQL server on {}:{}", bind, port);

    let server = SparqlServer::new(config)?;
    server.start(&bind, port).await?;

    Ok(())
}
*/
*/

#[cfg(test)]
mod dl_query_json_tests {
    use super::format_dl_query_json;
    use oxidowl::ontology::{Class, ClassExpression, IRI, Individual};
    use oxidowl::query::{DLQuery, QueryResult, QueryType};
    use std::time::Duration;

    fn class_expr(iri: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(iri)))
    }

    fn result_for(
        query_type: QueryType,
        instances: Option<Vec<Individual>>,
        classes: Option<Vec<ClassExpression>>,
        satisfiable: Option<bool>,
    ) -> QueryResult {
        QueryResult {
            query: DLQuery {
                class_expression: class_expr("http://example.org/Person"),
                query_type,
                direct: false,
            },
            instances: instances.map(|v| v.into_iter().collect()),
            classes: classes.map(|v| v.into_iter().collect()),
            satisfiable,
            execution_time: Duration::from_millis(1),
        }
    }

    #[test]
    fn instance_query_json_carries_the_individuals() {
        let result = result_for(
            QueryType::Instances,
            Some(vec![Individual::named(IRI::new(
                "http://example.org/alice",
            ))]),
            None,
            None,
        );
        let json: serde_json::Value =
            serde_json::from_str(&format_dl_query_json("instances:Person", &result))
                .expect("JSON output must be well-formed");
        assert_eq!(json["query"], "instances:Person");
        assert_eq!(json["instances"][0]["iri"], "http://example.org/alice");
        assert!(
            json.get("result").is_none(),
            "an instance answer must not be reported as 'No results': {json}"
        );
        assert!(json.get("execution_time").is_some());
    }

    #[test]
    fn class_query_json_keeps_the_classes_shape() {
        let result = result_for(
            QueryType::Subclasses,
            None,
            Some(vec![
                class_expr("http://example.org/onto#A"),
                class_expr("http://example.org/onto#B"),
                // No `#` fragment: `extract_class_names_from_expression`
                // keeps the whole IRI (historical shape, preserved).
                class_expr("http://example.org/Bare"),
            ]),
            None,
        );
        let json: serde_json::Value =
            serde_json::from_str(&format_dl_query_json("subclasses:C", &result))
                .expect("JSON output must be well-formed");
        let mut names: Vec<String> = json["classes"]
            .as_array()
            .expect("classes must be an array")
            .iter()
            .map(|v| v.as_str().expect("class name").to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "A".to_string(),
                "B".to_string(),
                "http://example.org/Bare".to_string()
            ]
        );
        assert!(json.get("instances").is_none());
    }

    #[test]
    fn satisfiability_query_json_carries_the_boolean() {
        let result = result_for(QueryType::Satisfiable, None, None, Some(false));
        let json: serde_json::Value =
            serde_json::from_str(&format_dl_query_json("satisfiable:A", &result))
                .expect("JSON output must be well-formed");
        assert_eq!(json["satisfiable"], serde_json::json!(false));
        assert!(json.get("result").is_none());
    }

    #[test]
    fn empty_result_still_reports_no_results() {
        let result = result_for(QueryType::Instances, Some(Vec::new()), None, None);
        let json: serde_json::Value =
            serde_json::from_str(&format_dl_query_json("instances:Nobody", &result))
                .expect("JSON output must be well-formed");
        assert_eq!(json["instances"].as_array().expect("array").len(), 0);
        assert!(
            json.get("result").is_none(),
            "an empty instance answer is still an answer: {json}"
        );

        // A result with no fields at all keeps the historical marker.
        let result = QueryResult {
            query: DLQuery {
                class_expression: class_expr("http://example.org/Person"),
                query_type: QueryType::Instances,
                direct: false,
            },
            instances: None,
            classes: None,
            satisfiable: None,
            execution_time: Duration::default(),
        };
        let json: serde_json::Value =
            serde_json::from_str(&format_dl_query_json("instances:Ghost", &result))
                .expect("JSON output must be well-formed");
        assert_eq!(json["result"], "No results");
    }
}
