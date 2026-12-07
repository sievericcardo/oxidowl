//! Turtle Parser
//!
//! This module implements comprehensive parsing of OWL 2 ontologies from Turtle format.
//! It handles complex turtle syntax including disjoint unions, lists, blank nodes, and multi-line statements.

use super::common::OntologySerializer;
use crate::{
    Error, Result,
    ontology::{
        Annotation, AnnotationProperty, AnnotationSubject, AnnotationValue, Class, ClassExpression,
        DataProperty, DataPropertyExpression, DataRange, FacetRestriction, IRI, Individual,
        Literal, NamedIndividual, NegativeDataPropertyAssertionAxiom,
        NegativeObjectPropertyAssertionAxiom, ObjectProperty, ObjectPropertyExpression, Ontology,
        axioms::{
            AnnotationAssertionAxiom, Axiom, DataPropertyAssertionAxiom, DeclarationAxiom,
            DisjointUnionAxiom, Entity, EquivalentClassesAxiom, SubClassOfAxiom,
        },
    },
    semantics::{IriValidationMode, RdfTerm, Triple as RdfTriple},
};
use std::{collections::HashMap, fs::File, io::Read, path::Path};

/// Absolute IRI of `rdf:type` — the expansion of Turtle's predefined
/// keyword `a` in predicate position (Turtle spec §2.3 / §4.1.2).
const RDF_TYPE_IRI: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// Generate a unique axiom ID
fn generate_axiom_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// Parse an IRI from a string, handling both absolute and relative URIs
///
/// If a base URI is provided, relative IRIs will be resolved against it.
/// Otherwise, relative IRIs without schemes will result in an error.
#[allow(dead_code)]
fn parse_iri_to_url(uri_str: &str) -> Result<url::Url> {
    parse_iri_to_url_with_base(uri_str, None)
}

/// Parse an IRI with optional base URI for relative resolution
#[allow(dead_code)]
fn parse_iri_to_url_with_base(uri_str: &str, base: Option<&str>) -> Result<url::Url> {
    // Try to parse as absolute URL first
    if let Ok(url) = url::Url::parse(uri_str) {
        return Ok(url);
    }

    // If it's not a valid absolute URL, handle as relative URI
    if uri_str.is_empty() {
        return Err(Error::ontology_parsing("Empty IRI string"));
    }

    // If we have a base URI, resolve relative URIs against it
    if let Some(base_uri) = base
        && let Ok(base_url) = url::Url::parse(base_uri)
    {
        // Resolve relative URI against base
        return base_url.join(uri_str).map_err(|e| {
            Error::ontology_parsing(format!(
                "Failed to resolve relative IRI '{uri_str}' against base '{base_uri}': {e}"
            ))
        });
    }

    // No base URI provided - check if it looks like it has a scheme
    if uri_str.starts_with("http://") || uri_str.starts_with("https://") {
        // Has a scheme but failed to parse - this is an error
        return url::Url::parse(uri_str)
            .map_err(|e| Error::ontology_parsing(format!("Invalid absolute IRI: {e}")));
    }

    // Relative URI without base - require explicit base for proper resolution
    // This is more correct than using a dummy base
    Err(Error::ontology_parsing(format!(
        "Relative IRI '{uri_str}' requires a base URI. Use @base directive or provide an absolute IRI."
    )))
}

/// Enhanced configuration for the Turtle parser
#[derive(Debug, Clone)]
pub struct TurtleParserConfig {
    /// Whether to allow relative IRIs (default: true)
    pub allow_relative_iris: bool,

    /// Whether to validate IRIs during parsing (default: true)
    pub validate_iris: bool,

    /// Whether to ignore comments (default: true)
    pub ignore_comments: bool,

    /// Whether to allow blank node labels (default: true)
    pub allow_blank_nodes: bool,

    /// Maximum prefix resolution depth (default: 10)
    pub max_prefix_depth: usize,

    /// Whether to perform strict Turtle compliance checking (default: false)
    pub strict_mode: bool,

    /// Whether to parse OWL constructs like disjoint unions (default: true)
    pub parse_owl_constructs: bool,

    /// Whether to handle multi-line statements (default: true)
    pub handle_multiline: bool,

    /// RDF version to parse (default: Auto-detect)
    pub rdf_version: RdfVersionMode,

    /// Whether to parse RDF-star quoted triples (default: true)
    pub parse_rdf_star: bool,

    /// Strict RDF 1.1 mode - reject RDF-star/1.2 features (default: false)
    pub strict_rdf11_mode: bool,

    /// IRI validation mode (default: RFC3987 for RDF 1.2)
    pub iri_validation_mode: IriValidationMode,

    /// Validate blank node labels for RDF 1.2 well-formedness (default: false for compatibility)
    /// When true, only allows [A-Za-z0-9] in blank node labels
    pub validate_blank_nodes: bool,
}

/// RDF version mode for parsing
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RdfVersionMode {
    /// RDF 1.1 only (no RDF-star features)
    RDF11,
    /// RDF 1.2 (includes directionality, rdf:reifies)
    RDF12,
    /// RDF-star (includes quoted triples)
    RDFStar,
    /// Auto-detect based on syntax (default)
    Auto,
}

impl Default for TurtleParserConfig {
    fn default() -> Self {
        Self {
            allow_relative_iris: true,
            validate_iris: true,
            ignore_comments: true,
            allow_blank_nodes: true,
            max_prefix_depth: 10,
            strict_mode: false,
            parse_owl_constructs: true,
            handle_multiline: true,
            rdf_version: RdfVersionMode::Auto,
            parse_rdf_star: true,
            strict_rdf11_mode: false,
            iri_validation_mode: IriValidationMode::RFC3987, // RDF 1.2 default
            validate_blank_nodes: false, // Default to lenient for backward compatibility
        }
    }
}

/// Enhanced Turtle Parser supporting complex OWL constructs
#[derive(Debug, Clone)]
pub struct TurtleParser {
    config: TurtleParserConfig,
}

/// Token types for enhanced parsing
#[derive(Debug, Clone, PartialEq)]
enum Token {
    Iri(String),
    PrefixedName(String, String), // prefix, local
    Literal(String),
    BlankNode(String),
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    Comma,
    Semicolon,
    Period,
    Keyword(String),
    /// RDF-star: << to start quoted triple
    LeftAngleBrackets,
    /// RDF-star: >> to end quoted triple
    RightAngleBrackets,
    /// RDF-star: quoted triple as a term
    QuotedTriple(Box<RdfTriple>),
    /// RDF 1.2: {| to start an annotation block
    AnnotationOpen,
    /// RDF 1.2: |} to close an annotation block
    AnnotationClose,
}

/// Parser state for handling complex structures
#[derive(Debug)]
#[allow(dead_code)]
struct ParseState {
    prefixes: HashMap<String, String>,
    base_uri: Option<String>,
    current_subject: Option<String>,
    current_predicate: Option<String>,
    blank_node_counter: u32,
}

impl TurtleParser {
    /// Create a new Turtle parser with default configuration
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: TurtleParserConfig::default(),
        }
    }

    /// Create a new Turtle parser with custom configuration
    #[must_use]
    pub fn with_config(config: TurtleParserConfig) -> Self {
        Self { config }
    }

    /// Get the current configuration
    #[must_use]
    pub fn config(&self) -> &TurtleParserConfig {
        &self.config
    }

    /// Set a new configuration
    pub fn set_config(&mut self, config: TurtleParserConfig) {
        self.config = config;
    }
}

impl Default for TurtleParser {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse Turtle from string content
pub fn parse(content: &str) -> Result<Ontology> {
    let parser = TurtleParser::new();
    parser.parse_string(content)
}

impl TurtleParser {
    /// Parse Turtle content into an ontology with enhanced OWL construct support
    pub fn parse_string(&self, content: &str) -> Result<Ontology> {
        // ── Strict RDF 1.1 mode rejects the RDF-star / RDF 1.2 triple-term
        //    syntax (`<<` … `>>` and `<<(` … `)>>`) before any front-end
        //    runs — the same contract the N-Triples and RDF/XML strict gates
        //    uphold. Content sniffing routes documents carrying these markers
        //    into RDFStar/RDF12 mode (strict off), so this fires only for an
        //    explicit `TurtleParserConfig { strict_rdf11_mode: true }`.
        if self.config.strict_rdf11_mode && content.contains("<<") && content.contains(">>") {
            return Err(Error::ontology_parsing(
                "RDF-star / RDF 1.2 triple-term syntax not allowed in strict RDF 1.1 mode",
            ));
        }

        // Validate syntax before parsing
        let validator = super::validation::SyntaxValidator::new();
        validator.validate_turtle(content)?;

        // ── F-14: primary path — oxttl front-end → shared RDF→OWL mapper.
        //    The whole-graph mapper reconstructs blank-node class
        //    expressions (`owl:equivalentClass [ owl:onProperty … ]`,
        //    `rdfs:subClassOf [ … ]`), RDF lists and every restriction
        //    variant the legacy statement parser dropped. Exactly one path
        //    emits axioms: when oxttl rejects a document (lenient legacy
        //    inputs, RDF-star quoted triples, `@version` directives), the
        //    statement parser below runs as fallback.
        //
        //    RDF 1.2 triple-term statements (`<<(` … `)>>`, i.e. the
        //    `rdf:reifies` reifying triples this crate's Turtle writer emits)
        //    make oxttl reject the whole document — its `rdf-12` feature is
        //    off in this workspace (see `parsers::reifies`). Extract those
        //    statements line-wise first, let oxttl parse the remaining
        //    document with full fidelity, then merge the reifying statements
        //    through the legacy statement parser. Anything that does not
        //    extract cleanly falls through to the legacy path on the full
        //    document, exactly as before.
        let extracted = self.split_triple_term_statements(content);
        let main_content = extracted
            .as_ref()
            .map_or(content, |(main, _)| main.as_str());
        match Self::parse_via_oxttl(main_content) {
            Ok(mut ontology) => {
                let merged = match &extracted {
                    Some((_, statements)) => {
                        let mut state = self.state_with_prefixes_of(content);
                        statements.iter().try_for_each(|stmt| {
                            self.parse_statement(stmt, &mut ontology, &mut state)
                        })
                    }
                    None => Ok(()),
                };
                match merged {
                    Ok(()) => {
                        if ontology.get_iri().is_none()
                            && let Some(iri) = Self::extract_ontology_iri_from_content(content)
                        {
                            ontology.set_ontology_iri(Some(iri));
                        }
                        return Ok(ontology);
                    }
                    Err(e) => {
                        log::warn!(
                            "Turtle: triple-term statement failed to parse ({e}); \
                             falling back to the legacy statement parser"
                        );
                    }
                }
            }
            Err(ox_err) => {
                log::debug!(
                    "Turtle: oxttl parse failed ({ox_err}); falling back to the legacy statement parser"
                );
            }
        }

        let mut ontology = Ontology::new();
        let mut state = ParseState {
            prefixes: HashMap::new(),
            base_uri: None,
            current_subject: None,
            current_predicate: None,
            blank_node_counter: 0,
        };

        // Add default prefixes
        state.prefixes.insert(
            "rdf".to_string(),
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#".to_string(),
        );
        state.prefixes.insert(
            "rdfs".to_string(),
            "http://www.w3.org/2000/01/rdf-schema#".to_string(),
        );
        state.prefixes.insert(
            "owl".to_string(),
            "http://www.w3.org/2002/07/owl#".to_string(),
        );
        state.prefixes.insert(
            "xsd".to_string(),
            "http://www.w3.org/2001/XMLSchema#".to_string(),
        );

        // Enhanced parsing with proper multi-line handling
        let normalized_content = self.normalize_content(content);
        let statements = self.split_into_statements(&normalized_content)?;

        for statement in statements {
            self.parse_statement(&statement, &mut ontology, &mut state)?;
        }

        // Extract ontology IRI if present
        if ontology.get_iri().is_none()
            && let Some(iri) = Self::extract_ontology_iri_from_content(content)
        {
            ontology.set_ontology_iri(Some(iri));
        }

        Ok(ontology)
    }

    /// Parse a Turtle document with **oxttl** and map the resulting triples
    /// through the shared RDF→OWL mapper (F-14). Blank-node reconstruction,
    /// RDF lists and restriction semantics all live in
    /// `rdf_to_owl::map_rdf_triples` — this is the single mapping, not a
    /// second one.
    fn parse_via_oxttl(content: &str) -> Result<Ontology> {
        use oxttl::turtle::TurtleParser as OxTurtleParser;

        let parser = OxTurtleParser::new();
        let reader = parser.for_slice(content.as_bytes());
        let mut triples: Vec<crate::semantics::Triple> = Vec::new();
        for triple in reader {
            let triple = triple.map_err(|e| Error::ParseError(format!("Turtle: {e}")))?;
            triples.push(crate::semantics::Triple {
                subject: super::rdf_xml::ox_subject_to_term(&triple.subject)?,
                predicate: super::rdf_xml::ox_node_to_term(&triple.predicate)?,
                object: super::rdf_xml::ox_term_to_term(&triple.object)?,
            });
        }
        let mut ontology = Ontology::new();
        crate::parsers::rdf_to_owl::map_rdf_triples(&triples, &mut ontology)?;
        Ok(ontology)
    }

    /// Best-effort split of complete single-line triple-term statements
    /// (`… <<( … )>> .` — the shape `TurtleSerializer` emits for the graph's
    /// `rdf:reifies` triples) out of the document.
    ///
    /// Returns `None` when the document carries no such line (the common
    /// case: no work, byte-identical behaviour) or when no line qualifies.
    /// Candidates that later fail to parse are NOT silently dropped — the
    /// caller falls back to the legacy statement parser on the **full**
    /// document in that case.
    fn split_triple_term_statements(&self, content: &str) -> Option<(String, Vec<String>)> {
        if !content.contains("<<(") {
            return None;
        }
        let mut main = String::with_capacity(content.len());
        let mut statements = Vec::new();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.contains("<<(")
                && trimmed.ends_with('.')
                && !trimmed.starts_with('@')
                && !trimmed.starts_with('#')
            {
                statements.push(trimmed.to_string());
            } else {
                main.push_str(line);
                main.push('\n');
            }
        }
        if statements.is_empty() {
            None
        } else {
            Some((main, statements))
        }
    }

    /// A fresh [`ParseState`] for re-parsing extracted statements: the four
    /// standard RDF/OWL prefix defaults plus every `@prefix` / `@base`
    /// directive of the original document (they live in the oxttl-parsed
    /// part, so the extracted statements need their own view of them).
    fn state_with_prefixes_of(&self, content: &str) -> ParseState {
        let mut state = ParseState {
            prefixes: HashMap::new(),
            base_uri: None,
            current_subject: None,
            current_predicate: None,
            blank_node_counter: 0,
        };
        state.prefixes.insert(
            "rdf".to_string(),
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#".to_string(),
        );
        state.prefixes.insert(
            "rdfs".to_string(),
            "http://www.w3.org/2000/01/rdf-schema#".to_string(),
        );
        state.prefixes.insert(
            "owl".to_string(),
            "http://www.w3.org/2002/07/owl#".to_string(),
        );
        state.prefixes.insert(
            "xsd".to_string(),
            "http://www.w3.org/2001/XMLSchema#".to_string(),
        );
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("@prefix") {
                let _ = self.parse_prefix_declaration(trimmed, &mut state);
            } else if trimmed.starts_with("@base") {
                let _ = self.parse_base_declaration(trimmed, &mut state);
            }
        }
        state
    }

    /// Store a triple-term statement (`subject predicate <<( s p o )>>`) on
    /// the ontology's RDF graph. With the `rdf:reifies` predicate the triple
    /// is stored through [`crate::semantics::RdfGraph::add_reifying_triple`]
    /// (a real RDF 1.2 triple term, whatever syntax the source used — star
    /// `<< … >>` or triple-term `<<( … )>>`); any other predicate keeps the
    /// triple term as the object. These are graph statements — no OWL axiom
    /// can be derived from them.
    fn store_triple_term_statement(
        &self,
        ontology: &mut Ontology,
        subject: &str,
        predicate: &str,
        inner: &RdfTriple,
    ) -> Result<()> {
        use crate::semantics::vocabulary::RDF_REIFIES;

        let subj = if subject.starts_with("_:") {
            RdfTerm::BlankNode(subject.to_string())
        } else {
            RdfTerm::iri(subject)?
        };
        let pred = RdfTerm::iri(predicate)?;
        let graph = ontology.get_or_create_rdf_graph();
        if pred == RdfTerm::Iri(RDF_REIFIES.clone()) {
            graph.add_reifying_triple(subj, inner.clone());
        } else {
            graph.add_triple(crate::semantics::Triple::new(
                subj,
                pred,
                RdfTerm::TripleTerm(Box::new(inner.clone())),
            ));
        }
        Ok(())
    }

    /// Extract ontology IRI from Turtle content
    fn extract_ontology_iri_from_content(content: &str) -> Option<IRI> {
        // Match pattern: <http://...> rdf:type owl:Ontology
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.contains("rdf:type") && trimmed.contains("owl:Ontology") {
                // Extract IRI between < and >
                if let Some(start) = trimmed.find('<')
                    && let Some(end) = trimmed[start..].find('>')
                {
                    let iri_str = &trimmed[start + 1..start + end];
                    if iri_str.starts_with("http") {
                        return Some(IRI::new(iri_str));
                    }
                }
            }
        }
        None
    }

    /// Normalize content by handling multi-line statements properly
    fn normalize_content(&self, content: &str) -> String {
        let mut normalized = String::new();
        let mut in_string = false;
        let mut in_comment = false;
        let mut bracket_depth = 0;
        let mut paren_depth = 0;

        for line in content.lines() {
            let mut line_content = String::new();
            let chars: Vec<char> = line.chars().collect();
            let mut i = 0;
            let mut angle_depth = 0; // Track angle brackets for IRIs

            while i < chars.len() {
                let ch = chars[i];

                match ch {
                    '<' if !in_string && !in_comment => angle_depth += 1,
                    '>' if !in_string && !in_comment => angle_depth -= 1,
                    '#' if !in_string && angle_depth == 0 => {
                        in_comment = true;
                        if self.config.ignore_comments {
                            break;
                        }
                    }
                    '"' => in_string = !in_string,
                    '[' if !in_string && !in_comment => bracket_depth += 1,
                    ']' if !in_string && !in_comment => bracket_depth -= 1,
                    '(' if !in_string && !in_comment => paren_depth += 1,
                    ')' if !in_string && !in_comment => paren_depth -= 1,
                    _ => {}
                }

                if !in_comment {
                    line_content.push(ch);
                }
                i += 1;
            }

            if !line_content.trim().is_empty() {
                // Check if statement continues on next line
                if bracket_depth > 0
                    || paren_depth > 0
                    || (!line_content.trim_end().ends_with('.')
                        && !line_content.trim_end().ends_with(';')
                        && !line_content.contains("@prefix")
                        && !line_content.contains("@base"))
                {
                    normalized.push_str(&line_content);
                    normalized.push(' ');
                } else {
                    normalized.push_str(&line_content);
                    normalized.push('\n');
                }
            }
            in_comment = false;
        }

        normalized
    }

    /// Split content into individual statements
    fn split_into_statements(&self, content: &str) -> Result<Vec<String>> {
        let mut statements = Vec::new();
        let mut current_statement = String::new();
        let mut in_string = false;
        let mut bracket_depth = 0;
        let mut paren_depth = 0;
        let mut angle_depth = 0; // Track < > brackets for IRIs

        // Collect chars for lookahead on '.'
        let chars: Vec<char> = content.chars().collect();
        let len = chars.len();
        let mut i = 0;

        while i < len {
            let ch = chars[i];
            match ch {
                '"' => {
                    in_string = !in_string;
                    current_statement.push(ch);
                }
                '[' if !in_string => {
                    bracket_depth += 1;
                    current_statement.push(ch);
                }
                ']' if !in_string => {
                    bracket_depth -= 1;
                    current_statement.push(ch);
                }
                '(' if !in_string => {
                    paren_depth += 1;
                    current_statement.push(ch);
                }
                ')' if !in_string => {
                    paren_depth -= 1;
                    current_statement.push(ch);
                }
                '<' if !in_string => {
                    angle_depth += 1;
                    current_statement.push(ch);
                }
                '>' if !in_string => {
                    angle_depth -= 1;
                    current_statement.push(ch);
                }
                '.' if !in_string && bracket_depth == 0 && paren_depth == 0 && angle_depth == 0 => {
                    // Fix 1.6: A '.' is a statement terminator ONLY when followed by
                    // whitespace, '#', or end-of-input.  If the next character is a
                    // non-whitespace/non-comment character (e.g. a digit or letter in a
                    // local name like bedreflyt:C71.2) treat the dot as an embedded
                    // character within the token, NOT as a statement boundary.
                    let next_is_continuation = if i + 1 < len {
                        let next = chars[i + 1];
                        !next.is_whitespace() && next != '#'
                    } else {
                        false
                    };

                    if next_is_continuation {
                        // Embedded period in a prefixed-name local part
                        current_statement.push(ch);
                    } else {
                        // Statement-ending period
                        current_statement.push(ch);
                        let stmt = current_statement.trim().to_string();
                        if !stmt.is_empty() {
                            statements.push(stmt);
                        }
                        current_statement.clear();
                    }
                }
                _ => {
                    current_statement.push(ch);
                }
            }
            i += 1;
        }

        if !current_statement.trim().is_empty() {
            statements.push(current_statement.trim().to_string());
        }

        Ok(statements)
    }

    /// Parse an individual statement
    fn parse_statement(
        &self,
        statement: &str,
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        let trimmed = statement.trim();

        if trimmed.is_empty() {
            return Ok(());
        }

        // Handle prefix declarations
        if trimmed.starts_with("@prefix") {
            return self.parse_prefix_declaration(trimmed, state);
        }

        // Handle base declarations
        if trimmed.starts_with("@base") {
            return self.parse_base_declaration(trimmed, state);
        }

        // Handle @version directive (RDF 1.2): e.g. `@version "1.2" .`
        if trimmed.starts_with("@version") {
            // Parse and silently accept the version string; version detection
            // uses the graph-level detect_version() API.
            return Ok(());
        }

        // Parse as triple statement
        self.parse_triple_statement(trimmed, ontology, state)
    }

    /// Enhanced prefix declaration parsing
    fn parse_prefix_declaration(&self, statement: &str, state: &mut ParseState) -> Result<()> {
        // @prefix prefix: <uri> .
        // Find the IRI within angle brackets
        if let Some(start) = statement.find('<')
            && let Some(end) = statement.find('>')
        {
            let uri = &statement[start + 1..end];

            // Extract prefix name (between @prefix and :)
            let prefix_part = &statement[7..start].trim(); // Skip "@prefix"
            if let Some(colon_pos) = prefix_part.find(':') {
                let prefix_name = prefix_part[..colon_pos].trim();
                state
                    .prefixes
                    .insert(prefix_name.to_string(), uri.to_string());
            }
        }
        Ok(())
    }

    /// Parse base declaration
    fn parse_base_declaration(&self, statement: &str, state: &mut ParseState) -> Result<()> {
        if let Some(start) = statement.find('<')
            && let Some(end) = statement.find('>')
        {
            state.base_uri = Some(statement[start + 1..end].to_string());
        }
        Ok(())
    }

    /// Parse triple statement with enhanced OWL construct support
    fn parse_triple_statement(
        &self,
        statement: &str,
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        // Handle complex statements with blank nodes and lists
        if statement.contains("owl:disjointUnionOf") {
            return self.parse_disjoint_union(statement, ontology, state);
        }

        // Check if this statement contains both owl:equivalentClass and other predicates
        if statement.contains("owl:equivalentClass") {
            // Process the equivalent class part
            self.parse_equivalent_class_enhanced(statement, ontology, state)?;

            // Also check for additional predicates like rdfs:subClassOf in the same statement
            if statement.contains("rdfs:subClassOf") {
                // Extract and process the subClassOf relationship
                self.extract_and_process_subclass_from_statement(statement, ontology, state)?;
            }
            return Ok(());
        }

        // Parse standard triple
        let tokens = self.tokenize_statement(statement)?;
        let tokens = self.process_quoted_triples(tokens, state, 0)?;

        // F-04: the reified `owl:NegativePropertyAssertion` pattern is parsed as one
        // group — the four structural triples must be consumed together to rebuild the
        // axiom (`process_triple` guards them individually so they can never fall
        // through to a spurious property assertion). A statement that merely *mentions*
        // the marker without carrying the `rdf:type` anchor falls back to the normal
        // path below.
        if statement.contains("owl:NegativePropertyAssertion")
            && self.has_negative_assertion_anchor(&tokens, state)
        {
            return self.parse_negative_property_assertion(&tokens, ontology, state);
        }

        // Handle semicolon-separated predicates, blank nodes, or collections
        // Also route to parse_semicolon_statement if object is a collection or blank node
        if tokens.iter().any(|t| matches!(t, Token::Semicolon))
            || tokens.iter().any(|t| matches!(t, Token::LeftBracket))
            || tokens.iter().any(|t| matches!(t, Token::LeftParen))
            || tokens.iter().any(|t| matches!(t, Token::Comma))
            || tokens.iter().any(|t| matches!(t, Token::AnnotationOpen))
        {
            return self.parse_semicolon_statement(&tokens, ontology, state);
        }

        // RDF 1.2: an object-level triple term (`<<(` … `)>>` — usually the
        // `rdf:reifies` reifying triple itself) is a graph statement, not an
        // OWL axiom: store it on the RDF graph instead of resolving the
        // embedded triple to a URI string (which would be an error).
        if tokens.len() >= 3 && matches!(tokens.get(2), Some(Token::QuotedTriple(_))) {
            let subject = self.resolve_token(&tokens[0], state)?;
            let predicate = self.resolve_predicate(&tokens[1], state)?;
            let Token::QuotedTriple(inner) = &tokens[2] else {
                return Err(Error::ontology_parsing(
                    "triple-term object expected after <<".to_string(),
                ));
            };
            return self.store_triple_term_statement(ontology, &subject, &predicate, inner);
        }

        if tokens.len() >= 3 {
            let subject = self.resolve_token(&tokens[0], state)?;
            let predicate = self.resolve_predicate(&tokens[1], state)?;
            let object = if matches!(&tokens[2], Token::Literal(_)) {
                format!("\"{}\"", self.resolve_token(&tokens[2], state)?)
            } else {
                self.resolve_token(&tokens[2], state)?
            };

            self.process_enhanced_triple(ontology, subject, predicate, object)?;
        }

        Ok(())
    }

    /// Whether a tokenized statement carries the `rdf:type owl:NegativePropertyAssertion`
    /// anchor of the reification pattern (F-04).
    fn has_negative_assertion_anchor(&self, tokens: &[Token], state: &ParseState) -> bool {
        let mut idx = 1;
        while idx < tokens.len() {
            match &tokens[idx] {
                Token::Semicolon | Token::Period => {
                    idx += 1;
                    continue;
                }
                // `^^datatype` / `@lang` suffixes follow a literal object, never a predicate.
                Token::Keyword(kw) if kw.starts_with("^^") || kw.starts_with('@') => {
                    idx += 1;
                    continue;
                }
                _ => {}
            }
            if idx + 1 >= tokens.len() {
                break;
            }
            let Ok(predicate) = self.resolve_predicate(&tokens[idx], state) else {
                idx += 1;
                continue;
            };
            let Ok(object) = self.resolve_token(&tokens[idx + 1], state) else {
                idx += 2;
                continue;
            };
            if predicate == RDF_TYPE_IRI
                && object == "http://www.w3.org/2002/07/owl#NegativePropertyAssertion"
            {
                return true;
            }
            idx += 2;
        }
        false
    }

    /// Parse a reified `owl:NegativePropertyAssertion` statement as a single group (F-04):
    ///
    /// ```text
    /// _:n rdf:type  owl:NegativePropertyAssertion ;
    ///     owl:sourceIndividual <a> ;
    ///     owl:assertionProperty <p> ;
    ///     owl:targetIndividual <b>   —or—   owl:targetValue "v"^^dt .
    /// ```
    ///
    /// The four structural triples are consumed together — `process_triple` guards
    /// them individually (they must never become spurious property assertions), but
    /// only this group view can rebuild the axiom. Other predicates on the same node
    /// are forwarded to the shared mapper unchanged.
    fn parse_negative_property_assertion(
        &self,
        tokens: &[Token],
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        const NEG: &str = "http://www.w3.org/2002/07/owl#NegativePropertyAssertion";
        const SRC: &str = "http://www.w3.org/2002/07/owl#sourceIndividual";
        const PROP: &str = "http://www.w3.org/2002/07/owl#assertionProperty";
        const TGT_INDIVIDUAL: &str = "http://www.w3.org/2002/07/owl#targetIndividual";
        const TGT_VALUE: &str = "http://www.w3.org/2002/07/owl#targetValue";

        if tokens.len() < 3 {
            return Ok(());
        }
        let subject = self.resolve_token(&tokens[0], state)?;

        let mut source: Option<String> = None;
        let mut property: Option<String> = None;
        let mut target: Option<String> = None;
        let mut value: Option<Literal> = None;
        let mut anchor = false;

        let mut idx = 1;
        while idx < tokens.len() {
            match &tokens[idx] {
                Token::Semicolon | Token::Period => {
                    idx += 1;
                    continue;
                }
                Token::Keyword(kw) if kw.starts_with("^^") || kw.starts_with('@') => {
                    idx += 1;
                    continue;
                }
                _ => {}
            }
            if idx + 1 >= tokens.len() {
                break;
            }
            let predicate = self.resolve_predicate(&tokens[idx], state)?;
            idx += 1;
            if idx >= tokens.len() {
                break;
            }

            match &tokens[idx] {
                Token::Semicolon | Token::Period => {}
                Token::Literal(literal_token) => {
                    let literal_value = literal_token.clone();
                    idx += 1;
                    let (language, datatype) = if idx < tokens.len() {
                        match &tokens[idx] {
                            Token::Keyword(kw) if kw.starts_with("^^") => {
                                let dt_str = kw[2..].to_string();
                                idx += 1;
                                let resolved_dt = if dt_str.contains(':')
                                    && !dt_str.starts_with("http")
                                {
                                    if let Some(colon_pos) = dt_str.find(':') {
                                        let prefix = &dt_str[..colon_pos];
                                        let local = &dt_str[colon_pos + 1..];
                                        state
                                            .prefixes
                                            .get(prefix)
                                            .map_or(dt_str.clone(), |base| format!("{base}{local}"))
                                    } else {
                                        dt_str.clone()
                                    }
                                } else {
                                    dt_str.clone()
                                };
                                (None, IRI::new(&resolved_dt).to_url().ok())
                            }
                            Token::Keyword(kw) if kw.starts_with('@') && kw.len() > 1 => {
                                let lang = kw[1..].to_string();
                                idx += 1;
                                (Some(lang), None)
                            }
                            _ => (None, None),
                        }
                    } else {
                        (None, None)
                    };
                    let literal = Literal {
                        value: self.decode_escape_sequences(literal_value.trim_matches('"')),
                        language,
                        datatype,
                    };
                    match predicate.as_str() {
                        TGT_VALUE => value = Some(literal),
                        RDF_TYPE_IRI => {}
                        other => self.process_enhanced_triple(
                            ontology,
                            subject.clone(),
                            other.to_string(),
                            format!("\"{}\"", literal.value),
                        )?,
                    }
                }
                obj_token => {
                    let object = self.resolve_token(obj_token, state)?;
                    idx += 1;
                    match predicate.as_str() {
                        RDF_TYPE_IRI if object == NEG => anchor = true,
                        SRC => source = Some(object),
                        PROP => property = Some(object),
                        TGT_INDIVIDUAL => target = Some(object),
                        other => self.process_enhanced_triple(
                            ontology,
                            subject.clone(),
                            other.to_string(),
                            object,
                        )?,
                    }
                }
            }
        }

        if !anchor {
            // Defensive: routed here but no `rdf:type owl:NegativePropertyAssertion`
            // anchor — replay through the normal semicolon path so nothing is lost.
            return self.parse_semicolon_statement(tokens, ontology, state);
        }

        let (Some(source), Some(property)) = (source, property) else {
            log::warn!(
                "turtle: incomplete owl:NegativePropertyAssertion pattern (missing \
                 sourceIndividual/assertionProperty) — axiom dropped"
            );
            return Ok(());
        };
        let source_individual = Individual::Named(NamedIndividual {
            iri: IRI::new(&source),
        });

        if let Some(value) = value {
            ontology.add_axiom(Axiom::NegativeDataPropertyAssertion(
                NegativeDataPropertyAssertionAxiom {
                    id: generate_axiom_id(),
                    individual: source_individual,
                    property: DataPropertyExpression::DataProperty(DataProperty {
                        iri: IRI::new(&property),
                    }),
                    value,
                    annotations: Vec::new(),
                },
            ));
            return Ok(());
        }

        if let Some(target) = target {
            ontology.add_axiom(Axiom::NegativeObjectPropertyAssertion(
                NegativeObjectPropertyAssertionAxiom {
                    id: generate_axiom_id(),
                    source: source_individual,
                    property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                        iri: IRI::new(&property),
                    }),
                    target: Individual::Named(NamedIndividual {
                        iri: IRI::new(&target),
                    }),
                    annotations: Vec::new(),
                },
            ));
            return Ok(());
        }

        log::warn!(
            "turtle: owl:NegativePropertyAssertion without owl:targetIndividual/\
             owl:targetValue — axiom dropped"
        );
        Ok(())
    }

    /// Parse semicolon statement with support for blank nodes and collections
    fn parse_semicolon_statement(
        &self,
        tokens: &[Token],
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        if tokens.is_empty() {
            return Ok(());
        }

        // RDF 1.2: handle annotation blocks {| pred obj ; pred obj |}
        if let Some(open_idx) = tokens
            .iter()
            .position(|t| matches!(t, Token::AnnotationOpen))
        {
            return self.process_annotation_block(tokens, open_idx, ontology, state);
        }

        // Check for special case: subject ( collection ) . (no explicit predicate)
        // This is Turtle shorthand for defining the subject as equivalent to the collection
        if tokens.len() >= 3
            && !matches!(tokens[0], Token::LeftBracket)
            && matches!(tokens[1], Token::LeftParen)
        {
            let subject = self.resolve_token(&tokens[0], state)?;

            // Find the matching closing paren
            let mut depth = 0;
            let mut collection_end = 1;
            for (i, token) in tokens[1..].iter().enumerate() {
                match token {
                    Token::LeftParen => depth += 1,
                    Token::RightParen => {
                        depth -= 1;
                        if depth == 0 {
                            collection_end = i + 2; // +1 for offset, +1 to include )
                            break;
                        }
                    }
                    _ => {}
                }
            }

            // Extract collection tokens (between parens)
            if collection_end > 2 {
                let collection_tokens = &tokens[2..collection_end - 1];
                let list_id = self.parse_collection(collection_tokens, ontology, state)?;

                // Use owl:sameAs as the implicit predicate
                let predicate = "http://www.w3.org/2002/07/owl#sameAs".to_string();
                self.process_enhanced_triple(ontology, subject, predicate, list_id)?;
                return Ok(());
            }
        }

        // Check if the statement starts with a blank node (anonymous subject)
        let subject = if matches!(tokens[0], Token::LeftBracket) {
            // Generate a blank node ID for anonymous blank node
            state.blank_node_counter += 1;
            format!("_:b{}", state.blank_node_counter)
        } else {
            // Regular subject
            self.resolve_token(&tokens[0], state).map_err(|e| {
                Error::ontology_parsing(format!("Failed to resolve subject token: {e}"))
            })?
        };

        // If it was a blank node, skip to find where it closes
        let mut start_index = if matches!(tokens[0], Token::LeftBracket) {
            let mut depth = 1;
            let mut i = 1;
            while i < tokens.len() && depth > 0 {
                match tokens[i] {
                    Token::LeftBracket => depth += 1,
                    Token::RightBracket => depth -= 1,
                    _ => {}
                }
                if depth > 0 {
                    i += 1;
                }
            }
            // Process the content inside the blank node
            if i > 1 {
                let blank_node_tokens = &tokens[1..i];
                self.parse_blank_node_content(blank_node_tokens, ontology, state, &subject)?;
            }
            i + 1 // Continue after the blank node
        } else {
            1 // Start after the regular subject
        };

        // Process predicate-object pairs separated by semicolons
        let mut current_predicate: Option<String> = None;

        while start_index < tokens.len() {
            // Skip semicolons (mark end of predicate-object list, reset current predicate)
            if matches!(tokens[start_index], Token::Semicolon) {
                start_index += 1;
                current_predicate = None;
                continue;
            }

            // Skip periods (end of statement)
            if matches!(tokens[start_index], Token::Period) {
                break;
            }

            // We need at least predicate and object
            if start_index + 1 >= tokens.len() {
                break;
            }

            // If we don't have a current predicate, this token should be a predicate
            // If we have a current predicate and see a comma, skip it and continue with same predicate
            if matches!(tokens[start_index], Token::Comma) {
                start_index += 1;
                // Continue with the same predicate for the next object
                continue;
            }

            let predicate = if let Some(ref pred) = current_predicate {
                // Reuse the current predicate for comma-separated objects
                pred.clone()
            } else {
                // Parse new predicate
                let pred = self
                    .resolve_predicate(&tokens[start_index], state)
                    .map_err(|e| {
                        Error::ontology_parsing(format!(
                            "Failed to resolve predicate token at index {start_index}: {e}"
                        ))
                    })?;
                start_index += 1; // Move past the predicate
                current_predicate = Some(pred.clone());
                pred
            };

            // Check if the object is a complex structure (blank node, list, etc.)
            if start_index < tokens.len() {
                // First, check if we've reached the end of the statement
                if matches!(tokens[start_index], Token::Period | Token::Semicolon) {
                    break;
                }

                match &tokens[start_index] {
                    Token::QuotedTriple(inner) => {
                        // RDF 1.2: a triple-term object (`<<(` … `)>>`,
                        // typically `rdf:reifies`) — a graph statement, not a
                        // string-resolvable URI object.
                        let inner = (**inner).clone();
                        start_index += 1;
                        self.store_triple_term_statement(ontology, &subject, &predicate, &inner)?;
                        continue;
                    }
                    Token::LeftBracket => {
                        // Parse blank node as object
                        let mut depth = 1;
                        start_index += 1; // Move past opening bracket
                        let blank_start = start_index;

                        while start_index < tokens.len() && depth > 0 {
                            match tokens[start_index] {
                                Token::LeftBracket => depth += 1,
                                Token::RightBracket => depth -= 1,
                                _ => {}
                            }
                            start_index += 1;
                        }

                        // Create a blank node for this anonymous object
                        state.blank_node_counter += 1;
                        let blank_node_id = format!("_:b{}", state.blank_node_counter);

                        // Parse the content of the blank node
                        if start_index > blank_start {
                            let blank_tokens = &tokens[blank_start..start_index - 1];
                            self.parse_blank_node_content(
                                blank_tokens,
                                ontology,
                                state,
                                &blank_node_id,
                            )?;
                        }

                        // Create triple with blank node as object
                        self.process_enhanced_triple(
                            ontology,
                            subject.clone(),
                            predicate.clone(),
                            blank_node_id,
                        )?;
                        continue;
                    }
                    Token::LeftParen => {
                        // Parse RDF collection ()
                        let mut depth = 1;
                        start_index += 1; // Move past opening paren
                        let collection_start = start_index;

                        while start_index < tokens.len() && depth > 0 {
                            match tokens[start_index] {
                                Token::LeftParen => depth += 1,
                                Token::RightParen => depth -= 1,
                                _ => {}
                            }
                            start_index += 1;
                        }

                        // Create RDF list from collection
                        if start_index > collection_start {
                            let collection_tokens = &tokens[collection_start..start_index - 1];
                            let list_id =
                                self.parse_collection(collection_tokens, ontology, state)?;

                            // Create triple with list as object
                            self.process_enhanced_triple(
                                ontology,
                                subject.clone(),
                                predicate.clone(),
                                list_id,
                            )?;
                        }
                        continue;
                    }
                    Token::Literal(lit_value) => {
                        // Handle literal values – data property assertion OR
                        // annotation assertion (Fix 1.4)
                        let literal_value = lit_value.clone();
                        start_index += 1; // Move past literal

                        // Check for type annotation (^^datatype) or language tag (@lang[--dir])
                        let (language, datatype) = if start_index < tokens.len() {
                            let next_token = &tokens[start_index];
                            match next_token {
                                Token::Keyword(kw) if kw.starts_with("^^") => {
                                    // Extract datatype IRI
                                    let dt_str = kw[2..].to_string();
                                    start_index += 1; // Skip the type annotation

                                    // Resolve prefix if needed
                                    let resolved_dt =
                                        if dt_str.contains(':') && !dt_str.starts_with("http") {
                                            if let Some(colon_pos) = dt_str.find(':') {
                                                let prefix = &dt_str[..colon_pos];
                                                let local = &dt_str[colon_pos + 1..];
                                                if let Some(base) = state.prefixes.get(prefix) {
                                                    format!("{base}{local}")
                                                } else {
                                                    dt_str
                                                }
                                            } else {
                                                dt_str
                                            }
                                        } else {
                                            dt_str
                                        };

                                    let dt_iri = IRI::new(&resolved_dt);
                                    (None, dt_iri.to_url().ok())
                                }
                                Token::Keyword(kw) if kw.starts_with('@') && kw.len() > 1 => {
                                    // RDF 1.2: language tag, optionally with base direction
                                    let tag = &kw[1..]; // strip leading @
                                    start_index += 1;
                                    if let Some(dash_pos) = tag.find("--") {
                                        let lang = tag[..dash_pos].to_string();
                                        let dt = url::Url::parse(
                                            "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString",
                                        )
                                        .ok();
                                        (Some(lang), dt)
                                    } else {
                                        (Some(tag.to_string()), None)
                                    }
                                }
                                _ => (None, None),
                            }
                        } else {
                            (None, None)
                        };

                        let literal_str =
                            self.decode_escape_sequences(literal_value.trim_matches('"'));
                        let literal = Literal {
                            value: literal_str,
                            language: language.clone(),
                            datatype: datatype.clone(),
                        };

                        // Fix 1.4: check if predicate is an annotation property
                        let is_ap = self.is_annotation_property(&predicate, ontology);
                        if is_ap {
                            let annotation_value = AnnotationValue::Literal(literal);
                            if ontology.get_iri().map(super::super::ontology::IRI::as_str)
                                == Some(subject.as_str())
                            {
                                // Ontology-level annotation
                                let annotation = Annotation {
                                    property: AnnotationProperty {
                                        iri: IRI::new(&predicate),
                                    },
                                    value: annotation_value,
                                    annotations: vec![],
                                };
                                ontology.annotations.push(annotation);
                            } else {
                                // Fix 1.8: auto-declare annotation property
                                self.ensure_annotation_property_declared(&predicate, ontology);
                                let axiom = AnnotationAssertionAxiom {
                                    id: generate_axiom_id(),
                                    subject: AnnotationSubject::IRI(IRI::new(&subject)),
                                    property: AnnotationProperty {
                                        iri: IRI::new(&predicate),
                                    },
                                    value: annotation_value,
                                    annotations: vec![],
                                };
                                ontology.add_axiom(Axiom::AnnotationAssertion(axiom));
                            }
                        } else {
                            // DataPropertyAssertion
                            let subject_ind = Individual::Named(NamedIndividual {
                                iri: IRI::new(&subject),
                            });
                            let data_property = DataProperty {
                                iri: IRI::new(&predicate),
                            };

                            let axiom = DataPropertyAssertionAxiom {
                                id: generate_axiom_id(),
                                property: crate::ontology::DataPropertyExpression::DataProperty(
                                    data_property,
                                ),
                                individual: subject_ind,
                                value: literal,
                                annotations: vec![],
                            };
                            ontology.add_axiom(Axiom::DataPropertyAssertion(axiom));
                        }
                        continue;
                    }
                    _ => {} // Continue with normal processing
                            // Note: Token::Keyword bare-literals (integers, booleans, decimals)
                            // fall through here and are handled via resolve_token +
                            // process_enhanced_triple which uses the is_bare_literal() check.
                }
            }

            // Try to resolve the object token for simple objects
            let object = match self.resolve_token(&tokens[start_index], state) {
                Ok(obj) => obj,
                Err(e) => {
                    eprintln!(
                        "Warning: Failed to resolve object token at index {start_index}: {e}. Skipping this predicate-object pair."
                    );
                    // Skip to next statement
                    while start_index < tokens.len()
                        && !matches!(tokens[start_index], Token::Period | Token::Semicolon)
                    {
                        start_index += 1;
                    }
                    current_predicate = None;
                    continue;
                }
            };

            // Process this triple
            self.process_enhanced_triple(ontology, subject.clone(), predicate.clone(), object)?;

            // Move to next object or predicate
            start_index += 1;

            // Handle comma-separated objects for the same predicate
            while start_index < tokens.len() && matches!(tokens[start_index], Token::Comma) {
                start_index += 1; // Skip comma
                if start_index < tokens.len()
                    && !matches!(tokens[start_index], Token::Semicolon | Token::Period)
                {
                    // Skip complex objects like blank nodes that start with [
                    if matches!(tokens[start_index], Token::LeftBracket) {
                        // Skip to the end of the blank node
                        let mut bracket_depth = 1;
                        start_index += 1;
                        while start_index < tokens.len() && bracket_depth > 0 {
                            match tokens[start_index] {
                                Token::LeftBracket => bracket_depth += 1,
                                Token::RightBracket => bracket_depth -= 1,
                                _ => {}
                            }
                            start_index += 1;
                        }
                        continue;
                    }

                    // Only process simple objects
                    match self.resolve_token(&tokens[start_index], state) {
                        Ok(next_object) => {
                            self.process_enhanced_triple(
                                ontology,
                                subject.clone(),
                                predicate.clone(),
                                next_object,
                            )?;
                            start_index += 1;
                        }
                        Err(_) => {
                            // Skip problematic tokens instead of failing
                            start_index += 1;
                        }
                    }
                }
            }

            // Reset current predicate if we hit a semicolon or period
            if start_index < tokens.len()
                && matches!(tokens[start_index], Token::Semicolon | Token::Period)
            {
                current_predicate = None;
            }
        }

        Ok(())
    }

    /// Parse the content of a blank node (between [ ])
    fn parse_blank_node_content(
        &self,
        tokens: &[Token],
        ontology: &mut Ontology,
        state: &mut ParseState,
        blank_node_id: &str,
    ) -> Result<()> {
        // Parse predicate-object pairs within the blank node
        let mut i = 0;
        let mut current_predicate: Option<String> = None;

        while i < tokens.len() {
            if matches!(tokens[i], Token::Semicolon) {
                i += 1;
                current_predicate = None;
                continue;
            }

            if matches!(tokens[i], Token::Comma) {
                i += 1;
                continue;
            }

            // Get predicate
            let predicate = if let Some(ref pred) = current_predicate {
                pred.clone()
            } else if i < tokens.len() {
                let pred = self.resolve_predicate(&tokens[i], state)?;
                i += 1;
                current_predicate = Some(pred.clone());
                pred
            } else {
                break;
            };

            // Get object
            if i < tokens.len() {
                let object = match &tokens[i] {
                    Token::LeftBracket => {
                        // Handle nested blank node
                        i += 1; // Skip the opening bracket
                        let mut bracket_depth = 1;
                        let start_idx = i;

                        // Find matching closing bracket
                        while i < tokens.len() && bracket_depth > 0 {
                            match &tokens[i] {
                                Token::LeftBracket => bracket_depth += 1,
                                Token::RightBracket => bracket_depth -= 1,
                                _ => {}
                            }
                            if bracket_depth > 0 {
                                i += 1;
                            }
                        }

                        // Parse the nested blank node content
                        let nested_blank_node_id = format!("_:b{}", state.blank_node_counter);
                        state.blank_node_counter += 1;

                        let nested_tokens = &tokens[start_idx..i];
                        self.parse_blank_node_content(
                            nested_tokens,
                            ontology,
                            state,
                            &nested_blank_node_id,
                        )?;

                        i += 1; // Skip the closing bracket
                        nested_blank_node_id
                    }
                    Token::LeftParen => {
                        // Handle collection
                        i += 1; // Skip the opening paren
                        let mut paren_depth = 1;
                        let start_idx = i;

                        // Find matching closing paren
                        while i < tokens.len() && paren_depth > 0 {
                            match &tokens[i] {
                                Token::LeftParen => paren_depth += 1,
                                Token::RightParen => paren_depth -= 1,
                                _ => {}
                            }
                            if paren_depth > 0 {
                                i += 1;
                            }
                        }

                        // Parse the collection
                        let collection_tokens = &tokens[start_idx..i];
                        let collection_id =
                            self.parse_collection(collection_tokens, ontology, state)?;

                        i += 1; // Skip the closing paren
                        collection_id
                    }
                    _ => {
                        // Regular token
                        let obj = self.resolve_token(&tokens[i], state)?;
                        i += 1;
                        obj
                    }
                };

                // Create triple
                self.process_enhanced_triple(
                    ontology,
                    blank_node_id.to_string(),
                    predicate,
                    object,
                )?;
            }
        }

        Ok(())
    }

    /// Parse an RDF collection () into a linked list structure
    fn parse_collection(
        &self,
        tokens: &[Token],
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<String> {
        if tokens.is_empty() {
            // Empty collection is rdf:nil
            return Ok("http://www.w3.org/1999/02/22-rdf-syntax-ns#nil".to_string());
        }

        // Parse items in the collection
        let mut items = Vec::new();
        for token in tokens {
            if matches!(token, Token::Comma) {
                continue; // Skip commas
            }
            items.push(self.resolve_token(token, state)?);
        }

        // Create linked list structure using rdf:first and rdf:rest
        let rdf_first = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
        let rdf_rest = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
        let rdf_nil = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";

        let mut current_list_node = format!("_:list{}", state.blank_node_counter);
        state.blank_node_counter += 1;
        let first_node = current_list_node.clone();

        for (idx, item) in items.iter().enumerate() {
            // Add rdf:first triple
            self.process_enhanced_triple(
                ontology,
                current_list_node.clone(),
                rdf_first.to_string(),
                item.clone(),
            )?;

            // Add rdf:rest triple
            let rest_value = if idx == items.len() - 1 {
                // Last item points to rdf:nil
                rdf_nil.to_string()
            } else {
                // Create next list node
                let next_node = format!("_:list{}", state.blank_node_counter);
                state.blank_node_counter += 1;
                next_node
            };

            self.process_enhanced_triple(
                ontology,
                current_list_node.clone(),
                rdf_rest.to_string(),
                rest_value.clone(),
            )?;

            current_list_node = rest_value;
        }

        Ok(first_node)
    }

    /// Parse OWL disjoint union constructs
    fn parse_disjoint_union(
        &self,
        statement: &str,
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        // Extract the class that has the disjoint union
        let tokens = self.tokenize_statement(statement)?;

        // Find the subject (the class being defined)
        let subject = if let Some(first_token) = tokens.first() {
            self.resolve_token(first_token, state)?
        } else {
            return Err(Error::ontology_parsing(
                "No subject found in disjoint union statement",
            ));
        };

        // Extract the list of disjoint classes
        let list_start = statement
            .find('(')
            .ok_or_else(|| Error::ontology_parsing("No list found in disjoint union"))?;
        let list_end = statement
            .rfind(')')
            .ok_or_else(|| Error::ontology_parsing("Unclosed list in disjoint union"))?;
        let list_content = &statement[list_start + 1..list_end];

        let mut disjoint_classes = Vec::new();
        for class_name in list_content.split_whitespace() {
            let class_name = class_name.trim();
            if !class_name.is_empty() {
                let expanded_uri = self.expand_prefixed_name(class_name, state)?;
                let class = Class::new(IRI::new(&expanded_uri));
                disjoint_classes.push(ClassExpression::Class(class));
            }
        }

        if !disjoint_classes.is_empty() {
            // Create the class being defined
            let main_class = Class::new(IRI::new(&subject));

            // Add declaration for the main class
            let decl_axiom = DeclarationAxiom {
                id: generate_axiom_id(),
                entity: Entity::Class(IRI::new(&subject)),
            };
            ontology.add_axiom(Axiom::Declaration(decl_axiom));

            // Create disjoint union axiom
            let disjoint_union_axiom = DisjointUnionAxiom {
                id: generate_axiom_id(),
                class: ClassExpression::Class(main_class.clone()),
                disjoint_classes,
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::DisjointUnion(disjoint_union_axiom));

            println!("Created DisjointUnion axiom for class: {subject}");
        }

        Ok(())
    }

    /// Parse OWL equivalent class constructs
    fn parse_equivalent_class(
        &self,
        statement: &str,
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        // This would handle owl:equivalentClass statements
        // For now, we'll implement basic support
        let tokens = self.tokenize_statement(statement)?;

        if tokens.len() >= 3 {
            let subject = self.resolve_token(&tokens[0], state)?;
            let object = self.resolve_token(&tokens[2], state)?;

            let class1 = Class::new(IRI::new(&subject));
            let class2 = Class::new(IRI::new(&object));

            let equiv_axiom = EquivalentClassesAxiom {
                id: generate_axiom_id(),
                classes: vec![
                    ClassExpression::Class(class1),
                    ClassExpression::Class(class2),
                ],
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::EquivalentClasses(equiv_axiom));
        }

        Ok(())
    }

    /// Enhanced equivalent class parsing that handles complex class expressions
    fn parse_equivalent_class_enhanced(
        &self,
        statement: &str,
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        eprintln!("Parsing equivalent class statement: {}", statement.trim());

        // Extract the subject (class being defined)
        if let Some(subject_end) = statement.find("owl:equivalentClass") {
            let subject_part = &statement[..subject_end].trim();

            // Extract subject IRI
            let subject_iri = if subject_part.contains(' ') {
                // Handle cases like "ast:HealthyMoistStrategy rdf:type owl:Class ;"
                subject_part
                    .split_whitespace()
                    .next()
                    .unwrap_or(subject_part)
            } else {
                subject_part
            };

            // Convert to token and resolve
            let subject_token = if subject_iri.starts_with('<') && subject_iri.ends_with('>') {
                Token::Iri(subject_iri[1..subject_iri.len() - 1].to_string())
            } else if subject_iri.contains(':') {
                let parts: Vec<&str> = subject_iri.splitn(2, ':').collect();
                if parts.len() == 2 {
                    Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                } else {
                    Token::PrefixedName(String::new(), subject_iri.to_string())
                }
            } else {
                Token::PrefixedName(String::new(), subject_iri.to_string())
            };

            let resolved_subject = self.resolve_token(&subject_token, state)?;
            let subject_class = Class::new(IRI::new(&resolved_subject));

            // Look for intersection patterns like "[ owl:intersectionOf ( ast:Healthy ast:MoistPlant ) ]"
            if statement.contains("owl:intersectionOf")
                && let Some(start) = statement.find("owl:intersectionOf")
                && let Some(paren_start) = statement[start..].find('(')
            {
                // Find matching closing parenthesis, handling nesting
                let search_start = start + paren_start + 1;
                let mut paren_depth = 1;
                let mut paren_end_pos = None;

                for (i, ch) in statement[search_start..].chars().enumerate() {
                    match ch {
                        '(' => paren_depth += 1,
                        ')' => {
                            paren_depth -= 1;
                            if paren_depth == 0 {
                                paren_end_pos = Some(i);
                                break;
                            }
                        }
                        _ => {}
                    }
                }

                if let Some(paren_end) = paren_end_pos {
                    let classes_str = &statement[search_start..search_start + paren_end];

                    // Parse individual classes in the intersection
                    let mut intersection_classes = Vec::new();
                    let mut current_token = String::new();
                    let mut in_restriction = false;
                    let mut bracket_depth = 0;

                    for char in classes_str.chars() {
                        match char {
                            '[' => {
                                bracket_depth += 1;
                                in_restriction = true;
                                current_token.push(char);
                            }
                            ']' => {
                                bracket_depth -= 1;
                                current_token.push(char);
                                if bracket_depth == 0 {
                                    in_restriction = false;
                                    // Parse the restriction if we accumulated one
                                    let restriction_content = current_token.trim();
                                    if !restriction_content.is_empty()
                                        && restriction_content.starts_with('[')
                                    {
                                        let class_expr =
                                            self.parse_restriction(restriction_content, state)?;
                                        intersection_classes.push(class_expr);
                                    }
                                    current_token.clear();
                                }
                            }
                            ' ' | '\t' | '\n' => {
                                if in_restriction {
                                    // Keep whitespace when inside a restriction
                                    current_token.push(char);
                                } else if !current_token.trim().is_empty() {
                                    let class_token_str = current_token.trim();
                                    if self.is_valid_class_reference(class_token_str) {
                                        // Convert to token and resolve
                                        let class_token = if class_token_str.starts_with('<')
                                            && class_token_str.ends_with('>')
                                        {
                                            Token::Iri(
                                                class_token_str[1..class_token_str.len() - 1]
                                                    .to_string(),
                                            )
                                        } else if class_token_str.contains(':') {
                                            let parts: Vec<&str> =
                                                class_token_str.splitn(2, ':').collect();
                                            if parts.len() == 2 {
                                                Token::PrefixedName(
                                                    parts[0].to_string(),
                                                    parts[1].to_string(),
                                                )
                                            } else {
                                                Token::PrefixedName(
                                                    String::new(),
                                                    class_token_str.to_string(),
                                                )
                                            }
                                        } else {
                                            Token::PrefixedName(
                                                String::new(),
                                                class_token_str.to_string(),
                                            )
                                        };

                                        match self.resolve_token(&class_token, state) {
                                            Ok(class_uri) => {
                                                let class = Class::new(IRI::new(&class_uri));
                                                intersection_classes
                                                    .push(ClassExpression::Class(class));
                                                eprintln!("Added intersection class: {class_uri}");
                                            }
                                            Err(e) => {
                                                eprintln!(
                                                    "Warning: Could not resolve intersection class {class_token_str}: {e}"
                                                );
                                            }
                                        }
                                    }
                                    current_token.clear();
                                } else {
                                    current_token.push(char);
                                }
                            }
                            _ => {
                                current_token.push(char);
                            }
                        }
                    }

                    // Handle the last token
                    if !in_restriction && !current_token.trim().is_empty() {
                        let class_token_str = current_token.trim();
                        if self.is_valid_class_reference(class_token_str) {
                            // Convert to token and resolve - same logic as above
                            let class_token = if class_token_str.starts_with('<')
                                && class_token_str.ends_with('>')
                            {
                                Token::Iri(
                                    class_token_str[1..class_token_str.len() - 1].to_string(),
                                )
                            } else if class_token_str.contains(':') {
                                let parts: Vec<&str> = class_token_str.splitn(2, ':').collect();
                                if parts.len() == 2 {
                                    Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                                } else {
                                    Token::PrefixedName(String::new(), class_token_str.to_string())
                                }
                            } else {
                                Token::PrefixedName(String::new(), class_token_str.to_string())
                            };

                            match self.resolve_token(&class_token, state) {
                                Ok(class_uri) => {
                                    let class = Class::new(IRI::new(&class_uri));
                                    intersection_classes.push(ClassExpression::Class(class));
                                    eprintln!("Added intersection class: {class_uri}");
                                }
                                Err(e) => {
                                    eprintln!(
                                        "Warning: Could not resolve intersection class {class_token_str}: {e}"
                                    );
                                }
                            }
                        }
                    }

                    if !intersection_classes.is_empty() {
                        // Create equivalent classes axiom with intersection
                        let intersection_expr =
                            ClassExpression::ObjectIntersectionOf(intersection_classes);

                        let equiv_axiom = EquivalentClassesAxiom {
                            id: generate_axiom_id(),
                            classes: vec![ClassExpression::Class(subject_class), intersection_expr],
                            annotations: vec![],
                        };

                        eprintln!("Creating EquivalentClasses axiom for intersection");
                        ontology.add_axiom(Axiom::EquivalentClasses(equiv_axiom));
                        return Ok(());
                    }
                }
            }

            // Fallback to simple equivalent class handling
            return self.parse_equivalent_class(statement, ontology, state);
        }

        Ok(())
    }

    /// Check if a token is a valid class reference (not OWL keywords or literals)
    fn is_valid_class_reference(&self, token: &str) -> bool {
        !token.is_empty()
            && !token.starts_with('[')
            && !token.starts_with('"')
            && !token.starts_with("rdf:")
            && !token.starts_with("owl:")
            && !token.starts_with("rdfs:")
            && !token.starts_with("xsd:")
            && token != ";"
            && token != ","
            && token != "("
            && token != ")"
            && token != "."
    }

    /// Parse an OWL restriction from a blank node string like "[ rdf:type owl:Restriction ; owl:onProperty ... ]"
    fn parse_restriction(
        &self,
        restriction_str: &str,
        state: &mut ParseState,
    ) -> Result<ClassExpression> {
        // Extract property name
        let property_name = if let Some(prop_start) = restriction_str.find("owl:onProperty") {
            let after_prop = &restriction_str[prop_start + 14..].trim_start();
            after_prop
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(';')
                .trim()
        } else {
            return Err(Error::ontology_parsing(
                "No owl:onProperty found in restriction",
            ));
        };

        // Check if it's owl:someValuesFrom, owl:allValuesFrom, or owl:hasValue
        if restriction_str.contains("owl:someValuesFrom")
            || restriction_str.contains("owl:allValuesFrom")
        {
            let is_some = restriction_str.contains("owl:someValuesFrom");
            let keyword = if is_some {
                "owl:someValuesFrom"
            } else {
                "owl:allValuesFrom"
            };

            // Extract the filler token (the value after the keyword)
            let filler_str = if let Some(kw_start) = restriction_str.find(keyword) {
                restriction_str[kw_start + keyword.len()..]
                    .trim_start()
                    .split(&[';', '\n', '\t'][..])
                    .next()
                    .unwrap_or("")
                    .trim()
            } else {
                ""
            };

            // A datatype filler is a blank node, xsd: prefix, rdfs:Literal, or full XSD IRI
            let is_data_restriction = filler_str.starts_with('[')
                || filler_str.starts_with("xsd:")
                || filler_str == "rdfs:Literal"
                || filler_str.contains("XMLSchema#");

            // Resolve the property IRI
            let property_token = if property_name.contains(':') {
                let parts: Vec<&str> = property_name.splitn(2, ':').collect();
                if parts.len() == 2 {
                    Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                } else {
                    return Err(Error::ontology_parsing(format!(
                        "Invalid property name: {property_name}"
                    )));
                }
            } else {
                return Err(Error::ontology_parsing(format!(
                    "Invalid property name: {property_name}"
                )));
            };
            let property_iri = self.resolve_token(&property_token, state)?;

            if is_data_restriction {
                let data_property = DataProperty {
                    iri: IRI::new(&property_iri),
                };
                let data_range = self.parse_datatype_restriction(restriction_str, state)?;
                if is_some {
                    Ok(ClassExpression::DataSomeValuesFrom {
                        property: DataPropertyExpression::DataProperty(data_property),
                        filler: data_range,
                    })
                } else {
                    Ok(ClassExpression::DataAllValuesFrom {
                        property: DataPropertyExpression::DataProperty(data_property),
                        filler: data_range,
                    })
                }
            } else {
                // Object property restriction — filler is a named class IRI
                let object_property = ObjectProperty {
                    iri: IRI::new(&property_iri),
                };
                let filler_class = if filler_str.starts_with('<') && filler_str.ends_with('>') {
                    let iri_str = &filler_str[1..filler_str.len() - 1];
                    ClassExpression::Class(Class {
                        iri: IRI::new(iri_str),
                    })
                } else if filler_str.contains(':') {
                    let parts: Vec<&str> = filler_str.splitn(2, ':').collect();
                    if parts.len() == 2 {
                        let filler_token =
                            Token::PrefixedName(parts[0].to_string(), parts[1].to_string());
                        let filler_iri = self.resolve_token(&filler_token, state)?;
                        ClassExpression::Class(Class {
                            iri: IRI::new(&filler_iri),
                        })
                    } else {
                        return Err(Error::ontology_parsing(format!(
                            "Invalid filler class name: {filler_str}"
                        )));
                    }
                } else {
                    return Err(Error::ontology_parsing(format!(
                        "Invalid filler class name: {filler_str}"
                    )));
                };
                if is_some {
                    Ok(ClassExpression::ObjectSomeValuesFrom {
                        property: ObjectPropertyExpression::ObjectProperty(object_property),
                        filler: Box::new(filler_class),
                    })
                } else {
                    Ok(ClassExpression::ObjectAllValuesFrom {
                        property: ObjectPropertyExpression::ObjectProperty(object_property),
                        filler: Box::new(filler_class),
                    })
                }
            }
        } else if restriction_str.contains("owl:hasValue") {
            // Data property with specific value

            // Resolve property
            let property_token = if property_name.contains(':') {
                let parts: Vec<&str> = property_name.splitn(2, ':').collect();
                if parts.len() == 2 {
                    Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                } else {
                    return Err(Error::ontology_parsing(format!(
                        "Invalid property name: {property_name}"
                    )));
                }
            } else {
                return Err(Error::ontology_parsing(format!(
                    "Invalid property name: {property_name}"
                )));
            };

            let property_iri = self.resolve_token(&property_token, state)?;
            let data_property = DataProperty {
                iri: IRI::new(&property_iri),
            };

            // Extract the value — quoted string or unquoted — together with any
            // explicit `^^datatype` tag that follows it (the tag used to be
            // silently dropped here, so `DataHasValue` never matched a typed
            // ABox literal in `DatatypeValidator::literal_values_equal`).
            let (value_str, datatype_spec) =
                if let Some(val_start) = restriction_str.find("owl:hasValue") {
                    let after_val = restriction_str[val_start + 12..].trim_start();
                    Self::split_literal_datatype(after_val)
                } else {
                    return Err(Error::ontology_parsing("No owl:hasValue found"));
                };

            // RDF 1.1 plain literals and explicit `xsd:string` are the same
            // value, and this crate normalises that equivalence to
            // `datatype: None` (see `rdf_to_owl::normalize_literal`); the
            // legacy ABox object path also leaves untagged literals as `None`.
            // Restriction literals must follow the same convention, or
            // `literal_values_equal`'s `(Some, None)` arm would make an
            // untagged `owl:hasValue "x"` stop matching an untagged ABox `"x"`.
            // An explicit `^^datatype` tag is still preserved.
            let datatype = datatype_spec.and_then(|spec| {
                let datatype_iri = self.resolve_datatype_spec(&spec, state);
                IRI::new(&datatype_iri).to_url().ok()
            });

            let literal = Literal {
                value: self.decode_escape_sequences(&value_str),
                datatype,
                language: None,
            };

            Ok(ClassExpression::DataHasValue {
                property: DataPropertyExpression::DataProperty(data_property),
                value: literal,
            })
        } else if restriction_str.contains("owl:minQualifiedCardinality")
            || restriction_str.contains("owl:maxQualifiedCardinality")
            || restriction_str.contains("owl:qualifiedCardinality")
        {
            // Qualified cardinality restrictions with owl:onClass

            // Resolve property - this is an object property
            let property_token = if property_name.contains(':') {
                let parts: Vec<&str> = property_name.splitn(2, ':').collect();
                if parts.len() == 2 {
                    Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                } else {
                    return Err(Error::ontology_parsing(format!(
                        "Invalid property name: {property_name}"
                    )));
                }
            } else {
                return Err(Error::ontology_parsing(format!(
                    "Invalid property name: {property_name}"
                )));
            };

            let property_iri = self.resolve_token(&property_token, state)?;
            let object_property = ObjectProperty {
                iri: IRI::new(&property_iri),
            };

            // Extract cardinality value
            let cardinality_str = if let Some(card_start) = restriction_str
                .find("owl:minQualifiedCardinality")
                .or_else(|| restriction_str.find("owl:maxQualifiedCardinality"))
                .or_else(|| restriction_str.find("owl:qualifiedCardinality"))
            {
                let after_card = &restriction_str[card_start..];
                let after_prop_name = &after_card[after_card
                    .find("Cardinality")
                    .expect("Failed to find Cardinality keyword in restriction")
                    + 11..]
                    .trim_start();

                // Extract the literal value (could be "2"^^xsd:nonNegativeInteger or just "2")
                if let Some(quote_start) = after_prop_name.find('"') {
                    let after_quote = &after_prop_name[quote_start + 1..];
                    if let Some(quote_end) = after_quote.find('"') {
                        after_quote[..quote_end].to_string()
                    } else {
                        return Err(Error::ontology_parsing("Invalid cardinality value format"));
                    }
                } else {
                    // Unquoted number
                    after_prop_name
                        .split_whitespace()
                        .next()
                        .unwrap_or("0")
                        .trim_end_matches(';')
                        .to_string()
                }
            } else {
                return Err(Error::ontology_parsing("No cardinality property found"));
            };

            let cardinality: u32 = cardinality_str.parse().map_err(|_| {
                Error::ontology_parsing(format!("Invalid cardinality value: {cardinality_str}"))
            })?;

            // Extract the onClass (filler)
            let class_name = if let Some(class_start) = restriction_str.find("owl:onClass") {
                let after_class = &restriction_str[class_start + 11..].trim_start();
                after_class
                    .split(&[';', ']', ' ', '\n', '\t'][..])
                    .next()
                    .unwrap_or("")
                    .trim()
            } else {
                // If no onClass is specified, use owl:Thing as default
                "owl:Thing"
            };

            // Resolve the class IRI
            let class_token = if class_name.contains(':') {
                let parts: Vec<&str> = class_name.splitn(2, ':').collect();
                if parts.len() == 2 {
                    Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                } else {
                    Token::PrefixedName("owl".to_string(), "Thing".to_string())
                }
            } else if class_name.starts_with('<') && class_name.ends_with('>') {
                Token::Iri(class_name[1..class_name.len() - 1].to_string())
            } else {
                return Err(Error::ontology_parsing(format!(
                    "Invalid class name: {class_name}"
                )));
            };

            let class_iri = self.resolve_token(&class_token, state)?;
            let filler = Box::new(ClassExpression::Class(Class {
                iri: IRI::new(&class_iri),
            }));

            // Determine which type of cardinality restriction
            if restriction_str.contains("owl:minQualifiedCardinality") {
                Ok(ClassExpression::ObjectMinCardinality {
                    property: ObjectPropertyExpression::ObjectProperty(object_property),
                    cardinality,
                    filler,
                })
            } else if restriction_str.contains("owl:maxQualifiedCardinality") {
                Ok(ClassExpression::ObjectMaxCardinality {
                    property: ObjectPropertyExpression::ObjectProperty(object_property),
                    cardinality,
                    filler,
                })
            } else {
                // owl:qualifiedCardinality
                Ok(ClassExpression::ObjectExactCardinality {
                    property: ObjectPropertyExpression::ObjectProperty(object_property),
                    cardinality,
                    filler,
                })
            }
        } else if restriction_str.contains("owl:hasSelf") {
            // ObjectHasSelf restriction

            // Validate that hasSelf has proper boolean value
            if let Some(has_self_start) = restriction_str.find("owl:hasSelf") {
                let after_has_self = &restriction_str[has_self_start + 11..].trim_start();

                // Extract the value
                let value_str = if let Some(quote_start) = after_has_self.find('"') {
                    let after_quote = &after_has_self[quote_start + 1..];
                    if let Some(quote_end) = after_quote.find('"') {
                        after_quote[..quote_end].to_string()
                    } else {
                        return Err(Error::ontology_parsing("Invalid owl:hasSelf value format"));
                    }
                } else {
                    return Err(Error::ontology_parsing(
                        "owl:hasSelf must have a literal boolean value",
                    ));
                };

                // Validate it's "true" or "false"
                if value_str != "true" && value_str != "false" {
                    return Err(Error::ontology_parsing(format!(
                        "Invalid owl:hasSelf value: '{value_str}'. Must be 'true' or 'false'"
                    )));
                }

                // Check for datatype annotation
                if after_has_self.contains("^^") {
                    let after_quotes = &after_has_self[after_has_self
                        .find('"')
                        .expect("Failed to find quote in hasSelf restriction")..];
                    if let Some(quote_end) = after_quotes[1..].find('"') {
                        let after_closing_quote = &after_quotes[quote_end + 2..];
                        if after_closing_quote.trim_start().starts_with("^^") {
                            let datatype_part = after_closing_quote.trim_start()[2..]
                                .split(&[';', ']', ' '][..])
                                .next()
                                .unwrap_or("");
                            // Validate it's xsd:boolean
                            if datatype_part != "xsd:boolean"
                                && !datatype_part.contains("XMLSchema#boolean")
                            {
                                return Err(Error::ontology_parsing(format!(
                                    "Invalid datatype for owl:hasSelf: '{datatype_part}'. Must be xsd:boolean"
                                )));
                            }
                        }
                    }
                }
            }

            // Resolve property
            let property_token = if property_name.contains(':') {
                let parts: Vec<&str> = property_name.splitn(2, ':').collect();
                if parts.len() == 2 {
                    Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                } else {
                    return Err(Error::ontology_parsing(format!(
                        "Invalid property name: {property_name}"
                    )));
                }
            } else {
                return Err(Error::ontology_parsing(format!(
                    "Invalid property name: {property_name}"
                )));
            };

            let property_iri = self.resolve_token(&property_token, state)?;
            let object_property = ObjectProperty {
                iri: IRI::new(&property_iri),
            };

            Ok(ClassExpression::ObjectHasSelf {
                property: ObjectPropertyExpression::ObjectProperty(object_property),
            })
        } else {
            Err(Error::ontology_parsing("Unsupported restriction type"))
        }
    }

    /// Parse a datatype restriction like "[ rdf:type rdfs:Datatype ; owl:onDatatype xsd:double ; owl:withRestrictions ( ... ) ]"
    fn parse_datatype_restriction(
        &self,
        restriction_str: &str,
        state: &mut ParseState,
    ) -> Result<DataRange> {
        // Extract base datatype
        let datatype_name = if let Some(dt_start) = restriction_str.find("owl:onDatatype") {
            let after_dt = &restriction_str[dt_start + 14..].trim_start();
            after_dt
                .split_whitespace()
                .next()
                .unwrap_or("xsd:string")
                .trim_end_matches(';')
                .trim()
        } else {
            "xsd:string"
        };

        // Resolve datatype IRI
        let datatype_token = if datatype_name.contains(':') {
            let parts: Vec<&str> = datatype_name.splitn(2, ':').collect();
            if parts.len() == 2 {
                Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
            } else {
                Token::PrefixedName("xsd".to_string(), "string".to_string())
            }
        } else {
            Token::PrefixedName("xsd".to_string(), "string".to_string())
        };

        let datatype_iri = self.resolve_token(&datatype_token, state)?;

        // Parse facet restrictions
        let mut facets = Vec::new();

        if let Some(restr_start) = restriction_str.find("owl:withRestrictions")
            && let Some(paren_start) = restriction_str[restr_start..].find('(')
            && let Some(paren_end) = restriction_str[restr_start + paren_start..].find(')')
        {
            let facets_str = &restriction_str
                [restr_start + paren_start + 1..restr_start + paren_start + paren_end];
            eprintln!("Parsing facets: {facets_str}");

            // Parse facets like "[ xsd:maxExclusive \"80.0\"^^xsd:double ]"
            let mut in_bracket = false;
            let mut current_facet = String::new();

            for ch in facets_str.chars() {
                match ch {
                    '[' => {
                        in_bracket = true;
                        current_facet.clear();
                    }
                    ']' => {
                        if in_bracket {
                            // Parse the facet
                            if let Ok(facet) = self.parse_facet(&current_facet, state) {
                                facets.push(facet);
                            }
                            in_bracket = false;
                        }
                    }
                    _ => {
                        if in_bracket {
                            current_facet.push(ch);
                        }
                    }
                }
            }
        }

        Ok(DataRange::DatatypeRestriction {
            datatype: IRI::new(&datatype_iri),
            restrictions: facets,
        })
    }

    /// Parse a facet restriction like "xsd:maxExclusive \"80.0\"^^xsd:double"
    fn parse_facet(&self, facet_str: &str, state: &mut ParseState) -> Result<FacetRestriction> {
        let parts: Vec<&str> = facet_str.split_whitespace().collect();
        if parts.len() < 2 {
            return Err(Error::ontology_parsing("Invalid facet format"));
        }

        // Resolve facet IRI
        let facet_token = if parts[0].contains(':') {
            let p: Vec<&str> = parts[0].splitn(2, ':').collect();
            if p.len() == 2 {
                Token::PrefixedName(p[0].to_string(), p[1].to_string())
            } else {
                return Err(Error::ontology_parsing(format!(
                    "Invalid facet name: {}",
                    parts[0]
                )));
            }
        } else {
            return Err(Error::ontology_parsing(format!(
                "Invalid facet name: {}",
                parts[0]
            )));
        };

        let facet_iri = self.resolve_token(&facet_token, state)?;

        // Extract the value and its optional `^^datatype` tag — everything
        // after the facet name (the value may contain spaces; a `^^` inside
        // the quotes of e.g. `"a^^b"` must not be mistaken for a tag).
        let value_raw = parts[1..].join(" ");
        let (raw_value, datatype_spec) = Self::split_literal_datatype(&value_raw);

        // RDF 1.1 plain literals and explicit `xsd:string` are the same value,
        // and this crate normalises that equivalence to `datatype: None` (see
        // `rdf_to_owl::normalize_literal`). Restriction literals follow the
        // same convention; an explicit `^^datatype` tag is preserved.
        let datatype = datatype_spec.and_then(|spec| {
            let datatype_iri = self.resolve_datatype_spec(&spec, state);
            IRI::new(&datatype_iri).to_url().ok()
        });

        let literal = Literal {
            value: self.decode_escape_sequences(&raw_value),
            datatype,
            language: None,
        };

        Ok(FacetRestriction {
            facet: IRI::new(&facet_iri),
            value: literal,
        })
    }

    /// Split a literal object into `(lexical form, optional `^^datatype` tag)`.
    ///
    /// Handles quoted strings — including escaped quotes and `^^` *inside* the
    /// quotes (so `"a^^b"` is never mistaken for a tagged literal) — as well as
    /// bare values such as `30.0^^xsd:double`. The returned datatype is the raw
    /// specification (`xsd:double`, `<http://…>`, …); callers resolve it with
    /// [`Self::resolve_datatype_spec`].
    fn split_literal_datatype(raw: &str) -> (String, Option<String>) {
        let trimmed = raw.trim();

        // Quoted literal: scan for the closing quote, skipping `\"` escapes.
        if let Some(rest) = trimmed.strip_prefix('"') {
            let bytes = rest.as_bytes();
            let mut end = 0usize;
            while end < bytes.len() {
                match bytes[end] {
                    b'\\' => end += 2,
                    b'"' => break,
                    _ => end += 1,
                }
            }
            let closed = end < bytes.len();
            let value = rest[..end.min(bytes.len())].to_string();
            let datatype = if closed {
                rest[end + 1..]
                    .trim_start()
                    .strip_prefix("^^")
                    .and_then(Self::first_datatype_token)
            } else {
                None
            };
            return (value, datatype);
        }

        // Bare value: bound it at `;`/`]`/`,` first so a later `^^`-tagged
        // literal in the same restriction never becomes this value's tag.
        let token = trimmed.split([';', ']', ',']).next().unwrap_or("").trim();
        match token.find("^^") {
            Some(pos) => {
                let datatype = Self::first_datatype_token(&token[pos + 2..]);
                (token[..pos].trim().to_string(), datatype)
            }
            None => (token.to_string(), None),
        }
    }

    /// First delimiter-delimited token of a `^^datatype` suffix (delimiters are
    /// exactly those that can legally follow a datatype IRI in a restriction).
    fn first_datatype_token(rest: &str) -> Option<String> {
        let token = rest
            .split([' ', '\t', '\n', '\r', ';', ']', ',', ')'])
            .next()
            .unwrap_or("")
            .trim();
        (!token.is_empty()).then(|| token.to_string())
    }

    /// Resolve a raw `^^datatype` specification (`xsd:double`, `<http://…>`, a
    /// full IRI or a bare name) to an absolute IRI string, reusing the shared
    /// prefix machinery ([`Self::expand_prefixed_name`]) instead of
    /// reimplementing prefix lookup.
    ///
    /// A specification that cannot be expanded falls back to itself, so a
    /// malformed tag degrades instead of failing the whole parse.
    fn resolve_datatype_spec(&self, spec: &str, state: &ParseState) -> String {
        // A full IRI without angle brackets is already absolute.
        if spec.starts_with("http://") || spec.starts_with("https://") {
            return spec.to_string();
        }
        // Prefixed name, `<…>` IRI or bare name (expanded against the base).
        self.expand_prefixed_name(spec, state)
            .unwrap_or_else(|_| spec.to_string())
    }

    /// Enhanced tokenization
    /// Extract and process rdfs:subClassOf relationships from complex statements
    fn extract_and_process_subclass_from_statement(
        &self,
        statement: &str,
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        // Look for rdfs:subClassOf pattern in the statement
        if let Some(subclass_start) = statement.find("rdfs:subClassOf") {
            // Extract the subject (everything before the first predicate)
            let subject_part = if let Some(type_pos) = statement.find("rdf:type") {
                &statement[..type_pos].trim()
            } else {
                return Ok(()); // Can't determine subject
            };

            let subject_iri = subject_part.split_whitespace().next().unwrap_or("").trim();

            // Extract the object (everything after rdfs:subClassOf until end or next predicate)
            let after_subclass = &statement[subclass_start + 15..]; // Skip "rdfs:subClassOf"
            let object_part = after_subclass
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim();

            // Clean up object (remove trailing punctuation)
            let object_iri = object_part
                .trim_end_matches('.')
                .trim_end_matches(';')
                .trim();

            if !subject_iri.is_empty() && !object_iri.is_empty() {
                // Resolve tokens
                let subject_token = if subject_iri.contains(':') {
                    let parts: Vec<&str> = subject_iri.splitn(2, ':').collect();
                    if parts.len() == 2 {
                        Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                    } else {
                        return Ok(());
                    }
                } else {
                    return Ok(());
                };

                let object_token = if object_iri.contains(':') {
                    let parts: Vec<&str> = object_iri.splitn(2, ':').collect();
                    if parts.len() == 2 {
                        Token::PrefixedName(parts[0].to_string(), parts[1].to_string())
                    } else {
                        return Ok(());
                    }
                } else {
                    return Ok(());
                };

                // Resolve to URIs
                let resolved_subject = self.resolve_token(&subject_token, state)?;
                let resolved_object = self.resolve_token(&object_token, state)?;

                // Create SubClassOf axiom
                let subclass = ClassExpression::Class(Class {
                    iri: IRI::new(&resolved_subject),
                });
                let superclass = ClassExpression::Class(Class {
                    iri: IRI::new(&resolved_object),
                });

                let axiom = SubClassOfAxiom {
                    id: generate_axiom_id(),
                    subclass,
                    superclass,
                    annotations: vec![],
                };

                println!(
                    "Creating enhanced SubClassOf axiom: {resolved_subject} rdfs:subClassOf {resolved_object}"
                );
                ontology.add_axiom(Axiom::SubClassOf(axiom));
            }
        }

        Ok(())
    }

    /// Desugar an RDF 1.2 annotation block `{| ap ao ; ap2 ao2 |}` into
    /// `rdf:reifies` triples stored in `ontology.rdf_graph`.
    ///
    /// The token sequence is: `[ main tokens... ] {| [ annot tokens... ] |} [ . ]`
    fn process_annotation_block(
        &self,
        tokens: &[Token],
        open_idx: usize,
        ontology: &mut Ontology,
        state: &mut ParseState,
    ) -> Result<()> {
        // Locate the matching AnnotationClose
        let close_idx = tokens[open_idx..]
            .iter()
            .position(|t| matches!(t, Token::AnnotationClose))
            .map(|p| p + open_idx)
            .ok_or_else(|| {
                Error::ontology_parsing("Unmatched {| in annotation block — missing |}".to_string())
            })?;

        // Main tokens (strip trailing Period/Semicolon/AnnotationOpen)
        let main_tokens: Vec<Token> = tokens[..open_idx]
            .iter()
            .filter(|t| !matches!(t, Token::Period | Token::Semicolon))
            .cloned()
            .collect();

        if main_tokens.len() < 3 {
            return Err(Error::ontology_parsing(
                "Annotation block requires at least subject, predicate, object".to_string(),
            ));
        }

        // Resolve s/p/o strings from main tokens
        let subject_str = self.resolve_token(&main_tokens[0], state)?;
        let predicate_str = self.resolve_predicate(&main_tokens[1], state)?;
        let object_str = self.resolve_token(&main_tokens[2], state)?;

        // Process the main triple through the OWL pipeline
        self.process_enhanced_triple(
            ontology,
            subject_str.clone(),
            predicate_str.clone(),
            object_str.clone(),
        )?;

        // Ensure the RDF graph is initialised
        if ontology.rdf_graph.is_none() {
            ontology.rdf_graph = Some(crate::semantics::RdfGraph::new());
        }
        let rdf_graph = ontology.rdf_graph.as_mut().expect("just initialised");

        // Helper: convert a resolved IRI/blank string to RdfTerm
        let str_to_term = |s: &str| -> crate::semantics::RdfTerm {
            if s.starts_with("_:") {
                crate::semantics::RdfTerm::BlankNode(s.to_string())
            } else {
                crate::semantics::RdfTerm::iri(s)
                    .unwrap_or_else(|_| crate::semantics::RdfTerm::BlankNode(s.to_string()))
            }
        };

        let s_term = str_to_term(&subject_str);
        let p_term = str_to_term(&predicate_str);
        let o_term = self.token_to_rdf_term(&main_tokens[2], state)?;

        // Generate a fresh blank node for the reifier
        let reifier_id = format!("_:b_annot_{}", state.blank_node_counter);
        state.blank_node_counter += 1;
        let reifier_term = crate::semantics::RdfTerm::BlankNode(reifier_id);

        // Add `reifier rdf:reifies <<s p o>>`
        let inner_triple = crate::semantics::Triple::new(s_term, p_term, o_term);
        rdf_graph.add_reifying_triple(reifier_term.clone(), inner_triple);

        // Process annotation predicate-object pairs from annot_tokens
        let annot_tokens = &tokens[open_idx + 1..close_idx];
        let mut idx = 0;
        while idx + 1 < annot_tokens.len() {
            // Skip punctuation
            if matches!(
                annot_tokens[idx],
                Token::Semicolon | Token::Period | Token::Comma
            ) {
                idx += 1;
                continue;
            }
            // Read annotation predicate
            let Ok(ap_str) = self.resolve_token(&annot_tokens[idx], state) else {
                idx += 1;
                continue;
            };
            idx += 1;
            if idx >= annot_tokens.len() {
                break;
            }
            // Read annotation object
            let annotation_object_term = self.token_to_rdf_term(&annot_tokens[idx], state)?;
            idx += 1;
            // Skip optional language tag or datatype keyword after a literal
            if idx < annot_tokens.len()
                && let Token::Keyword(kw) = &annot_tokens[idx]
                && (kw.starts_with("^^") || (kw.starts_with('@') && kw.len() > 1))
            {
                idx += 1;
            }
            let annotation_property_term = str_to_term(&ap_str);
            rdf_graph.add_triple(crate::semantics::Triple::new(
                reifier_term.clone(),
                annotation_property_term,
                annotation_object_term,
            ));
        }

        // Process any remaining main tokens after `AnnotationClose` (e.g., further `;` pred obj)
        let after_close = &tokens[close_idx + 1..];
        if !after_close.is_empty()
            && !after_close
                .iter()
                .all(|t| matches!(t, Token::Period | Token::Semicolon))
        {
            // Reconstruct a statement from remaining tokens — handle via semicolon logic
            let remaining: Vec<Token> = std::iter::once(main_tokens[0].clone())
                .chain(
                    after_close
                        .iter()
                        .filter(|t| !matches!(t, Token::Period))
                        .cloned(),
                )
                .collect();
            if remaining.len() >= 3 {
                self.parse_semicolon_statement(&remaining, ontology, state)?;
            }
        }

        Ok(())
    }

    fn tokenize_statement(&self, statement: &str) -> Result<Vec<Token>> {
        let mut tokens = Vec::new();
        let mut current_token = String::new();
        let mut in_iri = false;
        let mut in_literal = false;

        let chars: Vec<char> = statement.chars().collect();
        let mut i = 0;

        while i < chars.len() {
            let ch = chars[i];

            match ch {
                '<' if !in_literal => {
                    // Check for << (RDF-star quoted triple start)
                    if self.config.parse_rdf_star
                        && i + 1 < chars.len()
                        && chars[i + 1] == '<'
                        && !in_iri
                    {
                        if !current_token.is_empty() {
                            self.add_token_from_string(&current_token, &mut tokens);
                            current_token.clear();
                        }
                        tokens.push(Token::LeftAngleBrackets);
                        i += 1; // Skip the second <
                    } else {
                        if !current_token.is_empty() {
                            self.add_token_from_string(&current_token, &mut tokens);
                            current_token.clear();
                        }
                        in_iri = true;
                        current_token.push(ch);
                    }
                }
                '>' if !in_literal => {
                    if in_iri {
                        current_token.push(ch);
                        tokens.push(Token::Iri(
                            current_token[1..current_token.len() - 1].to_string(),
                        ));
                        current_token.clear();
                        in_iri = false;
                    } else if self.config.parse_rdf_star
                        && i + 1 < chars.len()
                        && chars[i + 1] == '>'
                    {
                        // Check for >> (RDF-star quoted triple end)
                        if !current_token.is_empty() {
                            self.add_token_from_string(&current_token, &mut tokens);
                            current_token.clear();
                        }
                        tokens.push(Token::RightAngleBrackets);
                        i += 1; // Skip the second >
                    } else {
                        // Standalone >, treat as error or part of current token
                        if !current_token.is_empty() {
                            current_token.push(ch);
                        }
                    }
                }
                // Fix: handle backslash-escape sequences inside string literals.
                // When we see `\` while building a literal, consume the next character
                // as part of the literal too.  This prevents `\"` from prematurely
                // closing the string, which was causing garbage tokens (and therefore
                // 13 spurious AnnotationAssertion axioms) for ontologies containing
                // strings like `\"2,5 meses\"` or `\"2.5 months\"`.
                '\\' if in_literal => {
                    current_token.push(ch);
                    if i + 1 < chars.len() {
                        i += 1;
                        current_token.push(chars[i]);
                    }
                }
                '"' => {
                    if in_literal {
                        current_token.push(ch);
                        tokens.push(Token::Literal(
                            current_token[1..current_token.len() - 1].to_string(),
                        ));
                        current_token.clear();
                        in_literal = false;

                        // Check if next is ^^ for datatype annotation
                        if i + 2 < chars.len() && chars[i + 1] == '^' && chars[i + 2] == '^' {
                            i += 2; // Skip the ^^
                            let mut datatype_token = String::from("^^");
                            i += 1;

                            // Read the datatype (could be <IRI> or prefix:local)
                            if i < chars.len() && chars[i] == '<' {
                                // IRI datatype
                                datatype_token.push('<');
                                i += 1;
                                while i < chars.len() && chars[i] != '>' {
                                    datatype_token.push(chars[i]);
                                    i += 1;
                                }
                                if i < chars.len() {
                                    datatype_token.push('>');
                                }
                            } else {
                                // Prefixed name datatype - read until whitespace or delimiter
                                while i < chars.len() {
                                    let ch = chars[i];
                                    if ch.is_whitespace()
                                        || ch == ','
                                        || ch == ';'
                                        || ch == '.'
                                        || ch == ')'
                                        || ch == ']'
                                    {
                                        break;
                                    }
                                    datatype_token.push(ch);
                                    i += 1;
                                }
                                i -= 1; // Back up one since we'll increment at end of loop
                            }

                            tokens.push(Token::Keyword(datatype_token));
                        }
                    } else {
                        if !current_token.is_empty() {
                            self.add_token_from_string(&current_token, &mut tokens);
                            current_token.clear();
                        }
                        in_literal = true;
                        current_token.push(ch);
                    }
                }
                '(' if !in_iri && !in_literal => {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                    tokens.push(Token::LeftParen);
                }
                ')' if !in_iri && !in_literal => {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                    tokens.push(Token::RightParen);
                }
                '[' if !in_iri && !in_literal => {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                    tokens.push(Token::LeftBracket);
                }
                ']' if !in_iri && !in_literal => {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                    tokens.push(Token::RightBracket);
                }
                ',' if !in_iri && !in_literal => {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                    tokens.push(Token::Comma);
                }
                ';' if !in_iri && !in_literal => {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                    tokens.push(Token::Semicolon);
                }
                '{' if !in_iri && !in_literal
                    // RDF 1.2: {| starts an annotation block
                    && i + 1 < chars.len() && chars[i + 1] == '|' =>
                {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                    tokens.push(Token::AnnotationOpen);
                    i += 1; // skip the |
                }
                '|' if !in_iri && !in_literal
                    // RDF 1.2: |} closes an annotation block
                    && i + 1 < chars.len() && chars[i + 1] == '}' =>
                {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                    tokens.push(Token::AnnotationClose);
                    i += 1; // skip the }
                }
                '.' if !in_iri && !in_literal => {
                    // Fix 1.6: If we're in the middle of an identifier token and the
                    // next character is a local-name continuation char (letter, digit,
                    // '_', '-', '%') the dot is part of the local name
                    // (e.g. bedreflyt:C71.2).  Only emit a Period token when the dot
                    // terminates the token.
                    let next_is_local_name_char = i + 1 < chars.len() && {
                        let next = chars[i + 1];
                        next.is_alphanumeric() || next == '_' || next == '-' || next == '%'
                    };
                    if !current_token.is_empty() && next_is_local_name_char {
                        // Embedded dot – stay in the current token
                        current_token.push(ch);
                    } else {
                        if !current_token.is_empty() {
                            self.add_token_from_string(&current_token, &mut tokens);
                            current_token.clear();
                        }
                        tokens.push(Token::Period);
                    }
                }
                ' ' | '\t' | '\n' | '\r' if !in_iri && !in_literal => {
                    if !current_token.is_empty() {
                        self.add_token_from_string(&current_token, &mut tokens);
                        current_token.clear();
                    }
                }
                _ => {
                    current_token.push(ch);
                }
            }
            i += 1;
        }

        if !current_token.is_empty() {
            self.add_token_from_string(&current_token, &mut tokens);
        }

        Ok(tokens)
    }

    /// Process tokens to convert << ... >> into `QuotedTriple` tokens
    /// Supports recursive quoted triples.
    ///
    /// `depth` is the current `<<` nesting level (top level = 0). The
    /// recursion at [`Self::process_quoted_triples`] below is capped at
    /// [`super::reifies::MAX_QUOTED_TRIPLE_DEPTH`]: past the cap the parse
    /// fails with `Error::excessive_quoted_triple_nesting` instead of
    /// exhausting the stack on adversarial input like
    /// `<< << << … >> >> >>` (security review F-1).
    fn process_quoted_triples(
        &self,
        tokens: Vec<Token>,
        state: &ParseState,
        depth: usize,
    ) -> Result<Vec<Token>> {
        if !self.config.parse_rdf_star {
            return Ok(tokens);
        }

        let mut processed = Vec::new();
        let mut i = 0;

        while i < tokens.len() {
            if matches!(tokens[i], Token::LeftAngleBrackets) {
                // Depth cap on the `<<` actually being matched here (the
                // recursion level of this call = nesting level - 1). Checked
                // in the branch rather than at function entry so the
                // boundary matches the N-Triples reader exactly: 64 levels
                // accepted, the 65th rejected — a recursion triggered from
                // here is the only recursion this function performs, so the
                // stack stays bounded by the cap + 1 frames.
                if depth >= super::reifies::MAX_QUOTED_TRIPLE_DEPTH {
                    return Err(Error::excessive_quoted_triple_nesting(
                        depth,
                        super::reifies::MAX_QUOTED_TRIPLE_DEPTH,
                    ));
                }
                // Find the matching RightAngleBrackets.
                // NOTE: this bracket counter must NOT shadow the `depth`
                // parameter — a shadowed `depth + 1` passed the *bracket*
                // count (always 0 at the match) to the recursion, which
                // disabled the nesting cap entirely (security review F-1).
                let start = i + 1;
                let mut bracket_depth = 1;
                let mut end = start;

                while end < tokens.len() && bracket_depth > 0 {
                    match &tokens[end] {
                        Token::LeftAngleBrackets => bracket_depth += 1,
                        Token::RightAngleBrackets => {
                            bracket_depth -= 1;
                            if bracket_depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    end += 1;
                }

                if bracket_depth != 0 {
                    return Err(Error::ontology_parsing(
                        "Unmatched quoted triple delimiters << >>".to_string(),
                    ));
                }

                // Recursively process inner tokens first (for nested quoted triples)
                let inner_tokens = tokens[start..end].to_vec();
                let processed_inner =
                    self.process_quoted_triples(inner_tokens, state, depth + 1)?;

                // Parse the processed tokens into a quoted triple
                let triple = self.parse_quoted_triple(&processed_inner, state)?;
                processed.push(Token::QuotedTriple(Box::new(triple)));

                i = end + 1; // Skip past the >>
            } else {
                processed.push(tokens[i].clone());
                i += 1;
            }
        }

        Ok(processed)
    }

    /// Helper to add token from string
    fn add_token_from_string(&self, token_str: &str, tokens: &mut Vec<Token>) {
        // Check for blank node labels (e.g., _:b0)
        // Blank nodes MUST have the format _:label (with colon)
        if token_str.starts_with("_:") {
            tokens.push(Token::BlankNode(token_str.to_string()));
        } else if token_str.starts_with('_') && !token_str.contains(':') {
            // Invalid blank node format (missing colon) - treat as keyword to trigger error
            tokens.push(Token::Keyword(token_str.to_string()));
        } else if token_str.contains(':') && !token_str.starts_with("http") {
            if let Some(colon_pos) = token_str.find(':') {
                let prefix = token_str[..colon_pos].to_string();
                let local = token_str[colon_pos + 1..].to_string();
                tokens.push(Token::PrefixedName(prefix, local));
            } else {
                tokens.push(Token::Keyword(token_str.to_string()));
            }
        } else {
            tokens.push(Token::Keyword(token_str.to_string()));
        }
    }

    /// Parse a quoted triple from tokens between << and >>
    /// Supports recursive quoted triples
    fn parse_quoted_triple(&self, tokens: &[Token], state: &ParseState) -> Result<RdfTriple> {
        // RDF 1.2 triple terms are written `<<( … )>>` (the `<<` / `(` /
        // `)>>` tokens bracket the triple), RDF-star quoted triples as
        // `<< … >>`. Accept both shapes.
        let tokens = if matches!(tokens.first(), Some(Token::LeftParen))
            && matches!(tokens.last(), Some(Token::RightParen))
        {
            &tokens[1..tokens.len() - 1]
        } else {
            tokens
        };
        if tokens.len() < 3 {
            return Err(Error::ontology_parsing(
                "Quoted triple must have at least subject, predicate, and object".to_string(),
            ));
        }

        // Recursively resolve tokens to RdfTerms
        let subject_term = self.token_to_rdf_term(&tokens[0], state)?;
        // Predicate position again: the Turtle `a` keyword expands to
        // `rdf:type` inside quoted triples too (RDF-star Turtle §2.3).
        let predicate_term = match &tokens[1] {
            Token::Keyword(kw) if kw == "a" => RdfTerm::Iri(
                url::Url::parse(RDF_TYPE_IRI).expect("RDF_TYPE_IRI is a valid absolute IRI"),
            ),
            other => self.token_to_rdf_term(other, state)?,
        };
        let object_term = match (&tokens[2], tokens.get(3)) {
            // A literal object carries its datatype/language in a *separate*
            // following token (`"42"^^<dt>` / `"x"@en` are tokenized in two
            // pieces); the embedded triple must keep them.
            (Token::Literal(_), Some(Token::Keyword(suffix)))
                if suffix.starts_with("^^") || (suffix.starts_with('@') && suffix.len() > 1) =>
            {
                let literal = self.token_to_rdf_term(&tokens[2], state)?;
                self.apply_literal_suffix(literal, suffix, state)?
            }
            _ => self.token_to_rdf_term(&tokens[2], state)?,
        };

        Ok(RdfTriple {
            subject: subject_term,
            predicate: predicate_term,
            object: object_term,
        })
    }

    /// Apply a trailing literal-suffix token (`^^<datatype>` / `^^prefix:local`
    /// / `@language`) to a literal term produced by [`Self::token_to_rdf_term`].
    fn apply_literal_suffix(
        &self,
        term: RdfTerm,
        suffix: &str,
        state: &ParseState,
    ) -> Result<RdfTerm> {
        let RdfTerm::Literal {
            value,
            datatype,
            language,
            direction,
        } = term
        else {
            return Ok(term);
        };
        if let Some(rest) = suffix.strip_prefix("^^") {
            let iri = if let Some(inner) = rest.strip_prefix('<').and_then(|s| s.strip_suffix('>'))
            {
                inner.to_string()
            } else {
                self.expand_prefixed_name(rest, state)?
            };
            let datatype = Some(
                url::Url::parse(&iri)
                    .map_err(|e| Error::ontology_parsing(format!("Invalid datatype IRI: {e}")))?,
            );
            Ok(RdfTerm::Literal {
                value,
                datatype,
                language,
                direction,
            })
        } else if let Some(lang) = suffix.strip_prefix('@') {
            Ok(RdfTerm::Literal {
                value,
                datatype,
                language: Some(lang.to_string()),
                direction,
            })
        } else {
            Ok(RdfTerm::Literal {
                value,
                datatype,
                language,
                direction,
            })
        }
    }

    /// Convert a token to an `RdfTerm`, handling recursive quoted triples
    fn token_to_rdf_term(&self, token: &Token, state: &ParseState) -> Result<RdfTerm> {
        match token {
            Token::QuotedTriple(triple) => {
                // Recursive case: quoted triple contains another quoted triple
                Ok(RdfTerm::QuotedTriple(triple.clone()))
            }
            Token::Iri(iri) => {
                let decoded = self.decode_escape_sequences(iri);
                let url = url::Url::parse(&decoded)
                    .map_err(|e| Error::ontology_parsing(format!("Invalid IRI: {e}")))?;
                Ok(RdfTerm::Iri(url))
            }
            Token::PrefixedName(prefix, local) => {
                let expanded = self.expand_prefixed_name(&format!("{prefix}:{local}"), state)?;
                let url = url::Url::parse(&expanded)
                    .map_err(|e| Error::ontology_parsing(format!("Invalid IRI: {e}")))?;
                Ok(RdfTerm::Iri(url))
            }
            Token::BlankNode(id) => {
                let node_id = if id.starts_with("_:") {
                    id.clone()
                } else {
                    format!("_:{id}")
                };
                Ok(RdfTerm::BlankNode(node_id))
            }
            Token::Literal(lit) => {
                // Parse literal with optional datatype or language tag
                let decoded = self.decode_escape_sequences(lit);
                Ok(RdfTerm::Literal {
                    value: decoded,
                    datatype: None,
                    language: None,
                    direction: None,
                })
            }
            Token::Keyword(keyword) => {
                // Try to expand as prefixed name if it contains ':'
                if keyword.contains(':') {
                    let expanded = self.expand_prefixed_name(keyword, state)?;
                    let url = url::Url::parse(&expanded)
                        .map_err(|e| Error::ontology_parsing(format!("Invalid IRI: {e}")))?;
                    Ok(RdfTerm::Iri(url))
                } else {
                    // Treat as IRI for simplicity
                    let url = url::Url::parse(keyword)
                        .map_err(|e| Error::ontology_parsing(format!("Invalid IRI: {e}")))?;
                    Ok(RdfTerm::Iri(url))
                }
            }
            _ => Err(Error::ontology_parsing(format!(
                "Cannot convert token {token:?} to RdfTerm"
            ))),
        }
    }

    /// Resolve token to URI string
    fn resolve_token(&self, token: &Token, state: &ParseState) -> Result<String> {
        match token {
            Token::Iri(iri) => Ok(self.decode_escape_sequences(iri)),
            Token::PrefixedName(prefix, local) => {
                self.expand_prefixed_name(&format!("{prefix}:{local}"), state)
            }
            Token::Keyword(keyword) => {
                // Don't expand datatype annotations (^^xsd:type)
                if keyword.starts_with("^^") {
                    Ok(keyword.clone())
                } else if keyword.contains(':') {
                    // Try to expand as prefixed name if it contains ':'
                    self.expand_prefixed_name(keyword, state)
                } else {
                    Ok(keyword.clone())
                }
            }
            Token::BlankNode(id) => {
                // Handle blank nodes properly
                if id.starts_with("_:") {
                    Ok(id.clone())
                } else {
                    Ok(format!("_:{id}"))
                }
            }
            Token::Literal(lit) => {
                // Decode escape sequences in literals
                Ok(self.decode_escape_sequences(lit))
            }
            _ => {
                let token_desc = format!("{token:?}");
                Err(Error::ontology_parsing(format!(
                    "Cannot resolve token to URI: {token_desc:?}"
                )))
            }
        }
    }

    /// Resolve a token that appears in **predicate** position.
    ///
    /// Turtle's predefined keyword `a` (Turtle spec §2.3 / §4.1.2) is shorthand
    /// for `rdf:type` and may only appear as a predicate: `:i a :A` must
    /// resolve to `<…/i> rdf:type <…/A>`, never to an object property whose IRI
    /// is literally `a` (CR-008 / B5 Slice 0 Part D).  [`Self::resolve_token`]
    /// is shared with subject/object positions — where `a` is *not* a keyword —
    /// so the expansion happens in this predicate-position wrapper instead.
    fn resolve_predicate(&self, token: &Token, state: &ParseState) -> Result<String> {
        // `a` is a lexical *keyword* token (CR-011 n5): only `Token::Keyword("a")`
        // expands to `rdf:type` — a relative IRI `<a>` or a prefixed name that
        // merely *resolves* to `a` must stay an IRI.
        if matches!(token, Token::Keyword(kw) if kw == "a") {
            return Ok(RDF_TYPE_IRI.to_string());
        }
        self.resolve_token(token, state)
    }

    /// Decode escape sequences in strings
    fn decode_escape_sequences(&self, input: &str) -> String {
        let mut result = String::new();
        let mut chars = input.chars().peekable();

        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(&next_ch) = chars.peek() {
                    match next_ch {
                        'n' => {
                            result.push('\n');
                            chars.next();
                        }
                        't' => {
                            result.push('\t');
                            chars.next();
                        }
                        'r' => {
                            result.push('\r');
                            chars.next();
                        }
                        '\\' => {
                            result.push('\\');
                            chars.next();
                        }
                        '"' => {
                            result.push('"');
                            chars.next();
                        }
                        'u' => {
                            // Unicode escape \uXXXX
                            chars.next(); // consume 'u'
                            let hex: String = chars.by_ref().take(4).collect();
                            if hex.len() == 4
                                && let Ok(code) = u32::from_str_radix(&hex, 16)
                                && let Some(unicode_char) = char::from_u32(code)
                            {
                                result.push(unicode_char);
                                continue;
                            }
                            // If parsing failed, keep the escape sequence
                            result.push('\\');
                            result.push('u');
                            result.push_str(&hex);
                        }
                        'U' => {
                            // Unicode escape \UXXXXXXXX
                            chars.next(); // consume 'U'
                            let hex: String = chars.by_ref().take(8).collect();
                            if hex.len() == 8
                                && let Ok(code) = u32::from_str_radix(&hex, 16)
                                && let Some(unicode_char) = char::from_u32(code)
                            {
                                result.push(unicode_char);
                                continue;
                            }
                            // If parsing failed, keep the escape sequence
                            result.push('\\');
                            result.push('U');
                            result.push_str(&hex);
                        }
                        _ => {
                            // Unknown escape, keep as-is
                            result.push(ch);
                            result.push(next_ch);
                            chars.next();
                        }
                    }
                } else {
                    result.push(ch);
                }
            } else {
                result.push(ch);
            }
        }

        result
    }

    /// Enhanced URI expansion with proper prefix handling
    fn expand_prefixed_name(&self, name: &str, state: &ParseState) -> Result<String> {
        if name.starts_with('<') && name.ends_with('>') {
            let result = name[1..name.len() - 1].to_string();
            return Ok(result);
        }

        if let Some(colon_pos) = name.find(':') {
            let prefix = &name[..colon_pos];
            let local = &name[colon_pos + 1..];

            if let Some(base) = state.prefixes.get(prefix) {
                let result = format!("{base}{local}");
                Ok(result)
            } else {
                // Handle unknown prefixes - this should be an error for proper Turtle parsing
                Err(Error::ontology_parsing(format!(
                    "Undefined prefix: {prefix}"
                )))
            }
        } else if let Some(base) = &state.base_uri {
            let result = format!("{base}{name}");
            Ok(result)
        } else {
            // Relative URI without base - this should be an error
            Err(Error::ontology_parsing(format!(
                "Relative URI without base: {name}"
            )))
        }
    }

    // ── helpers: delegated to the shared RDF→OWL mapping module ────────────
    //    (`parsers::rdf_to_owl`, factored out of this parser in B5 Slice 1 so
    //     Turtle, RDF/XML and JSON-LD share a single RDF→OWL mapping.)

    fn is_annotation_property(&self, iri: &str, ontology: &Ontology) -> bool {
        super::rdf_to_owl::is_annotation_property(iri, ontology)
    }

    fn ensure_annotation_property_declared(&self, iri: &str, ontology: &mut Ontology) {
        super::rdf_to_owl::ensure_annotation_property_declared(iri, ontology);
    }

    /// Enhanced triple processing with better OWL support.
    ///
    /// The mapping itself lives in [`super::rdf_to_owl::process_triple`] —
    /// one shared implementation used by Turtle, RDF/XML and JSON-LD.
    fn process_enhanced_triple(
        &self,
        ontology: &mut Ontology,
        subject: String,
        predicate: String,
        object: String,
    ) -> Result<()> {
        super::rdf_to_owl::process_triple(ontology, &subject, &predicate, &object)
    }
}

/// Represents a parsed RDF triple
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct Triple {
    subject: String,
    predicate: String,
    object: TripleObject,
}

/// Object part of an RDF triple
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum TripleObject {
    Uri(String),
    Literal(String),
    BlankNode(String),
    List(Vec<TripleObject>),
}

/// Parse from file with enhanced support
pub fn parse_file<P: AsRef<Path>>(path: P) -> Result<Ontology> {
    let mut file = File::open(path)?;
    let mut content = String::new();
    file.read_to_string(&mut content)?;

    let parser = TurtleParser::new();
    parser.parse_string(&content)
}

/// Parse from file with custom configuration
pub fn parse_file_with_config<P: AsRef<Path>>(
    path: P,
    config: TurtleParserConfig,
) -> Result<Ontology> {
    let mut file = File::open(path)?;
    let mut content = String::new();
    file.read_to_string(&mut content)?;

    let parser = TurtleParser::with_config(config);
    parser.parse_string(&content)
}

/// Turtle format serializer implementing the common serialization interface
#[derive(Debug, Clone, Default)]
pub struct TurtleSerializer;

impl TurtleSerializer {
    /// Create a new `TurtleSerializer` instance
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl OntologySerializer for TurtleSerializer {
    /// Serialize an ontology to Turtle using the shared OWL→RDF mapping and
    /// oxttl's Turtle serializer (F-14).
    ///
    /// The previous bespoke writer had named-class-only arms: a complex
    /// `SubClassOf` emitted nothing and the fallback arm knew only
    /// `Declaration`, so most axioms were silently dropped on a Turtle
    /// round-trip. Serializing the shared triple set — which also carries
    /// the CR-011 preservation triples for SWRL rules and IRI-less ontology
    /// data — gives exactly one mapping in both directions.
    fn serialize(&self, ontology: &Ontology) -> std::result::Result<String, Error> {
        use crate::semantics::owl_rdf_mapping::ontology_to_triples;
        use oxrdf::TripleRef;
        use std::collections::HashSet;

        // Prefix header: standard namespaces plus whatever the ontology
        // carries (valid names/IRIs only).
        let mut content = String::new();
        let standard = [
            ("owl", "http://www.w3.org/2002/07/owl#"),
            ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
            ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
            ("xsd", "http://www.w3.org/2001/XMLSchema#"),
        ];
        let mut seen: HashSet<String> = HashSet::new();
        for (name, iri) in standard {
            if seen.insert(name.to_string()) {
                content.push_str(&format!("@prefix {name}: <{iri}> .\n"));
            }
        }
        let mut extra: Vec<(String, String)> = ontology
            .prefixes
            .iter()
            .map(|(n, i)| (n.clone(), i.as_str().to_owned()))
            .collect();
        extra.sort();
        for (name, iri) in extra {
            if !seen.insert(name.clone()) {
                continue;
            }
            if url::Url::parse(&iri).is_err()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
            {
                continue;
            }
            content.push_str(&format!("@prefix {name}: <{iri}> .\n"));
        }
        content.push('\n');

        let triples = ontology_to_triples(ontology)?;
        let serializer = oxttl::turtle::TurtleSerializer::new().for_writer(Vec::new());
        let mut writer = serializer;
        for triple in &triples {
            let ox_triple = super::rdf_xml::shared_triple_to_oxrdf(triple)?;
            writer
                .serialize_triple(TripleRef::from(&ox_triple))
                .map_err(|e| Error::ontology_parsing(format!("Turtle: {e}")))?;
        }
        let bytes = writer
            .finish()
            .map_err(|e| Error::ontology_parsing(format!("Turtle: {e}")))?;
        let body = String::from_utf8(bytes).map_err(|e| {
            Error::ontology_parsing(format!("Turtle: invalid serializer output: {e}"))
        })?;
        let mut out = format!("{content}{body}");

        // RDF 1.2: the graph's reifying triples (`reifier rdf:reifies
        // <<s p o>>`) are graph statements with no OWL axiom form, so
        // `ontology_to_triples` never carries them — append them in the RDF
        // 1.2 triple-term syntax (`<<(` … `)>>`, W3C RDF 1.2 Turtle) so a
        // parse → serialize → parse cycle is lossless. Empty for graphs
        // without reifying triples: byte-identical output to before.
        for statement in super::reifies::render_reifying_statements(ontology)? {
            out.push_str(&statement);
        }
        Ok(out)
    }
}

/// Save ontology to Turtle file
pub fn save_file<P: AsRef<Path>>(ontology: &Ontology, path: P) -> Result<()> {
    let serializer = TurtleSerializer::new();
    serializer.serialize_to_file(ontology, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_enhanced_disjoint_union_parsing() {
        let content = r"
@prefix ast: <http://www.smolang.org/greenhouseDT#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .

ast:Pump rdf:type owl:Class ;
         owl:disjointUnionOf ( ast:Maintenance
                               ast:Operational
                               ast:Overheating
                               ast:Underheating
                             ) .
";

        let parser = TurtleParser::new();
        let result = parser.parse_string(content);

        if let Err(err) = &result {
            println!("Parse error: {err:?}");
        }
        assert!(result.is_ok(), "Enhanced parsing should succeed");

        let ontology = result.expect("Failed to parse ontology from test input");

        // Check that disjoint union axiom was created
        let has_disjoint_union = ontology
            .axioms()
            .iter()
            .any(|axiom| matches!(axiom, crate::ontology::axioms::Axiom::DisjointUnion(_)));

        assert!(
            has_disjoint_union,
            "Should have created disjoint union axiom"
        );
    }

    #[test]
    fn test_enhanced_subclass_parsing() {
        let content = r"
@prefix ast: <http://www.smolang.org/greenhouseDT#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .

ast:Maintenance rdfs:subClassOf ast:Pump .
ast:Operational rdfs:subClassOf ast:Pump .
";

        let parser = TurtleParser::new();
        let result = parser.parse_string(content);

        if let Err(err) = &result {
            println!("Parse error: {err:?}");
        }
        assert!(result.is_ok(), "Enhanced parsing should succeed");

        let ontology = result.expect("Failed to parse ontology from test input");

        // Check that SubClassOf axioms were created
        let subclass_count = ontology
            .axioms()
            .iter()
            .filter(|axiom| matches!(axiom, crate::ontology::axioms::Axiom::SubClassOf(_)))
            .count();

        assert!(
            subclass_count >= 2,
            "Should have created at least 2 SubClassOf axioms, found: {subclass_count}"
        );
    }

    /// Collect `(facet value, hasValue literal)` from the `EquivalentClasses`
    /// axiom that defines `class_iri` as an `owl:intersectionOf` of a
    /// `DataSomeValuesFrom` facet restriction and a `DataHasValue` restriction.
    fn restriction_literals(ontology: &Ontology, class_iri: &str) -> (Literal, Literal) {
        let mut facet_values = Vec::new();
        let mut has_values = Vec::new();
        for axiom in ontology.axioms() {
            let Axiom::EquivalentClasses(eq) = axiom else {
                continue;
            };
            if !eq.classes.iter().any(
                |expr| matches!(expr, ClassExpression::Class(c) if c.iri.as_str() == class_iri),
            ) {
                continue;
            }
            for expr in &eq.classes {
                let ClassExpression::ObjectIntersectionOf(members) = expr else {
                    continue;
                };
                for member in members {
                    match member {
                        ClassExpression::DataSomeValuesFrom { filler, .. } => {
                            if let DataRange::DatatypeRestriction { restrictions, .. } = filler {
                                for fr in restrictions {
                                    facet_values.push(fr.value.clone());
                                }
                            }
                        }
                        ClassExpression::DataHasValue { value, .. } => {
                            has_values.push(value.clone());
                        }
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(
            facet_values.len(),
            1,
            "expected exactly one facet restriction on {class_iri}"
        );
        assert_eq!(
            has_values.len(),
            1,
            "expected exactly one hasValue restriction on {class_iri}"
        );
        (facet_values.remove(0), has_values.remove(0))
    }

    /// `^^datatype` tags on restriction literals must survive parsing.
    ///
    /// Regression: `parse_facet` and the `owl:hasValue` branch used to build
    /// literals with `datatype: None`; `DatatypeValidator::literal_values_equal`
    /// treats `(Some, None)` as unequal, so the `DataHasValue` conjunct never
    /// matched the typed `ABox` literal and `realize()` never derived the
    /// defined class (see `tests/restriction_literal_datatype_tests.rs`).
    #[test]
    fn test_restriction_literals_keep_datatype_tags() {
        let content = r#"
@prefix : <http://example.org/> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .

:C owl:equivalentClass [ owl:intersectionOf ( [ owl:onProperty :p ; owl:someValuesFrom [ owl:onDatatype xsd:double ; owl:withRestrictions ( [ xsd:minInclusive "30.0"^^xsd:double ] ) ] ] [ owl:onProperty :q ; owl:hasValue "true"^^xsd:boolean ] ) ] .
"#;

        let ontology = TurtleParser::new()
            .parse_string(content)
            .expect("restriction ontology should parse");

        let (facet_value, has_value) = restriction_literals(&ontology, "http://example.org/C");

        assert_eq!(facet_value.value, "30.0");
        assert_eq!(
            facet_value.datatype.as_ref().map(url::Url::as_str),
            Some("http://www.w3.org/2001/XMLSchema#double"),
            "facet value must keep its ^^xsd:double tag; got {facet_value:?}"
        );

        assert_eq!(has_value.value, "true");
        assert_eq!(
            has_value.datatype.as_ref().map(url::Url::as_str),
            Some("http://www.w3.org/2001/XMLSchema#boolean"),
            "owl:hasValue must keep its ^^xsd:boolean tag; got {has_value:?}"
        );
    }

    /// Edge cases: an untagged restriction literal defaults to `datatype: None`
    /// — the crate's convention for RDF 1.1 plain literals (shared with
    /// `rdf_to_owl::normalize_literal` and the legacy `ABox` object path), a
    /// full-IRI `^^<…>` tag resolves, and a `^^` *inside* the quoted value is
    /// not mistaken for a datatype tag.
    #[test]
    fn test_restriction_literal_default_and_iri_datatypes() {
        let content = r#"
@prefix : <http://example.org/> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .

:C owl:equivalentClass [ owl:intersectionOf ( [ owl:onProperty :p ; owl:someValuesFrom [ owl:onDatatype xsd:double ; owl:withRestrictions ( [ xsd:minInclusive "30" ] ) ] ] [ owl:onProperty :q ; owl:hasValue "plain" ] ) ] .

:D owl:equivalentClass [ owl:intersectionOf ( [ owl:onProperty :r ; owl:someValuesFrom [ owl:onDatatype xsd:double ; owl:withRestrictions ( [ xsd:minInclusive "7"^^<http://www.w3.org/2001/XMLSchema#integer> ] ) ] ] [ owl:onProperty :s ; owl:hasValue "a^^b" ] ) ] .
"#;

        let ontology = TurtleParser::new()
            .parse_string(content)
            .expect("restriction ontology should parse");

        // Untagged values default to datatype: None — the crate's RDF 1.1
        // plain-literal convention — so they keep matching untagged ABox
        // literals through literal_values_equal's (None, None) arm.
        let (facet_c, has_value_c) = restriction_literals(&ontology, "http://example.org/C");
        assert_eq!(facet_c.value, "30");
        assert_eq!(
            facet_c.datatype, None,
            "untagged facet value must default to datatype: None; got {facet_c:?}"
        );
        assert_eq!(has_value_c.value, "plain");
        assert_eq!(
            has_value_c.datatype, None,
            "untagged owl:hasValue must default to datatype: None; got {has_value_c:?}"
        );

        // Full-IRI datatype tags resolve; `^^` inside the quotes is preserved.
        let (facet_d, has_value_d) = restriction_literals(&ontology, "http://example.org/D");
        assert_eq!(
            facet_d.datatype.as_ref().map(url::Url::as_str),
            Some("http://www.w3.org/2001/XMLSchema#integer"),
            "^^<…#integer> facet tag must resolve; got {facet_d:?}"
        );
        assert_eq!(has_value_d.value, "a^^b");
        assert_eq!(
            has_value_d.datatype, None,
            "\"a^^b\" is one untagged value (→ None), not value `a` tagged `b`; got {has_value_d:?}"
        );
    }
}
