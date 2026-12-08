//! RDF/XML Parser
//!
//! This module implements parsing of OWL 2 ontologies from RDF/XML format.
//! Supports RDF 1.1 reification and RDF 1.2 rdf:reifies.

use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read, Write},
    path::Path,
};

use super::common::OntologySerializer;
use crate::{
    Error, Result,
    ontology::Ontology,
    semantics::{
        IriValidationMode, RdfTerm, Triple as RdfTriple,
        vocabulary::{
            RDF_OBJECT, RDF_PREDICATE, RDF_REIFIES, RDF_STATEMENT, RDF_SUBJECT, RDF_TYPE,
        },
    },
};

/// RDF version mode for RDF/XML parsing
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RdfVersionMode {
    /// RDF 1.1 - preserve old-style reification
    RDF11,
    /// RDF 1.2 - convert reification to quoted triples
    RDF12,
    /// Auto-detect based on presence of rdf:reifies or reification patterns
    Auto,
}

/// Reification handling mode
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReificationMode {
    /// Preserve reification as-is (RDF 1.1 style)
    Preserve,
    /// Convert reification patterns to quoted triples (RDF 1.2 style)
    ConvertToQuotedTriples,
    /// Auto-detect based on document features
    Auto,
}

/// Configuration for the RDF/XML parser
#[derive(Debug, Clone)]
pub struct RdfXmlParserConfig {
    /// Whether to validate XML structure (default: true)
    pub validate_xml: bool,

    /// Whether to allow XML entities (default: true)
    pub allow_entities: bool,

    /// Whether to preserve XML namespaces (default: true)
    pub preserve_namespaces: bool,

    /// Whether to validate RDF semantics (default: true)
    pub validate_rdf: bool,

    /// Maximum nested depth for RDF structures (default: 100)
    pub max_depth: usize,

    /// Whether to use strict RDF/XML compliance (default: false)
    pub strict_mode: bool,

    /// Base URI for resolving relative URIs
    pub base_uri: Option<String>,

    /// RDF version mode (default: Auto)
    pub rdf_version: RdfVersionMode,

    /// Reification handling mode (default: Auto)
    pub reification_mode: ReificationMode,

    /// Whether to parse rdf:reifies (RDF 1.2) (default: true)
    pub parse_rdf_reifies: bool,

    /// Strict RDF 1.1 mode - reject RDF 1.2 features (default: false)
    pub strict_rdf11_mode: bool,

    /// IRI validation mode (default: RFC3987 for RDF 1.2)
    pub iri_validation_mode: IriValidationMode,

    /// Validate blank node labels for RDF 1.2 well-formedness (default: false)
    pub validate_blank_nodes: bool,
}

impl Default for RdfXmlParserConfig {
    fn default() -> Self {
        Self {
            validate_xml: true,
            allow_entities: true,
            preserve_namespaces: true,
            validate_rdf: true,
            max_depth: 100,
            strict_mode: false,
            base_uri: None,
            rdf_version: RdfVersionMode::Auto,
            reification_mode: ReificationMode::Auto,
            parse_rdf_reifies: true,
            strict_rdf11_mode: false,
            iri_validation_mode: IriValidationMode::RFC3987,
            validate_blank_nodes: false, // Lenient for backward compatibility
        }
    }
}

/// RDF/XML Parser
#[derive(Debug, Clone)]
pub struct RdfXmlParser {
    config: RdfXmlParserConfig,
}

// ═══════════════════════════════════════════════════════════════════════════
// Entity-expansion guard (billion laughs — security review F-2, rev. 4)
//
// `oxrdfxml 0.2.5` materializes every `<!ENTITY>` value at *declaration
// time* (`parse_doctype`, oxrdfxml/src/parser.rs:864-896): declarations are
// walked in document order, an optional `%` is stripped (parameter entities
// live in the *same* `custom_entities` map), each value's `&refs;` are
// resolved in a **single non-rescanning pass** (quick-xml `unescape_with`)
// against the map as it stands at that moment, and `HashMap::insert` makes a
// later declaration of the same name overwrite earlier ones — but the
// earlier value has already been allocated. Two reproduced bypasses of the
// first guard version followed: a duplicate declaration hid a 50 MB
// resolution behind a 1-byte final map, and a `%`-declared entity was
// counted as 4 literal bytes while ox expands it.
//
// This guard replays exactly those semantics, **computing lengths and never
// materializing**: per-declaration resolved length against the then-current
// map, a cumulative total over *every* declaration (each one is allocated by
// ox, overwritten or not), plus a declared-reference-graph check for cycles
// and chains. DOCTYPE/ENTITY itself is never rejected, and any declaration
// shape ox itself rejects (malformed name/value, unknown forward reference →
// `UnrecognizedEntity`, which sends the document down the legacy extractor)
// is *not* rejected here either: the guard only rejects expansions.
// ═══════════════════════════════════════════════════════════════════════════

/// Maximum bytes a single entity declaration may materialize to (its
/// declaration-time resolved length).
const MAX_ENTITY_EXPANDED_BYTES: usize = 1024 * 1024; // 1 MiB

/// Maximum cumulative materialized bytes over *all* entity declarations, as
/// a multiple of the document length. Every declaration is allocated by ox
/// even when a later declaration of the same name overwrites it (the
/// duplicate-declaration bypass).
const MAX_ENTITY_TOTAL_FACTOR: usize = 2;

/// Maximum depth of the declared-entity reference graph; also the cycle
/// guard (a cyclic reference pair is rejected as well).
const MAX_ENTITY_CHAIN_DEPTH: usize = 64;

/// The raw `Event::DocType` texts of the document — **the exact bytes
/// `oxrdfxml` feeds to `decode(dt).split('<').skip(1)`** (its `parse_doctype`,
/// oxrdfxml/src/parser.rs:867-896). Obtained from a `quick_xml::Reader`
/// configured like ox's (`expand_empty_elements`; neither that nor the
/// Ns/plain-reader difference affects the DocType event), so the guard's
/// view of the extent can never drift from ox's: hand-modelled extent
/// scanning is gone by construction (F-2 rev. 4 — the previous scanner
/// under-counted quick-xml's open-until-`>` behaviour after a lone `]` and
/// at `<![CDATA[ … ]]` inside the subset). Returns an empty list when there
/// is no DocType event or the reader errors before it — ox rejects such
/// documents anyway, so the guard stays out (the same fallback the review
/// prescribes).
fn doctype_event_texts(content: &str) -> Vec<String> {
    use quick_xml_037::Reader;
    use quick_xml_037::events::Event;

    // Same crate *version* oxrdfxml parses with (quick-xml 0.37.5, the
    // `oxrdfxml` dependency already in the lock) — so the DocType event
    // bytes, *including where the event ends*, are identical to ox's by
    // construction. The reader is configured like ox's
    // (`expand_empty_elements`), which does not affect the DocType event.
    // (The workspace's own quick-xml 0.42 ends the event at the first `>`
    // after `]` / at `<![CDATA[ … ]]` — i.e. *earlier* than ox reads — and
    // using it here re-opened the lone-`]` bypass.)
    let mut reader = Reader::from_str(content);
    reader.config_mut().expand_empty_elements = true;
    let mut texts = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::DocType(dt)) => match std::str::from_utf8(dt.as_ref()) {
                // ox decodes with its decoder and rejects invalid UTF-8;
                // mirror by stopping (no text → guard stays out, ox errors).
                Ok(text) => texts.push(text.to_owned()),
                Err(_) => break,
            },
            Ok(Event::Eof) => break,
            Err(_) => break, // reader error: ox rejects the document anyway
            _ => {}
        }
    }
    texts
}

/// Reject documents whose entity declarations would materialize past the
/// caps (per declaration 1 MiB; cumulative 2× the document length; reference
/// chains > 64 / cycles). Cheap when the document has no internal subset
/// (the common case). Never builds the expanded strings.
fn check_entity_expansion_limits(content: &str) -> Result<()> {
    let doctypes = doctype_event_texts(content);
    if doctypes.is_empty() {
        return Ok(());
    }

    // Declaration replay, mirroring `oxrdfxml::parse_doctype` line for line
    // over the *same* DocType text quick-xml delivered to ox: `split('<').
    // skip(1)`, `!ENTITY`, optional `%`, name up to the first ASCII
    // whitespace, double-quoted value ending before `>`. A declaration that
    // does not match this shape is one ox itself rejects (the document then
    // falls back to the legacy extractor), so the guard skips it instead of
    // failing it.
    let mut resolved: HashMap<String, usize> = HashMap::new(); // name → resolved byte length
    let mut refs: HashMap<String, Vec<String>> = HashMap::new(); // last-decl reference graph
    let mut total: usize = 0;
    let total_limit = content.len().saturating_mul(MAX_ENTITY_TOTAL_FACTOR);

    for doctype in &doctypes {
        for input in doctype.split('<').skip(1) {
            let Some(rest) = input.strip_prefix("!ENTITY") else {
                continue;
            };
            let rest = rest.trim_start();
            let rest = rest.strip_prefix('%').unwrap_or(rest);
            let Some((name, rest)) = rest
                .trim_start()
                .split_once(|c: char| c.is_ascii_whitespace())
            else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix('"') else {
                continue;
            };
            let Some((value, after)) = rest.split_once('"') else {
                continue;
            };
            if !after.trim_start().starts_with('>') {
                continue;
            }

            let len = resolved_decl_len(name, value, &resolved)?;
            if len > MAX_ENTITY_EXPANDED_BYTES {
                return Err(entity_too_large(name, len));
            }
            total = total.saturating_add(len);
            if total > total_limit {
                return Err(entity_total_too_large(total, total_limit));
            }
            // ox: `custom_entities.insert(...)` — last declaration wins, and the
            // reference graph of a name tracks its (last) declared value.
            resolved.insert(name.to_owned(), len);
            refs.insert(
                name.to_owned(),
                value_references(value).filter(|r| r != name).collect(),
            );
        }
    }

    check_reference_graph_caps(&refs)?;
    Ok(())
}

/// One entity reference of a declared value.
fn value_references(value: &str) -> impl Iterator<Item = String> + '_ {
    let mut cursor = 0;
    std::iter::from_fn(move || {
        while cursor < value.len() {
            let start = value[cursor..].find('&')? + cursor;
            let rel_end = value[start..].find(';')?;
            let reference = &value[start + 1..start + rel_end];
            cursor = start + rel_end + 1;
            if !reference.is_empty() && !reference.starts_with('#') {
                return Some(reference.to_owned());
            }
        }
        None
    })
}

/// Declaration-time resolved byte length of `value` against the
/// *then-current* `resolved` map, mirroring quick-xml's non-rescanning
/// `unescape_with` pass (single substitution, output never rescanned — which
/// is why cycles and chains cannot inflate anything here and are checked on
/// the reference graph instead). Numeric character references count as their
/// 4-byte UTF-8 maximum; unknown references — which ox rejects with
/// `UnrecognizedEntity`, sending the document down the legacy extractor —
/// count as their literal token bytes. Never builds the expanded string;
/// returns `Err` as soon as the per-entity cap is exceeded.
fn resolved_decl_len(name: &str, value: &str, resolved: &HashMap<String, usize>) -> Result<usize> {
    let bytes = value.as_bytes();
    let mut len: usize = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(rel_end) = value[i..].find(';')
        {
            let token_len = rel_end + 1;
            let reference = &value[i + 1..i + rel_end];
            let add = if reference.starts_with('#') {
                4 // `A`/`A` decode to at most one UTF-8 scalar (≤ 4 bytes)
            } else if matches!(reference, "amp" | "lt" | "gt" | "quot" | "apos") {
                1 // quick-xml's predefined replacements are single characters
            } else if let Some(&sub) = resolved.get(reference) {
                sub
            } else {
                token_len // unresolved → ox errors (legacy fallback); count literally
            };
            len = len
                .checked_add(add)
                .ok_or_else(|| entity_too_large(name, usize::MAX))?;
            if len > MAX_ENTITY_EXPANDED_BYTES {
                return Err(entity_too_large(name, len));
            }
            i += token_len;
            continue;
        }
        len += 1;
        i += 1;
    }
    Ok(len)
}

/// Caps over the *declared* reference graph: reference chains deeper than
/// [`MAX_ENTITY_CHAIN_DEPTH`] and cycles are rejected (defense in depth —
/// with declaration-time, non-rescanning substitution neither can inflate a
/// value, but both are rejected outright per the security review).
///
/// Only references to names that are themselves declared are followed, each
/// node's subtree height is memoized, and the walk itself is depth-capped at
/// the same constant — so the check never recurses deeper than 64 frames no
/// matter how deep the attacker's chain is (an earlier version memoized
/// *completed* nodes without a walk-depth cap, which made the cap depend on
/// HashMap iteration order: a shallow first walk cleaned the tail and every
/// later walk stopped at the clean boundary without ever reaching 64).
fn check_reference_graph_caps(refs: &HashMap<String, Vec<String>>) -> Result<()> {
    fn chain_height(
        name: &str,
        refs: &HashMap<String, Vec<String>>,
        depth: usize,
        visiting: &mut Vec<String>,
        memo: &mut HashMap<String, usize>,
    ) -> Result<usize> {
        if visiting.iter().any(|v| v == name) {
            return Err(entity_cycle(name));
        }
        if let Some(&height) = memo.get(name) {
            return Ok(height);
        }
        if depth > MAX_ENTITY_CHAIN_DEPTH {
            return Err(entity_chain_too_deep(MAX_ENTITY_CHAIN_DEPTH));
        }
        visiting.push(name.to_owned());
        let mut deepest_child = 0;
        if let Some(edges) = refs.get(name) {
            for next in edges {
                if refs.contains_key(next) {
                    let child = chain_height(next, refs, depth + 1, visiting, memo)?;
                    deepest_child = deepest_child.max(child);
                }
            }
        }
        visiting.pop();
        let height = 1 + deepest_child;
        // Order-independent cap: the subtree height *is* the chain length
        // below this node, so a 70-node chain is rejected no matter which
        // HashMap key the walk started from (the recursion-depth guard above
        // only bounds the *stack*).
        if height > MAX_ENTITY_CHAIN_DEPTH {
            return Err(entity_chain_too_deep(MAX_ENTITY_CHAIN_DEPTH));
        }
        memo.insert(name.to_owned(), height);
        Ok(height)
    }

    let mut memo: HashMap<String, usize> = HashMap::new();
    let mut visiting: Vec<String> = Vec::new();
    for name in refs.keys() {
        chain_height(name, refs, 1, &mut visiting, &mut memo)?;
    }
    Ok(())
}

fn entity_too_large(name: &str, len: usize) -> Error {
    Error::xml_parsing(format!(
        "XML entity '{name}' would materialize {len} bytes (limit {MAX_ENTITY_EXPANDED_BYTES}) — entity expansion limit exceeded"
    ))
}

fn entity_total_too_large(total: usize, limit: usize) -> Error {
    Error::xml_parsing(format!(
        "total XML entity expansion ({total} bytes) exceeds twice the document length ({limit} bytes) — entity expansion limit exceeded"
    ))
}

fn entity_cycle(name: &str) -> Error {
    Error::xml_parsing(format!(
        "cyclic XML entity reference '&{name};' — entity expansion limit exceeded"
    ))
}

fn entity_chain_too_deep(max: usize) -> Error {
    Error::xml_parsing(format!(
        "XML entity reference chain deeper than {max} — entity expansion limit exceeded"
    ))
}

impl RdfXmlParser {
    /// Create a new RDF/XML parser with default configuration
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: RdfXmlParserConfig::default(),
        }
    }

    /// Create a new RDF/XML parser with custom configuration
    #[must_use]
    pub fn with_config(config: RdfXmlParserConfig) -> Self {
        Self { config }
    }

    /// Get the current configuration
    #[must_use]
    pub fn config(&self) -> &RdfXmlParserConfig {
        &self.config
    }

    /// Set a new configuration
    pub fn set_config(&mut self, config: RdfXmlParserConfig) {
        self.config = config;
    }

    /// Parse RDF/XML content into an ontology
    pub fn parse_string(&self, content: &str) -> Result<Ontology> {
        // Only validate as RDF/XML if content actually contains RDF markers
        // Otherwise it might be OWL/XML or other XML format
        if content.contains("rdf:RDF") || content.contains("xmlns:rdf") {
            let validator = super::validation::SyntaxValidator::new();
            validator.validate_rdf_xml(content)?;
        }

        // Basic XML validation if enabled
        if self.config.validate_xml {
            self.validate_xml_structure(content)?;
        }

        // Normalize the input into a full RDF/XML document: either the
        // document itself or a fragment wrapped in `rdf:RDF`. A fragment must
        // carry RDF/OWL markers — otherwise this is not an RDF/XML document
        // and must fail loudly instead of degrading to an empty, consistent
        // ontology (W3C baseline: garbage-fixture defect).
        let doc: String = if content.contains("<rdf:RDF") || content.contains("<RDF") {
            content.to_string()
        } else if content.trim().starts_with('<') {
            if !(content.contains("rdf:") || content.contains("owl:") || content.contains("rdfs:"))
            {
                return Err(Error::ParseError(
                    "This does not appear to be an RDF/XML document (no RDF/OWL content found)"
                        .to_string(),
                ));
            }
            // Wrap it in an RDF document and parse
            format!(
                r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#"
         xmlns:ex="http://example.org/">
{content}
</rdf:RDF>"#
            )
        } else {
            return Err(Error::ParseError(
                "Invalid RDF/XML document: missing RDF root element".to_string(),
            ));
        };

        // ── Entity-expansion guard (billion laughs, security review F-2):
        //    oxrdfxml's custom DOCTYPE entity table expands `&name;`
        //    references without a size limit (a ~1.5 KB declaration block
        //    can grow to gigabytes). Pre-scan the internal general entities
        //    and reject the document past the expansion caps *before* the
        //    ox parser ever runs. DOCTYPE/ENTITY itself stays legal — the
        //    W3C corpus's DOCTYPE/ENTITY cases depend on it.
        check_entity_expansion_limits(&doc)?;

        // ── Primary path (F-14): oxrdfio front-end → shared RDF→OWL mapper.
        //    oxrdfxml handles DTD `<!ENTITY>` expansion, `xml:base`/
        //    relative-IRI resolution, `rdf:parseType="Collection"` lists and
        //    language literals — none of which the legacy extractor
        //    reconstructs. Exactly one path emits axioms.
        match self.read_oxrdf_triples(&doc) {
            Ok(triples) => {
                // Option B: mapping is a separate step and its semantic
                // errors always propagate — never swallowed by the
                // legacy-extractor fallback below.
                let mut ontology = Ontology::new();
                crate::parsers::rdf_to_owl::map_rdf_triples(&triples, &mut ontology)?;
                // Reification extras (rdf:reifies / rdf:Statement) still come
                // from the legacy content scanner, as in the fallback path.
                self.extract_reifications(&doc, &mut ontology)?;
                return Ok(ontology);
            }
            Err(ox_err) => {
                // Fallback: the legacy quick-xml extractor, kept for lenient
                // inputs the strict ox parser rejects (e.g. relative IRIs
                // without any base).
                log::debug!("RDF/XML: ox parser failed ({ox_err}); using legacy extractor");
            }
        }

        let mut ontology = Ontology::new();
        self.parse_rdf_xml_content(&doc, &mut ontology)?;
        Ok(ontology)
    }

    /// Read a full RDF/XML document with `oxrdfio` into triples.
    ///
    /// Read-only: a failure here may fall back to the legacy extractor.
    /// Mapping happens in the caller and always propagates its errors.
    fn read_oxrdf_triples(&self, doc: &str) -> Result<Vec<crate::semantics::Triple>> {
        use oxrdfio::{RdfFormat, RdfParser};

        let parser = RdfParser::from_format(RdfFormat::RdfXml);
        let reader = parser.for_reader(doc.as_bytes());
        let mut triples: Vec<crate::semantics::Triple> = Vec::new();
        for quad in reader {
            let quad = quad.map_err(|e| Error::ParseError(format!("RDF/XML: {e}")))?;
            // Named graphs (none from RDF/XML today) are unioned into the
            // single ontology triple set, as the JSON-LD parser does.
            triples.push(crate::semantics::Triple {
                subject: ox_subject_to_term(&quad.subject)?,
                predicate: ox_node_to_term(&quad.predicate)?,
                object: ox_term_to_term(&quad.object)?,
            });
        }
        Ok(triples)
    }

    /// Parse RDF/XML content and extract ontology elements
    fn parse_rdf_xml_content(&self, content: &str, ontology: &mut Ontology) -> Result<()> {
        // Parse namespace declarations
        self.extract_namespaces(content, ontology)?;

        // Legacy entity extractors are disabled — extract_rdf_triples handles
        // all OWL axiom types (SubClassOf, ClassAssertion, Declarations, etc.)
        // via proper quick-xml traversal of Subject-Predicate-Object triples.
        // The old regex-based extract_classes, extract_properties, and
        // extract_individuals incorrectly created NamedIndividual declarations
        // from class IRIs, conflicting with extract_rdf_triples.
        //
        // self.extract_classes(content, ontology)?;
        // self.extract_properties(content, ontology)?;
        // self.extract_individuals(content, ontology)?;
        // self.extract_axioms(content, ontology)?;

        // Parse RDF triples from XML for full OWL-to-RDF roundtrip support
        self.extract_rdf_triples(content, ontology)?;

        // Parse reification patterns (RDF 1.1) and rdf:reifies (RDF 1.2)
        self.extract_reifications(content, ontology)?;

        Ok(())
    }

    /// Extract namespace declarations from RDF/XML
    fn extract_namespaces(&self, content: &str, _ontology: &mut Ontology) -> Result<()> {
        // Look for xmlns declarations
        for line in content.lines() {
            if line.contains("xmlns") {
                // Extract namespace URIs and prefixes
                // This is a simplified extraction
                if let Some(ns_start) = line.find("xmlns:")
                    && let Some(eq_pos) = line[ns_start..].find('=')
                    && let Some(quote_start) = line[ns_start + eq_pos..].find('"')
                    && let Some(quote_end) = line[ns_start + eq_pos + quote_start + 1..].find('"')
                {
                    let prefix = &line[ns_start + 6..ns_start + eq_pos];
                    let uri = &line[ns_start + eq_pos + quote_start + 1
                        ..ns_start + eq_pos + quote_start + 1 + quote_end];

                    // Add to ontology prefixes if the ontology supports it
                    // For now, we'll store this information internally
                    log::debug!("Found namespace: {prefix} -> {uri}");
                }
            }
        }
        Ok(())
    }

    /// Extract class declarations
    #[allow(dead_code)]
    fn extract_classes(&self, content: &str, ontology: &mut Ontology) -> Result<()> {
        // Enhanced RDF/XML class extraction with proper XML parsing
        // This follows the RDF/XML specification more closely

        use quick_xml::{Reader, events::Event};

        let mut reader = Reader::from_str(content);
        // reader.trim_text(true); // Removed as this method doesn't exist in current quick-xml

        let mut buf: Vec<u8> = Vec::new();
        let mut _current_element = None;
        let mut current_attributes = std::collections::HashMap::new();

        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e)) => {
                    let name = e.name().as_ref().to_string();
                    _current_element = Some(name.clone());

                    // Parse attributes
                    current_attributes.clear();
                    for attr in e.attributes().flatten() {
                        let key = attr.key.as_ref().to_string();
                        let value = attr.value.to_string();
                        current_attributes.insert(key.clone(), value.clone());
                    }

                    // Check for owl:Class elements
                    if (name == "owl:Class" || name.ends_with(":Class"))
                        && let Some(class_iri) = self.extract_resource_iri(&current_attributes)
                    {
                        self.add_class_declaration(class_iri, ontology)?;
                    }

                    // Check for rdf:type relationships to owl:Class
                    if (name == "rdf:Description" || name.contains("Description"))
                        && let Some(subject_iri) = self.extract_resource_iri(&current_attributes)
                    {
                        // Look for nested rdf:type owl:Class
                        if self.has_class_type(&current_attributes) {
                            self.add_class_declaration(subject_iri, ontology)?;
                        }
                    }
                }
                Ok(Event::Empty(ref e)) => {
                    let name = e.name().as_ref().to_string();

                    // Parse attributes for self-closing elements
                    current_attributes.clear();
                    for attr in e.attributes().flatten() {
                        let key = attr.key.as_ref().to_string();
                        let value = attr.value.to_string();
                        current_attributes.insert(key.clone(), value.clone());
                    }

                    // Handle self-closing owl:Class elements
                    if (name == "owl:Class" || name.ends_with(":Class"))
                        && let Some(class_iri) = self.extract_resource_iri(&current_attributes)
                    {
                        self.add_class_declaration(class_iri, ontology)?;
                    }
                }
                Ok(Event::Text(ref e)) => {
                    // Handle text content if needed for class declarations
                    let _text = e.as_ref().to_string();
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    // Return XML parsing error as fatal error
                    return Err(Error::ParseError(format!("XML parsing error: {e}")));
                }
                _ => {}
            }
            buf.clear();
        }

        Ok(())
    }

    /// Extract resource IRI from XML attributes
    fn extract_resource_iri(
        &self,
        attributes: &std::collections::HashMap<String, String>,
    ) -> Option<String> {
        // Check for rdf:about
        if let Some(about) = attributes.get("rdf:about") {
            return Some(self.resolve_uri(about));
        }

        // Check for rdf:ID
        if let Some(id) = attributes.get("rdf:ID") {
            return Some(self.resolve_fragment_id(id));
        }

        // Check for rdf:nodeID for blank nodes
        if let Some(node_id) = attributes.get("rdf:nodeID") {
            return Some(format!("_:{node_id}"));
        }

        None
    }

    /// Check if attributes indicate this is a class
    #[allow(dead_code)]
    fn has_class_type(&self, attributes: &std::collections::HashMap<String, String>) -> bool {
        // Check for rdf:type attribute pointing to owl:Class
        if let Some(type_val) = attributes.get("rdf:type") {
            return type_val == "owl:Class" || type_val.ends_with("#Class");
        }

        false
    }

    /// Add class declaration to ontology
    #[allow(dead_code)]
    fn add_class_declaration(&self, class_iri: String, ontology: &mut Ontology) -> Result<()> {
        let iri = crate::ontology::IRI::new(&class_iri);

        // Add declaration axiom
        let decl_axiom = crate::ontology::axioms::DeclarationAxiom {
            id: ontology.axioms().len() as u64,
            entity: crate::ontology::axioms::Entity::Class(iri),
        };
        ontology.add_axiom(crate::ontology::axioms::Axiom::Declaration(decl_axiom));

        Ok(())
    }

    /// Resolve relative URI against base URI
    fn resolve_uri(&self, uri: &str) -> String {
        if uri.starts_with("http://") || uri.starts_with("https://") {
            uri.to_string()
        } else if let Some(base) = &self.config.base_uri {
            format!("{base}{uri}")
        } else {
            uri.to_string()
        }
    }

    /// Resolve fragment ID against base URI
    fn resolve_fragment_id(&self, id: &str) -> String {
        if let Some(base) = &self.config.base_uri {
            format!("{base}#{id}")
        } else {
            format!("#{id}")
        }
    }

    /// Extract property declarations
    #[allow(dead_code)]
    fn extract_properties(&self, content: &str, ontology: &mut Ontology) -> Result<()> {
        // Look for owl:ObjectProperty and owl:DatatypeProperty declarations
        let obj_prop_patterns = [
            r#"<owl:ObjectProperty rdf:about="([^"]+)""#,
            r#"<owl:ObjectProperty rdf:ID="([^"]+)""#,
        ];

        for pattern in &obj_prop_patterns {
            if let Ok(regex) = regex::Regex::new(pattern) {
                for caps in regex.captures_iter(content) {
                    if let Some(prop_iri) = caps.get(1) {
                        let iri = crate::ontology::IRI::new(prop_iri.as_str());
                        let decl_axiom = crate::ontology::axioms::DeclarationAxiom {
                            id: ontology.axioms().len() as u64,
                            entity: crate::ontology::axioms::Entity::ObjectProperty(iri),
                        };
                        ontology.add_axiom(crate::ontology::axioms::Axiom::Declaration(decl_axiom));
                    }
                }
            }
        }

        Ok(())
    }

    /// Extract individual declarations
    #[allow(dead_code)]
    fn extract_individuals(&self, content: &str, ontology: &mut Ontology) -> Result<()> {
        // Look for individual declarations and class assertions
        let individual_patterns = [
            r#"<owl:NamedIndividual rdf:about="([^"]+)""#,
            r#"<([^>\s]+)\s+rdf:about="([^"]+)"[^>]*>"#,
        ];

        for pattern in &individual_patterns {
            if let Ok(regex) = regex::Regex::new(pattern) {
                for caps in regex.captures_iter(content) {
                    if caps.len() >= 2 {
                        let ind_iri = if caps.len() == 2 {
                            caps.get(1)
                                .expect("Failed to get regex capture group")
                                .as_str()
                        } else {
                            caps.get(2)
                                .expect("Failed to get regex capture group")
                                .as_str()
                        };

                        let iri = crate::ontology::IRI::new(ind_iri);

                        let decl_axiom = crate::ontology::axioms::DeclarationAxiom {
                            id: ontology.axioms().len() as u64,
                            entity: crate::ontology::axioms::Entity::NamedIndividual(iri),
                        };
                        ontology.add_axiom(crate::ontology::axioms::Axiom::Declaration(decl_axiom));
                    }
                }
            }
        }

        Ok(())
    }

    /// Extract axioms from RDF/XML
    #[allow(dead_code)]
    fn extract_axioms(&self, content: &str, ontology: &mut Ontology) -> Result<()> {
        // Look for subclass relationships
        self.extract_subclass_axioms(content, ontology)?;

        // Look for property assertions
        self.extract_property_assertions(content, ontology)?;

        Ok(())
    }

    /// Extract RDF triples from RDF/XML by walking XML elements.
    /// Child elements within a subject element are interpreted as predicate-object pairs.
    ///
    /// **F-04:** every extracted triple is additionally buffered (in document order)
    /// so that, after the walk, reified `owl:NegativePropertyAssertion` groups can be
    /// rebuilt from *all* their structural triples — the shared `process_triple` maps
    /// them one by one (and guards them against becoming spurious property
    /// assertions), but only a group view can reconstruct the axiom. Literal-valued
    /// children (`owl:targetValue`) are captured here as well; they are not part of
    /// the historical inline path, which only follows `rdf:resource`.
    fn extract_rdf_triples(
        &self,
        content: &str,
        ontology: &mut crate::ontology::Ontology,
    ) -> Result<()> {
        use quick_xml::Reader;
        use quick_xml::events::Event;
        use std::collections::HashMap;
        let mut reader = Reader::from_str(content);
        reader.config_mut().trim_text(true);
        let mut buf = Vec::new();
        let mut subject: Option<String> = None;
        let mut depth: usize = 0;
        let mut subj_depth: usize = 0;

        // F-04: (subject, predicate, object) buffer + the literal-valued child that is
        // currently open inside the current subject element.
        let mut buffer: Vec<(String, String, BufferedObject)> = Vec::new();
        let mut open_child: Option<(String, Option<String>)> = None;
        let mut child_text = String::new();

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => {
                    let name = e.name().as_ref().to_string();
                    let mut attrs = HashMap::new();
                    for attr in e.attributes().flatten() {
                        let key = attr.key.as_ref().to_string();
                        let value = attr.value.to_string();
                        attrs.insert(key, value);
                    }
                    depth += 1;
                    let has_about = attrs
                        .keys()
                        .any(|k| k.ends_with(":about") || *k == "about" || k.ends_with(":ID"));
                    if has_about {
                        if let Some(s) = self.extract_resource_iri(&attrs) {
                            subject = Some(s);
                            subj_depth = depth;
                        }
                    } else if subject.is_some() && depth == subj_depth + 1 {
                        // A new direct child supersedes any still-open literal child.
                        open_child = None;
                        child_text.clear();
                        let pred = self.resolve_element_iri(&name);
                        let obj = attrs.get("rdf:resource").or_else(|| {
                            attrs
                                .iter()
                                .find(|(k, _)| k.ends_with(":resource"))
                                .map(|(_, v)| v)
                        });
                        if let (Some(s), Some(o)) = (subject.clone(), obj) {
                            process_owl_triple_inline(ontology, &s, &pred, o)?;
                            buffer.push((s, pred, BufferedObject::Iri(o.clone())));
                        } else if subject.is_some() {
                            // Literal-valued child (e.g. `<owl:targetValue rdf:datatype=…>`).
                            let datatype = attrs
                                .get("rdf:datatype")
                                .or_else(|| {
                                    attrs
                                        .iter()
                                        .find(|(k, _)| k.ends_with(":datatype"))
                                        .map(|(_, v)| v)
                                })
                                .cloned();
                            open_child = Some((pred, datatype));
                            child_text.clear();
                        }
                    }
                }
                Ok(Event::Empty(ref e)) => {
                    let name = e.name().as_ref().to_string();
                    let mut attrs = HashMap::new();
                    for attr in e.attributes().flatten() {
                        let key = attr.key.as_ref().to_string();
                        let value = attr.value.to_string();
                        attrs.insert(key, value);
                    }
                    if subject.is_some() && depth == subj_depth {
                        let pred = self.resolve_element_iri(&name);
                        let obj = attrs
                            .get("rdf:resource")
                            .or_else(|| {
                                attrs
                                    .iter()
                                    .find(|(k, _)| k.ends_with(":resource"))
                                    .map(|(_, v)| v)
                            })
                            .or_else(|| {
                                attrs
                                    .iter()
                                    .find(|(k, _)| k.ends_with(":about") || *k == "about")
                                    .map(|(_, v)| v)
                            });
                        if let (Some(s), Some(o)) = (subject.clone(), obj) {
                            process_owl_triple_inline(ontology, &s, &pred, o)?;
                            buffer.push((s, pred, BufferedObject::Iri(o.clone())));
                        }
                    }
                }
                Ok(Event::Text(ref e)) => {
                    if open_child.is_some() {
                        child_text.push_str(e.as_ref());
                    }
                }
                Ok(Event::End(_)) => {
                    if depth == subj_depth + 1
                        && let Some((pred, datatype)) = open_child.take()
                        && let Some(s) = subject.clone()
                    {
                        buffer.push((
                            s,
                            pred,
                            BufferedObject::Literal {
                                value: std::mem::take(&mut child_text),
                                datatype,
                                language: None,
                            },
                        ));
                    }
                    if depth == subj_depth {
                        subject = None;
                    }
                    depth = depth.saturating_sub(1);
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    // A mid-document parse failure must be a loud error —
                    // breaking silently returned a partial/empty ontology
                    // that looked consistent (W3C baseline defect).
                    return Err(Error::xml_parsing(format!("RDF/XML parsing failed: {e}")));
                }
                _ => {}
            }
            buf.clear();
        }

        // F-04: rebuild the reified negative property assertions from the groups.
        rebuild_negative_assertion_groups(buffer, ontology)?;

        Ok(())
    }

    /// Resolve a prefixed XML element name to its full IRI.
    fn resolve_element_iri(&self, element_name: &str) -> String {
        if let Some(colon) = element_name.find(':') {
            let prefix = &element_name[..colon];
            let local = &element_name[colon + 1..];
            match prefix {
                "rdf" => format!("http://www.w3.org/1999/02/22-rdf-syntax-ns#{local}"),
                "rdfs" => format!("http://www.w3.org/2000/01/rdf-schema#{local}"),
                "owl" => format!("http://www.w3.org/2002/07/owl#{local}"),
                "xsd" => format!("http://www.w3.org/2001/XMLSchema#{local}"),
                _ => element_name.to_string(),
            }
        } else {
            element_name.to_string()
        }
    }

    /// Resolve a qualified XML name (`prefix:local`, or a bare `local` against
    /// the default namespace) to its full IRI using the document's `xmlns`
    /// declarations, falling back to the well-known RDF prefixes.
    ///
    /// Strict: an unbound prefix / missing default namespace is an error, so a
    /// reified triple never ends up with a half-expanded predicate.
    fn resolve_qname(&self, name: &str, prefixes: &HashMap<String, String>) -> Result<String> {
        match name.split_once(':') {
            Some((prefix, local)) => {
                if let Some(ns) = prefixes.get(prefix) {
                    return Ok(format!("{ns}{local}"));
                }
                match prefix {
                    "rdf" | "rdfs" | "owl" | "xsd" => Ok(self.resolve_element_iri(name)),
                    _ => Err(Error::xml_parsing(format!(
                        "unbound namespace prefix '{prefix}' in <{name}>"
                    ))),
                }
            }
            None => match prefixes.get("") {
                Some(ns) => Ok(format!("{ns}{name}")),
                None => Err(Error::xml_parsing(format!(
                    "unbound default namespace on <{name}>"
                ))),
            },
        }
    }

    /// The object term of a resource-valued property element:
    /// `rdf:resource` → IRI, `rdf:nodeID` → blank node.
    fn object_from_attrs(&self, attrs: &HashMap<String, String>) -> Option<RdfTerm> {
        if let Some(resource) = attrs.get("rdf:resource") {
            return match url::Url::parse(&self.resolve_uri(resource)) {
                Ok(url) => Some(RdfTerm::Iri(url)),
                Err(_) => None,
            };
        }
        if let Some(node_id) = attrs.get("rdf:nodeID") {
            return Some(RdfTerm::BlankNode(format!("_:{node_id}")));
        }
        None
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Legacy regex-based extraction functions (kept for compatibility)
    // ══════════════════════════════════════════════════════════════════════════

    /// Extract subclass axioms
    #[allow(dead_code)]
    fn extract_subclass_axioms(&self, content: &str, _ontology: &mut Ontology) -> Result<()> {
        // Look for rdfs:subClassOf relationships
        let subclass_pattern = r#"<rdfs:subClassOf rdf:resource="([^"]+)""#;

        if let Ok(regex) = regex::Regex::new(subclass_pattern) {
            for caps in regex.captures_iter(content) {
                if let Some(superclass_iri) = caps.get(1) {
                    // We would need more context to get the subclass IRI
                    // This is a simplified extraction
                    log::debug!(
                        "Found subclass relationship to: {}",
                        superclass_iri.as_str()
                    );
                }
            }
        }

        Ok(())
    }

    /// Extract property assertions
    #[allow(dead_code)]
    fn extract_property_assertions(&self, _content: &str, _ontology: &mut Ontology) -> Result<()> {
        // This would involve more complex parsing to extract property assertions
        // from the RDF/XML structure
        Ok(())
    }

    /// Extract reification patterns and rdf:reifies
    fn extract_reifications(&self, content: &str, ontology: &mut Ontology) -> Result<()> {
        // Check for strict RDF 1.1 mode - reject RDF 1.2 features
        if self.config.strict_rdf11_mode && content.contains("rdf:reifies") {
            return Err(Error::ontology_parsing(
                "RDF 1.2 rdf:reifies not allowed in strict RDF 1.1 mode".to_string(),
            ));
        }

        // Detect rdf:reifies (RDF 1.2)
        let has_rdf_reifies = content.contains("rdf:reifies");

        // Detect standard reification patterns (RDF 1.1)
        let has_reification = content.contains("rdf:Statement")
            || (content.contains("rdf:subject")
                && content.contains("rdf:predicate")
                && content.contains("rdf:object"));

        // Determine which mode to use
        let reification_mode = match self.config.reification_mode {
            ReificationMode::Preserve => ReificationMode::Preserve,
            ReificationMode::ConvertToQuotedTriples => ReificationMode::ConvertToQuotedTriples,
            ReificationMode::Auto => {
                // Auto-detect based on document content
                if has_rdf_reifies {
                    ReificationMode::ConvertToQuotedTriples
                } else {
                    ReificationMode::Preserve
                }
            }
        };

        // Parse rdf:reifies if present and enabled
        if has_rdf_reifies && self.config.parse_rdf_reifies {
            let reified_triples = self.extract_rdf_reifies(content)?;

            // Store reified triples in ontology RDF graph
            let graph = ontology.get_or_create_rdf_graph();
            for (reifier_id, triple) in reified_triples {
                // Create a reifier RdfTerm from the reifier_id string
                let reifier_term = if reifier_id.starts_with("_:") {
                    crate::semantics::RdfTerm::BlankNode(reifier_id)
                } else {
                    match url::Url::parse(&reifier_id) {
                        Ok(url) => crate::semantics::RdfTerm::Iri(url),
                        Err(_) => crate::semantics::RdfTerm::BlankNode(format!("_:{reifier_id}")),
                    }
                };

                // Add `reifier rdf:reifies <<s p o>>` using the RDF 1.2 API
                graph.add_reifying_triple(reifier_term, triple);
            }
        }

        // Parse standard reification patterns if present
        if has_reification {
            let reifications = self.extract_rdf11_reifications(content)?;

            match reification_mode {
                ReificationMode::ConvertToQuotedTriples => {
                    // Convert RDF 1.1 reification to quoted triples
                    let graph = ontology.get_or_create_rdf_graph();

                    for (stmt_id, triple) in reifications {
                        // Create a quoted triple for RDF-star representation
                        let quoted_triple =
                            crate::semantics::RdfTerm::QuotedTriple(Box::new(triple.clone()));

                        // Store the original triple in the graph
                        graph.add_triple(triple);

                        // Store association between reification ID and quoted triple
                        // This can be used later for querying
                        // Create a meta-triple linking the statement ID to the quoted triple
                        // Create a unique IRI for this statement node
                        let stmt_iri = crate::semantics::RdfTerm::Iri(
                            url::Url::parse(&format!("http://example.org/stmt/{stmt_id}"))
                                .map_err(|e| {
                                    crate::Error::ontology_parsing(format!(
                                        "Invalid statement IRI for stmt '{stmt_id}': {e}"
                                    ))
                                })?,
                        );
                        let reifies_pred = crate::semantics::RdfTerm::Iri(RDF_REIFIES.clone());

                        let meta_triple = crate::semantics::Triple {
                            subject: stmt_iri,
                            predicate: reifies_pred,
                            object: quoted_triple,
                        };
                        graph.add_triple(meta_triple);
                    }
                }
                ReificationMode::Preserve => {
                    // Keep RDF 1.1 reification as-is in the graph
                    let graph = ontology.get_or_create_rdf_graph();

                    for (stmt_id, triple) in reifications {
                        // Store the reification pattern as separate triples
                        let stmt_iri = crate::semantics::RdfTerm::Iri(
                            url::Url::parse(&format!("http://example.org/stmt/{stmt_id}"))
                                .map_err(|e| {
                                    crate::Error::ontology_parsing(format!(
                                        "Invalid statement IRI for stmt '{stmt_id}': {e}"
                                    ))
                                })?,
                        );

                        // rdf:type rdf:Statement
                        graph.add_triple(crate::semantics::Triple {
                            subject: stmt_iri.clone(),
                            predicate: crate::semantics::RdfTerm::Iri(RDF_TYPE.clone()),
                            object: crate::semantics::RdfTerm::Iri(RDF_STATEMENT.clone()),
                        });

                        // rdf:subject
                        graph.add_triple(crate::semantics::Triple {
                            subject: stmt_iri.clone(),
                            predicate: crate::semantics::RdfTerm::Iri(RDF_SUBJECT.clone()),
                            object: triple.subject.clone(),
                        });

                        // rdf:predicate
                        graph.add_triple(crate::semantics::Triple {
                            subject: stmt_iri.clone(),
                            predicate: crate::semantics::RdfTerm::Iri(RDF_PREDICATE.clone()),
                            object: triple.predicate.clone(),
                        });

                        // rdf:object
                        graph.add_triple(crate::semantics::Triple {
                            subject: stmt_iri,
                            predicate: crate::semantics::RdfTerm::Iri(RDF_OBJECT.clone()),
                            object: triple.object.clone(),
                        });
                    }
                }
                ReificationMode::Auto => {
                    // This case should already be handled above in mode selection
                    return Err(crate::Error::ontology_parsing(
                        "Auto reification mode should have been resolved before this point"
                            .to_string(),
                    ));
                }
            }
        }

        Ok(())
    }

    /// Extract `rdf:reifies` reifying triples (RDF 1.2).
    ///
    /// Implements the RDF 1.2 XML mapping (W3C *RDF 1.2 XML Syntax* § 2.19
    /// "Triple Terms: `rdf:parseType=\"Triple\"`"): a reifying triple is written
    /// as a property element `rdf:reifies` carrying `rdf:parseType="Triple"`,
    /// whose content encodes exactly ONE triple — an inner resource element
    /// (the reified triple's subject) with a single property child (predicate
    /// + object):
    ///
    /// ```xml
    /// <rdf:Description rdf:about="R">
    ///   <rdf:reifies rdf:parseType="Triple">
    ///     <rdf:Description rdf:about="S">
    ///       <ex:p rdf:resource="O"/>
    ///     </rdf:Description>
    ///   </rdf:reifies>
    /// </rdf:Description>
    /// ```
    ///
    /// Returns (`reifier`, `<<s p o>>`) pairs, where `reifier` is a full IRI or
    /// a `_:blank` identifier — exactly what the caller feeds to
    /// [`RdfGraph::add_reifying_triple`].  Any other `rdf:reifies` shape (e.g.
    /// the pre-candidate `rdf:reifies rdf:resource="…"` form) is a loud error
    /// instead of a silent drop.
    fn extract_rdf_reifies(&self, content: &str) -> Result<Vec<(String, RdfTriple)>> {
        use quick_xml::Reader;
        use quick_xml::events::Event;

        // Prefix map from the document's xmlns declarations — reified triples
        // may use any prefix (the legacy `resolve_element_iri` helper only
        // knows rdf/rdfs/owl/xsd).
        let prefixes = collect_xml_namespaces(content);

        // Own the whole event stream once; the reifies sub-structure is much
        // easier to consume from a slice than from a stateful reader.
        let mut events: Vec<Event<'static>> = Vec::new();
        {
            let mut reader = Reader::from_str(content);
            reader.config_mut().trim_text(true);
            let mut buf = Vec::new();
            loop {
                match reader.read_event_into(&mut buf) {
                    Ok(Event::Eof) => break,
                    Ok(event) => events.push(event.into_owned()),
                    Err(e) => {
                        return Err(Error::xml_parsing(format!("RDF/XML parsing failed: {e}")));
                    }
                }
                buf.clear();
            }
        }

        let mut results = Vec::new();
        // Enclosing resource elements: (element depth, resource identifier).
        let mut resources: Vec<(usize, String)> = Vec::new();
        let mut depth: usize = 0;
        let mut i = 0;
        while i < events.len() {
            match &events[i] {
                Event::Start(e) => {
                    depth += 1;
                    let name = e.name().as_ref().to_string();
                    let mut attrs = HashMap::new();
                    for attr in e.attributes().flatten() {
                        attrs.insert(attr.key.as_ref().to_string(), attr.value.to_string());
                    }
                    if let Some(resource) = self.extract_resource_iri(&attrs) {
                        resources.push((depth, resource));
                    }
                    // Non-erroring check: an unresolvable name elsewhere in
                    // the document must not fail reification extraction (the
                    // strict resolution happens for the reified triple itself).
                    let is_reifies = self
                        .resolve_qname(&name, &prefixes)
                        .is_ok_and(|resolved| resolved == RDF_REIFIES.as_str());
                    if is_reifies {
                        let reifier =
                            resources.last().map(|(_, r)| r.clone()).ok_or_else(|| {
                                Error::xml_parsing(
                                    "rdf:reifies must appear inside a resource element \
                                     (the reifier)",
                                )
                            })?;
                        match attrs.get("rdf:parseType").map(String::as_str) {
                            Some("Triple") => {
                                let (triple, next) =
                                    self.parse_triple_term(&events, i + 1, &prefixes)?;
                                results.push((reifier, triple));
                                // `next` is past `</rdf:reifies>`: undo the
                                // Start-depth increment (its End was consumed
                                // by the sub-parse) and resume there.
                                i = next;
                                depth -= 1;
                                continue;
                            }
                            other => {
                                return Err(Error::xml_parsing(format!(
                                    "unsupported rdf:reifies form ({}) — RDF 1.2 defines only \
                                     rdf:reifies with rdf:parseType=\"Triple\"",
                                    other.map_or_else(
                                        || "no rdf:parseType".to_string(),
                                        |v| format!("rdf:parseType=\"{v}\"")
                                    )
                                )));
                            }
                        }
                    }
                }
                Event::Empty(e) => {
                    // A self-closing `<rdf:reifies …/>` cannot encode a triple
                    // term — every shape of it is unsupported, so fail loudly
                    // instead of dropping the statement (the pre-candidate
                    // `rdf:reifies rdf:resource="…"` form lands here too).
                    let name = e.name().as_ref().to_string();
                    if self
                        .resolve_qname(&name, &prefixes)
                        .is_ok_and(|resolved| resolved == RDF_REIFIES.as_str())
                    {
                        return Err(Error::xml_parsing(
                            "unsupported rdf:reifies form — RDF 1.2 defines only \
                             rdf:reifies with rdf:parseType=\"Triple\"",
                        ));
                    }
                }
                Event::End(_) => {
                    if let Some((d, _)) = resources.last()
                        && *d == depth
                    {
                        resources.pop();
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
            i += 1;
        }

        Ok(results)
    }

    /// Consume the content of an `rdf:reifies rdf:parseType="Triple"` element:
    /// exactly one triple — inner resource element (subject) + one property
    /// element (predicate + object).  Returns the triple and the index just
    /// past the element's `</rdf:reifies>` End event.
    fn parse_triple_term(
        &self,
        events: &[quick_xml::events::Event<'static>],
        start: usize,
        prefixes: &HashMap<String, String>,
    ) -> Result<(RdfTriple, usize)> {
        use quick_xml::events::Event;

        let single = || {
            Error::xml_parsing(
                "rdf:parseType=\"Triple\" must encode exactly one triple \
                 (one resource element with a single property child)",
            )
        };
        let attr_map = |e: &quick_xml::events::BytesStart<'_>| {
            let mut attrs = HashMap::new();
            for attr in e.attributes().flatten() {
                attrs.insert(attr.key.as_ref().to_string(), attr.value.to_string());
            }
            attrs
        };

        // ── Inner subject: a resource element (`rdf:Description` or typed node).
        let mut j = start;
        let subject_str = match events.get(j) {
            Some(Event::Start(e)) => {
                let attrs = attr_map(e);
                self.extract_resource_iri(&attrs).ok_or_else(|| {
                    Error::xml_parsing(
                        "the resource inside rdf:parseType=\"Triple\" needs rdf:about \
                         or rdf:nodeID",
                    )
                })?
            }
            _ => return Err(single()),
        };
        j += 1;

        // ── Exactly one property element (predicate + object).
        let (predicate_str, object, property_has_end) = match events.get(j) {
            Some(Event::Empty(e)) => {
                let attrs = attr_map(e);
                let name = e.name().as_ref().to_string();
                let object = self.object_from_attrs(&attrs).ok_or_else(|| {
                    Error::xml_parsing(
                        "property inside rdf:parseType=\"Triple\" needs rdf:resource \
                         or rdf:nodeID when written as an empty element",
                    )
                })?;
                j += 1;
                (name, object, false)
            }
            Some(Event::Start(e)) => {
                let attrs = attr_map(e);
                let name = e.name().as_ref().to_string();
                if let Some(object) = self.object_from_attrs(&attrs) {
                    // `<p rdf:resource="…">` … `</p>` form.
                    j += 1;
                    (name, object, true)
                } else {
                    if attrs.contains_key("rdf:parseType") {
                        return Err(Error::xml_parsing(
                            "nested parseType content inside rdf:parseType=\"Triple\" \
                             is not supported",
                        ));
                    }
                    // Literal object: one Text event, then `</p>`.
                    j += 1;
                    let value = match events.get(j) {
                        Some(Event::Text(t)) => {
                            let text = t
                                .xml_content(quick_xml::XmlVersion::Explicit1_0)
                                .into_owned();
                            j += 1;
                            text
                        }
                        // Empty literal `<p></p>` (trim_text drops empty text).
                        Some(Event::End(_)) => String::new(),
                        _ => return Err(single()),
                    };
                    let language = attrs.get("xml:lang").cloned();
                    let datatype = match attrs.get("rdf:datatype") {
                        Some(dt) => Some(url::Url::parse(&self.resolve_uri(dt)).map_err(|e| {
                            Error::xml_parsing(format!("Invalid datatype IRI: {e}"))
                        })?),
                        None => None,
                    };
                    (
                        name,
                        RdfTerm::Literal {
                            value,
                            datatype,
                            language,
                            direction: None,
                        },
                        true,
                    )
                }
            }
            _ => return Err(single()),
        };
        // Close `</property>` when it was written in Start/End form.
        if property_has_end {
            if !matches!(events.get(j), Some(Event::End(_))) {
                return Err(single());
            }
            j += 1;
        }
        // `</inner subject>`
        if !matches!(events.get(j), Some(Event::End(_))) {
            return Err(single());
        }
        j += 1;
        // `</rdf:reifies>`
        if !matches!(events.get(j), Some(Event::End(_))) {
            return Err(single());
        }
        j += 1;

        let subject = term_from_resource(&subject_str)?;
        let predicate = self.resolve_qname(&predicate_str, prefixes).and_then(|p| {
            url::Url::parse(&p)
                .map(RdfTerm::Iri)
                .map_err(|e| Error::xml_parsing(format!("Invalid predicate IRI '{p}': {e}")))
        })?;

        Ok((
            RdfTriple {
                subject,
                predicate,
                object,
            },
            j,
        ))
    }

    /// Extract RDF 1.1 reification patterns
    /// Returns a map of statement ID to triple
    fn extract_rdf11_reifications(&self, content: &str) -> Result<HashMap<String, RdfTriple>> {
        let mut reifications: HashMap<String, HashMap<String, String>> = HashMap::new();

        // Pattern: <rdf:Statement rdf:about="#stmt1">
        //            <rdf:subject rdf:resource="..."/>
        //            <rdf:predicate rdf:resource="..."/>
        //            <rdf:object rdf:resource="..."/>
        //          </rdf:Statement>

        // Extract Statement elements
        if let Ok(stmt_regex) = regex::Regex::new(r#"<rdf:Statement[^>]*rdf:about="([^"]+)"[^>]*>"#)
        {
            for stmt_caps in stmt_regex.captures_iter(content) {
                if let Some(stmt_id) = stmt_caps.get(1) {
                    let stmt_id_str = stmt_id.as_str().to_string();
                    reifications.entry(stmt_id_str).or_default();
                }
            }
        }

        // Extract subject, predicate, object for each statement
        if let Ok(subj_regex) = regex::Regex::new(r#"<rdf:subject rdf:resource="([^"]+)""#) {
            for caps in subj_regex.captures_iter(content) {
                if let Some(subject) = caps.get(1) {
                    // Find which statement this belongs to (simplified approach)
                    // In real implementation, would need to track XML nesting
                    for reif in reifications.values_mut() {
                        if !reif.contains_key("subject") {
                            reif.insert("subject".to_string(), subject.as_str().to_string());
                            break;
                        }
                    }
                }
            }
        }

        if let Ok(pred_regex) = regex::Regex::new(r#"<rdf:predicate rdf:resource="([^"]+)""#) {
            for caps in pred_regex.captures_iter(content) {
                if let Some(predicate) = caps.get(1) {
                    for reif in reifications.values_mut() {
                        if reif.contains_key("subject") && !reif.contains_key("predicate") {
                            reif.insert("predicate".to_string(), predicate.as_str().to_string());
                            break;
                        }
                    }
                }
            }
        }

        if let Ok(obj_regex) = regex::Regex::new(r#"<rdf:object rdf:resource="([^"]+)""#) {
            for caps in obj_regex.captures_iter(content) {
                if let Some(object) = caps.get(1) {
                    for reif in reifications.values_mut() {
                        if reif.contains_key("predicate") && !reif.contains_key("object") {
                            reif.insert("object".to_string(), object.as_str().to_string());
                            break;
                        }
                    }
                }
            }
        }

        // Convert to RdfTriple
        let mut result = HashMap::new();
        for (stmt_id, components) in reifications {
            if let (Some(subject), Some(predicate), Some(object)) = (
                components.get("subject"),
                components.get("predicate"),
                components.get("object"),
            ) {
                // Parse URIs into RdfTerms
                let subject_term = if let Ok(url) = url::Url::parse(subject) {
                    RdfTerm::Iri(url)
                } else if subject.starts_with("_:") {
                    RdfTerm::BlankNode(subject.clone())
                } else {
                    continue; // Skip invalid terms
                };

                let predicate_term = if let Ok(url) = url::Url::parse(predicate) {
                    RdfTerm::Iri(url)
                } else {
                    continue;
                };

                let object_term = if let Ok(url) = url::Url::parse(object) {
                    RdfTerm::Iri(url)
                } else if object.starts_with("_:") {
                    RdfTerm::BlankNode(object.clone())
                } else {
                    continue;
                };

                let triple = RdfTriple {
                    subject: subject_term,
                    predicate: predicate_term,
                    object: object_term,
                };

                result.insert(stmt_id, triple);
            }
        }

        Ok(result)
    }

    /// Validate XML structure
    ///
    /// Comment- and CDATA-aware (B3 follow-up): everything between
    /// `<!-- … -->` and `<![CDATA[ … ]]>` is void and must never reach the
    /// tag balancer — the byte-exact W3C `support011-A.rdf` copyright header
    /// contains `<http://www.w3.org/…>` (and `<a href=…>`), which the naive
    /// `<`-resetting scanner read as real tags and rejected with
    /// `Unclosed XML tags detected`. `<!DOCTYPE …>`/`<!ENTITY …>` fragments
    /// keep being ignored via the `!` prefix in [`Self::process_xml_tag`].
    fn validate_xml_structure(&self, content: &str) -> Result<()> {
        let chars: Vec<char> = content.chars().collect();
        let mut tag_stack = Vec::new();
        let mut i = 0;

        while i < chars.len() {
            if chars[i] != '<' {
                i += 1;
                continue;
            }

            // XML comment: <!-- … -->
            if i + 3 < chars.len()
                && chars[i + 1] == '!'
                && chars[i + 2] == '-'
                && chars[i + 3] == '-'
            {
                i += 4;
                while i + 2 < chars.len()
                    && !(chars[i] == '-' && chars[i + 1] == '-' && chars[i + 2] == '>')
                {
                    i += 1;
                }
                i = std::cmp::min(i + 3, chars.len());
                continue;
            }

            // CDATA section: <![CDATA[ … ]]>
            if i + 9 <= chars.len()
                && chars[i + 1..i + 9] == ['[', 'C', 'D', 'A', 'T', 'A', '[', '[']
            {
                i += 9;
                while i + 2 < chars.len()
                    && !(chars[i] == ']' && chars[i + 1] == ']' && chars[i + 2] == '>')
                {
                    i += 1;
                }
                i = std::cmp::min(i + 3, chars.len());
                continue;
            }

            // Ordinary tag: read up to the first '>' (raw '<' inside a tag
            // is malformed XML and is not supported by this balancer).
            let start = i + 1;
            let mut j = start;
            while j < chars.len() && chars[j] != '>' {
                j += 1;
            }
            if j >= chars.len() {
                break; // unterminated trailing markup — reported by the stack check
            }
            let tag_content: String = chars[start..j].iter().collect();
            self.process_xml_tag(&tag_content, &mut tag_stack)?;
            i = j + 1;
        }

        if !tag_stack.is_empty() {
            return Err(Error::xml_parsing("Unclosed XML tags detected".to_string()));
        }

        Ok(())
    }

    /// Process an XML tag during validation
    fn process_xml_tag(&self, tag_content: &str, tag_stack: &mut Vec<String>) -> Result<()> {
        let tag_content = tag_content.trim();

        if tag_content.is_empty() {
            return Ok(());
        }

        if let Some(stripped) = tag_content.strip_prefix('/') {
            // Closing tag
            let tag_name = stripped.split_whitespace().next().unwrap_or("");
            if let Some(last_tag) = tag_stack.pop() {
                if last_tag != tag_name {
                    return Err(Error::xml_parsing(format!(
                        "Mismatched XML tags: expected {last_tag}, found {tag_name}"
                    )));
                }
            } else {
                return Err(Error::xml_parsing(format!(
                    "Unexpected closing tag: {tag_name}"
                )));
            }
        } else if tag_content.ends_with('/') {
            // Self-closing tag - no action needed
        } else if tag_content.starts_with('?') {
            // XML declaration - no action needed
        } else if tag_content.starts_with('!') {
            // Comment or DTD - no action needed
        } else {
            // Opening tag
            let tag_name = tag_content
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string();
            if !tag_name.is_empty() {
                tag_stack.push(tag_name);
            }
        }

        Ok(())
    }
}

impl Default for RdfXmlParser {
    fn default() -> Self {
        Self::new()
    }
}

/// RDF/XML Serializer
#[derive(Debug, Clone)]
pub struct RdfXmlSerializer {}

impl RdfXmlSerializer {
    /// Create a new RDF/XML serializer
    #[must_use]
    pub fn new() -> Self {
        Self {}
    }
}

impl Default for RdfXmlSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl OntologySerializer for RdfXmlSerializer {
    /// Serialize an ontology to RDF/XML using the shared OWL→RDF mapping and
    /// the oxrdfxml writer (F-14).
    ///
    /// The previous bespoke emitter dropped blank-node *objects*
    /// (restrictions, RDF lists), wrote blank-node subjects as
    /// `rdf:about="#…"` and rendered custom predicates as unqualified
    /// element names — none of which re-parse correctly. Serializing the
    /// shared triple set with oxrdfxml gives `rdf:nodeID`, proper namespace
    /// declarations, escaping and correct literals for every construct the
    /// mapper can express.
    fn serialize(&self, ontology: &Ontology) -> std::result::Result<String, Error> {
        use crate::semantics::owl_rdf_mapping::ontology_to_triples;
        use oxrdf::TripleRef;

        let triples = ontology_to_triples(ontology)?;
        let serializer =
            oxrdfio::RdfSerializer::from_format(oxrdfio::RdfFormat::RdfXml).for_writer(Vec::new());
        let mut writer = serializer;
        for triple in &triples {
            let ox_triple = shared_triple_to_oxrdf(triple)?;
            writer
                .serialize_triple(TripleRef::from(&ox_triple))
                .map_err(|e| Error::xml_parsing(format!("RDF/XML serialize: {e}")))?;
        }
        let bytes = writer
            .finish()
            .map_err(|e| Error::xml_parsing(format!("RDF/XML serialize: {e}")))?;
        let mut xml = String::from_utf8(bytes)
            .map_err(|e| Error::xml_parsing(format!("RDF/XML serialize: {e}")))?;

        // RDF 1.2: oxrdfio's triple-term support is gated behind its `rdf-12`
        // feature (disabled in this workspace), so the graph's reifying triples
        // (`reifier rdf:reifies <<s p o>>`) are appended by hand in the spec's
        // `rdf:parseType="Triple"` form (W3C RDF 1.2 XML Syntax § 2.19) — the
        // exact shape `extract_rdf_reifies` parses, making the RDF/XML
        // round trip lossless for `rdf:reifies`.
        if let Some(graph) = &ontology.rdf_graph {
            let mut extra = String::new();
            for triple in graph.triples() {
                if triple.predicate != RdfTerm::Iri(RDF_REIFIES.clone()) {
                    continue;
                }
                let RdfTerm::TripleTerm(term) = &triple.object else {
                    // RDF-star `QuotedTriple` objects use a different (star)
                    // syntax — not part of the RDF 1.2 reification mapping.
                    continue;
                };
                extra.push_str(&render_reifying_xml(&triple.subject, term)?);
            }
            if !extra.is_empty() {
                let idx = xml
                    .rfind("</rdf:RDF>")
                    .ok_or_else(|| Error::xml_parsing("RDF/XML: missing rdf:RDF end tag"))?;
                xml.insert_str(idx, &extra);
            }
        }
        Ok(xml)
    }
}

/// Escape XML text/attribute content (`&` first, then the markup characters).
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Split an IRI into an XML element namespace + local name using the classic
/// `#` / last-`/` split.  An IRI with no local part cannot be an element name
/// (a fundamental RDF/XML limitation) and is a loud error.
fn split_element_name(iri: &str) -> Result<(String, String)> {
    // The namespace keeps its separator: `ns + local` must re-expand to the
    // original IRI (`http://example.org/` + `name`, not `http://example.org`).
    let (ns, local) = if let Some((ns, local)) = iri.rsplit_once('#') {
        (format!("{ns}#"), local)
    } else if let Some((ns, local)) = iri.rsplit_once('/') {
        (format!("{ns}/"), local)
    } else {
        return Err(Error::xml_parsing(format!(
            "IRI '{iri}' has no local name part and cannot be written as an \
             RDF/XML element name"
        )));
    };
    if local.is_empty() {
        return Err(Error::xml_parsing(format!(
            "IRI '{iri}' has an empty local name and cannot be written as an \
             RDF/XML element name"
        )));
    }
    Ok((ns, local.to_string()))
}

/// `rdf:about="…"` / `rdf:nodeID="…"` for a resource term.
fn resource_attribute(attr: &str, term: &RdfTerm) -> Result<String> {
    match term {
        RdfTerm::Iri(url) => Ok(format!("{attr}=\"{}\"", xml_escape(url.as_str()))),
        RdfTerm::BlankNode(id) => {
            let id = id.strip_prefix("_:").unwrap_or(id);
            Ok(format!("rdf:nodeID=\"{}\"", xml_escape(id)))
        }
        other => Err(Error::xml_parsing(format!(
            "cannot write {other} as an RDF/XML resource"
        ))),
    }
}

/// Render one reifying triple (`reifier rdf:reifies <<s p o>>`) as an
/// `rdf:parseType="Triple"` property element — the exact shape
/// [`RdfXmlParser`]'s `extract_rdf_reifies` parses (RDF 1.2 § 2.19).
fn render_reifying_xml(reifier: &RdfTerm, term: &RdfTriple) -> Result<String> {
    let reifier_attr = resource_attribute("rdf:about", reifier)?;
    let subject_attr = resource_attribute("rdf:about", &term.subject)?;

    let predicate_iri = match &term.predicate {
        RdfTerm::Iri(url) => url.as_str().to_string(),
        other => {
            return Err(Error::xml_parsing(format!(
                "cannot write {other} as an RDF/XML predicate"
            )));
        }
    };
    let (pred_ns, pred_local) = split_element_name(&predicate_iri)?;
    let pred_open = format!(
        "<oxpred:{pred_local} xmlns:oxpred=\"{}\"",
        xml_escape(&pred_ns)
    );

    let object_element = match &term.object {
        RdfTerm::Iri(url) => format!(
            "{pred_open} rdf:resource=\"{}\"/>",
            xml_escape(url.as_str())
        ),
        RdfTerm::BlankNode(id) => {
            let id = id.strip_prefix("_:").unwrap_or(id);
            format!("{pred_open} rdf:nodeID=\"{}\"/>", xml_escape(id))
        }
        RdfTerm::Literal {
            value,
            datatype,
            language,
            ..
        } => {
            let mut open = pred_open;
            if let Some(lang) = language {
                open.push_str(&format!(" xml:lang=\"{}\"", xml_escape(lang)));
            }
            if let Some(dt) = datatype {
                open.push_str(&format!(" rdf:datatype=\"{}\"", xml_escape(dt.as_str())));
            }
            open.push('>');
            format!("{open}{}</oxpred:{}>", xml_escape(value), pred_local)
        }
        other => {
            return Err(Error::xml_parsing(format!(
                "cannot write {other} as an RDF/XML object"
            )));
        }
    };

    Ok(format!(
        "  <rdf:Description {reifier_attr}>\n\
         \x20   <rdf:reifies rdf:parseType=\"Triple\">\n\
         \x20     <rdf:Description {subject_attr}>\n\
         \x20       {object_element}\n\
         \x20     </rdf:Description>\n\
         \x20   </rdf:reifies>\n\
         \x20 </rdf:Description>\n"
    ))
}

/// Collect the document's `xmlns` declarations into a prefix → namespace map
/// (`""` = default namespace).  A second, lenient pass: extraction failures
/// here degrade to the well-known-prefix fallback rather than an error.
fn collect_xml_namespaces(content: &str) -> HashMap<String, String> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut map = HashMap::new();
    let mut reader = Reader::from_str(content);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                for attr in e.attributes().flatten() {
                    let key = attr.key.as_ref();
                    if let Some(prefix) = key.strip_prefix("xmlns:") {
                        map.insert(prefix.to_string(), attr.value.to_string());
                    } else if key == "xmlns" {
                        map.insert(String::new(), attr.value.to_string());
                    }
                }
            }
            _ => {}
        }
        buf.clear();
    }
    map
}

/// Turn a resource identifier (`IRI`, `_:blank`, or a resolvable relative
/// reference) into an [`RdfTerm`] using this file's convention: blank-node
/// strings keep their `_: ` prefix (same as the RDF 1.1 reification path).
fn term_from_resource(resource: &str) -> Result<RdfTerm> {
    if resource.starts_with("_:") {
        return Ok(RdfTerm::BlankNode(resource.to_string()));
    }
    url::Url::parse(resource)
        .map(RdfTerm::Iri)
        .map_err(|e| Error::xml_parsing(format!("Invalid resource IRI '{resource}': {e}")))
}

/// Convert a shared RDF term triple into its oxrdf representation.
pub(crate) fn shared_triple_to_oxrdf(t: &crate::semantics::Triple) -> Result<oxrdf::Triple> {
    use crate::semantics::RdfTerm;
    use oxrdf::{BlankNode, Literal as OxLiteral, NamedNode};

    let subject = match &t.subject {
        RdfTerm::Iri(url) => oxrdf::NamedOrBlankNode::NamedNode(
            NamedNode::new(url.as_str())
                .map_err(|e| Error::xml_parsing(format!("subject IRI: {e}")))?,
        ),
        RdfTerm::BlankNode(id) => oxrdf::NamedOrBlankNode::BlankNode(
            BlankNode::new(id.as_str())
                .map_err(|e| Error::xml_parsing(format!("subject blank node: {e}")))?,
        ),
        other => {
            return Err(Error::xml_parsing(format!(
                "unsupported subject term: {other}"
            )));
        }
    };
    let predicate = match &t.predicate {
        RdfTerm::Iri(url) => NamedNode::new(url.as_str())
            .map_err(|e| Error::xml_parsing(format!("predicate IRI: {e}")))?,
        other => {
            return Err(Error::xml_parsing(format!(
                "unsupported predicate term: {other}"
            )));
        }
    };
    let object = match &t.object {
        RdfTerm::Iri(url) => oxrdf::Term::NamedNode(
            NamedNode::new(url.as_str())
                .map_err(|e| Error::xml_parsing(format!("object IRI: {e}")))?,
        ),
        RdfTerm::BlankNode(id) => oxrdf::Term::BlankNode(
            BlankNode::new(id.as_str())
                .map_err(|e| Error::xml_parsing(format!("object blank node: {e}")))?,
        ),
        RdfTerm::Literal {
            value,
            datatype,
            language,
            ..
        } => {
            let lit = if let Some(lang) = language {
                OxLiteral::new_language_tagged_literal(value.as_str(), lang.as_str())
                    .map_err(|e| Error::xml_parsing(format!("language tag: {e}")))?
            } else if let Some(dt) = datatype {
                let node = NamedNode::new(dt.as_str())
                    .map_err(|e| Error::xml_parsing(format!("literal datatype: {e}")))?;
                OxLiteral::new_typed_literal(value.as_str(), node)
            } else {
                OxLiteral::new_simple_literal(value.as_str())
            };
            oxrdf::Term::Literal(lit)
        }
        other => {
            return Err(Error::xml_parsing(format!(
                "unsupported object term: {other}"
            )));
        }
    };
    Ok(oxrdf::Triple {
        subject,
        predicate,
        object,
    })
}

/// Convert an oxrdf subject (IRI or blank node) into the shared RDF term.
pub(crate) fn ox_subject_to_term(
    subject: &oxrdf::NamedOrBlankNode,
) -> Result<crate::semantics::RdfTerm> {
    match subject {
        oxrdf::NamedOrBlankNode::NamedNode(node) => ox_node_to_term(node),
        oxrdf::NamedOrBlankNode::BlankNode(bnode) => Ok(crate::semantics::RdfTerm::BlankNode(
            bnode.as_str().to_string(),
        )),
    }
}

/// Convert an oxrdf named node into the shared RDF term.
pub(crate) fn ox_node_to_term(node: &oxrdf::NamedNode) -> Result<crate::semantics::RdfTerm> {
    url::Url::parse(node.as_str())
        .map(crate::semantics::RdfTerm::Iri)
        .map_err(|e| Error::ParseError(format!("RDF/XML: invalid IRI '{}': {e}", node.as_str())))
}

/// Convert an oxrdf term into the shared RDF term (literals keep their
/// language tag; the model stores `language` without `rdf:langString`).
pub(crate) fn ox_term_to_term(term: &oxrdf::Term) -> Result<crate::semantics::RdfTerm> {
    use oxrdf::Literal as OxLiteral;
    match term {
        oxrdf::Term::NamedNode(node) => ox_node_to_term(node),
        oxrdf::Term::BlankNode(bnode) => Ok(crate::semantics::RdfTerm::BlankNode(
            bnode.as_str().to_string(),
        )),
        oxrdf::Term::Literal(lit) => {
            let language = OxLiteral::language(lit).map(str::to_owned);
            let datatype = if language.is_some() {
                None
            } else {
                Some(url::Url::parse(lit.datatype().as_str()).map_err(|e| {
                    Error::ParseError(format!("RDF/XML: invalid literal datatype: {e}"))
                })?)
            };
            Ok(crate::semantics::RdfTerm::Literal {
                value: lit.value().to_owned(),
                datatype,
                language,
                direction: None,
            })
        }
    }
}

/// Parse RDF/XML from string content using default parser
pub fn parse(content: &str) -> Result<Ontology> {
    let parser = RdfXmlParser::new();
    parser.parse_string(content)
}

/// Parse RDF/XML from file
pub fn parse_file<P: AsRef<Path>>(path: P) -> Result<Ontology> {
    let file = File::open(path).map_err(|e| Error::io(format!("Failed to open file: {e}")))?;

    let mut reader = BufReader::new(file);
    let mut content = String::new();
    reader
        .read_to_string(&mut content)
        .map_err(|e| Error::io(format!("Failed to read file: {e}")))?;

    parse(&content)
}

/// Save ontology to RDF/XML file
pub fn save_file<P: AsRef<Path>>(ontology: &Ontology, path: P) -> Result<()> {
    let serializer = RdfXmlSerializer::new();
    serializer.serialize_to_file(ontology, path.as_ref())
}

/// Serialize an axiom to RDF/XML format
#[allow(dead_code)]
fn serialize_axiom_to_rdf_xml<W: Write>(
    writer: &mut W,
    axiom: &crate::ontology::axioms::Axiom,
) -> Result<()> {
    use crate::ontology::axioms::Axiom;

    match axiom {
        Axiom::SubClassOf(sub_axiom) => {
            writeln!(
                writer,
                "  <!-- SubClassOf: {} rdfs:subClassOf {} -->",
                sub_axiom.subclass, sub_axiom.superclass
            )?;
            writeln!(
                writer,
                "  <rdf:Description rdf:about=\"{}\">",
                sub_axiom.subclass
            )?;
            writeln!(
                writer,
                "    <rdfs:subClassOf rdf:resource=\"{}\" />",
                sub_axiom.superclass
            )?;
            writeln!(writer, "  </rdf:Description>")?;
        }
        Axiom::ClassAssertion(class_axiom) => {
            if let crate::ontology::Individual::Named(named) = &class_axiom.individual {
                writeln!(
                    writer,
                    "  <!-- ClassAssertion: {} rdf:type {} -->",
                    named.iri, class_axiom.class
                )?;
                writeln!(writer, "  <rdf:Description rdf:about=\"{}\">", named.iri)?;
                writeln!(
                    writer,
                    "    <rdf:type rdf:resource=\"{}\" />",
                    class_axiom.class
                )?;
                writeln!(writer, "  </rdf:Description>")?;
            }
        }
        Axiom::ObjectPropertyAssertion(prop_axiom) => {
            if let (
                crate::ontology::Individual::Named(subj),
                crate::ontology::Individual::Named(obj),
            ) = (&prop_axiom.source, &prop_axiom.target)
            {
                writeln!(writer, "  <!-- ObjectPropertyAssertion -->")?;
                writeln!(writer, "  <rdf:Description rdf:about=\"{}\">", subj.iri)?;
                writeln!(
                    writer,
                    "    <{} rdf:resource=\"{}\" />",
                    prop_axiom.property, obj.iri
                )?;
                writeln!(writer, "  </rdf:Description>")?;
            }
        }
        _ => {
            // For other axiom types, add a comment for now
            writeln!(
                writer,
                "  <!-- Axiom serialized via shared OWL-to-RDF mapping module -->"
            )?;
        }
    }
    Ok(())
}

/// Process a single RDF triple (subject, predicate, object) into an OWL axiom.
///
/// Delegates to the shared RDF→OWL mapping in [`super::rdf_to_owl`]
/// (the same mapping the Turtle parser and the JSON-LD parser use) so the
/// three RDF syntaxes cannot drift apart.  This used to be a second,
/// simplified copy of Turtle's `process_enhanced_triple`.
fn process_owl_triple_inline(
    ontology: &mut crate::ontology::Ontology,
    subject: &str,
    predicate: &str,
    object: &str,
) -> Result<()> {
    super::rdf_to_owl::process_triple(ontology, subject, predicate, object)
}

/// Object of a buffered extracted triple (F-04): IRIs stay plain strings, literals
/// keep their parts so no lexical re-parsing is needed.
#[derive(Debug, Clone)]
enum BufferedObject {
    Iri(String),
    Literal {
        value: String,
        datatype: Option<String>,
        language: Option<String>,
    },
}

/// Rebuild reified `owl:NegativePropertyAssertion` groups from the buffered triples
/// (F-04).
///
/// Each group that carries the `rdf:type owl:NegativePropertyAssertion` anchor is
/// converted to real RDF terms and handed to the shared
/// [`super::rdf_to_owl::map_rdf_triples`] mapper, which owns the pattern
/// reconstruction (one implementation for every RDF syntax). Groups without the
/// anchor are ignored — their triples were already processed inline by
/// `extract_rdf_triples`.
fn rebuild_negative_assertion_groups(
    buffer: Vec<(String, String, BufferedObject)>,
    ontology: &mut crate::ontology::Ontology,
) -> Result<()> {
    use crate::parsers::rdf_to_owl::{OWL_NEGATIVE_PROPERTY_ASSERTION, RDF_TYPE, map_rdf_triples};
    use crate::semantics::{RdfTerm, Triple as RdfTriple};
    use std::collections::HashMap;

    let mut groups: HashMap<String, Vec<(String, BufferedObject)>> = HashMap::new();
    for (subject, predicate, object) in buffer {
        groups.entry(subject).or_default().push((predicate, object));
    }

    for (subject, parts) in groups {
        let has_anchor = parts.iter().any(|(p, o)| {
            p == RDF_TYPE
                && matches!(
                    o,
                    BufferedObject::Iri(i) if i == OWL_NEGATIVE_PROPERTY_ASSERTION
                )
        });
        if !has_anchor {
            continue;
        }

        let parse_url = |iri: &str| {
            url::Url::parse(iri)
                .map_err(|e| Error::ParseError(format!("invalid IRI in reification `{iri}`: {e}")))
        };
        let to_term = |object: &BufferedObject| match object {
            BufferedObject::Iri(i) => parse_url(i).map(RdfTerm::Iri),
            BufferedObject::Literal {
                value,
                datatype,
                language,
            } => Ok(RdfTerm::Literal {
                value: value.clone(),
                datatype: match datatype {
                    Some(dt) => Some(parse_url(dt)?),
                    None => None,
                },
                language: language.clone(),
                direction: None,
            }),
        };

        let mut triples = Vec::with_capacity(parts.len());
        for (predicate, object) in &parts {
            triples.push(RdfTriple {
                subject: RdfTerm::BlankNode(subject.clone()),
                predicate: RdfTerm::Iri(parse_url(predicate)?),
                object: to_term(object)?,
            });
        }
        map_rdf_triples(&triples, ontology)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_rdf11_reification() {
        let content = r##"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Statement rdf:about="#stmt1">
    <rdf:subject rdf:resource="http://example.org/alice"/>
    <rdf:predicate rdf:resource="http://example.org/knows"/>
    <rdf:object rdf:resource="http://example.org/bob"/>
  </rdf:Statement>
  <rdf:Description rdf:about="#stmt1">
    <ex:certainty>high</ex:certainty>
  </rdf:Description>
</rdf:RDF>"##;

        let parser = RdfXmlParser::new();
        let result = parser.parse_string(content);
        assert!(result.is_ok());
    }

    #[test]
    fn test_convert_reification_to_quoted_triples() {
        let content = r##"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Statement rdf:about="#stmt1">
    <rdf:subject rdf:resource="http://example.org/alice"/>
    <rdf:predicate rdf:resource="http://example.org/knows"/>
    <rdf:object rdf:resource="http://example.org/bob"/>
  </rdf:Statement>
</rdf:RDF>"##;

        let config = RdfXmlParserConfig {
            reification_mode: ReificationMode::ConvertToQuotedTriples,
            ..Default::default()
        };
        let parser = RdfXmlParser::with_config(config);
        let result = parser.parse_string(content);
        assert!(result.is_ok());
    }

    #[test]
    fn test_preserve_reification_rdf11_mode() {
        let content = r##"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Statement rdf:about="#stmt1">
    <rdf:subject rdf:resource="http://example.org/alice"/>
    <rdf:predicate rdf:resource="http://example.org/knows"/>
    <rdf:object rdf:resource="http://example.org/bob"/>
  </rdf:Statement>
</rdf:RDF>"##;

        let config = RdfXmlParserConfig {
            rdf_version: RdfVersionMode::RDF11,
            reification_mode: ReificationMode::Preserve,
            ..Default::default()
        };
        let parser = RdfXmlParser::with_config(config);
        let result = parser.parse_string(content);
        assert!(result.is_ok());
    }

    #[test]
    fn test_strict_rdf11_rejects_rdf_reifies() {
        let content = r##"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="http://example.org/statement1">
    <rdf:reifies rdf:resource="#triple1"/>
  </rdf:Description>
</rdf:RDF>"##;

        let config = RdfXmlParserConfig {
            strict_rdf11_mode: true,
            ..Default::default()
        };
        let parser = RdfXmlParser::with_config(config);
        let result = parser.parse_string(content);
        assert!(result.is_err());
    }

    #[test]
    fn test_auto_detect_reification_mode() {
        let content = r##"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Statement rdf:about="#stmt1">
    <rdf:subject rdf:resource="http://example.org/s"/>
    <rdf:predicate rdf:resource="http://example.org/p"/>
    <rdf:object rdf:resource="http://example.org/o"/>
  </rdf:Statement>
</rdf:RDF>"##;

        let config = RdfXmlParserConfig {
            reification_mode: ReificationMode::Auto,
            ..Default::default()
        };
        let parser = RdfXmlParser::with_config(config);
        let result = parser.parse_string(content);
        assert!(result.is_ok());
    }

    #[test]
    fn test_extract_rdf11_reifications() {
        let content = r##"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Statement rdf:about="#stmt1">
    <rdf:subject rdf:resource="http://example.org/alice"/>
    <rdf:predicate rdf:resource="http://example.org/knows"/>
    <rdf:object rdf:resource="http://example.org/bob"/>
  </rdf:Statement>
</rdf:RDF>"##;

        let parser = RdfXmlParser::new();
        let reifications = parser.extract_rdf11_reifications(content);
        assert!(reifications.is_ok());
        let reifs = reifications.unwrap();
        assert!(!reifs.is_empty());
    }

    #[test]
    fn test_basic_rdf_xml_parsing() {
        let content = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#">
  <owl:Class rdf:about="http://example.org/Person"/>
</rdf:RDF>"#;

        let parser = RdfXmlParser::new();
        let result = parser.parse_string(content);
        assert!(result.is_ok());
    }
}
