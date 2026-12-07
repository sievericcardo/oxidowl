//! N-Triples Parser
//!
//! This module implements parsing of OWL 2 ontologies from N-Triples format.
//! Supports N-Triples-star for RDF-star quoted triples.

use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

use super::common::{OntologySerializer, SerializerConfig};
use crate::{
    Error, Result,
    ontology::Ontology,
    semantics::{IriValidationMode, RdfTerm, Triple as RdfTriple},
};

/// RDF version mode for N-Triples parsing
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RdfVersionMode {
    /// RDF 1.1 only - no RDF-star features
    RDF11,
    /// RDF 1.2 mode
    RDF12,
    /// RDF-star mode with quoted triples
    RDFStar,
    /// Auto-detect based on syntax
    Auto,
}

/// N-Triples Parser Configuration
#[derive(Debug, Clone)]
pub struct NTriplesConfig {
    /// RDF version mode
    pub rdf_version: RdfVersionMode,
    /// Enable RDF-star quoted triple parsing
    pub parse_rdf_star: bool,
    /// Strict RDF 1.1 mode - reject RDF-star syntax
    pub strict_rdf11_mode: bool,
    /// IRI validation mode (default: RFC3987 for RDF 1.2)
    pub iri_validation_mode: IriValidationMode,
    /// Validate blank node labels for RDF 1.2 well-formedness (default: false)
    pub validate_blank_nodes: bool,
}

impl Default for NTriplesConfig {
    fn default() -> Self {
        Self {
            rdf_version: RdfVersionMode::Auto,
            parse_rdf_star: true,
            strict_rdf11_mode: false,
            iri_validation_mode: IriValidationMode::RFC3987,
            validate_blank_nodes: false, // Lenient for backward compatibility
        }
    }
}

/// N-Triples Parser
#[derive(Debug, Clone)]
pub struct NTriplesParser {
    config: NTriplesConfig,
}

impl NTriplesParser {
    /// Create a new N-Triples parser with default configuration
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: NTriplesConfig::default(),
        }
    }

    /// Create a new N-Triples parser with custom configuration
    #[must_use]
    pub fn with_config(config: NTriplesConfig) -> Self {
        Self { config }
    }
}

impl Default for NTriplesParser {
    fn default() -> Self {
        Self::new()
    }
}

impl NTriplesParser {
    /// Parse N-Triples content from string
    pub fn parse_string(&self, content: &str) -> Result<Ontology> {
        let mut ontology = Ontology::new();

        for (line_num, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue; // Skip empty lines and comments
            }

            if let Err(e) = self.parse_line(trimmed, &mut ontology) {
                return Err(Error::ontology_parsing(format!(
                    "Line {}: {}",
                    line_num + 1,
                    e
                )));
            }
        }

        Ok(ontology)
    }

    /// Parse a single N-Triples line
    fn parse_line(&self, line: &str, ontology: &mut Ontology) -> Result<()> {
        // N-Triples lines must end with period
        if !line.ends_with('.') {
            return Err(Error::ontology_parsing(
                "N-Triples statement must end with '.'".to_string(),
            ));
        }

        let statement = &line[..line.len() - 1].trim(); // Remove the trailing '.'

        // Check for RDF-star syntax
        if statement.contains("<<") {
            if self.config.strict_rdf11_mode {
                return Err(Error::ontology_parsing(
                    "RDF-star syntax not allowed in strict RDF 1.1 mode".to_string(),
                ));
            }
            if !self.config.parse_rdf_star {
                return Err(Error::ontology_parsing(
                    "RDF-star syntax encountered but parsing is disabled".to_string(),
                ));
            }
            return self.parse_rdfstar_line(statement, ontology);
        }

        // Parse standard N-Triples triple
        let (subject_str, rest) = self.parse_term(statement)?;
        let (predicate_str, rest) = self.parse_term(rest.trim())?;
        let (object_str, _) = self.parse_term(rest.trim())?;

        // Convert to RdfTerms to validate them (including blank node validation)
        let subject = self.string_to_rdf_term(subject_str)?;
        let predicate = self.string_to_rdf_term(predicate_str)?;
        let object = self.string_to_rdf_term(object_str)?;

        // Create the triple
        let triple = crate::semantics::Triple {
            subject: subject.clone(),
            predicate: predicate.clone(),
            object: object.clone(),
        };

        // Add to ontology RDF graph
        let graph = ontology.get_or_create_rdf_graph();
        graph.add_triple(triple);

        // For OWL 2 predicates, also add to appropriate ontology structures
        // This allows the ontology to be used for OWL reasoning
        if let Some(pred_iri) = predicate.as_iri() {
            let pred_str = pred_iri.as_str();

            // Handle common OWL 2 and RDFS predicates - convert to axioms
            match pred_str {
                "http://www.w3.org/2000/01/rdf-schema#subClassOf" => {
                    // rdfs:subClassOf → SubClassOf axiom
                    if let (Some(subj_iri), Some(obj_iri)) = (subject.as_iri(), object.as_iri()) {
                        let subclass = crate::ontology::Class::new(crate::ontology::IRI::new(
                            subj_iri.as_str(),
                        ));
                        let superclass = crate::ontology::Class::new(crate::ontology::IRI::new(
                            obj_iri.as_str(),
                        ));
                        let axiom =
                            crate::ontology::Axiom::SubClassOf(crate::ontology::SubClassOfAxiom {
                                id: ontology.next_axiom_id(),
                                subclass: crate::ontology::ClassExpression::Class(subclass),
                                superclass: crate::ontology::ClassExpression::Class(superclass),
                                annotations: vec![],
                            });
                        ontology.add_axiom(axiom);
                    }
                }
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#type" => {
                    // rdf:type with owl:Class → ClassAssertion or Declaration
                    if let Some(obj_iri) = object.as_iri() {
                        if obj_iri.as_str() == "http://www.w3.org/2002/07/owl#Class" {
                            // Declare the subject as a class
                            if let Some(subj_iri) = subject.as_iri() {
                                let axiom = crate::ontology::Axiom::Declaration(
                                    crate::ontology::DeclarationAxiom {
                                        id: ontology.next_axiom_id(),
                                        entity: crate::ontology::Entity::Class(
                                            crate::ontology::IRI::new(subj_iri.as_str()),
                                        ),
                                    },
                                );
                                ontology.add_axiom(axiom);
                            }
                        } else if obj_iri.as_str() == "http://www.w3.org/2002/07/owl#ObjectProperty"
                        {
                            if let Some(subj_iri) = subject.as_iri() {
                                let axiom = crate::ontology::Axiom::Declaration(
                                    crate::ontology::DeclarationAxiom {
                                        id: ontology.next_axiom_id(),
                                        entity: crate::ontology::Entity::ObjectProperty(
                                            crate::ontology::IRI::new(subj_iri.as_str()),
                                        ),
                                    },
                                );
                                ontology.add_axiom(axiom);
                            }
                        } else {
                            // Class assertion: individual is instance of class
                            if let Some(subj_iri) = subject.as_iri() {
                                let individual = crate::ontology::Individual::named(
                                    crate::ontology::IRI::new(subj_iri.as_str()),
                                );
                                let class = crate::ontology::Class::new(crate::ontology::IRI::new(
                                    obj_iri.as_str(),
                                ));
                                let axiom = crate::ontology::Axiom::ClassAssertion(
                                    crate::ontology::ClassAssertionAxiom {
                                        id: ontology.next_axiom_id(),
                                        individual,
                                        class: crate::ontology::ClassExpression::Class(class),
                                        annotations: vec![],
                                    },
                                );
                                ontology.add_axiom(axiom);
                            }
                        }
                    }
                }
                "http://www.w3.org/2002/07/owl#equivalentClass" => {
                    // owl:equivalentClass → EquivalentClasses axiom
                    if let (Some(subj_iri), Some(obj_iri)) = (subject.as_iri(), object.as_iri()) {
                        let class1 = crate::ontology::Class::new(crate::ontology::IRI::new(
                            subj_iri.as_str(),
                        ));
                        let class2 = crate::ontology::Class::new(crate::ontology::IRI::new(
                            obj_iri.as_str(),
                        ));
                        let axiom = crate::ontology::Axiom::EquivalentClasses(
                            crate::ontology::EquivalentClassesAxiom {
                                id: ontology.next_axiom_id(),
                                classes: vec![
                                    crate::ontology::ClassExpression::Class(class1),
                                    crate::ontology::ClassExpression::Class(class2),
                                ],
                                annotations: vec![],
                            },
                        );
                        ontology.add_axiom(axiom);
                    }
                }
                "http://www.w3.org/2002/07/owl#disjointWith" => {
                    // owl:disjointWith → DisjointClasses axiom
                    if let (Some(subj_iri), Some(obj_iri)) = (subject.as_iri(), object.as_iri()) {
                        let class1 = crate::ontology::Class::new(crate::ontology::IRI::new(
                            subj_iri.as_str(),
                        ));
                        let class2 = crate::ontology::Class::new(crate::ontology::IRI::new(
                            obj_iri.as_str(),
                        ));
                        let axiom = crate::ontology::Axiom::DisjointClasses(
                            crate::ontology::DisjointClassesAxiom {
                                id: ontology.next_axiom_id(),
                                classes: vec![
                                    crate::ontology::ClassExpression::Class(class1),
                                    crate::ontology::ClassExpression::Class(class2),
                                ],
                                annotations: vec![],
                            },
                        );
                        ontology.add_axiom(axiom);
                    }
                }
                _ => {
                    // ObjectPropertyAssertion or DataPropertyAssertion
                    if let (Some(subj_iri), Some(obj_iri)) = (subject.as_iri(), object.as_iri()) {
                        let axiom = crate::ontology::Axiom::ObjectPropertyAssertion(
                            crate::ontology::ObjectPropertyAssertionAxiom {
                                id: ontology.next_axiom_id(),
                                property: crate::ontology::ObjectPropertyExpression::ObjectProperty(
                                    crate::ontology::ObjectProperty {
                                        iri: crate::ontology::IRI::new(pred_iri.as_str()),
                                    },
                                ),
                                source: crate::ontology::Individual::Named(
                                    crate::ontology::NamedIndividual {
                                        iri: crate::ontology::IRI::new(subj_iri.as_str()),
                                    },
                                ),
                                target: crate::ontology::Individual::Named(
                                    crate::ontology::NamedIndividual {
                                        iri: crate::ontology::IRI::new(obj_iri.as_str()),
                                    },
                                ),
                                annotations: vec![],
                            },
                        );
                        ontology.add_axiom(axiom);
                    }
                }
            }
        }

        Ok(())
    }

    /// Parse an RDF-star/RDF 1.2 line with a quoted triple or triple term
    fn parse_rdfstar_line(&self, statement: &str, ontology: &mut Ontology) -> Result<()> {
        let (subject, rest) = self.parse_rdfstar_term(statement, 0)?;
        let (predicate, rest) = self.parse_rdfstar_term(rest.trim(), 0)?;
        let (object, _) = self.parse_rdfstar_term(rest.trim(), 0)?;

        // Create and store the RDF-star triple
        let triple = crate::semantics::Triple {
            subject,
            predicate,
            object,
        };

        // Store in ontology graph
        let graph = ontology.get_or_create_rdf_graph();
        // Ensure the graph supports RDF-star
        graph.set_rdf_version(crate::semantics::RdfVersion::RDFStar);

        // RDF 1.2: an embedded triple in object position of `rdf:reifies` is
        // a triple term — store the canonical reifying triple
        // (`reifier rdf:reifies <<s p o>>` with a `TripleTerm` object)
        // whatever syntax the source used (`<<(` … `)>>` from RDF 1.2
        // N-Triples, `<< … >>` from RDF-star), so the graph shape is the
        // same no matter which syntax round-tripped in.
        use crate::semantics::vocabulary::RDF_REIFIES;
        let embedded = match &triple.object {
            RdfTerm::QuotedTriple(inner) | RdfTerm::TripleTerm(inner) => Some((**inner).clone()),
            _ => None,
        };
        if let Some(inner) = embedded
            && triple.predicate == RdfTerm::Iri(RDF_REIFIES.clone())
        {
            graph.add_reifying_triple(triple.subject, inner);
        } else {
            graph.add_triple(triple);
        }

        Ok(())
    }

    /// Parse a term that may be a quoted triple (RDF-star) or triple term
    /// (RDF 1.2).
    ///
    /// `depth` is the current `<<` nesting level (top level = 0); the mutual
    /// recursion with [`Self::parse_quoted_triple`] is capped at
    /// [`super::reifies::MAX_QUOTED_TRIPLE_DEPTH`] so untrusted input fails
    /// with `Error::excessive_quoted_triple_nesting` instead of overflowing
    /// the stack (security review F-1).
    fn parse_rdfstar_term<'a>(&self, input: &'a str, depth: usize) -> Result<(RdfTerm, &'a str)> {
        let trimmed = input.trim();

        // Check for quoted triple
        if trimmed.starts_with("<<") {
            return self.parse_quoted_triple(trimmed, depth);
        }

        // Otherwise parse as regular term and convert to RdfTerm
        let (term_str, rest) = self.parse_term(trimmed)?;
        let rdf_term = self.string_to_rdf_term(term_str)?;
        Ok((rdf_term, rest))
    }

    /// Parse a quoted triple `<< s p o >>` (RDF-star) or a triple term
    /// `<<( s p o )>>` (RDF 1.2). Returns the embedded triple as an
    /// `RdfTerm::QuotedTriple`; the caller normalizes `rdf:reifies` objects
    /// into real triple terms.
    fn parse_quoted_triple<'a>(&self, input: &'a str, depth: usize) -> Result<(RdfTerm, &'a str)> {
        // Depth cap (F-1): the recursion `parse_quoted_triple` →
        // `parse_rdfstar_term` → `parse_quoted_triple` has no other base
        // case for adversarial input like `<< << << … >> >> >>`.
        if depth >= super::reifies::MAX_QUOTED_TRIPLE_DEPTH {
            return Err(Error::excessive_quoted_triple_nesting(
                depth,
                super::reifies::MAX_QUOTED_TRIPLE_DEPTH,
            ));
        }
        if !input.starts_with("<<") {
            return Err(Error::ontology_parsing(
                "Expected '<<' at start of quoted triple".to_string(),
            ));
        }

        // RDF 1.2: `<<( … )>>` — strip the opening parenthesis.
        let after_open = input[2..].trim_start();
        let rest = after_open
            .strip_prefix('(')
            .map_or(after_open, str::trim_start);

        // Parse subject
        let (subject, rest) = self.parse_rdfstar_term(rest, depth + 1)?;

        // Parse predicate
        let (predicate, rest) = self.parse_rdfstar_term(rest.trim(), depth + 1)?;

        // Parse object
        let (object, rest) = self.parse_rdfstar_term(rest.trim(), depth + 1)?;

        // RDF 1.2: optional closing `)` before `>>`.
        let rest = rest.trim();
        let rest = rest.strip_prefix(')').map_or(rest, str::trim_start);

        // Expect >>
        if !rest.starts_with(">>") {
            return Err(Error::ontology_parsing(
                "Expected '>>' at end of quoted triple".to_string(),
            ));
        }

        let rest = &rest[2..];

        let triple = RdfTriple {
            subject,
            predicate,
            object,
        };

        Ok((RdfTerm::QuotedTriple(Box::new(triple)), rest))
    }

    /// Convert a string term to `RdfTerm`
    fn string_to_rdf_term(&self, s: &str) -> Result<RdfTerm> {
        if s.starts_with('<') && s.ends_with('>') {
            // IRI
            let iri_str = &s[1..s.len() - 1];
            let url = url::Url::parse(iri_str)
                .map_err(|e| Error::ontology_parsing(format!("Invalid IRI: {e}")))?;
            Ok(RdfTerm::Iri(url))
        } else if s.starts_with("_:") {
            // Blank node
            if self.config.validate_blank_nodes {
                // Validate blank node label for RDF 1.2 well-formedness
                RdfTerm::blank_node_validated(s)
            } else {
                // Lenient mode for backward compatibility
                Ok(RdfTerm::BlankNode(s.to_string()))
            }
        } else if s.starts_with('"') {
            // Literal
            self.parse_literal(s)
        } else {
            Err(Error::ontology_parsing(format!("Cannot parse term: {s}")))
        }
    }

    /// Parse a literal with optional language tag or datatype
    fn parse_literal(&self, s: &str) -> Result<RdfTerm> {
        if !s.starts_with('"') {
            return Err(Error::ontology_parsing(
                "Literal must start with '\"'".to_string(),
            ));
        }

        // Find the closing quote
        let mut i = 1;
        let chars: Vec<char> = s.chars().collect();
        while i < chars.len() {
            if chars[i] == '\\' && i + 1 < chars.len() {
                i += 2; // Skip escaped character
            } else if chars[i] == '"' {
                break;
            } else {
                i += 1;
            }
        }

        if i >= chars.len() {
            return Err(Error::ontology_parsing("Unterminated literal".to_string()));
        }

        let value = chars[1..i].iter().collect::<String>();
        let rest = &s[i + 1..];

        // Check for language tag (optionally with base-direction: @lang--dir) or datatype
        let (language, direction, datatype) = if rest.starts_with('@') {
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '.' || c == '>')
                .unwrap_or(rest.len());
            let tag = &rest[1..end];
            // RDF 1.2: split on '--' to separate language tag from base direction
            if let Some(dash_pos) = tag.find("--") {
                let lang = tag[..dash_pos].to_string();
                let dir = tag[dash_pos + 2..].to_string();
                let dt =
                    url::Url::parse("http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString")
                        .ok();
                (Some(lang), Some(dir), dt)
            } else {
                (Some(tag.to_string()), None, None)
            }
        } else if let Some(datatype_str) = rest.strip_prefix("^^") {
            if datatype_str.starts_with('<') {
                let end = datatype_str.find('>').ok_or_else(|| {
                    Error::ontology_parsing("Unterminated datatype IRI".to_string())
                })?;
                let url = url::Url::parse(&datatype_str[1..end])
                    .map_err(|e| Error::ontology_parsing(format!("Invalid datatype IRI: {e}")))?;
                (None, None, Some(url))
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };

        Ok(RdfTerm::Literal {
            value,
            datatype,
            language,
            direction,
        })
    }

    /// Parse a term (IRI, blank node, or literal) from N-Triples
    /// Returns the term and the remaining input
    fn parse_term<'a>(&self, input: &'a str) -> Result<(&'a str, &'a str)> {
        let trimmed = input.trim();

        if trimmed.starts_with('<') {
            // IRI
            let end = trimmed
                .find('>')
                .ok_or_else(|| Error::ontology_parsing("Unterminated IRI".to_string()))?;
            Ok((&trimmed[..=end], &trimmed[end + 1..]))
        } else if trimmed.starts_with("_:") {
            // Blank node
            let end = trimmed
                .find(|c: char| c.is_whitespace())
                .unwrap_or(trimmed.len());
            Ok((&trimmed[..end], &trimmed[end..]))
        } else if trimmed.starts_with('"') {
            // Literal - find the closing quote, accounting for escapes
            let mut i = 1;
            let chars: Vec<char> = trimmed.chars().collect();
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 2; // Skip escaped character
                } else if chars[i] == '"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }

            // Check for language tag or datatype
            let mut end = i;
            if i < chars.len() {
                if chars[i] == '@' {
                    // Language tag
                    while end < chars.len() && !chars[end].is_whitespace() {
                        end += 1;
                    }
                } else if i + 1 < chars.len() && chars[i] == '^' && chars[i + 1] == '^' {
                    // Datatype
                    end = i + 2;
                    if end < chars.len() && chars[end] == '<' {
                        while end < chars.len() && chars[end] != '>' {
                            end += 1;
                        }
                        if end < chars.len() {
                            end += 1; // Include the '>'
                        }
                    }
                }
            }

            let term: String = chars[..end].iter().collect();
            let _rest: String = chars[end..].iter().collect();
            // We need to return string slices from the original input
            // Find the position in the original string
            let term_len = term.len();
            Ok((&trimmed[..term_len], &trimmed[term_len..]))
        } else {
            Err(Error::ontology_parsing(format!(
                "Cannot parse term from: {trimmed}"
            )))
        }
    }
}

/// Parse N-Triples from string content
pub fn parse(content: &str) -> Result<Ontology> {
    let parser = NTriplesParser::new();
    parser.parse_string(content)
}

/// Parse N-Triples from file
pub fn parse_file<P: AsRef<Path>>(path: P) -> Result<Ontology> {
    let file = File::open(path).map_err(|e| Error::io(format!("Failed to open file: {e}")))?;

    let mut reader = BufReader::new(file);
    let mut content = String::new();
    reader
        .read_to_string(&mut content)
        .map_err(|e| Error::io(format!("Failed to read file: {e}")))?;

    parse(&content)
}

/// N-Triples format serializer implementing the common serialization interface
#[derive(Debug, Clone, Default)]
pub struct NTriplesSerializer;

impl NTriplesSerializer {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    pub fn serialize_with_config(
        &self,
        ontology: &Ontology,
        _config: &SerializerConfig,
    ) -> std::result::Result<String, Error> {
        let mut content = String::new();
        for axiom in ontology.axioms() {
            match axiom {
                crate::ontology::Axiom::SubClassOf(sub) => {
                    if let (crate::ontology::ClassExpression::Class(a), crate::ontology::ClassExpression::Class(b)) = (&sub.subclass, &sub.superclass) {
                        content.push_str(&format!("<{}> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <{}> .\n", a.iri, b.iri));
                    }
                }
                crate::ontology::Axiom::ClassAssertion(ca) => {
                    if let (crate::ontology::ClassExpression::Class(cls), crate::ontology::Individual::Named(ind)) = (&ca.class, &ca.individual) {
                        content.push_str(&format!("<{}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{}> .\n", ind.iri, cls.iri));
                    }
                }
                crate::ontology::Axiom::ObjectPropertyAssertion(opa) => {
                    if let (crate::ontology::ObjectPropertyExpression::ObjectProperty(prop), crate::ontology::Individual::Named(src), crate::ontology::Individual::Named(tgt)) = (&opa.property, &opa.source, &opa.target) {
                        content.push_str(&format!("<{}> <{}> <{}> .\n", src.iri, prop.iri, tgt.iri));
                    }
                }
                crate::ontology::Axiom::Declaration(decl) => {
                    match &decl.entity {
                        crate::ontology::Entity::Class(iri) => content.push_str(&format!("<{}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n", iri.as_str())),
                        crate::ontology::Entity::ObjectProperty(iri) => content.push_str(&format!("<{}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#ObjectProperty> .\n", iri.as_str())),
                        crate::ontology::Entity::NamedIndividual(iri) => content.push_str(&format!("<{}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#NamedIndividual> .\n", iri.as_str())),
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        // RDF 1.2: the graph's reifying triples (`reifier rdf:reifies
        // <<s p o>>`) have no OWL axiom form and are absent from the axiom
        // walk above — append them in the RDF 1.2 N-Triples triple-term
        // syntax (`<<( … )>>`) so parse → serialize → parse is lossless.
        // Empty for graphs without reifying triples: byte-identical output to
        // before (see the plain-graph control in
        // `tests/reifies_serialization_tests.rs`).
        for statement in super::reifies::render_reifying_statements(ontology)? {
            content.push_str(&statement);
        }
        Ok(content)
    }
}

impl OntologySerializer for NTriplesSerializer {
    fn serialize(&self, ontology: &Ontology) -> std::result::Result<String, Error> {
        self.serialize_with_config(ontology, &SerializerConfig::default())
    }
}

/// Save ontology to N-Triples file
pub fn save_file<P: AsRef<Path>>(ontology: &Ontology, path: P) -> Result<()> {
    let serializer = NTriplesSerializer::new();
    serializer.serialize_to_file(ontology, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_basic_ntriples() {
        let content = r"
# Comment line
<http://example.org/subject> <http://example.org/predicate> <http://example.org/object> .
";

        let parser = NTriplesParser::new();
        let result = parser.parse_string(content);
        assert!(result.is_ok(), "Basic N-Triples parsing should succeed");
    }

    #[test]
    fn test_parse_rdfstar_simple() {
        let content = r#"
<< <http://example.org/alice> <http://example.org/knows> <http://example.org/bob> >> <http://example.org/certainty> "high" .
"#;

        let parser = NTriplesParser::new();
        let result = parser.parse_string(content);
        assert!(result.is_ok(), "Simple RDF-star parsing should succeed");
    }

    #[test]
    fn test_parse_rdfstar_nested() {
        let content = r#"
<< << <http://example.org/s1> <http://example.org/p1> <http://example.org/o1> >> <http://example.org/p2> <http://example.org/o2> >> <http://example.org/confidence> "0.9" .
"#;

        let parser = NTriplesParser::new();
        let result = parser.parse_string(content);
        assert!(result.is_ok(), "Nested RDF-star parsing should succeed");
    }

    #[test]
    fn test_strict_rdf11_mode_rejects_rdfstar() {
        let content = r#"
<< <http://example.org/alice> <http://example.org/knows> <http://example.org/bob> >> <http://example.org/certainty> "high" .
"#;

        let config = NTriplesConfig {
            rdf_version: RdfVersionMode::RDF11,
            parse_rdf_star: false,
            strict_rdf11_mode: true,
            iri_validation_mode: IriValidationMode::RFC3986,
            validate_blank_nodes: false,
        };
        let parser = NTriplesParser::with_config(config);
        let result = parser.parse_string(content);
        assert!(
            result.is_err(),
            "Strict RDF 1.1 mode should reject RDF-star syntax"
        );
    }

    #[test]
    fn test_parse_literal_with_language_tag() {
        let content = r#"
<http://example.org/subject> <http://example.org/label> "Hello"@en .
"#;

        let parser = NTriplesParser::new();
        let result = parser.parse_string(content);
        assert!(result.is_ok(), "Literal with language tag should parse");
    }

    #[test]
    fn test_parse_literal_with_datatype() {
        let content = r#"
<http://example.org/subject> <http://example.org/age> "42"^^<http://www.w3.org/2001/XMLSchema#integer> .
"#;

        let parser = NTriplesParser::new();
        let result = parser.parse_string(content);
        assert!(result.is_ok(), "Literal with datatype should parse");
    }

    #[test]
    fn test_parse_blank_node() {
        let content = r"
_:b1 <http://example.org/predicate> <http://example.org/object> .
";

        let parser = NTriplesParser::new();
        let result = parser.parse_string(content);
        assert!(result.is_ok(), "Blank node should parse");
    }

    #[test]
    fn test_blank_node_validation_lenient_mode() {
        // Default mode should accept any blank node label (RDF 1.1 compatible)
        let content = r"
_:node-with-hyphens <http://example.org/pred> <http://example.org/obj> .
_:node_with_underscores <http://example.org/pred> <http://example.org/obj> .
_:node.with.dots <http://example.org/pred> <http://example.org/obj> .
";

        let parser = NTriplesParser::with_config(NTriplesConfig {
            validate_blank_nodes: false,
            ..Default::default()
        });

        let result = parser.parse_string(content);
        assert!(
            result.is_ok(),
            "Lenient mode should accept any blank node labels"
        );
    }

    #[test]
    fn test_blank_node_validation_strict_mode_valid() {
        // Strict mode should accept RDF 1.2 well-formed blank nodes
        let content = r"
_:node1 <http://example.org/pred> <http://example.org/obj1> .
_:a <http://example.org/pred> <http://example.org/obj2> .
_:Z <http://example.org/pred> <http://example.org/obj3> .
_:node123ABC <http://example.org/pred> <http://example.org/obj4> .
";

        let parser = NTriplesParser::with_config(NTriplesConfig {
            validate_blank_nodes: true,
            ..Default::default()
        });

        let result = parser.parse_string(content);
        assert!(
            result.is_ok(),
            "Strict mode should accept well-formed blank nodes"
        );
    }

    #[test]
    fn test_blank_node_validation_strict_mode_invalid() {
        // Strict mode should reject non-alphanumeric characters
        let invalid_cases = vec![
            "_:node-with-hyphens",
            "_:node_with_underscores",
            "_:node.with.dots",
            "_:node:with:colons",
        ];

        for invalid_label in invalid_cases {
            let content =
                format!("{invalid_label} <http://example.org/pred> <http://example.org/obj> .");

            let parser = NTriplesParser::with_config(NTriplesConfig {
                validate_blank_nodes: true,
                ..Default::default()
            });

            let result = parser.parse_string(&content);
            assert!(
                result.is_err(),
                "Strict mode should reject invalid blank node: {invalid_label}"
            );
        }
    }
}
