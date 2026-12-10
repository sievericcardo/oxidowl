//! Functional Syntax Parser
//!
//! This module implements parsing of OWL 2 ontologies from Functional Syntax.

use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

use phf::phf_set;

use crate::{
    Error, Result,
    ontology::{ClassExpression, Ontology},
    parsers::{ErrorVerbosity, ParserConfig, common::OntologySerializer},
};

/// Compile-time perfect hash set of all OWL 2 keywords
/// Provides O(1) lookup with zero runtime overhead
static OWL_KEYWORDS: phf::Set<&'static str> = phf_set! {
    // Class expressions
    "ObjectIntersectionOf", "ObjectUnionOf", "ObjectComplementOf",
    "ObjectOneOf", "ObjectSomeValuesFrom", "ObjectAllValuesFrom",
    "ObjectHasValue", "ObjectHasSelf", "ObjectMinCardinality",
    "ObjectMaxCardinality", "ObjectExactCardinality",
    "ObjectInverseOf",

    // Data ranges and restrictions
    "DataSomeValuesFrom", "DataAllValuesFrom", "DataHasValue",
    "DataMinCardinality", "DataMaxCardinality", "DataExactCardinality",
    "DataIntersectionOf", "DataUnionOf", "DataComplementOf",
    "DataOneOf", "DatatypeRestriction",

    // Axioms
    "SubClassOf", "EquivalentClasses", "DisjointClasses", "DisjointUnion",
    "SubObjectPropertyOf", "EquivalentObjectProperties", "DisjointObjectProperties",
    "InverseObjectProperties", "ObjectPropertyDomain", "ObjectPropertyRange",
    "FunctionalObjectProperty", "InverseFunctionalObjectProperty",
    "ReflexiveObjectProperty", "IrreflexiveObjectProperty",
    "SymmetricObjectProperty", "AsymmetricObjectProperty", "TransitiveObjectProperty",
    "SubDataPropertyOf", "EquivalentDataProperties", "DisjointDataProperties",
    "DataPropertyDomain", "DataPropertyRange", "FunctionalDataProperty",
    "DatatypeDefinition", "HasKey", "SameIndividual", "DifferentIndividuals",
    "ClassAssertion", "ObjectPropertyAssertion", "NegativeObjectPropertyAssertion",
    "DataPropertyAssertion", "NegativeDataPropertyAssertion",

    // Annotations
    "Annotation", "AnnotationAssertion", "SubAnnotationPropertyOf",
    "AnnotationPropertyDomain", "AnnotationPropertyRange",

    // SWRL
    "DLSafeRule", "Rule", "Body", "Head",

    // Ontology structure
    "Ontology", "Import", "Prefix", "Declaration",
};

/// Check if a token is an OWL keyword with O(1) lookup
#[inline(always)]
fn is_owl_keyword(token: &str) -> bool {
    OWL_KEYWORDS.contains(token)
}

/// Check if a token is a structural token that should not be expanded as an IRI
#[inline(always)]
fn is_structural_token(token: &str) -> bool {
    token == "(" || token == ")" || is_owl_keyword(token)
}

/// Render the token at `position` for parser errors, so the offending token is
/// always named instead of a generic "expected X" message.
fn describe_token(tokens: &[String], position: usize) -> String {
    tokens
        .get(position)
        .map_or_else(|| "<end of input>".to_string(), |t| format!("'{t}'"))
}

/// Generate a unique axiom ID
fn generate_axiom_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// Lightweight context for tracking parse position
#[derive(Debug, Clone, Copy)]
struct ParseContext {
    line: u32,
    column: u32,
}

impl ParseContext {
    #[inline(always)]
    fn new() -> Self {
        Self { line: 1, column: 1 }
    }

    /// Update context based on character (for tracking position during tokenization)
    #[inline(always)]
    fn update(&mut self, ch: char) {
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
    }
}

/// Token with position information for better error reporting
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct TokenWithPosition {
    token: String,
    line: u32,
    column: u32,
}

/// Functional Syntax Parser
#[derive(Debug, Clone)]
pub struct FunctionalParser {
    /// Parser configuration
    config: ParserConfig,
    /// Token positions for error reporting (cache from last parse)
    token_positions: std::rc::Rc<std::cell::RefCell<Vec<TokenWithPosition>>>,
}

impl FunctionalParser {
    /// Create a new functional syntax parser with default configuration
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: ParserConfig::default(),
            token_positions: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
        }
    }

    /// Create a new functional syntax parser with custom configuration
    #[must_use]
    pub fn with_config(config: ParserConfig) -> Self {
        Self {
            config,
            token_positions: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
        }
    }

    /// Construct an error with appropriate verbosity
    /// Mark as cold to optimize branch prediction
    #[cold]
    #[inline(never)]
    #[allow(dead_code)]
    fn make_error(&self, message: String, token: Option<String>) -> Error {
        match self.config.error_verbosity {
            ErrorVerbosity::Minimal => Error::ontology_parsing(message),
            ErrorVerbosity::Standard => {
                // Try to find position for the given token
                let (line, column) = if let Some(ref tok) = token {
                    self.find_token_position(tok)
                } else {
                    (None, None)
                };
                Error::ontology_parsing_detailed(message, line, column, None, token)
            }
            ErrorVerbosity::Detailed => {
                // Full context with position information
                let (line, column) = if let Some(ref tok) = token {
                    self.find_token_position(tok)
                } else {
                    (None, None)
                };
                Error::ontology_parsing_detailed(message, line, column, None, token)
            }
        }
    }

    /// Find position information for a token
    #[allow(dead_code)]
    fn find_token_position(&self, token_str: &str) -> (Option<usize>, Option<usize>) {
        if let Ok(positions) = self.token_positions.try_borrow() {
            for twp in positions.iter() {
                if twp.token == token_str {
                    return (Some(twp.line as usize), Some(twp.column as usize));
                }
            }
        }
        (None, None)
    }
}

impl Default for FunctionalParser {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse Functional Syntax from string content
pub fn parse(content: &str) -> Result<Ontology> {
    let parser = FunctionalParser::new();
    parser.parse_string(content)
}

impl FunctionalParser {
    /// Parse Functional Syntax content into an ontology
    pub fn parse_string(&self, content: &str) -> Result<Ontology> {
        // Validate syntax before parsing
        let validator = super::validation::SyntaxValidator::new();
        validator.validate_functional(content)?;

        let mut ontology = Ontology::new();

        // Handle placeholder or empty content more robustly
        let trimmed = content.trim();
        if trimmed.is_empty() {
            // Empty content is valid - return empty ontology
            return Ok(ontology);
        }

        // Check for various placeholder formats and minimal ontologies
        if trimmed == "(placeholder)" || trimmed == "Ontology()" || trimmed == "Ontology( )" {
            // These are valid minimal ontologies
            return Ok(ontology);
        }

        let mut prefixes = std::collections::HashMap::<String, String>::new();
        let mut base_iri: Option<String> = None;

        // Tokenize the content
        let tokens = self.tokenize(content)?;
        let mut position = 0;

        while position < tokens.len() {
            position = self.parse_statement(
                &tokens,
                position,
                &mut ontology,
                &mut prefixes,
                &mut base_iri,
            )?;
        }

        Ok(ontology)
    }

    /// Tokenize the functional syntax content.
    ///
    /// `,` outside `<...>` IRIs and quoted strings is a plain delimiter — it
    /// flushes the current token and is dropped, exactly like whitespace, so
    /// `ClassAssertion(:A, :x)` tokenizes to `ClassAssertion ( :A :x )`.
    /// (It used to fall into the catch-all arm and glue onto the token, which
    /// produced IRIs such as `http://ex.org/A,`.) Commas *inside* `<...>` and
    /// `"..."` are ordinary characters and are preserved.
    #[inline(always)]
    pub fn tokenize(&self, content: &str) -> Result<Vec<String>> {
        let mut tokens = Vec::new();
        let mut token_positions_vec = Vec::new();
        let mut current_token = String::new();
        let mut in_iri = false;
        let mut in_string = false;
        let mut _paren_depth = 0; // Track depth for validation (currently unused)
        let mut chars = content.chars().peekable();
        let mut ctx = ParseContext::new();
        let mut token_start_line = 1u32;
        let mut token_start_column = 1u32;

        // Helper closure to push token with position tracking
        let push_token = |tok: String,
                          line: u32,
                          col: u32,
                          tokens: &mut Vec<String>,
                          positions: &mut Vec<TokenWithPosition>| {
            if !tok.trim().is_empty() {
                let trimmed = tok.trim().to_string();
                positions.push(TokenWithPosition {
                    token: trimmed.clone(),
                    line,
                    column: col,
                });
                tokens.push(trimmed);
            }
        };

        while let Some(ch) = chars.next() {
            match ch {
                '"' if !in_iri => {
                    // Handle quoted strings
                    if in_string {
                        // End of string
                        current_token.push(ch);
                        push_token(
                            current_token.clone(),
                            token_start_line,
                            token_start_column,
                            &mut tokens,
                            &mut token_positions_vec,
                        );
                        current_token.clear();
                        in_string = false;

                        // Check for ^^ after the string
                        if chars.peek() == Some(&'^') {
                            token_start_line = ctx.line;
                            token_start_column = ctx.column;
                            chars.next(); // consume first ^
                            ctx.update('^');
                            if chars.peek() == Some(&'^') {
                                chars.next(); // consume second ^
                                ctx.update('^');
                                push_token(
                                    "^^".to_string(),
                                    token_start_line,
                                    token_start_column,
                                    &mut tokens,
                                    &mut token_positions_vec,
                                );
                            } else {
                                current_token.push('^');
                            }
                        }
                    } else {
                        // Start of string
                        if !current_token.is_empty() {
                            push_token(
                                current_token.clone(),
                                token_start_line,
                                token_start_column,
                                &mut tokens,
                                &mut token_positions_vec,
                            );
                            current_token.clear();
                        }
                        token_start_line = ctx.line;
                        token_start_column = ctx.column;
                        in_string = true;
                        current_token.push(ch);
                    }
                }
                '<' if !in_iri && !in_string => {
                    if !current_token.is_empty() {
                        push_token(
                            current_token.clone(),
                            token_start_line,
                            token_start_column,
                            &mut tokens,
                            &mut token_positions_vec,
                        );
                        current_token.clear();
                    }
                    token_start_line = ctx.line;
                    token_start_column = ctx.column;
                    in_iri = true;
                    current_token.push(ch);
                }
                '>' if in_iri && !in_string => {
                    current_token.push(ch);
                    push_token(
                        current_token.clone(),
                        token_start_line,
                        token_start_column,
                        &mut tokens,
                        &mut token_positions_vec,
                    );
                    current_token.clear();
                    in_iri = false;
                }
                '(' | ')' if !in_iri && !in_string => {
                    if !current_token.is_empty() {
                        push_token(
                            current_token.clone(),
                            token_start_line,
                            token_start_column,
                            &mut tokens,
                            &mut token_positions_vec,
                        );
                        current_token.clear();
                    }
                    token_start_line = ctx.line;
                    token_start_column = ctx.column;
                    push_token(
                        ch.to_string(),
                        token_start_line,
                        token_start_column,
                        &mut tokens,
                        &mut token_positions_vec,
                    );
                    if ch == '(' {
                        _paren_depth += 1;
                    } else {
                        _paren_depth -= 1;
                    }
                }
                ' ' | '\t' | '\n' | '\r' | ',' if !in_iri && !in_string => {
                    // Whitespace and (outside `<...>` / strings) `,` are plain
                    // delimiters: flush the current token and drop the
                    // separator itself — a comma must never glue onto an IRI.
                    if !current_token.is_empty() {
                        push_token(
                            current_token.clone(),
                            token_start_line,
                            token_start_column,
                            &mut tokens,
                            &mut token_positions_vec,
                        );
                        current_token.clear();
                    }
                    // Reset token start position for next token
                    token_start_line = ctx.line;
                    token_start_column = ctx.column + 1;
                }
                _ => {
                    if current_token.is_empty() {
                        token_start_line = ctx.line;
                        token_start_column = ctx.column;
                    }
                    current_token.push(ch);
                }
            }
            ctx.update(ch);
        }

        if !current_token.is_empty() {
            push_token(
                current_token,
                token_start_line,
                token_start_column,
                &mut tokens,
                &mut token_positions_vec,
            );
        }

        // Store positions for error reporting
        if let Ok(mut positions) = self.token_positions.try_borrow_mut() {
            *positions = token_positions_vec;
        }

        Ok(tokens)
    }

    /// Parse a single statement from tokens
    fn parse_statement(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &mut std::collections::HashMap<String, String>,
        base_iri: &mut Option<String>,
    ) -> Result<usize> {
        if position >= tokens.len() {
            return Ok(position);
        }

        match tokens[position].as_str() {
            "Prefix" => {
                position = self.parse_prefix(tokens, position, prefixes, ontology)?;
            }
            "Ontology" => {
                position = self
                    .parse_ontology_declaration(tokens, position, ontology, prefixes, base_iri)?;
            }
            "Import" => {
                position = self.parse_import(tokens, position, ontology, prefixes)?;
            }
            "Declaration" => {
                position =
                    self.parse_declaration(tokens, position, ontology, prefixes, base_iri)?;
            }
            "SubClassOf" => {
                position =
                    self.parse_subclass_of(tokens, position, ontology, prefixes, base_iri)?;
            }
            "DisjointClasses" => {
                position =
                    self.parse_disjoint_classes(tokens, position, ontology, prefixes, base_iri)?;
            }
            "EquivalentClasses" => {
                position =
                    self.parse_equivalent_classes(tokens, position, ontology, prefixes, base_iri)?;
            }
            "ClassAssertion" => {
                position =
                    self.parse_class_assertion(tokens, position, ontology, prefixes, base_iri)?;
            }
            "ObjectPropertyAssertion" => {
                position =
                    self.parse_object_property_assertion(tokens, position, ontology, prefixes)?;
            }
            "TransitiveObjectProperty" => {
                position =
                    self.parse_transitive_object_property(tokens, position, ontology, prefixes)?;
            }
            "SymmetricObjectProperty" => {
                position =
                    self.parse_symmetric_object_property(tokens, position, ontology, prefixes)?;
            }
            "ReflexiveObjectProperty" => {
                position =
                    self.parse_reflexive_object_property(tokens, position, ontology, prefixes)?;
            }
            "FunctionalObjectProperty" => {
                position =
                    self.parse_functional_object_property(tokens, position, ontology, prefixes)?;
            }
            "InverseFunctionalObjectProperty" => {
                position = self.parse_inverse_functional_object_property(
                    tokens, position, ontology, prefixes,
                )?;
            }
            "HasKey" => {
                position = self.parse_has_key(tokens, position, ontology, prefixes)?;
            }
            "DatatypeDefinition" => {
                position = self.parse_datatype_definition(tokens, position, ontology, prefixes)?;
            }
            "DLSafeRule" | "Rule" => {
                position = self.parse_swrl_rule(tokens, position, ontology, prefixes)?;
            }
            "SubObjectPropertyOf" => {
                position =
                    self.parse_sub_object_property_of(tokens, position, ontology, prefixes)?;
            }
            "AsymmetricObjectProperty" => {
                position = self.parse_property_char_axiom(
                    tokens,
                    position,
                    ontology,
                    prefixes,
                    |prop, annotations| {
                        crate::ontology::Axiom::AsymmetricObjectProperty(
                            crate::ontology::AsymmetricObjectPropertyAxiom {
                                id: generate_axiom_id(),
                                property: prop,
                                annotations,
                            },
                        )
                    },
                )?;
            }
            "IrreflexiveObjectProperty" => {
                position = self.parse_property_char_axiom(
                    tokens,
                    position,
                    ontology,
                    prefixes,
                    |prop, annotations| {
                        crate::ontology::Axiom::IrreflexiveObjectProperty(
                            crate::ontology::IrreflexiveObjectPropertyAxiom {
                                id: generate_axiom_id(),
                                property: prop,
                                annotations,
                            },
                        )
                    },
                )?;
            }
            "DisjointUnion" => {
                position = self.parse_disjoint_union(tokens, position, ontology, prefixes)?;
            }
            "ObjectPropertyDomain" => {
                position =
                    self.parse_obj_prop_domain_range(tokens, position, ontology, prefixes, true)?;
            }
            "ObjectPropertyRange" => {
                position =
                    self.parse_obj_prop_domain_range(tokens, position, ontology, prefixes, false)?;
            }
            "InverseObjectProperties" => {
                position =
                    self.parse_inverse_object_properties(tokens, position, ontology, prefixes)?;
            }
            "SubDataPropertyOf" => {
                position = self.parse_sub_data_property_of(tokens, position, ontology, prefixes)?;
            }
            "DataPropertyDomain" => {
                position =
                    self.parse_data_prop_domain_range(tokens, position, ontology, prefixes, true)?;
            }
            "DataPropertyRange" => {
                position =
                    self.parse_data_prop_domain_range(tokens, position, ontology, prefixes, false)?;
            }
            "SameIndividual" => {
                position = self
                    .parse_same_or_diff_individuals(tokens, position, ontology, prefixes, true)?;
            }
            "DifferentIndividuals" => {
                position = self
                    .parse_same_or_diff_individuals(tokens, position, ontology, prefixes, false)?;
            }
            "DataPropertyAssertion" => {
                position =
                    self.parse_data_property_assertion(tokens, position, ontology, prefixes)?;
            }
            "NegativeObjectPropertyAssertion" => {
                position =
                    self.parse_negative_obj_prop_assertion(tokens, position, ontology, prefixes)?;
            }
            "NegativeDataPropertyAssertion" => {
                position =
                    self.parse_negative_data_prop_assertion(tokens, position, ontology, prefixes)?;
            }
            "AnnotationAssertion" => {
                position = self
                    .parse_functional_annotation_assertion(tokens, position, ontology, prefixes)?;
            }
            "EquivalentObjectProperties" => {
                position = self.parse_obj_prop_list(tokens, position, ontology, prefixes, true)?;
            }
            "DisjointObjectProperties" => {
                position = self.parse_obj_prop_list(tokens, position, ontology, prefixes, false)?;
            }
            "EquivalentDataProperties" => {
                position = self.parse_data_prop_list(tokens, position, ontology, prefixes, true)?;
            }
            "DisjointDataProperties" => {
                position =
                    self.parse_data_prop_list(tokens, position, ontology, prefixes, false)?;
            }
            "FunctionalDataProperty" => {
                position =
                    self.parse_functional_data_property(tokens, position, ontology, prefixes)?;
            }
            _ => {
                // Skip unknown constructs
                position += 1;
            }
        }

        Ok(position)
    }

    /// Parse import declaration: Import(<IRI>)
    fn parse_import(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "Import"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            if position < tokens.len() && tokens[position] != ")" {
                let iri_str = self.expand_iri(&tokens[position], prefixes)?;
                position += 1;
                ontology.imports.push(crate::ontology::ImportsDeclaration {
                    imported_ontology_iri: crate::ontology::IRI::new(&iri_str),
                });
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse prefix declaration: Prefix(prefix:=<IRI>)
    fn parse_prefix(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &mut std::collections::HashMap<String, String>,
        ontology: &mut Ontology,
    ) -> Result<usize> {
        position += 1; // Skip "Prefix"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            if position + 1 < tokens.len() {
                // Check for two-token format: ":=" "<IRI>" or "prefix:=" "<IRI>"
                if tokens[position].ends_with(":=") && tokens[position + 1].starts_with('<') {
                    let prefix_part = &tokens[position];
                    let prefix_name = if prefix_part == ":=" {
                        String::new() // Default prefix
                    } else {
                        prefix_part[..prefix_part.len() - 2].to_string() // Remove ":="
                    };
                    let iri = tokens[position + 1]
                        .trim_matches(['<', '>'].as_ref())
                        .to_string();
                    prefixes.insert(prefix_name.clone(), iri.clone());
                    ontology.add_prefix(prefix_name, crate::ontology::IRI::new(&iri));
                    position += 2;
                } else if tokens[position].contains(":=") {
                    // Single token format: "prefix:=<IRI>"
                    let prefix_def = &tokens[position];
                    if let Some(eq_pos) = prefix_def.find(":=") {
                        let prefix_name = prefix_def[..eq_pos].to_string();
                        let iri = prefix_def[eq_pos + 2..]
                            .trim_matches(['<', '>'].as_ref())
                            .to_string();
                        prefixes.insert(prefix_name.clone(), iri.clone());
                        ontology.add_prefix(prefix_name, crate::ontology::IRI::new(&iri));
                    }
                    position += 1;
                } else if position + 2 < tokens.len()
                    && (tokens[position].ends_with(':'))
                    && tokens[position + 1] == "="
                    && tokens[position + 2].starts_with('<')
                {
                    // W3C-style spaced form: `Prefix( xsd: = <iri> )` /
                    // `Prefix( : = <iri> )` — the name, `=` and IRI are three
                    // separate tokens. Without this arm the prefix was
                    // silently dropped and every `:local` use later failed
                    // with "Relative IRI … no base ontology IRI" (W3C
                    // corpus groups: 35 relative-IRI + 5 undefined-prefix
                    // UNSUPPORTED cases).
                    let prefix_name = tokens[position].trim_end_matches(':').to_string();
                    let iri = tokens[position + 2].trim_matches(['<', '>']).to_string();
                    prefixes.insert(prefix_name.clone(), iri.clone());
                    ontology.add_prefix(prefix_name, crate::ontology::IRI::new(&iri));
                    position += 3;
                } else if position + 3 < tokens.len()
                    && tokens[position + 1] == ":"
                    && tokens[position + 2] == "="
                    && tokens[position + 3].starts_with('<')
                {
                    // Spaced-before-colon form: `Prefix( xsd : = <iri> )`
                    let prefix_name = tokens[position].clone();
                    let iri = tokens[position + 3].trim_matches(['<', '>']).to_string();
                    prefixes.insert(prefix_name.clone(), iri.clone());
                    ontology.add_prefix(prefix_name, crate::ontology::IRI::new(&iri));
                    position += 4;
                } else {
                    position += 1;
                }
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }

        Ok(position)
    }

    /// Parse one `Annotation(subAnnProperty subAnnValue)` construct
    /// (OFN: annotations on axioms may themselves be annotated).
    ///
    /// This is the F34 fix: leading `Annotation(...)` children of an axiom are
    /// **parsed and preserved** on the axiom instead of being skipped.
    /// Returns the annotation and the position after its closing `)`.
    /// Parse one `Annotation(subAnnProperty subAnnValue)` construct
    /// (OFN: annotations attached to axioms may themselves be annotated:
    /// `Annotation(Annotation(p v) p2 v2)`).
    ///
    /// This is the F34 fix: leading `Annotation(...)` children of an axiom are
    /// **parsed and preserved** instead of being skipped.  Returns the
    /// annotation and the position after its closing `)`.
    fn parse_annotation(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(crate::ontology::Annotation, usize)> {
        if position >= tokens.len() || tokens[position] != "Annotation" {
            return Err(Error::ontology_parsing(
                "Expected Annotation(...) construct".to_string(),
            ));
        }
        position += 1; // Skip "Annotation"
        if position >= tokens.len() || tokens[position] != "(" {
            return Err(Error::ontology_parsing(
                "Expected '(' after Annotation".to_string(),
            ));
        }
        position += 1;

        // Nested annotations come first per the OFN grammar:
        // Annotation(Annotation(p v) subAnnProperty subAnnValue)
        let mut nested = Vec::new();
        while position + 1 < tokens.len()
            && tokens[position] == "Annotation"
            && tokens[position + 1] == "("
        {
            let (inner, inner_end) = self.parse_annotation(tokens, position, prefixes)?;
            nested.push(inner);
            position = inner_end;
        }

        // Annotation property (IRI / prefixed name).
        if position >= tokens.len() {
            return Err(Error::ontology_parsing(
                "Expected annotation property after Annotation(".to_string(),
            ));
        }
        let prop_iri = self.expand_iri(&tokens[position], prefixes)?;
        position += 1;

        // Annotation value: IRI | AnonymousIndividual | Literal.
        if position >= tokens.len() {
            return Err(Error::ontology_parsing(
                "Expected annotation value".to_string(),
            ));
        }
        let value_token = &tokens[position];
        let value = if value_token.starts_with('"') {
            // Plain / typed / language-tagged literal — the shared literal
            // parser consumes the optional `^^<dt>` or `@lang` tokens too.
            let (literal, literal_end) = self.parse_literal_token(tokens, position, prefixes)?;
            position = literal_end;
            crate::ontology::AnnotationValue::Literal(literal)
        } else if let Some(stripped) = value_token.strip_prefix("_:") {
            let anon = crate::ontology::AnonymousIndividual::new(stripped.to_string());
            position += 1;
            crate::ontology::AnnotationValue::AnonymousIndividual(anon)
        } else {
            let iri = self.expand_iri(value_token, prefixes)?;
            position += 1;
            crate::ontology::AnnotationValue::IRI(crate::ontology::IRI::new(&iri))
        };

        if position >= tokens.len() || tokens[position] != ")" {
            return Err(Error::ontology_parsing(
                "Expected ')' after Annotation(...)".to_string(),
            ));
        }
        position += 1;

        Ok((
            crate::ontology::Annotation {
                property: crate::ontology::AnnotationProperty {
                    iri: crate::ontology::IRI::new(&prop_iri),
                },
                value,
                annotations: nested,
            },
            position,
        ))
    }

    /// Parse the run of `Annotation(...)` constructs that can precede an axiom
    /// (or SWRL rule) body inside its parentheses.  Returns the collected
    /// annotations — to be attached to the axiom's `annotations` field — and
    /// the position of the first non-annotation token.
    ///
    /// Replaces the old `skip_annotations`, which discarded these children
    /// (F34: the loss was only visible as a loud adapter error).
    fn parse_leading_annotations(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(Vec<crate::ontology::Annotation>, usize)> {
        let mut collected = Vec::new();
        while position + 1 < tokens.len()
            && tokens[position] == "Annotation"
            && tokens[position + 1] == "("
        {
            let (annotation, annotation_end) = self.parse_annotation(tokens, position, prefixes)?;
            collected.push(annotation);
            position = annotation_end;
        }
        Ok((collected, position))
    }

    /// Parse a SWRL rule: `DLSafeRule(Body(atom...) Head(atom...))`.
    ///
    /// Accepts the standard `DLSafeRule` wrapper as well as a `Rule` alias.
    /// Adds an `Axiom::Rule` to the ontology and returns the position after
    /// the closing parenthesis.
    fn parse_swrl_rule(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "DLSafeRule"

        if position >= tokens.len() || tokens[position] != "(" {
            return Err(Error::ontology_parsing(
                "Expected '(' after DLSafeRule".to_string(),
            ));
        }
        position += 1; // Skip "("

        // Parse any leading annotations — they belong to the rule itself.
        let (axiom_annotations, annotations_end) =
            self.parse_leading_annotations(tokens, position, prefixes)?;
        position = annotations_end;

        // Parse Body(...)
        let mut body = Vec::new();
        if position < tokens.len() && tokens[position] == "Body" {
            position += 1;
            if position < tokens.len() && tokens[position] == "(" {
                position += 1;
                while position < tokens.len() && tokens[position] != ")" {
                    let (atom, new_pos) = self.parse_swrl_atom(tokens, position, prefixes)?;
                    body.push(atom);
                    position = new_pos;
                }
                if position < tokens.len() && tokens[position] == ")" {
                    position += 1;
                }
            }
        }

        // Parse Head(...)
        let mut head = Vec::new();
        if position < tokens.len() && tokens[position] == "Head" {
            position += 1;
            if position < tokens.len() && tokens[position] == "(" {
                position += 1;
                while position < tokens.len() && tokens[position] != ")" {
                    let (atom, new_pos) = self.parse_swrl_atom(tokens, position, prefixes)?;
                    head.push(atom);
                    position = new_pos;
                }
                if position < tokens.len() && tokens[position] == ")" {
                    position += 1;
                }
            }
        }

        if position < tokens.len() && tokens[position] == ")" {
            position += 1; // Skip closing ")"
        }

        let rule = crate::ontology::SWRLRule { head, body };
        ontology.add_axiom(crate::ontology::Axiom::Rule(
            crate::ontology::SWRLRuleAxiom {
                id: generate_axiom_id(),
                rule,
                annotations: axiom_annotations,
            },
        ));

        Ok(position)
    }

    /// Parse a standalone SWRL rule axiom — the `DLSafeRule(...)` /
    /// `Rule(...)` text produced by
    /// [`serialize_swrl_rule`](crate::parsers::functional::serialize_swrl_rule).
    ///
    /// This is the decode half of the cross-format rule preservation
    /// (CR-011 M2): RDF-based writers store rules as this text literal and
    /// `rdf_to_owl::map_rdf_triples` / `process_triple` turn it back into an
    /// [`Axiom::Rule`].
    pub fn parse_swrl_rule_text(&self, text: &str) -> Result<crate::ontology::SWRLRuleAxiom> {
        let tokens = self.tokenize(text)?;
        if !matches!(
            tokens.first().map(String::as_str),
            Some("DLSafeRule" | "Rule")
        ) {
            return Err(Error::ontology_parsing(format!(
                "not a functional-syntax SWRL rule (expected DLSafeRule, got {:?})",
                tokens.first()
            )));
        }
        let mut scratch = Ontology::new();
        let prefixes = std::collections::HashMap::new();
        let end = self.parse_swrl_rule(&tokens, 0, &mut scratch, &prefixes)?;
        if end != tokens.len() {
            return Err(Error::ontology_parsing(format!(
                "trailing tokens after SWRL rule ({} of {} consumed)",
                end,
                tokens.len()
            )));
        }
        scratch
            .axioms()
            .iter()
            .find_map(|a| match a {
                crate::ontology::Axiom::Rule(rule) => Some(rule.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                Error::ontology_parsing("SWRL rule text produced no rule axiom".to_string())
            })
    }

    /// Parse a single SWRL atom inside a `Body(...)`/`Head(...)` list.
    fn parse_swrl_atom(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(crate::ontology::SWRLAtom, usize)> {
        use crate::ontology::{DataProperty, DataPropertyExpression, IRI as OIRI, SWRLAtom};

        let name = tokens
            .get(position)
            .cloned()
            .ok_or_else(|| Error::ontology_parsing("Unexpected end of SWRL atom".to_string()))?;
        position += 1;

        if position >= tokens.len() || tokens[position] != "(" {
            return Err(Error::ontology_parsing(format!(
                "Expected '(' after {name} in SWRL atom"
            )));
        }
        position += 1;

        let atom = match name.as_str() {
            "ClassAtom" => {
                let (predicate, p) = self.parse_class_expression(tokens, position, prefixes)?;
                position = p;
                let (argument, p) = self.parse_swrl_iargument(tokens, position, prefixes)?;
                position = p;
                SWRLAtom::ClassAtom {
                    predicate,
                    argument,
                }
            }
            "ObjectPropertyAtom" => {
                let (predicate, p) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = p;
                let (first_argument, p) = self.parse_swrl_iargument(tokens, position, prefixes)?;
                position = p;
                let (second_argument, p) = self.parse_swrl_iargument(tokens, position, prefixes)?;
                position = p;
                SWRLAtom::ObjectPropertyAtom {
                    predicate,
                    first_argument,
                    second_argument,
                }
            }
            "DataPropertyAtom" => {
                let property_iri = self.expand_iri(&tokens[position], prefixes)?;
                position += 1;
                let predicate = DataPropertyExpression::DataProperty(DataProperty {
                    iri: OIRI::new(&property_iri),
                });
                let (first_argument, p) = self.parse_swrl_iargument(tokens, position, prefixes)?;
                position = p;
                let (second_argument, p) = self.parse_swrl_dargument(tokens, position, prefixes)?;
                position = p;
                SWRLAtom::DataPropertyAtom {
                    predicate,
                    first_argument,
                    second_argument,
                }
            }
            "DataRangeAtom" => {
                let (predicate, p) = self.parse_data_range(tokens, position, prefixes)?;
                position = p;
                let (argument, p) = self.parse_swrl_dargument(tokens, position, prefixes)?;
                position = p;
                SWRLAtom::DataRangeAtom {
                    predicate,
                    argument,
                }
            }
            "SameIndividualAtom" => {
                let (first_argument, p) = self.parse_swrl_iargument(tokens, position, prefixes)?;
                position = p;
                let (second_argument, p) = self.parse_swrl_iargument(tokens, position, prefixes)?;
                position = p;
                SWRLAtom::SameIndividualAtom {
                    first_argument,
                    second_argument,
                }
            }
            "DifferentIndividualsAtom" => {
                let (first_argument, p) = self.parse_swrl_iargument(tokens, position, prefixes)?;
                position = p;
                let (second_argument, p) = self.parse_swrl_iargument(tokens, position, prefixes)?;
                position = p;
                SWRLAtom::DifferentIndividualsAtom {
                    first_argument,
                    second_argument,
                }
            }
            "BuiltInAtom" => {
                let predicate = OIRI::new(&self.expand_iri(&tokens[position], prefixes)?);
                position += 1;
                let mut arguments = Vec::new();
                while position < tokens.len() && tokens[position] != ")" {
                    let (arg, p) = self.parse_swrl_dargument(tokens, position, prefixes)?;
                    arguments.push(arg);
                    position = p;
                }
                SWRLAtom::BuiltInAtom {
                    predicate,
                    arguments,
                }
            }
            _ => {
                return Err(Error::ontology_parsing(format!(
                    "Unknown SWRL atom type: {name}"
                )));
            }
        };

        if position < tokens.len() && tokens[position] == ")" {
            position += 1;
        }
        Ok((atom, position))
    }

    /// Parse a SWRL individual argument: a `Variable(<IRI>)` (OWL 2 spec
    /// form — keeps the full variable IRI, so rules round-trip losslessly),
    /// a `?name` shorthand, or an individual.
    fn parse_swrl_iargument(
        &self,
        tokens: &[String],
        position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(crate::ontology::SWRLIArgument, usize)> {
        use crate::ontology::{SWRLIArgument, SWRLVariable};
        let tok = tokens.get(position).ok_or_else(|| {
            Error::ontology_parsing("Expected SWRL individual argument".to_string())
        })?;

        if let Some(variable_iri) = self.parse_swrl_variable(tokens, position, prefixes, tok)? {
            return Ok((
                SWRLIArgument::Variable(SWRLVariable::new(variable_iri)),
                position + 4, // "Variable" "(" <IRI> ")"
            ));
        }
        if let Some(var_name) = tok.strip_prefix('?') {
            let variable = SWRLVariable::new(crate::ontology::IRI::new(&format!(
                "urn:swrl:var#{var_name}"
            )));
            Ok((SWRLIArgument::Variable(variable), position + 1))
        } else {
            let individual = self.parse_individual_from_token(tok, prefixes)?;
            Ok((SWRLIArgument::Individual(individual), position + 1))
        }
    }

    /// Recognise the OWL 2 `Variable ( <IRI-or-CURIE> )` form and return the
    /// resolved variable IRI.  Returns `Ok(None)` when the token does not
    /// start a `Variable(...)` (the caller falls through to the `?name` /
    /// individual paths).
    fn parse_swrl_variable(
        &self,
        tokens: &[String],
        position: usize,
        prefixes: &std::collections::HashMap<String, String>,
        tok: &str,
    ) -> Result<Option<crate::ontology::IRI>> {
        if tok != "Variable" {
            return Ok(None);
        }
        let open = tokens
            .get(position + 1)
            .ok_or_else(|| Error::ontology_parsing("Expected '(' after Variable".to_string()))?;
        if open != "(" {
            return Err(Error::ontology_parsing(format!(
                "Expected '(' after Variable, got {open:?}"
            )));
        }
        let iri_tok = tokens.get(position + 2).ok_or_else(|| {
            Error::ontology_parsing("Expected a variable IRI inside Variable(…)".to_string())
        })?;
        let close = tokens.get(position + 3).ok_or_else(|| {
            Error::ontology_parsing("Expected ')' after variable IRI".to_string())
        })?;
        if close != ")" {
            return Err(Error::ontology_parsing(format!(
                "Expected ')' after variable IRI, got {close:?}"
            )));
        }
        Ok(Some(crate::ontology::IRI::new(
            &self.expand_iri(iri_tok, prefixes)?,
        )))
    }

    /// Parse a SWRL data argument: a `Variable(<IRI>)`, a `?name` shorthand,
    /// or a literal.
    fn parse_swrl_dargument(
        &self,
        tokens: &[String],
        position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(crate::ontology::SWRLDArgument, usize)> {
        use crate::ontology::{SWRLDArgument, SWRLVariable};
        let tok = tokens
            .get(position)
            .ok_or_else(|| Error::ontology_parsing("Expected SWRL data argument".to_string()))?;

        if let Some(variable_iri) = self.parse_swrl_variable(tokens, position, prefixes, tok)? {
            return Ok((
                SWRLDArgument::Variable(SWRLVariable::new(variable_iri)),
                position + 4, // "Variable" "(" <IRI> ")"
            ));
        }
        if let Some(var_name) = tok.strip_prefix('?') {
            let variable = SWRLVariable::new(crate::ontology::IRI::new(&format!(
                "urn:swrl:var#{var_name}"
            )));
            Ok((SWRLDArgument::Variable(variable), position + 1))
        } else if tok.starts_with('"') {
            let (literal, p) = self.parse_literal_token(tokens, position, prefixes)?;
            Ok((SWRLDArgument::Literal(literal), p))
        } else {
            // Bare numeric literal (no surrounding quotes).
            let literal = crate::ontology::Literal::new(tok.clone());
            Ok((SWRLDArgument::Literal(literal), position + 1))
        }
    }

    /// Parse ontology declaration: Ontology(<IRI> ...)
    fn parse_ontology_declaration(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &mut std::collections::HashMap<String, String>,
        base_iri: &mut Option<String>,
    ) -> Result<usize> {
        position += 1; // Skip "Ontology"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            if position < tokens.len() && tokens[position].starts_with('<') {
                let iri_str = tokens[position].trim_matches(['<', '>'].as_ref());
                if url::Url::parse(iri_str).is_ok() {
                    ontology.set_iri(crate::ontology::IRI::new(iri_str));
                    // Store base IRI for resolving relative IRIs
                    *base_iri = Some(iri_str.to_string());
                    // Add default prefix (empty string) for relative IRIs starting with ":"
                    // — but only when the document did **not** declare one itself:
                    // `Prefix(:=<http://example.org/default#>)` + an ontology IRI of
                    // `http://example.org/onto` must keep resolving `:A` to
                    // `http://example.org/default#A` (B3: the ontology IRI used to
                    // silently overwrite the explicit `""` prefix).
                    if !prefixes.contains_key("") {
                        let default_base = if iri_str.ends_with('#') || iri_str.ends_with('/') {
                            iri_str.to_string()
                        } else {
                            format!("{iri_str}#")
                        };
                        prefixes.insert(String::new(), default_base);
                    }
                }
                position += 1;
            }

            // Parse content inside the ontology declaration
            let mut paren_count = 1;

            while position < tokens.len() && paren_count > 0 {
                if tokens[position] == "(" {
                    paren_count += 1;
                } else if tokens[position] == ")" {
                    paren_count -= 1;
                    if paren_count == 0 {
                        break; // Exit when we find the matching closing parenthesis
                    }
                }

                // Parse statements inside the ontology
                if paren_count == 1 {
                    // Only parse top-level statements
                    position =
                        self.parse_statement(tokens, position, ontology, prefixes, base_iri)?;
                } else {
                    position += 1;
                }
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip final ")"
            }
        }

        Ok(position)
    }

    /// Parse declaration: Declaration(Class(<IRI>))
    fn parse_declaration(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        _base_iri: &Option<String>,
    ) -> Result<usize> {
        position += 1; // Skip "Declaration"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            if position < tokens.len() {
                match tokens[position].as_str() {
                    "Class" => {
                        position += 1;
                        if position < tokens.len() && tokens[position] == "(" {
                            position += 1;
                            if position < tokens.len() {
                                let iri = self.expand_iri(&tokens[position], prefixes)?;
                                let class = crate::ontology::Class {
                                    iri: url::Url::parse(&iri)
                                        .map_err(|e| {
                                            Error::ontology_parsing(format!("Invalid IRI: {e}"))
                                        })?
                                        .into(),
                                };
                                ontology.add_class(class);
                                position += 1;
                            }
                            if position < tokens.len() && tokens[position] == ")" {
                                position += 1;
                            }
                        }
                    }
                    "ObjectProperty" => {
                        position += 1;
                        if position < tokens.len() && tokens[position] == "(" {
                            position += 1;
                            if position < tokens.len() {
                                let iri = self.expand_iri(&tokens[position], prefixes)?;
                                ontology.add_object_property(crate::ontology::ObjectProperty {
                                    iri: crate::ontology::IRI::new(&iri),
                                });
                                position += 1;
                            }
                            if position < tokens.len() && tokens[position] == ")" {
                                position += 1;
                            }
                        }
                    }
                    "DataProperty" => {
                        position += 1;
                        if position < tokens.len() && tokens[position] == "(" {
                            position += 1;
                            if position < tokens.len() {
                                let iri = self.expand_iri(&tokens[position], prefixes)?;
                                let axiom = crate::ontology::DeclarationAxiom {
                                    id: generate_axiom_id(),
                                    entity: crate::ontology::Entity::DataProperty(
                                        crate::ontology::IRI::new(&iri),
                                    ),
                                };
                                ontology.add_axiom(crate::ontology::Axiom::Declaration(axiom));
                                position += 1;
                            }
                            if position < tokens.len() && tokens[position] == ")" {
                                position += 1;
                            }
                        }
                    }
                    "NamedIndividual" => {
                        position += 1;
                        if position < tokens.len() && tokens[position] == "(" {
                            position += 1;
                            if position < tokens.len() {
                                let iri = self.expand_iri(&tokens[position], prefixes)?;
                                let axiom = crate::ontology::DeclarationAxiom {
                                    id: generate_axiom_id(),
                                    entity: crate::ontology::Entity::NamedIndividual(
                                        crate::ontology::IRI::new(&iri),
                                    ),
                                };
                                ontology.add_axiom(crate::ontology::Axiom::Declaration(axiom));
                                position += 1;
                            }
                            if position < tokens.len() && tokens[position] == ")" {
                                position += 1;
                            }
                        }
                    }
                    "AnnotationProperty" => {
                        position += 1;
                        if position < tokens.len() && tokens[position] == "(" {
                            position += 1;
                            if position < tokens.len() {
                                let iri = self.expand_iri(&tokens[position], prefixes)?;
                                let axiom = crate::ontology::DeclarationAxiom {
                                    id: generate_axiom_id(),
                                    entity: crate::ontology::Entity::AnnotationProperty(
                                        crate::ontology::IRI::new(&iri),
                                    ),
                                };
                                ontology.add_axiom(crate::ontology::Axiom::Declaration(axiom));
                                position += 1;
                            }
                            if position < tokens.len() && tokens[position] == ")" {
                                position += 1;
                            }
                        }
                    }
                    "Datatype" => {
                        position += 1;
                        if position < tokens.len() && tokens[position] == "(" {
                            position += 1;
                            if position < tokens.len() {
                                let iri = self.expand_iri(&tokens[position], prefixes)?;
                                let axiom = crate::ontology::DeclarationAxiom {
                                    id: generate_axiom_id(),
                                    entity: crate::ontology::Entity::Datatype(
                                        crate::ontology::IRI::new(&iri),
                                    ),
                                };
                                ontology.add_axiom(crate::ontology::Axiom::Declaration(axiom));
                                position += 1;
                            }
                            if position < tokens.len() && tokens[position] == ")" {
                                position += 1;
                            }
                        }
                    }
                    _ => position += 1,
                }
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }

        Ok(position)
    }

    /// Parse the `ObjectProperty` production inside an OPE: a bare IRI (full
    /// `<...>` or abbreviated) or the explicit `ObjectProperty( IRI )` wrapper.
    /// Errors always name the offending token.
    fn parse_named_object_property(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(crate::ontology::ObjectProperty, usize)> {
        if position >= tokens.len() {
            return Err(Error::ontology_parsing(
                "Unexpected end of tokens while parsing an object property".to_string(),
            ));
        }

        if tokens[position] == "ObjectProperty" {
            let wrapper = tokens[position].clone();
            position += 1;
            if position >= tokens.len() || tokens[position] != "(" {
                return Err(Error::ontology_parsing(format!(
                    "Expected '(' after '{wrapper}', found {}",
                    describe_token(tokens, position)
                )));
            }
            position += 1;
            if position >= tokens.len() {
                return Err(Error::ontology_parsing(
                    "Expected object property IRI inside ObjectProperty(...)".to_string(),
                ));
            }
            let iri_token = tokens[position].clone();
            let property_iri = self.expand_iri(&iri_token, prefixes)?;
            position += 1;
            // Keep this wrapper strict: unlike the historical bare-IRI path,
            // no document relies on an unclosed `ObjectProperty(` being tolerated.
            if position >= tokens.len() || tokens[position] != ")" {
                return Err(Error::ontology_parsing(format!(
                    "Expected ')' after ObjectProperty({iri_token}), found {}",
                    describe_token(tokens, position)
                )));
            }
            position += 1;
            let property = crate::ontology::ObjectProperty {
                iri: url::Url::parse(&property_iri)
                    .map_err(|e| {
                        Error::ontology_parsing(format!("Invalid property IRI '{iri_token}': {e}"))
                    })?
                    .into(),
            };
            return Ok((property, position));
        }

        let token = &tokens[position];
        let property_iri = self.expand_iri(token, prefixes)?;
        position += 1;
        let property = crate::ontology::ObjectProperty {
            iri: url::Url::parse(&property_iri)
                .map_err(|e| {
                    Error::ontology_parsing(format!("Invalid property IRI '{token}': {e}"))
                })?
                .into(),
        };
        Ok((property, position))
    }

    /// Parse one OWL 2 `ObjectPropertyExpression` — a named property,
    /// `ObjectInverseOf( ObjectProperty )`, or an `ObjectPropertyChain` where
    /// the grammar allows one. This is the **single shared helper** used by
    /// every OPE position: functionality axioms, domain/range, assertions,
    /// keys, the characteristic axioms, the property hierarchy and all object
    /// property class expressions. Positions that take only a named property
    /// (e.g. `Declaration(ObjectProperty(...))`) deliberately do not call it.
    fn parse_object_property_expression(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(crate::ontology::ObjectPropertyExpression, usize)> {
        if position >= tokens.len() {
            return Err(Error::ontology_parsing(
                "Unexpected end of tokens while parsing object property expression".to_string(),
            ));
        }

        let token = &tokens[position];

        // Handle ObjectPropertyChain (the historical reader accepted it in
        // every OPE position; strict chain placement is out of scope here).
        if token == "ObjectPropertyChain" {
            position += 1; // Skip "ObjectPropertyChain"
            if position < tokens.len() && tokens[position] == "(" {
                position += 1; // Skip "("

                let mut chain: Vec<crate::ontology::ObjectPropertyExpression> = Vec::new();
                while position < tokens.len() && tokens[position] != ")" {
                    let (prop, new_pos) =
                        self.parse_object_property_expression(tokens, position, prefixes)?;
                    chain.push(prop);
                    position = new_pos;
                }

                if position < tokens.len() && tokens[position] == ")" {
                    position += 1; // Skip ")"
                }

                if chain.len() < 2 {
                    return Err(Error::ontology_parsing(
                        "ObjectPropertyChain must contain at least 2 properties".to_string(),
                    ));
                }

                Ok((
                    crate::ontology::ObjectPropertyExpression::PropertyChain(chain),
                    position,
                ))
            } else {
                Err(Error::ontology_parsing(format!(
                    "Expected '(' after '{token}', found {}",
                    describe_token(tokens, position)
                )))
            }
        // Handle ObjectInverseOf: accepts both `ObjectInverseOf( :p )` and the
        // explicit `ObjectInverseOf( ObjectProperty( <iri> ) )` writer form.
        } else if token == "ObjectInverseOf" {
            position += 1; // Skip "ObjectInverseOf"
            if position >= tokens.len() || tokens[position] != "(" {
                return Err(Error::ontology_parsing(format!(
                    "Expected '(' after '{token}', found {}",
                    describe_token(tokens, position)
                )));
            }
            position += 1; // Skip "("

            let (property, new_pos) =
                self.parse_named_object_property(tokens, position, prefixes)?;
            position = new_pos;

            // Lenient about a missing ')' exactly as the historical reader was;
            // the enclosing axiom parser treats end-of-input as a close too.
            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }

            Ok((
                crate::ontology::ObjectPropertyExpression::InverseObjectProperty(property),
                position,
            ))
        } else {
            // Named property expression (bare IRI or `ObjectProperty(<IRI>)`).
            let (property, new_pos) =
                self.parse_named_object_property(tokens, position, prefixes)?;
            Ok((
                crate::ontology::ObjectPropertyExpression::ObjectProperty(property),
                new_pos,
            ))
        }
    }

    /// Parse `SubObjectPropertyOf` axiom:
    /// `SubObjectPropertyOf`(<sub> <super>) where sub may be `ObjectPropertyChain`(...)
    fn parse_sub_object_property_of(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "SubObjectPropertyOf"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            // Parse sub-property (simple IRI, ObjectInverseOf, or ObjectPropertyChain)
            let (sub_property, new_pos) =
                self.parse_object_property_expression(tokens, position, prefixes)?;
            position = new_pos;

            // Parse super-property
            let (super_property, new_pos) =
                self.parse_object_property_expression(tokens, position, prefixes)?;
            position = new_pos;

            let axiom = crate::ontology::SubObjectPropertyOfAxiom {
                id: generate_axiom_id(),
                sub_property,
                super_property,
                annotations: axiom_annotations,
            };
            ontology.add_axiom(crate::ontology::Axiom::SubObjectPropertyOf(axiom));

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }
        Ok(position)
    }

    /// Generic property characteristic axiom parser
    /// Used for `AsymmetricObjectProperty`, `IrreflexiveObjectProperty`
    fn parse_property_char_axiom(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        make_axiom: fn(
            crate::ontology::ObjectPropertyExpression,
            Vec<crate::ontology::Annotation>,
        ) -> crate::ontology::Axiom,
    ) -> Result<usize> {
        position += 1; // Skip axiom keyword
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            if position < tokens.len() {
                let (property, new_pos) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = new_pos;
                let axiom = make_axiom(property, axiom_annotations);
                ontology.add_axiom(axiom);
            }
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `DisjointUnion` axiom: DisjointUnion(Class CE CE ...)
    fn parse_disjoint_union(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let (cls, new_pos) = self.parse_class_expression(tokens, position, prefixes)?;
            position = new_pos;
            let mut parts = Vec::new();
            while position < tokens.len() && tokens[position] != ")" {
                let (ce, new_pos) = self.parse_class_expression(tokens, position, prefixes)?;
                parts.push(ce);
                position = new_pos;
            }
            let axiom = crate::ontology::DisjointUnionAxiom {
                id: generate_axiom_id(),
                class: cls,
                disjoint_classes: parts,
                annotations: axiom_annotations,
            };
            ontology.add_axiom(crate::ontology::Axiom::DisjointUnion(axiom));
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `ObjectPropertyDomain` or `ObjectPropertyRange`
    fn parse_obj_prop_domain_range(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        is_domain: bool,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let (op, new_pos) =
                self.parse_object_property_expression(tokens, position, prefixes)?;
            position = new_pos;
            let (ce, new_pos) = self.parse_class_expression(tokens, position, prefixes)?;
            position = new_pos;
            if is_domain {
                let axiom = crate::ontology::ObjectPropertyDomainAxiom {
                    id: generate_axiom_id(),
                    property: op,
                    domain: ce,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::ObjectPropertyDomain(axiom));
            } else {
                let axiom = crate::ontology::ObjectPropertyRangeAxiom {
                    id: generate_axiom_id(),
                    property: op,
                    range: ce,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::ObjectPropertyRange(axiom));
            }
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `InverseObjectProperties` axiom
    fn parse_inverse_object_properties(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let (p1, new_pos) =
                self.parse_object_property_expression(tokens, position, prefixes)?;
            position = new_pos;
            let (p2, new_pos) =
                self.parse_object_property_expression(tokens, position, prefixes)?;
            position = new_pos;
            let axiom = crate::ontology::InverseObjectPropertiesAxiom {
                id: generate_axiom_id(),
                property1: p1,
                property2: p2,
                annotations: axiom_annotations,
            };
            ontology.add_axiom(crate::ontology::Axiom::InverseObjectProperties(axiom));
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `SubDataPropertyOf` axiom
    fn parse_sub_data_property_of(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let sub_iri = self.expand_iri(&tokens[position], prefixes)?;
            position += 1;
            let super_property_iri = self.expand_iri(&tokens[position], prefixes)?;
            position += 1;
            let axiom = crate::ontology::SubDataPropertyOfAxiom {
                id: generate_axiom_id(),
                sub_property: crate::ontology::DataPropertyExpression::DataProperty(
                    crate::ontology::DataProperty {
                        iri: crate::ontology::IRI::new(&sub_iri),
                    },
                ),
                super_property: crate::ontology::DataPropertyExpression::DataProperty(
                    crate::ontology::DataProperty {
                        iri: crate::ontology::IRI::new(&super_property_iri),
                    },
                ),
                annotations: axiom_annotations,
            };
            ontology.add_axiom(crate::ontology::Axiom::SubDataPropertyOf(axiom));
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `DataPropertyDomain` or `DataPropertyRange`
    fn parse_data_prop_domain_range(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        is_domain: bool,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let dp_iri = self.expand_iri(&tokens[position], prefixes)?;
            position += 1;
            let dpe = crate::ontology::DataPropertyExpression::DataProperty(
                crate::ontology::DataProperty {
                    iri: crate::ontology::IRI::new(&dp_iri),
                },
            );
            if is_domain {
                let (ce, new_pos) = self.parse_class_expression(tokens, position, prefixes)?;
                position = new_pos;
                let axiom = crate::ontology::DataPropertyDomainAxiom {
                    id: generate_axiom_id(),
                    property: dpe,
                    domain: ce,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::DataPropertyDomain(axiom));
            } else {
                let (dr, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                position = new_pos;
                let axiom = crate::ontology::DataPropertyRangeAxiom {
                    id: generate_axiom_id(),
                    property: dpe,
                    range: dr,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::DataPropertyRange(axiom));
            }
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `SameIndividual` or `DifferentIndividuals`
    fn parse_same_or_diff_individuals(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        is_same: bool,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let mut individuals = Vec::new();
            while position < tokens.len() && tokens[position] != ")" {
                individuals.push(self.parse_individual_from_token(&tokens[position], prefixes)?);
                position += 1;
            }
            if is_same {
                let axiom = crate::ontology::SameIndividualAxiom {
                    id: generate_axiom_id(),
                    individuals,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::SameIndividual(axiom));
            } else {
                let axiom = crate::ontology::DifferentIndividualsAxiom {
                    id: generate_axiom_id(),
                    individuals,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::DifferentIndividuals(axiom));
            }
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `DataPropertyAssertion` axiom
    fn parse_data_property_assertion(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let dp_iri = self.expand_iri(&tokens[position], prefixes)?;
            position += 1;
            let individual = self.parse_individual_from_token(&tokens[position], prefixes)?;
            position += 1;
            let (literal, new_pos) = self.parse_literal_token(tokens, position, prefixes)?;
            position = new_pos;
            let axiom = crate::ontology::DataPropertyAssertionAxiom {
                id: generate_axiom_id(),
                property: crate::ontology::DataPropertyExpression::DataProperty(
                    crate::ontology::DataProperty {
                        iri: crate::ontology::IRI::new(&dp_iri),
                    },
                ),
                individual,
                value: literal,
                annotations: axiom_annotations,
            };
            ontology.add_axiom(crate::ontology::Axiom::DataPropertyAssertion(axiom));
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `NegativeObjectPropertyAssertion`
    fn parse_negative_obj_prop_assertion(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            if position >= tokens.len() {
                return Err(Error::ontology_parsing(format!(
                    "Expected object property expression in NegativeObjectPropertyAssertion, found {}",
                    describe_token(tokens, position)
                )));
            }
            let (property, new_pos) =
                self.parse_object_property_expression(tokens, position, prefixes)?;
            position = new_pos;
            if position >= tokens.len() {
                return Err(Error::ontology_parsing(format!(
                    "Expected source individual in NegativeObjectPropertyAssertion, found {}",
                    describe_token(tokens, position)
                )));
            }
            let source = self.parse_individual_from_token(&tokens[position], prefixes)?;
            position += 1;
            if position >= tokens.len() {
                return Err(Error::ontology_parsing(format!(
                    "Expected target individual in NegativeObjectPropertyAssertion, found {}",
                    describe_token(tokens, position)
                )));
            }
            let target = self.parse_individual_from_token(&tokens[position], prefixes)?;
            position += 1;
            let axiom = crate::ontology::NegativeObjectPropertyAssertionAxiom {
                id: generate_axiom_id(),
                property,
                source,
                target,
                annotations: axiom_annotations,
            };
            ontology.add_axiom(crate::ontology::Axiom::NegativeObjectPropertyAssertion(
                axiom,
            ));
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `NegativeDataPropertyAssertion`
    fn parse_negative_data_prop_assertion(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let dp_iri = self.expand_iri(&tokens[position], prefixes)?;
            position += 1;
            let individual = self.parse_individual_from_token(&tokens[position], prefixes)?;
            position += 1;
            let (literal, new_pos) = self.parse_literal_token(tokens, position, prefixes)?;
            position = new_pos;
            let axiom = crate::ontology::NegativeDataPropertyAssertionAxiom {
                id: generate_axiom_id(),
                property: crate::ontology::DataPropertyExpression::DataProperty(
                    crate::ontology::DataProperty {
                        iri: crate::ontology::IRI::new(&dp_iri),
                    },
                ),
                individual,
                value: literal,
                annotations: axiom_annotations,
            };
            ontology.add_axiom(crate::ontology::Axiom::NegativeDataPropertyAssertion(axiom));
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `AnnotationAssertion` axiom
    fn parse_functional_annotation_assertion(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            if position < tokens.len() {
                let prop_iri = self.expand_iri(&tokens[position], prefixes)?;
                position += 1;
                let subj = if position < tokens.len() {
                    let subj_token = &tokens[position];
                    crate::ontology::AnnotationSubject::IRI(crate::ontology::IRI::new(
                        &self.expand_iri(subj_token, prefixes)?,
                    ))
                } else {
                    return Err(Error::ontology_parsing(
                        "Expected annotation subject".to_string(),
                    ));
                };
                position += 1;
                let value = if position < tokens.len() {
                    let val_token = &tokens[position];
                    if val_token.starts_with('"') {
                        crate::ontology::AnnotationValue::Literal(crate::ontology::Literal::new(
                            val_token.trim_matches('"').to_string(),
                        ))
                    } else if val_token.starts_with('<') {
                        let iri = self.expand_iri(val_token, prefixes)?;
                        crate::ontology::AnnotationValue::IRI(crate::ontology::IRI::new(&iri))
                    } else if val_token.starts_with("_:") {
                        crate::ontology::AnnotationValue::AnonymousIndividual(
                            crate::ontology::AnonymousIndividual::new(
                                val_token.trim_start_matches("_:").to_string(),
                            ),
                        )
                    } else {
                        crate::ontology::AnnotationValue::Literal(crate::ontology::Literal::new(
                            val_token.clone(),
                        ))
                    }
                } else {
                    return Err(Error::ontology_parsing(
                        "Expected annotation value".to_string(),
                    ));
                };
                position += 1;
                let axiom = crate::ontology::AnnotationAssertionAxiom {
                    id: generate_axiom_id(),
                    property: crate::ontology::AnnotationProperty {
                        iri: crate::ontology::IRI::new(&prop_iri),
                    },
                    subject: subj,
                    value,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::AnnotationAssertion(axiom));
            }
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse an individual from a token, handling both named (IRI) and anonymous (_:nodeId).
    fn parse_individual_from_token(
        &self,
        token: &str,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<crate::ontology::Individual> {
        if let Some(stripped) = token.strip_prefix("_:") {
            Ok(crate::ontology::Individual::Anonymous(
                crate::ontology::AnonymousIndividual::new(stripped.to_string()),
            ))
        } else {
            let iri = self.expand_iri(token, prefixes)?;
            Ok(crate::ontology::Individual::Named(
                crate::ontology::NamedIndividual {
                    iri: crate::ontology::IRI::new(&iri),
                },
            ))
        }
    }

    /// Parse a literal value from tokens at the given position.
    /// Handles plain `"val"`, typed `"val"^^<datatype>`, and language-tagged `"val"@lang`.
    /// Returns the literal and advances position past the literal + optional datatype/lang.
    fn parse_literal_token(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(crate::ontology::Literal, usize)> {
        if position >= tokens.len() {
            return Err(Error::ontology_parsing(
                "Expected literal value".to_string(),
            ));
        }
        let val_token = &tokens[position];
        let value = val_token.trim_matches('"').to_string();
        position += 1;

        // Typed literal: "val"^^<datatype_iri> — a malformed datatype is an
        // error, never a silent downgrade to an untyped literal (this matches
        // the data-range literal paths).
        if position < tokens.len() && tokens[position] == "^^" {
            position += 1; // skip ^^
            if position >= tokens.len() {
                return Err(Error::ontology_parsing(
                    "Expected datatype after ^^".to_string(),
                ));
            }
            let dt_iri = self.expand_iri(&tokens[position], prefixes)?;
            position += 1;
            let url = url::Url::parse(&dt_iri)
                .map_err(|e| Error::ontology_parsing(format!("Invalid datatype IRI: {e}")))?;
            return Ok((
                crate::ontology::Literal {
                    value,
                    language: None,
                    datatype: Some(url),
                },
                position,
            ));
        }
        // Language-tagged literal: "val"@lang (the tokenizer emits the tag as
        // its own `@lang` token right after the closing quote)
        if position < tokens.len() && tokens[position].starts_with('@') {
            let lang = tokens[position].trim_start_matches('@').to_string();
            position += 1;
            return Ok((
                crate::ontology::Literal {
                    value,
                    language: Some(lang),
                    datatype: None,
                },
                position,
            ));
        }

        Ok((
            crate::ontology::Literal {
                value,
                language: None,
                datatype: None,
            },
            position,
        ))
    }

    /// Parse a list of object property IRIs for EquivalentObjectProperties/DisjointObjectProperties
    fn parse_obj_prop_list(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        is_equivalent: bool,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let mut properties = Vec::new();
            while position < tokens.len() && tokens[position] != ")" {
                let (op, new_pos) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = new_pos;
                properties.push(op);
            }
            if is_equivalent {
                let axiom = crate::ontology::EquivalentObjectPropertiesAxiom {
                    id: generate_axiom_id(),
                    properties,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::EquivalentObjectProperties(axiom));
            } else {
                let axiom = crate::ontology::DisjointObjectPropertiesAxiom {
                    id: generate_axiom_id(),
                    properties,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::DisjointObjectProperties(axiom));
            }
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse a list of data property IRIs for EquivalentDataProperties/DisjointDataProperties
    fn parse_data_prop_list(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        is_equivalent: bool,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            let mut properties = Vec::new();
            while position < tokens.len() && tokens[position] != ")" {
                let dp_iri = self.expand_iri(&tokens[position], prefixes)?;
                position += 1;
                properties.push(crate::ontology::DataPropertyExpression::DataProperty(
                    crate::ontology::DataProperty {
                        iri: crate::ontology::IRI::new(&dp_iri),
                    },
                ));
            }
            if is_equivalent {
                let axiom = crate::ontology::EquivalentDataPropertiesAxiom {
                    id: generate_axiom_id(),
                    properties,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::EquivalentDataProperties(axiom));
            } else {
                let axiom = crate::ontology::DisjointDataPropertiesAxiom {
                    id: generate_axiom_id(),
                    properties,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::DisjointDataProperties(axiom));
            }
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse `FunctionalDataProperty` axiom
    fn parse_functional_data_property(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1;
        if position < tokens.len() && tokens[position] == "(" {
            position += 1;
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;
            if position < tokens.len() {
                let dp_iri = self.expand_iri(&tokens[position], prefixes)?;
                position += 1;
                let axiom = crate::ontology::FunctionalDataPropertyAxiom {
                    id: generate_axiom_id(),
                    property: crate::ontology::DataPropertyExpression::DataProperty(
                        crate::ontology::DataProperty {
                            iri: crate::ontology::IRI::new(&dp_iri),
                        },
                    ),
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::FunctionalDataProperty(axiom));
            }
            if position < tokens.len() && tokens[position] == ")" {
                position += 1;
            }
        }
        Ok(position)
    }

    /// Parse a data range from tokens
    #[inline(always)]
    fn parse_data_range(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(crate::ontology::DataRange, usize)> {
        if position >= tokens.len() {
            return Err(Error::ontology_parsing(
                "Unexpected end of tokens while parsing data range".to_string(),
            ));
        }

        let token = &tokens[position];

        // Handle complex data ranges
        match token.as_str() {
            "DataIntersectionOf" => {
                position += 1; // Skip "DataIntersectionOf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    let mut ranges = Vec::new();
                    while position < tokens.len() && tokens[position] != ")" {
                        let (range, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                        ranges.push(range);
                        position = new_pos;
                    }

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }

                    Ok((
                        crate::ontology::DataRange::DataIntersectionOf(ranges),
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataIntersectionOf".to_string(),
                    ))
                }
            }
            "DataUnionOf" => {
                position += 1; // Skip "DataUnionOf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    let mut ranges = Vec::new();
                    while position < tokens.len() && tokens[position] != ")" {
                        let (range, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                        ranges.push(range);
                        position = new_pos;
                    }

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }

                    Ok((crate::ontology::DataRange::DataUnionOf(ranges), position))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataUnionOf".to_string(),
                    ))
                }
            }
            "DataComplementOf" => {
                position += 1; // Skip "DataComplementOf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    let (range, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                    position = new_pos;

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }

                    Ok((
                        crate::ontology::DataRange::DataComplementOf(Box::new(range)),
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataComplementOf".to_string(),
                    ))
                }
            }
            "DataOneOf" => {
                position += 1; // Skip "DataOneOf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    let mut literals = Vec::new();
                    while position < tokens.len() && tokens[position] != ")" {
                        // Shared literal parser: plain / `^^datatype` /
                        // language-tagged `"v"@lang` (the inline version used
                        // to swallow the `@lang` token as a second literal)
                        let (literal, new_pos) =
                            self.parse_literal_token(tokens, position, prefixes)?;
                        position = new_pos;
                        literals.push(literal);
                    }

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }

                    Ok((crate::ontology::DataRange::DataOneOf(literals), position))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataOneOf".to_string(),
                    ))
                }
            }
            "DatatypeRestriction" => {
                position += 1; // Skip "DatatypeRestriction"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse base datatype
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected base datatype in DatatypeRestriction".to_string(),
                        ));
                    }
                    let base_datatype_iri = self.expand_iri(&tokens[position], prefixes)?;
                    position += 1;

                    // Parse facet-value pairs
                    let mut restrictions = Vec::new();
                    while position < tokens.len() && tokens[position] != ")" {
                        // Parse facet IRI
                        let facet_iri = self.expand_iri(&tokens[position], prefixes)?;
                        position += 1;

                        // Parse literal value
                        if position >= tokens.len() {
                            return Err(Error::ontology_parsing(
                                "Expected literal value after facet in DatatypeRestriction"
                                    .to_string(),
                            ));
                        }
                        let literal_token = &tokens[position];
                        position += 1;

                        // Parse literal with potential datatype
                        let literal = if position < tokens.len() && tokens[position] == "^^" {
                            position += 1; // Skip "^^"
                            if position >= tokens.len() {
                                return Err(Error::ontology_parsing(
                                    "Expected datatype after ^^".to_string(),
                                ));
                            }
                            let datatype_iri = self.expand_iri(&tokens[position], prefixes)?;
                            position += 1;

                            crate::ontology::Literal {
                                value: literal_token.trim_matches('"').to_string(),
                                language: None,
                                datatype: Some(url::Url::parse(&datatype_iri).map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid datatype IRI: {e}"))
                                })?),
                            }
                        } else {
                            crate::ontology::Literal {
                                value: literal_token.trim_matches('"').to_string(),
                                language: None,
                                datatype: None,
                            }
                        };

                        restrictions.push(crate::ontology::FacetRestriction {
                            facet: url::Url::parse(&facet_iri)
                                .map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid facet IRI: {e}"))
                                })?
                                .into(),
                            value: literal,
                        });
                    }

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }

                    Ok((
                        crate::ontology::DataRange::DatatypeRestriction {
                            datatype: url::Url::parse(&base_datatype_iri)
                                .map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid datatype IRI: {e}"))
                                })?
                                .into(),
                            restrictions,
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DatatypeRestriction".to_string(),
                    ))
                }
            }
            _ => {
                // Simple datatype IRI
                let datarange_iri = self.expand_iri(&tokens[position], prefixes)?;
                position += 1;

                Ok((
                    crate::ontology::DataRange::Datatype(
                        url::Url::parse(&datarange_iri)
                            .map_err(|e| {
                                Error::ontology_parsing(format!("Invalid datatype IRI: {e}"))
                            })?
                            .into(),
                    ),
                    position,
                ))
            }
        }
    }

    /// Parse a class expression from tokens
    #[inline(always)]
    fn parse_class_expression(
        &self,
        tokens: &[String],
        mut position: usize,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<(ClassExpression, usize)> {
        if position >= tokens.len() {
            return Err(Error::ontology_parsing(
                "Unexpected end of tokens while parsing class expression".to_string(),
            ));
        }

        let token = &tokens[position];

        // Handle complex class expressions
        match token.as_str() {
            "DataHasValue" => {
                position += 1; // Skip "DataHasValue"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse data property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected data property after DataHasValue(".to_string(),
                        ));
                    }
                    let property_iri = self.expand_iri(&tokens[position], prefixes)?;
                    position += 1;

                    // Parse literal value: plain `"v"`, typed `"v"^^<dt>`,
                    // or language-tagged `"v"@lang` (F: the data-restriction
                    // path used to drop/replace the language tag)
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected literal value in DataHasValue".to_string(),
                        ));
                    }
                    let (literal, new_pos) =
                        self.parse_literal_token(tokens, position, prefixes)?;
                    position = new_pos;

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    let property = crate::ontology::DataPropertyExpression::DataProperty(
                        crate::ontology::DataProperty {
                            iri: url::Url::parse(&property_iri)
                                .map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid property IRI: {e}"))
                                })?
                                .into(),
                        },
                    );

                    Ok((
                        ClassExpression::DataHasValue {
                            property,
                            value: literal,
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataHasValue".to_string(),
                    ))
                }
            }
            "DataSomeValuesFrom" => {
                position += 1; // Skip "DataSomeValuesFrom"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse data property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected data property after DataSomeValuesFrom(".to_string(),
                        ));
                    }
                    let property_iri = self.expand_iri(&tokens[position], prefixes)?;
                    position += 1;

                    // Parse data range using the helper function
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected data range in DataSomeValuesFrom".to_string(),
                        ));
                    }

                    let (filler, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                    position = new_pos;

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    let property = crate::ontology::DataPropertyExpression::DataProperty(
                        crate::ontology::DataProperty {
                            iri: url::Url::parse(&property_iri)
                                .map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid property IRI: {e}"))
                                })?
                                .into(),
                        },
                    );

                    Ok((
                        ClassExpression::DataSomeValuesFrom { property, filler },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataSomeValuesFrom".to_string(),
                    ))
                }
            }
            "DataAllValuesFrom" => {
                position += 1; // Skip "DataAllValuesFrom"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse data property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected data property after DataAllValuesFrom(".to_string(),
                        ));
                    }
                    let property_iri = self.expand_iri(&tokens[position], prefixes)?;
                    position += 1;

                    // Parse data range using the helper function
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected data range in DataAllValuesFrom".to_string(),
                        ));
                    }

                    let (filler, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                    position = new_pos;

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    let property = crate::ontology::DataPropertyExpression::DataProperty(
                        crate::ontology::DataProperty {
                            iri: url::Url::parse(&property_iri)
                                .map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid property IRI: {e}"))
                                })?
                                .into(),
                        },
                    );

                    Ok((
                        ClassExpression::DataAllValuesFrom { property, filler },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataAllValuesFrom".to_string(),
                    ))
                }
            }
            "ObjectOneOf" => {
                position += 1; // Skip "ObjectOneOf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    let mut individuals = Vec::new();
                    while position < tokens.len() && tokens[position] != ")" {
                        let individual =
                            self.parse_individual_from_token(&tokens[position], prefixes)?;
                        individuals.push(individual);
                        position += 1;
                    }

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    Ok((ClassExpression::ObjectOneOf(individuals), position))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectOneOf".to_string(),
                    ))
                }
            }
            "ObjectIntersectionOf" => {
                position += 1; // Skip "ObjectIntersectionOf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    let mut expressions = Vec::new();
                    while position < tokens.len() && tokens[position] != ")" {
                        let (expr, new_pos) =
                            self.parse_class_expression(tokens, position, prefixes)?;
                        expressions.push(expr);
                        position = new_pos;
                    }

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }

                    Ok((ClassExpression::ObjectIntersectionOf(expressions), position))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectIntersectionOf".to_string(),
                    ))
                }
            }
            "ObjectUnionOf" => {
                position += 1; // Skip "ObjectUnionOf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    let mut expressions = Vec::new();
                    while position < tokens.len() && tokens[position] != ")" {
                        let (expr, new_pos) =
                            self.parse_class_expression(tokens, position, prefixes)?;
                        expressions.push(expr);
                        position = new_pos;
                    }

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }

                    Ok((ClassExpression::ObjectUnionOf(expressions), position))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectUnionOf".to_string(),
                    ))
                }
            }
            "ObjectComplementOf" => {
                position += 1; // Skip "ObjectComplementOf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    let (expr, new_pos) =
                        self.parse_class_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }

                    Ok((
                        ClassExpression::ObjectComplementOf(Box::new(expr)),
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectComplementOf".to_string(),
                    ))
                }
            }
            "ObjectSomeValuesFrom" => {
                position += 1; // Skip "ObjectSomeValuesFrom"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse object property expression using helper function
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected object property after ObjectSomeValuesFrom(".to_string(),
                        ));
                    }

                    let (property, new_pos) =
                        self.parse_object_property_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Parse filler class expression
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected class expression in ObjectSomeValuesFrom".to_string(),
                        ));
                    }
                    let (filler, new_pos) =
                        self.parse_class_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    Ok((
                        ClassExpression::ObjectSomeValuesFrom {
                            property,
                            filler: Box::new(filler),
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectSomeValuesFrom".to_string(),
                    ))
                }
            }
            "ObjectAllValuesFrom" => {
                position += 1; // Skip "ObjectAllValuesFrom"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse object property expression using helper function
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected object property after ObjectAllValuesFrom(".to_string(),
                        ));
                    }

                    let (property, new_pos) =
                        self.parse_object_property_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Parse filler class expression
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected class expression in ObjectAllValuesFrom".to_string(),
                        ));
                    }
                    let (filler, new_pos) =
                        self.parse_class_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    Ok((
                        ClassExpression::ObjectAllValuesFrom {
                            property,
                            filler: Box::new(filler),
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectAllValuesFrom".to_string(),
                    ))
                }
            }
            "ObjectMinCardinality" => {
                position += 1; // Skip "ObjectMinCardinality"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse cardinality number
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected cardinality number after ObjectMinCardinality(".to_string(),
                        ));
                    }
                    let cardinality: u32 = tokens[position].parse().map_err(|e| {
                        Error::ontology_parsing(format!("Invalid cardinality number: {e}"))
                    })?;
                    position += 1;

                    // Parse object property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected object property in ObjectMinCardinality".to_string(),
                        ));
                    }
                    let (property, new_pos) =
                        self.parse_object_property_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Parse optional filler class expression
                    // If the next token is ")", filler is omitted and defaults to owl:Thing
                    let filler = if position < tokens.len() && tokens[position] != ")" {
                        let (expr, new_pos) =
                            self.parse_class_expression(tokens, position, prefixes)?;
                        position = new_pos;
                        expr
                    } else {
                        // Default filler is owl:Thing
                        ClassExpression::Class(crate::ontology::Class {
                            iri: url::Url::parse("http://www.w3.org/2002/07/owl#Thing")
                                .expect("Failed to parse owl:Thing IRI")
                                .into(),
                        })
                    };

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    Ok((
                        ClassExpression::ObjectMinCardinality {
                            property,
                            cardinality,
                            filler: Box::new(filler),
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectMinCardinality".to_string(),
                    ))
                }
            }
            "ObjectMaxCardinality" => {
                position += 1; // Skip "ObjectMaxCardinality"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse cardinality number
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected cardinality number after ObjectMaxCardinality(".to_string(),
                        ));
                    }
                    let cardinality: u32 = tokens[position].parse().map_err(|e| {
                        Error::ontology_parsing(format!("Invalid cardinality number: {e}"))
                    })?;
                    position += 1;

                    // Parse object property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected object property in ObjectMaxCardinality".to_string(),
                        ));
                    }
                    let (property, new_pos) =
                        self.parse_object_property_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Parse optional filler class expression
                    // If the next token is ")", filler is omitted and defaults to owl:Thing
                    let filler = if position < tokens.len() && tokens[position] != ")" {
                        let (expr, new_pos) =
                            self.parse_class_expression(tokens, position, prefixes)?;
                        position = new_pos;
                        expr
                    } else {
                        // Default filler is owl:Thing
                        ClassExpression::Class(crate::ontology::Class {
                            iri: url::Url::parse("http://www.w3.org/2002/07/owl#Thing")
                                .expect("Failed to parse owl:Thing IRI")
                                .into(),
                        })
                    };

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    Ok((
                        ClassExpression::ObjectMaxCardinality {
                            property,
                            cardinality,
                            filler: Box::new(filler),
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectMaxCardinality".to_string(),
                    ))
                }
            }
            "ObjectExactCardinality" => {
                position += 1; // Skip "ObjectExactCardinality"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse cardinality number
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected cardinality number after ObjectExactCardinality(".to_string(),
                        ));
                    }
                    let cardinality: u32 = tokens[position].parse().map_err(|e| {
                        Error::ontology_parsing(format!("Invalid cardinality number: {e}"))
                    })?;
                    position += 1;

                    // Parse object property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected object property in ObjectExactCardinality".to_string(),
                        ));
                    }
                    let (property, new_pos) =
                        self.parse_object_property_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Parse optional filler class expression
                    // If the next token is ")", filler is omitted and defaults to owl:Thing
                    let filler = if position < tokens.len() && tokens[position] != ")" {
                        let (expr, new_pos) =
                            self.parse_class_expression(tokens, position, prefixes)?;
                        position = new_pos;
                        expr
                    } else {
                        // Default filler is owl:Thing
                        ClassExpression::Class(crate::ontology::Class {
                            iri: url::Url::parse("http://www.w3.org/2002/07/owl#Thing")
                                .expect("Failed to parse owl:Thing IRI")
                                .into(),
                        })
                    };

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    Ok((
                        ClassExpression::ObjectExactCardinality {
                            property,
                            cardinality,
                            filler: Box::new(filler),
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectExactCardinality".to_string(),
                    ))
                }
            }
            "ObjectHasValue" => {
                position += 1; // Skip "ObjectHasValue"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse object property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected object property after ObjectHasValue(".to_string(),
                        ));
                    }
                    let (property, new_pos) =
                        self.parse_object_property_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Parse individual
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected individual in ObjectHasValue".to_string(),
                        ));
                    }
                    let individual =
                        self.parse_individual_from_token(&tokens[position], prefixes)?;
                    position += 1;

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    Ok((
                        ClassExpression::ObjectHasValue {
                            property,
                            value: individual,
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectHasValue".to_string(),
                    ))
                }
            }
            "ObjectHasSelf" => {
                position += 1; // Skip "ObjectHasSelf"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse object property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected object property after ObjectHasSelf(".to_string(),
                        ));
                    }
                    let (property, new_pos) =
                        self.parse_object_property_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    // Skip closing ")"
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    Ok((ClassExpression::ObjectHasSelf { property }, position))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after ObjectHasSelf".to_string(),
                    ))
                }
            }
            "DataMinCardinality" => {
                position += 1; // Skip "DataMinCardinality"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse cardinality number
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected cardinality number after DataMinCardinality(".to_string(),
                        ));
                    }
                    let cardinality: u32 = tokens[position].parse().map_err(|e| {
                        Error::ontology_parsing(format!("Invalid cardinality number: {e}"))
                    })?;
                    position += 1;

                    // Parse data property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected data property in DataMinCardinality".to_string(),
                        ));
                    }
                    let property_iri = self.expand_iri(&tokens[position], prefixes)?;
                    position += 1;

                    // Skip closing ")" or parse optional data range filler
                    let filler = if position < tokens.len() && tokens[position] != ")" {
                        // Has a data range filler
                        let (range, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                        position = new_pos;
                        range
                    } else {
                        // No filler, use rdfs:Literal as default
                        crate::ontology::DataRange::Datatype(
                            url::Url::parse("http://www.w3.org/2000/01/rdf-schema#Literal")
                                .expect("Failed to complete operation successfully")
                                .into(),
                        )
                    };

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    let property = crate::ontology::DataPropertyExpression::DataProperty(
                        crate::ontology::DataProperty {
                            iri: url::Url::parse(&property_iri)
                                .map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid property IRI: {e}"))
                                })?
                                .into(),
                        },
                    );

                    Ok((
                        ClassExpression::DataMinCardinality {
                            property,
                            cardinality,
                            filler,
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataMinCardinality".to_string(),
                    ))
                }
            }
            "DataMaxCardinality" => {
                position += 1; // Skip "DataMaxCardinality"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse cardinality number
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected cardinality number after DataMaxCardinality(".to_string(),
                        ));
                    }
                    let cardinality: u32 = tokens[position].parse().map_err(|e| {
                        Error::ontology_parsing(format!("Invalid cardinality number: {e}"))
                    })?;
                    position += 1;

                    // Parse data property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected data property in DataMaxCardinality".to_string(),
                        ));
                    }
                    let property_iri = self.expand_iri(&tokens[position], prefixes)?;
                    position += 1;

                    // Skip closing ")" or parse optional data range filler
                    let filler = if position < tokens.len() && tokens[position] != ")" {
                        // Has a data range filler
                        let (range, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                        position = new_pos;
                        range
                    } else {
                        // No filler, use rdfs:Literal as default
                        crate::ontology::DataRange::Datatype(
                            url::Url::parse("http://www.w3.org/2000/01/rdf-schema#Literal")
                                .expect("Failed to complete operation successfully")
                                .into(),
                        )
                    };

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    let property = crate::ontology::DataPropertyExpression::DataProperty(
                        crate::ontology::DataProperty {
                            iri: url::Url::parse(&property_iri)
                                .map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid property IRI: {e}"))
                                })?
                                .into(),
                        },
                    );

                    Ok((
                        ClassExpression::DataMaxCardinality {
                            property,
                            cardinality,
                            filler,
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataMaxCardinality".to_string(),
                    ))
                }
            }
            "DataExactCardinality" => {
                position += 1; // Skip "DataExactCardinality"
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("

                    // Parse cardinality number
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected cardinality number after DataExactCardinality(".to_string(),
                        ));
                    }
                    let cardinality: u32 = tokens[position].parse().map_err(|e| {
                        Error::ontology_parsing(format!("Invalid cardinality number: {e}"))
                    })?;
                    position += 1;

                    // Parse data property
                    if position >= tokens.len() {
                        return Err(Error::ontology_parsing(
                            "Expected data property in DataExactCardinality".to_string(),
                        ));
                    }
                    let property_iri = self.expand_iri(&tokens[position], prefixes)?;
                    position += 1;

                    // Skip closing ")" or parse optional data range filler
                    let filler = if position < tokens.len() && tokens[position] != ")" {
                        // Has a data range filler
                        let (range, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
                        position = new_pos;
                        range
                    } else {
                        // No filler, use rdfs:Literal as default
                        crate::ontology::DataRange::Datatype(
                            url::Url::parse("http://www.w3.org/2000/01/rdf-schema#Literal")
                                .expect("Failed to complete operation successfully")
                                .into(),
                        )
                    };

                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1;
                    }

                    let property = crate::ontology::DataPropertyExpression::DataProperty(
                        crate::ontology::DataProperty {
                            iri: url::Url::parse(&property_iri)
                                .map_err(|e| {
                                    Error::ontology_parsing(format!("Invalid property IRI: {e}"))
                                })?
                                .into(),
                        },
                    );

                    Ok((
                        ClassExpression::DataExactCardinality {
                            property,
                            cardinality,
                            filler,
                        },
                        position,
                    ))
                } else {
                    Err(Error::ontology_parsing(
                        "Expected '(' after DataExactCardinality".to_string(),
                    ))
                }
            }
            _ => {
                // Check if this is a structural token (parentheses) or OWL keyword
                if is_structural_token(token) {
                    return Err(Error::ontology_parsing(format!(
                        "OWL keyword '{token}' cannot be used as a class name. Expected a class IRI or class expression."
                    )));
                }

                // Default: treat as a named class (IRI)
                let class_iri = self.expand_iri(token, prefixes)?;
                let class = crate::ontology::Class {
                    iri: url::Url::parse(&class_iri)
                        .map_err(|e| {
                            Error::ontology_parsing(format!("Invalid class IRI '{class_iri}': {e}"))
                        })?
                        .into(),
                };
                Ok((ClassExpression::Class(class), position + 1))
            }
        }
    }

    /// Parse `SubClassOf` axiom: `SubClassOf`(<subclass> <superclass>)
    fn parse_subclass_of(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        _base_iri: &Option<String>,
    ) -> Result<usize> {
        position += 1; // Skip "SubClassOf"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                // Parse subclass expression
                let (subclass, new_pos) =
                    self.parse_class_expression(tokens, position, prefixes)?;
                position = new_pos;

                // Parse superclass expression
                if position < tokens.len() {
                    let (superclass, new_pos) =
                        self.parse_class_expression(tokens, position, prefixes)?;
                    position = new_pos;

                    let axiom = crate::ontology::SubClassOfAxiom {
                        id: generate_axiom_id(),
                        subclass,
                        superclass,
                        annotations: axiom_annotations,
                    };
                    ontology.add_axiom(crate::ontology::Axiom::SubClassOf(axiom));
                }
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }

        Ok(position)
    }

    /// Parse `ClassAssertion` axiom: `ClassAssertion`(<class> <individual>)
    fn parse_class_assertion(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        _base_iri: &Option<String>,
    ) -> Result<usize> {
        position += 1; // Skip "ClassAssertion"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                // Parse class expression (can be simple IRI or complex expression like ObjectSomeValuesFrom)
                let (class_expr, new_pos) =
                    self.parse_class_expression(tokens, position, prefixes)?;
                position = new_pos;

                // Parse individual IRI
                if position >= tokens.len() {
                    return Err(Error::ontology_parsing(
                        "Expected individual IRI in ClassAssertion".to_string(),
                    ));
                }
                let individual = self.parse_individual_from_token(&tokens[position], prefixes)?;
                position += 1;

                let axiom = crate::ontology::ClassAssertionAxiom {
                    id: generate_axiom_id(),
                    class: class_expr,
                    individual,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::ClassAssertion(axiom));
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }

        Ok(position)
    }

    /// Parse `DisjointClasses` axiom: `DisjointClasses`(<class1> <class2> ...)
    fn parse_disjoint_classes(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        _base_iri: &Option<String>,
    ) -> Result<usize> {
        position += 1; // Skip "DisjointClasses"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            let mut classes = Vec::new();
            while position < tokens.len() && tokens[position] != ")" {
                // Parse class expression (could be simple class or complex expression)
                let (class_expr, new_pos) =
                    self.parse_class_expression(tokens, position, prefixes)?;
                classes.push(class_expr);
                position = new_pos;
            }

            if classes.len() >= 2 {
                let axiom = crate::ontology::DisjointClassesAxiom {
                    id: generate_axiom_id(),
                    classes,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::DisjointClasses(axiom));
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }

        Ok(position)
    }

    /// Parse `EquivalentClasses` axiom: `EquivalentClasses`(<class1> <class2> ...)
    fn parse_equivalent_classes(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
        _base_iri: &Option<String>,
    ) -> Result<usize> {
        position += 1; // Skip "EquivalentClasses"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            let mut classes = Vec::new();
            while position < tokens.len() && tokens[position] != ")" {
                // Parse class expression (could be simple class or complex expression)
                let (class_expr, new_pos) =
                    self.parse_class_expression(tokens, position, prefixes)?;
                classes.push(class_expr);
                position = new_pos;
            }

            if classes.len() >= 2 {
                let axiom = crate::ontology::EquivalentClassesAxiom {
                    id: generate_axiom_id(),
                    classes,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::EquivalentClasses(axiom));
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }

        Ok(position)
    }

    /// Parse `ObjectPropertyAssertion`: `ObjectPropertyAssertion`(<prop> <subj> <obj>)
    fn parse_object_property_assertion(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "ObjectPropertyAssertion"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                let (property, new_pos) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = new_pos;
                if position >= tokens.len() {
                    return Err(Error::ontology_parsing(format!(
                        "Expected source individual in ObjectPropertyAssertion, found {}",
                        describe_token(tokens, position)
                    )));
                }
                let subject = self.parse_individual_from_token(&tokens[position], prefixes)?;
                position += 1;
                if position >= tokens.len() {
                    return Err(Error::ontology_parsing(format!(
                        "Expected target individual in ObjectPropertyAssertion, found {}",
                        describe_token(tokens, position)
                    )));
                }
                let object = self.parse_individual_from_token(&tokens[position], prefixes)?;
                position += 1;

                let axiom = crate::ontology::ObjectPropertyAssertionAxiom {
                    id: generate_axiom_id(),
                    property,
                    source: subject,
                    target: object,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::ObjectPropertyAssertion(axiom));
            }

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }

        Ok(position)
    }

    /// Expand a prefixed IRI
    #[inline(always)]
    fn expand_iri(
        &self,
        iri: &str,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<String> {
        // Full IRIs in angle brackets can contain any text, including keywords
        if iri.starts_with('<') && iri.ends_with('>') {
            // Already a full IRI - extract content without validation
            return Ok(iri[1..iri.len() - 1].to_string());
        }

        // Handle blank nodes (_:nodeID)
        if let Some(stripped) = iri.strip_prefix("_:") {
            // Blank nodes are represented as-is in functional syntax
            // They are local identifiers within the ontology
            // Convert to a unique IRI in the blank node namespace
            return Ok(format!("http://www.w3.org/2002/07/owl#blank{stripped}"));
        }

        // Validate that non-bracketed tokens are not structural tokens or OWL keywords
        if is_structural_token(iri) {
            return Err(Error::ontology_parsing(format!(
                "OWL keyword '{iri}' cannot be used as an IRI. This may indicate a malformed construct or empty element."
            )));
        }

        if let Some(local) = iri.strip_prefix(':') {
            // Relative IRI with default prefix (e.g., ":Employee")
            if let Some(base) = prefixes.get("") {
                // Empty string key is the default prefix from ontology IRI
                Ok(format!("{base}{local}"))
            } else {
                // No base IRI defined, return as-is but this will likely fail validation
                Err(Error::ontology_parsing(format!(
                    "Relative IRI '{iri}' found but no base ontology IRI is defined. \
                     Relative IRIs require an ontology header like: Ontology(<http://example.org/> ...)"
                )))
            }
        } else if let Some(colon_pos) = iri.find(':') {
            // Prefixed IRI (e.g., "ex:Person")
            let prefix = &iri[..colon_pos];
            let local = &iri[colon_pos + 1..];

            if let Some(base) = prefixes.get(prefix) {
                let expanded = format!("{base}{local}");
                // Validate the expanded IRI can be parsed as a URL
                if url::Url::parse(&expanded).is_err() {
                    return Err(Error::ontology_parsing(format!(
                        "Invalid IRI: relative URL without a base. Original: '{iri}', Expanded: '{expanded}', Available prefixes: {prefixes:?}"
                    )));
                }
                Ok(expanded)
            } else {
                // Prefix not found - if it looks like it might be a URL scheme, return as-is
                // Otherwise, it's an error (e.g., undefined prefix)
                if prefix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
                    && local.starts_with("//")
                {
                    // Looks like a URL with scheme (e.g., http://, https://, ftp://)
                    Ok(iri.to_string())
                } else {
                    // Undefined prefix - create a more informative error
                    Err(Error::ontology_parsing(format!(
                        "Undefined prefix '{}' in IRI '{}'. Available prefixes: {:?}",
                        prefix,
                        iri,
                        prefixes.keys().collect::<Vec<_>>()
                    )))
                }
            }
        } else {
            // No colon found - this is a relative IRI without a prefix
            // This should have a default base IRI to resolve against
            Err(Error::ontology_parsing(format!(
                "Relative IRI '{}' without a prefix or base IRI. Available prefixes: {:?}",
                iri,
                prefixes.keys().collect::<Vec<_>>()
            )))
        }
    }

    /// Parse `HasKey` axiom: `HasKey`(<class> (<`object_properties`>) (<`data_properties`>))
    fn parse_has_key(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "HasKey"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                // Parse class
                let class_iri = self.expand_iri(&tokens[position], prefixes)?;
                let class = crate::ontology::Class {
                    iri: url::Url::parse(&class_iri)
                        .map_err(|e| Error::ontology_parsing(format!("Invalid IRI: {e}")))?
                        .into(),
                };
                position += 1;

                // Parse object properties list
                let mut object_properties = Vec::new();
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("
                    while position < tokens.len() && tokens[position] != ")" {
                        // HasKey takes OPEs (incl. ObjectInverseOf).
                        let (object_prop, new_pos) =
                            self.parse_object_property_expression(tokens, position, prefixes)?;
                        object_properties.push(object_prop);
                        position = new_pos;
                    }
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }
                }

                // Parse data properties list
                let mut data_properties = Vec::new();
                if position < tokens.len() && tokens[position] == "(" {
                    position += 1; // Skip "("
                    while position < tokens.len() && tokens[position] != ")" {
                        let prop_iri = self.expand_iri(&tokens[position], prefixes)?;
                        let data_prop = crate::ontology::DataProperty {
                            iri: url::Url::parse(&prop_iri)
                                .map_err(|e| Error::ontology_parsing(format!("Invalid IRI: {e}")))?
                                .into(),
                        };
                        data_properties.push(
                            crate::ontology::DataPropertyExpression::DataProperty(data_prop),
                        );
                        position += 1;
                    }
                    if position < tokens.len() && tokens[position] == ")" {
                        position += 1; // Skip ")"
                    }
                }

                let axiom = crate::ontology::HasKeyAxiom {
                    id: generate_axiom_id(),
                    class: ClassExpression::Class(class),
                    object_properties,
                    data_properties,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::HasKey(axiom));

                if position < tokens.len() && tokens[position] == ")" {
                    position += 1; // Skip ")"
                }
            }
        }

        Ok(position)
    }

    /// Parse `DatatypeDefinition` axiom:
    /// `DatatypeDefinition(<datatype> <dataRange>)`
    fn parse_datatype_definition(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut Ontology,
        prefixes: &std::collections::HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "DatatypeDefinition"
        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            // Parse the datatype IRI of the defined datatype.
            if position >= tokens.len() {
                return Err(Error::ontology_parsing(
                    "Expected datatype IRI in DatatypeDefinition".to_string(),
                ));
            }
            let datatype_iri = self.expand_iri(&tokens[position], prefixes)?;
            position += 1;

            // Parse the data range.
            let (data_range, new_pos) = self.parse_data_range(tokens, position, prefixes)?;
            position = new_pos;

            let axiom = crate::ontology::datatypes::DatatypeDefinitionAxiom {
                id: generate_axiom_id(),
                datatype: url::Url::parse(&datatype_iri)
                    .map_err(|e| Error::ontology_parsing(format!("Invalid datatype IRI: {e}")))?
                    .into(),
                data_range,
                annotations: axiom_annotations,
            };
            ontology.add_axiom(crate::ontology::Axiom::DatatypeDefinition(axiom));

            if position < tokens.len() && tokens[position] == ")" {
                position += 1; // Skip ")"
            }
        }
        Ok(position)
    }

    /// Parse `TransitiveObjectProperty` axiom
    fn parse_transitive_object_property(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut crate::ontology::Ontology,
        prefixes: &HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "TransitiveObjectProperty"

        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                // ObjectPropertyExpression: named property or ObjectInverseOf(...)
                let (property, new_pos) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = new_pos;

                let axiom = crate::ontology::TransitiveObjectPropertyAxiom {
                    id: generate_axiom_id(),
                    property,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::TransitiveObjectProperty(axiom));

                if position < tokens.len() && tokens[position] == ")" {
                    position += 1; // Skip ")"
                }
            }
        }

        Ok(position)
    }

    /// Parse `SymmetricObjectProperty` axiom
    fn parse_symmetric_object_property(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut crate::ontology::Ontology,
        prefixes: &HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "SymmetricObjectProperty"

        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                // ObjectPropertyExpression: named property or ObjectInverseOf(...)
                let (property, new_pos) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = new_pos;

                let axiom = crate::ontology::SymmetricObjectPropertyAxiom {
                    id: generate_axiom_id(),
                    property,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::SymmetricObjectProperty(axiom));

                if position < tokens.len() && tokens[position] == ")" {
                    position += 1; // Skip ")"
                }
            }
        }

        Ok(position)
    }

    /// Parse `ReflexiveObjectProperty` axiom
    fn parse_reflexive_object_property(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut crate::ontology::Ontology,
        prefixes: &HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "ReflexiveObjectProperty"

        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                // ObjectPropertyExpression: named property or ObjectInverseOf(...)
                let (property, new_pos) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = new_pos;

                let axiom = crate::ontology::ReflexiveObjectPropertyAxiom {
                    id: generate_axiom_id(),
                    property,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::ReflexiveObjectProperty(axiom));

                if position < tokens.len() && tokens[position] == ")" {
                    position += 1; // Skip ")"
                }
            }
        }

        Ok(position)
    }

    /// Parse `FunctionalObjectProperty` axiom
    fn parse_functional_object_property(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut crate::ontology::Ontology,
        prefixes: &HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "FunctionalObjectProperty"

        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                // ObjectPropertyExpression: named property or ObjectInverseOf(...)
                let (property, new_pos) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = new_pos;

                let axiom = crate::ontology::FunctionalObjectPropertyAxiom {
                    id: generate_axiom_id(),
                    property,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::FunctionalObjectProperty(axiom));

                if position < tokens.len() && tokens[position] == ")" {
                    position += 1; // Skip ")"
                }
            }
        }

        Ok(position)
    }

    /// Parse `InverseFunctionalObjectProperty` axiom
    fn parse_inverse_functional_object_property(
        &self,
        tokens: &[String],
        mut position: usize,
        ontology: &mut crate::ontology::Ontology,
        prefixes: &HashMap<String, String>,
    ) -> Result<usize> {
        position += 1; // Skip "InverseFunctionalObjectProperty"

        if position < tokens.len() && tokens[position] == "(" {
            position += 1; // Skip "("

            // Skip any Annotation(...) sequences
            let (axiom_annotations, annotations_end) =
                self.parse_leading_annotations(tokens, position, prefixes)?;
            position = annotations_end;

            if position < tokens.len() {
                // ObjectPropertyExpression: named property or ObjectInverseOf(...)
                let (property, new_pos) =
                    self.parse_object_property_expression(tokens, position, prefixes)?;
                position = new_pos;

                let axiom = crate::ontology::InverseFunctionalObjectPropertyAxiom {
                    id: generate_axiom_id(),
                    property,
                    annotations: axiom_annotations,
                };
                ontology.add_axiom(crate::ontology::Axiom::InverseFunctionalObjectProperty(
                    axiom,
                ));

                if position < tokens.len() && tokens[position] == ")" {
                    position += 1; // Skip ")"
                }
            }
        }

        Ok(position)
    }
}

/// Parse Functional Syntax from file
pub fn parse_file<P: AsRef<Path>>(path: P) -> Result<Ontology> {
    let file = File::open(path).map_err(|e| Error::io(format!("Failed to open file: {e}")))?;

    let mut reader = BufReader::new(file);
    let mut content = String::new();
    reader
        .read_to_string(&mut content)
        .map_err(|e| Error::io(format!("Failed to read file: {e}")))?;

    parse(&content)
}

/// Save ontology to Functional Syntax file (using common infrastructure)
pub fn save_file<P: AsRef<Path>>(ontology: &Ontology, path: P) -> Result<()> {
    let serializer = FunctionalSyntaxSerializer::new();
    serializer.serialize_to_file(ontology, path)
}

fn serialize_object_property_expression(ope: &crate::ontology::ObjectPropertyExpression) -> String {
    match ope {
        crate::ontology::ObjectPropertyExpression::ObjectProperty(prop) => {
            format!("<{}>", prop.iri)
        }
        crate::ontology::ObjectPropertyExpression::InverseObjectProperty(prop) => {
            format!("ObjectInverseOf(<{}>)", prop.iri)
        }
        crate::ontology::ObjectPropertyExpression::PropertyChain(chain) => {
            let props: Vec<String> = chain
                .iter()
                .map(serialize_object_property_expression)
                .collect();
            format!("ObjectPropertyChain({})", props.join(" "))
        }
    }
}

/// Serialize an OPE in contexts where it can be an inverse or chain
/// (e.g., `SubObjectPropertyOf`, `ObjectPropertyDomain`), wrapping named
/// properties with `ObjectProperty()`.
#[allow(dead_code)]
fn serialize_object_property_expression_full(
    ope: &crate::ontology::ObjectPropertyExpression,
) -> String {
    match ope {
        crate::ontology::ObjectPropertyExpression::ObjectProperty(prop) => {
            format!("ObjectProperty(<{}>)", prop.iri)
        }
        crate::ontology::ObjectPropertyExpression::InverseObjectProperty(prop) => {
            format!("ObjectInverseOf(ObjectProperty(<{}>))", prop.iri)
        }
        crate::ontology::ObjectPropertyExpression::PropertyChain(chain) => {
            let props: Vec<String> = chain
                .iter()
                .map(serialize_object_property_expression_full)
                .collect();
            format!("ObjectPropertyChain({})", props.join(" "))
        }
    }
}

fn serialize_data_property_expression(dpe: &crate::ontology::DataPropertyExpression) -> String {
    match dpe {
        crate::ontology::DataPropertyExpression::DataProperty(prop) => {
            format!("<{}>", prop.iri)
        }
    }
}

fn serialize_data_range(dr: &crate::ontology::DataRange) -> String {
    match dr {
        crate::ontology::DataRange::Datatype(iri) => format!("<{iri}>"),
        crate::ontology::DataRange::DataIntersectionOf(ranges) => {
            let parts: Vec<String> = ranges.iter().map(serialize_data_range).collect();
            format!("DataIntersectionOf({})", parts.join(" "))
        }
        crate::ontology::DataRange::DataUnionOf(ranges) => {
            let parts: Vec<String> = ranges.iter().map(serialize_data_range).collect();
            format!("DataUnionOf({})", parts.join(" "))
        }
        crate::ontology::DataRange::DataComplementOf(range) => {
            format!("DataComplementOf({})", serialize_data_range(range))
        }
        crate::ontology::DataRange::DataOneOf(literals) => {
            let parts: Vec<String> = literals.iter().map(serialize_literal).collect();
            format!("DataOneOf({})", parts.join(" "))
        }
        crate::ontology::DataRange::DatatypeRestriction {
            datatype,
            restrictions,
        } => {
            let facet_strs: Vec<String> = restrictions
                .iter()
                .map(|fr| {
                    format!(
                        "{} {}",
                        serialize_facet(&fr.facet),
                        serialize_literal(&fr.value)
                    )
                })
                .collect();
            format!("DatatypeRestriction(<{datatype}> {})", facet_strs.join(" "))
        }
    }
}

fn serialize_literal(lit: &crate::ontology::Literal) -> String {
    if let Some(datatype) = &lit.datatype {
        format!("\"{}\"^^<{}>", lit.value, datatype.as_str())
    } else if let Some(lang) = &lit.language {
        format!("\"{}\"@{}", lit.value, lang)
    } else {
        format!("\"{}\"", lit.value)
    }
}

fn serialize_facet(facet: &crate::ontology::IRI) -> String {
    format!("<{facet}>")
}

#[allow(dead_code)]
fn serialize_facet_restriction(fr: &crate::ontology::FacetRestriction) -> String {
    format!(
        "FacetRestriction(<{}> {})",
        fr.facet,
        serialize_literal(&fr.value)
    )
}

#[allow(dead_code)]
fn serialize_annotation(ann: &crate::ontology::Annotation) -> String {
    let prop = serialize_annotation_property(&ann.property);
    let value = serialize_annotation_value(&ann.value);
    if ann.annotations.is_empty() {
        format!("Annotation({prop} {value})")
    } else {
        let nested: Vec<String> = ann.annotations.iter().map(serialize_annotation).collect();
        format!("Annotation({} {} {})", nested.join(" "), prop, value)
    }
}

fn serialize_annotation_subject(subj: &crate::ontology::AnnotationSubject) -> String {
    match subj {
        crate::ontology::AnnotationSubject::IRI(iri) => format!("<{iri}>"),
        crate::ontology::AnnotationSubject::AnonymousIndividual(anon) => {
            format!("_:{}", anon.id)
        }
    }
}

/// The axiom-level `Annotation(...)` children carried by an axiom.
///
/// Every axiom struct stores them in an `annotations` field except
/// `DeclarationAxiom`, which has no annotation storage (a `Declaration`'s
/// annotations are therefore still skipped by the parser — documented
/// limitation, the struct is shared API).
fn axiom_annotations(axiom: &crate::ontology::Axiom) -> &[crate::ontology::Annotation] {
    use crate::ontology::Axiom;
    match axiom {
        Axiom::Declaration(_) => &[],
        Axiom::SubClassOf(a) => &a.annotations,
        Axiom::EquivalentClasses(a) => &a.annotations,
        Axiom::DisjointClasses(a) => &a.annotations,
        Axiom::DisjointUnion(a) => &a.annotations,
        Axiom::SubObjectPropertyOf(a) => &a.annotations,
        Axiom::EquivalentObjectProperties(a) => &a.annotations,
        Axiom::DisjointObjectProperties(a) => &a.annotations,
        Axiom::InverseObjectProperties(a) => &a.annotations,
        Axiom::ObjectPropertyDomain(a) => &a.annotations,
        Axiom::ObjectPropertyRange(a) => &a.annotations,
        Axiom::FunctionalObjectProperty(a) => &a.annotations,
        Axiom::InverseFunctionalObjectProperty(a) => &a.annotations,
        Axiom::ReflexiveObjectProperty(a) => &a.annotations,
        Axiom::IrreflexiveObjectProperty(a) => &a.annotations,
        Axiom::SymmetricObjectProperty(a) => &a.annotations,
        Axiom::AsymmetricObjectProperty(a) => &a.annotations,
        Axiom::TransitiveObjectProperty(a) => &a.annotations,
        Axiom::SubDataPropertyOf(a) => &a.annotations,
        Axiom::EquivalentDataProperties(a) => &a.annotations,
        Axiom::DisjointDataProperties(a) => &a.annotations,
        Axiom::DataPropertyDomain(a) => &a.annotations,
        Axiom::DataPropertyRange(a) => &a.annotations,
        Axiom::FunctionalDataProperty(a) => &a.annotations,
        Axiom::SameIndividual(a) => &a.annotations,
        Axiom::DifferentIndividuals(a) => &a.annotations,
        Axiom::ClassAssertion(a) => &a.annotations,
        Axiom::ObjectPropertyAssertion(a) => &a.annotations,
        Axiom::DataPropertyAssertion(a) => &a.annotations,
        Axiom::NegativeObjectPropertyAssertion(a) => &a.annotations,
        Axiom::NegativeDataPropertyAssertion(a) => &a.annotations,
        Axiom::AnnotationAssertion(a) => &a.annotations,
        Axiom::SubAnnotationPropertyOf(a) => &a.annotations,
        Axiom::AnnotationPropertyDomain(a) => &a.annotations,
        Axiom::AnnotationPropertyRange(a) => &a.annotations,
        Axiom::Rule(a) => &a.annotations,
        Axiom::HasKey(a) => &a.annotations,
        Axiom::DatatypeDefinition(a) => &a.annotations,
    }
}

/// Serialize an axiom in OWL 2 Functional Syntax **including its axiom-level
/// annotations** (F34): the `Annotation(...)` children are written directly
/// after the axiom keyword's `(`, exactly as the grammar requires —
/// `SubClassOf(Annotation(rdfs:label "x") :A :B)`.
fn serialize_axiom(axiom: &crate::ontology::Axiom) -> String {
    let body = serialize_axiom_body(axiom);
    let annotations = axiom_annotations(axiom);
    if annotations.is_empty() {
        return body;
    }
    let rendered: Vec<String> = annotations.iter().map(serialize_annotation).collect();
    match body.find('(') {
        // `head` includes the opening paren: "SubClassOf(" + "Annotation(..) .." + " rest)"
        Some(paren) => format!(
            "{}{} {}",
            &body[..=paren],
            rendered.join(" "),
            &body[paren + 1..]
        ),
        // Not an `Atom(...)` form (should not happen); emit the body unmodified.
        None => body,
    }
}

fn serialize_axiom_body(axiom: &crate::ontology::Axiom) -> String {
    match axiom {
        crate::ontology::Axiom::SubClassOf(sub) => {
            format!(
                "SubClassOf({} {})",
                serialize_class_expression(&sub.subclass),
                serialize_class_expression(&sub.superclass)
            )
        }
        crate::ontology::Axiom::EquivalentClasses(eq) => {
            let parts: Vec<String> = eq.classes.iter().map(serialize_class_expression).collect();
            format!("EquivalentClasses({})", parts.join(" "))
        }
        crate::ontology::Axiom::DisjointClasses(dj) => {
            let parts: Vec<String> = dj.classes.iter().map(serialize_class_expression).collect();
            format!("DisjointClasses({})", parts.join(" "))
        }
        crate::ontology::Axiom::DisjointUnion(du) => {
            let class = serialize_class_expression(&du.class);
            let parts: Vec<String> = du
                .disjoint_classes
                .iter()
                .map(serialize_class_expression)
                .collect();
            format!("DisjointUnion({class} {})", parts.join(" "))
        }
        crate::ontology::Axiom::SubObjectPropertyOf(sub) => {
            format!(
                "SubObjectPropertyOf({} {})",
                serialize_object_property_expression(&sub.sub_property),
                serialize_object_property_expression(&sub.super_property)
            )
        }
        crate::ontology::Axiom::EquivalentObjectProperties(eq) => {
            let parts: Vec<String> = eq
                .properties
                .iter()
                .map(serialize_object_property_expression)
                .collect();
            format!("EquivalentObjectProperties({})", parts.join(" "))
        }
        crate::ontology::Axiom::DisjointObjectProperties(dj) => {
            let parts: Vec<String> = dj
                .properties
                .iter()
                .map(serialize_object_property_expression)
                .collect();
            format!("DisjointObjectProperties({})", parts.join(" "))
        }
        crate::ontology::Axiom::InverseObjectProperties(inv) => {
            format!(
                "InverseObjectProperties({} {})",
                serialize_object_property_expression(&inv.property1),
                serialize_object_property_expression(&inv.property2)
            )
        }
        crate::ontology::Axiom::ObjectPropertyDomain(dom) => {
            format!(
                "ObjectPropertyDomain({} {})",
                serialize_object_property_expression(&dom.property),
                serialize_class_expression(&dom.domain)
            )
        }
        crate::ontology::Axiom::ObjectPropertyRange(rng) => {
            format!(
                "ObjectPropertyRange({} {})",
                serialize_object_property_expression(&rng.property),
                serialize_class_expression(&rng.range)
            )
        }
        crate::ontology::Axiom::FunctionalObjectProperty(fp) => {
            format!(
                "FunctionalObjectProperty({})",
                serialize_object_property_expression(&fp.property)
            )
        }
        crate::ontology::Axiom::InverseFunctionalObjectProperty(ifp) => {
            format!(
                "InverseFunctionalObjectProperty({})",
                serialize_object_property_expression(&ifp.property)
            )
        }
        crate::ontology::Axiom::ReflexiveObjectProperty(rp) => {
            format!(
                "ReflexiveObjectProperty({})",
                serialize_object_property_expression(&rp.property)
            )
        }
        crate::ontology::Axiom::IrreflexiveObjectProperty(ip) => {
            format!(
                "IrreflexiveObjectProperty({})",
                serialize_object_property_expression(&ip.property)
            )
        }
        crate::ontology::Axiom::SymmetricObjectProperty(sp) => {
            format!(
                "SymmetricObjectProperty({})",
                serialize_object_property_expression(&sp.property)
            )
        }
        crate::ontology::Axiom::AsymmetricObjectProperty(ap) => {
            format!(
                "AsymmetricObjectProperty({})",
                serialize_object_property_expression(&ap.property)
            )
        }
        crate::ontology::Axiom::TransitiveObjectProperty(tp) => {
            format!(
                "TransitiveObjectProperty({})",
                serialize_object_property_expression(&tp.property)
            )
        }
        crate::ontology::Axiom::SubDataPropertyOf(sub) => {
            format!(
                "SubDataPropertyOf({} {})",
                serialize_data_property_expression(&sub.sub_property),
                serialize_data_property_expression(&sub.super_property)
            )
        }
        crate::ontology::Axiom::EquivalentDataProperties(eq) => {
            let parts: Vec<String> = eq
                .properties
                .iter()
                .map(serialize_data_property_expression)
                .collect();
            format!("EquivalentDataProperties({})", parts.join(" "))
        }
        crate::ontology::Axiom::DisjointDataProperties(dj) => {
            let parts: Vec<String> = dj
                .properties
                .iter()
                .map(serialize_data_property_expression)
                .collect();
            format!("DisjointDataProperties({})", parts.join(" "))
        }
        crate::ontology::Axiom::DataPropertyDomain(dom) => {
            format!(
                "DataPropertyDomain({} {})",
                serialize_data_property_expression(&dom.property),
                serialize_class_expression(&dom.domain)
            )
        }
        crate::ontology::Axiom::DataPropertyRange(rng) => {
            format!(
                "DataPropertyRange({} {})",
                serialize_data_property_expression(&rng.property),
                serialize_data_range(&rng.range)
            )
        }
        crate::ontology::Axiom::FunctionalDataProperty(fp) => {
            format!(
                "FunctionalDataProperty({})",
                serialize_data_property_expression(&fp.property)
            )
        }
        crate::ontology::Axiom::SameIndividual(same) => {
            let parts: Vec<String> = same.individuals.iter().map(serialize_individual).collect();
            format!("SameIndividual({})", parts.join(" "))
        }
        crate::ontology::Axiom::DifferentIndividuals(diff) => {
            let parts: Vec<String> = diff.individuals.iter().map(serialize_individual).collect();
            format!("DifferentIndividuals({})", parts.join(" "))
        }
        crate::ontology::Axiom::ClassAssertion(ca) => {
            format!(
                "ClassAssertion({} {})",
                serialize_class_expression(&ca.class),
                serialize_individual(&ca.individual)
            )
        }
        crate::ontology::Axiom::ObjectPropertyAssertion(opa) => {
            format!(
                "ObjectPropertyAssertion({} {} {})",
                serialize_object_property_expression(&opa.property),
                serialize_individual(&opa.source),
                serialize_individual(&opa.target)
            )
        }
        crate::ontology::Axiom::DataPropertyAssertion(dpa) => {
            format!(
                "DataPropertyAssertion({} {} {})",
                serialize_data_property_expression(&dpa.property),
                serialize_individual(&dpa.individual),
                serialize_literal(&dpa.value)
            )
        }
        crate::ontology::Axiom::NegativeObjectPropertyAssertion(nopa) => {
            format!(
                "NegativeObjectPropertyAssertion({} {} {})",
                serialize_object_property_expression(&nopa.property),
                serialize_individual(&nopa.source),
                serialize_individual(&nopa.target)
            )
        }
        crate::ontology::Axiom::NegativeDataPropertyAssertion(ndpa) => {
            format!(
                "NegativeDataPropertyAssertion({} {} {})",
                serialize_data_property_expression(&ndpa.property),
                serialize_individual(&ndpa.individual),
                serialize_literal(&ndpa.value)
            )
        }
        crate::ontology::Axiom::AnnotationAssertion(aa) => {
            format!(
                "AnnotationAssertion({} {} {})",
                serialize_annotation_property(&aa.property),
                serialize_annotation_subject(&aa.subject),
                serialize_annotation_value(&aa.value)
            )
        }
        crate::ontology::Axiom::SubAnnotationPropertyOf(sub) => {
            format!(
                "SubAnnotationPropertyOf({} {})",
                serialize_annotation_property(&sub.sub_property),
                serialize_annotation_property(&sub.super_property)
            )
        }
        crate::ontology::Axiom::AnnotationPropertyDomain(dom) => {
            format!(
                "AnnotationPropertyDomain({} {})",
                serialize_annotation_property(&dom.property),
                serialize_class_expression(&dom.domain)
            )
        }
        crate::ontology::Axiom::AnnotationPropertyRange(rng) => {
            format!(
                "AnnotationPropertyRange({} {})",
                serialize_annotation_property(&rng.property),
                serialize_data_range(&rng.range)
            )
        }
        crate::ontology::Axiom::HasKey(hk) => {
            let obj_props: Vec<String> = hk
                .object_properties
                .iter()
                .map(serialize_object_property_expression)
                .collect();
            let data_props: Vec<String> = hk
                .data_properties
                .iter()
                .map(serialize_data_property_expression)
                .collect();
            format!(
                "HasKey({} ({}) ({}))",
                serialize_class_expression(&hk.class),
                obj_props.join(" "),
                data_props.join(" ")
            )
        }
        crate::ontology::Axiom::DatatypeDefinition(dd) => {
            format!(
                "DatatypeDefinition(<{}> {})",
                dd.datatype,
                serialize_data_range(&dd.data_range)
            )
        }
        crate::ontology::Axiom::Declaration(decl) => {
            format!("Declaration({})", serialize_entity(&decl.entity))
        }
        crate::ontology::Axiom::Rule(rule_ax) => serialize_swrl_rule(&rule_ax.rule),
    }
}

/// Serialize a SWRL rule in OWL 2 Functional Syntax:
/// `DLSafeRule(Body(atom...) Head(atom...))`.
///
/// Variables are emitted in the OWL 2 spec form `Variable(<IRI>)` so the
/// full variable IRI survives a serialize → parse round-trip (CR-011 M2);
/// the parser still accepts the legacy `?name` shorthand.
pub fn serialize_swrl_rule(rule: &crate::ontology::SWRLRule) -> String {
    let body: Vec<String> = rule.body.iter().map(serialize_swrl_atom).collect();
    let head: Vec<String> = rule.head.iter().map(serialize_swrl_atom).collect();
    format!(
        "DLSafeRule(Body({}) Head({}))",
        body.join(" "),
        head.join(" ")
    )
}

/// Serialize a SWRL atom in OWL 2 Functional Syntax.
fn serialize_swrl_atom(atom: &crate::ontology::SWRLAtom) -> String {
    use crate::ontology::SWRLAtom;
    match atom {
        SWRLAtom::ClassAtom {
            predicate,
            argument,
        } => format!(
            "ClassAtom({} {})",
            serialize_class_expression(predicate),
            serialize_swrl_iargument(argument)
        ),
        SWRLAtom::ObjectPropertyAtom {
            predicate,
            first_argument,
            second_argument,
        } => format!(
            "ObjectPropertyAtom({} {} {})",
            serialize_object_property_expression(predicate),
            serialize_swrl_iargument(first_argument),
            serialize_swrl_iargument(second_argument)
        ),
        SWRLAtom::DataPropertyAtom {
            predicate,
            first_argument,
            second_argument,
        } => format!(
            "DataPropertyAtom({} {} {})",
            serialize_data_property_expression(predicate),
            serialize_swrl_iargument(first_argument),
            serialize_swrl_dargument(second_argument)
        ),
        SWRLAtom::DataRangeAtom {
            predicate,
            argument,
        } => format!(
            "DataRangeAtom({} {})",
            serialize_data_range(predicate),
            serialize_swrl_dargument(argument)
        ),
        SWRLAtom::SameIndividualAtom {
            first_argument,
            second_argument,
        } => format!(
            "SameIndividualAtom({} {})",
            serialize_swrl_iargument(first_argument),
            serialize_swrl_iargument(second_argument)
        ),
        SWRLAtom::DifferentIndividualsAtom {
            first_argument,
            second_argument,
        } => format!(
            "DifferentIndividualsAtom({} {})",
            serialize_swrl_iargument(first_argument),
            serialize_swrl_iargument(second_argument)
        ),
        SWRLAtom::BuiltInAtom {
            predicate,
            arguments,
        } => {
            let args: Vec<String> = arguments.iter().map(serialize_swrl_dargument).collect();
            format!("BuiltInAtom(<{predicate}> {})", args.join(" "))
        }
    }
}

/// Serialize a SWRL individual argument (variable or individual).
fn serialize_swrl_iargument(arg: &crate::ontology::SWRLIArgument) -> String {
    match arg {
        crate::ontology::SWRLIArgument::Individual(ind) => serialize_individual(ind),
        crate::ontology::SWRLIArgument::Variable(var) => format!("Variable(<{}>)", var.iri),
    }
}

/// Serialize a SWRL data argument (literal or variable).
fn serialize_swrl_dargument(arg: &crate::ontology::SWRLDArgument) -> String {
    match arg {
        crate::ontology::SWRLDArgument::Literal(lit) => serialize_literal(lit),
        crate::ontology::SWRLDArgument::Variable(var) => format!("Variable(<{}>)", var.iri),
    }
}

fn serialize_class_expression(ce: &crate::ontology::ClassExpression) -> String {
    match ce {
        crate::ontology::ClassExpression::Class(class) => format!("<{}>", class.iri),
        crate::ontology::ClassExpression::ObjectIntersectionOf(classes) => {
            let parts: Vec<String> = classes.iter().map(serialize_class_expression).collect();
            format!("ObjectIntersectionOf({})", parts.join(" "))
        }
        crate::ontology::ClassExpression::ObjectUnionOf(classes) => {
            let parts: Vec<String> = classes.iter().map(serialize_class_expression).collect();
            format!("ObjectUnionOf({})", parts.join(" "))
        }
        crate::ontology::ClassExpression::ObjectComplementOf(operand) => {
            format!(
                "ObjectComplementOf({})",
                serialize_class_expression(operand)
            )
        }
        crate::ontology::ClassExpression::ObjectOneOf(individuals) => {
            let parts: Vec<String> = individuals.iter().map(serialize_individual).collect();
            format!("ObjectOneOf({})", parts.join(" "))
        }
        crate::ontology::ClassExpression::ObjectSomeValuesFrom { property, filler } => {
            format!(
                "ObjectSomeValuesFrom({} {})",
                serialize_object_property_expression(property),
                serialize_class_expression(filler)
            )
        }
        crate::ontology::ClassExpression::ObjectAllValuesFrom { property, filler } => {
            format!(
                "ObjectAllValuesFrom({} {})",
                serialize_object_property_expression(property),
                serialize_class_expression(filler)
            )
        }
        crate::ontology::ClassExpression::ObjectHasValue { property, value } => {
            format!(
                "ObjectHasValue({} {})",
                serialize_object_property_expression(property),
                serialize_individual(value)
            )
        }
        crate::ontology::ClassExpression::ObjectHasSelf { property } => {
            format!(
                "ObjectHasSelf({})",
                serialize_object_property_expression(property)
            )
        }
        crate::ontology::ClassExpression::ObjectMinCardinality {
            property,
            cardinality,
            filler,
        } => {
            format!(
                "ObjectMinCardinality({} {} {})",
                cardinality,
                serialize_object_property_expression(property),
                serialize_class_expression(filler)
            )
        }
        crate::ontology::ClassExpression::ObjectMaxCardinality {
            property,
            cardinality,
            filler,
        } => {
            format!(
                "ObjectMaxCardinality({} {} {})",
                cardinality,
                serialize_object_property_expression(property),
                serialize_class_expression(filler)
            )
        }
        crate::ontology::ClassExpression::ObjectExactCardinality {
            property,
            cardinality,
            filler,
        } => {
            format!(
                "ObjectExactCardinality({} {} {})",
                cardinality,
                serialize_object_property_expression(property),
                serialize_class_expression(filler)
            )
        }
        crate::ontology::ClassExpression::DataSomeValuesFrom { property, filler } => {
            format!(
                "DataSomeValuesFrom({} {})",
                serialize_data_property_expression(property),
                serialize_data_range(filler)
            )
        }
        crate::ontology::ClassExpression::DataAllValuesFrom { property, filler } => {
            format!(
                "DataAllValuesFrom({} {})",
                serialize_data_property_expression(property),
                serialize_data_range(filler)
            )
        }
        crate::ontology::ClassExpression::DataHasValue { property, value } => {
            format!(
                "DataHasValue({} {})",
                serialize_data_property_expression(property),
                serialize_literal(value)
            )
        }
        crate::ontology::ClassExpression::DataMinCardinality {
            property,
            cardinality,
            filler,
        } => {
            format!(
                "DataMinCardinality({} {} {})",
                cardinality,
                serialize_data_property_expression(property),
                serialize_data_range(filler)
            )
        }
        crate::ontology::ClassExpression::DataMaxCardinality {
            property,
            cardinality,
            filler,
        } => {
            format!(
                "DataMaxCardinality({} {} {})",
                cardinality,
                serialize_data_property_expression(property),
                serialize_data_range(filler)
            )
        }
        crate::ontology::ClassExpression::DataExactCardinality {
            property,
            cardinality,
            filler,
        } => {
            format!(
                "DataExactCardinality({} {} {})",
                cardinality,
                serialize_data_property_expression(property),
                serialize_data_range(filler)
            )
        }
    }
}

fn serialize_individual(ind: &crate::ontology::Individual) -> String {
    match ind {
        crate::ontology::Individual::Named(named) => format!("<{}>", named.iri),
        crate::ontology::Individual::Anonymous(anon) => format!("_:{}", anon.id),
    }
}

fn serialize_entity(entity: &crate::ontology::Entity) -> String {
    match entity {
        crate::ontology::Entity::Class(class) => format!("Class(<{}>)", class.as_str()),
        crate::ontology::Entity::ObjectProperty(prop) => {
            format!("ObjectProperty(<{}>)", prop.as_str())
        }
        crate::ontology::Entity::DataProperty(prop) => format!("DataProperty(<{}>)", prop.as_str()),
        crate::ontology::Entity::NamedIndividual(ind) => {
            format!("NamedIndividual(<{}>)", ind.as_str())
        }
        crate::ontology::Entity::Datatype(dt) => format!("Datatype(<{}>)", dt.as_str()),
        crate::ontology::Entity::AnnotationProperty(ap) => {
            format!("AnnotationProperty(<{}>)", ap.as_str())
        }
    }
}

fn serialize_annotation_property(prop: &crate::ontology::AnnotationProperty) -> String {
    format!("<{}>", prop.iri)
}

fn serialize_annotation_value(value: &crate::ontology::AnnotationValue) -> String {
    match value {
        crate::ontology::AnnotationValue::IRI(iri) => format!("<{iri}>"),
        crate::ontology::AnnotationValue::Literal(lit) => {
            if let Some(datatype) = &lit.datatype {
                format!("\"{}\"^^<{}>", lit.value, datatype.as_str())
            } else if let Some(lang) = &lit.language {
                format!("\"{}\"@{}", lit.value, lang)
            } else {
                format!("\"{}\"", lit.value)
            }
        }
        crate::ontology::AnnotationValue::AnonymousIndividual(anon) => {
            format!("_:{}", anon.id)
        }
    }
}

/// Functional Syntax Serializer
#[derive(Debug, Clone, Default)]
pub struct FunctionalSyntaxSerializer;

impl FunctionalSyntaxSerializer {
    /// Create a new functional syntax serializer
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl OntologySerializer for FunctionalSyntaxSerializer {
    fn serialize(&self, ontology: &Ontology) -> Result<String> {
        let mut content = String::new();

        // Write prefix declarations from stored prefixes
        for (prefix, iri) in &ontology.prefixes {
            if prefix.is_empty() {
                content.push_str(&format!("Prefix(:=<{iri}>)\n"));
            } else {
                content.push_str(&format!("Prefix({prefix}:=<{iri}>)\n"));
            }
        }
        if !ontology.prefixes.is_empty() {
            content.push('\n');
        }

        // Write ontology header
        if let Some(onto_iri) = ontology.get_iri() {
            if let Some(version_iri) = &ontology.id.version_iri {
                content.push_str(&format!("Ontology(<{onto_iri}> <{version_iri}>\n"));
            } else {
                content.push_str(&format!("Ontology(<{onto_iri}>\n"));
            }
        } else {
            content.push_str("Ontology(\n");
        }

        // Write imports
        for import in &ontology.imports {
            content.push_str(&format!("  Import(<{}>)\n", import.imported_ontology_iri));
        }

        // Write annotations
        for annotation in &ontology.annotations {
            content.push_str(&format!(
                "  Annotation({} {})\n",
                serialize_annotation_property(&annotation.property),
                serialize_annotation_value(&annotation.value)
            ));
        }

        // Write axioms
        for axiom in ontology.axioms() {
            content.push_str(&format!("  {}\n", serialize_axiom(axiom)));
        }

        content.push_str(")\n");
        Ok(content)
    }
}
