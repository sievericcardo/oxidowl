//! Write-side helpers for RDF 1.2 graph reification (`rdf:reifies`).
//!
//! An ontology carries its graph-level triples in [`Ontology::rdf_graph`];
//! the OWL→RDF emission ([`crate::semantics::owl_rdf_mapping`]) only renders
//! axioms, so reifying triples — `reifier rdf:reifies <<s p o>>`, i.e. a
//! triple whose object is a triple term ([`RdfTerm::TripleTerm`]) — have to be
//! appended by each RDF writer explicitly.
//!
//! This module gives Turtle and N-Triples one shared, lossless rendering of
//! those statements in the RDF 1.2 **triple-term syntax** (W3C RDF 1.2 Turtle
//! / N-Triples: `<<( … )>>`, `<< … >>`-free), the exact shape the Turtle and
//! N-Triples parsers accept back:
//!
//! ```text
//! <reifier> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <s> <p> "o" )>> .
//! ```
//!
//! Notes on the surrounding constraints:
//!
//! * The `ox` stack (`oxrdf`/`oxttl`/`oxrdfio`) is compiled **without** its
//!   `rdf-12` feature in this workspace: `horned-owl` → `horned-pretty-rdf`
//!   matches `oxrdf::TermRef` exhaustively and does not know `Term::Triple`,
//!   so enabling the feature breaks the build. Triple terms therefore cannot
//!   travel through the ox writers and are rendered here by hand instead.
//! * RDF-star `QuotedTriple` objects are a *different* construct (star
//!   assertion syntax, not the RDF 1.2 reification mapping) and are skipped,
//!   exactly as the RDF/XML writer skips them.
//! * Serialization is **loud**: a shape that cannot be written losslessly
//!   (e.g. a nested triple term in a position JSON-LD cannot express, a
//!   literal in resource position) is an [`Error`], never a silent drop.

use crate::ontology::Ontology;
use crate::semantics::{RdfTerm, Triple, vocabulary::RDF_REIFIES};
use crate::{Error, Result};

/// Maximum accepted nesting depth for quoted triples / triple terms, shared
/// by the readers (N-Triples `parse_quoted_triple`, Turtle
/// `process_quoted_triples`) and this module's write-side renderer.
///
/// Past the cap the parse/serialization fails with
/// [`Error::excessive_quoted_triple_nesting`] instead of recursing until the
/// stack overflows and the process aborts (security review F-1; same pattern
/// as `MAX_CLASS_EXPR_DEPTH` in `manchester.rs` and the RDFa depth fix).
pub(crate) const MAX_QUOTED_TRIPLE_DEPTH: usize = 64;

/// Every RDF 1.2 reifying triple of the ontology's RDF graph as
/// `(reifier, inner triple)`, in deterministic (sorted) order.
///
/// Only `RdfTerm::TripleTerm` objects count: an `rdf:reifies` triple with a
/// star-style `QuotedTriple` object is RDF-star syntax, not the RDF 1.2
/// reification mapping, and is skipped (the RDF/XML writer skips those too).
pub(crate) fn graph_reifying_triples(ontology: &Ontology) -> Vec<(RdfTerm, Box<Triple>)> {
    let Some(graph) = &ontology.rdf_graph else {
        return Vec::new();
    };
    let mut out: Vec<(RdfTerm, Box<Triple>)> = graph
        .triples()
        .iter()
        .filter(|t| t.predicate == RdfTerm::Iri(RDF_REIFIES.clone()))
        .filter_map(|t| match &t.object {
            RdfTerm::TripleTerm(inner) => Some((t.subject.clone(), inner.clone())),
            _ => None,
        })
        .collect();
    // `RdfGraph` stores triples in a `HashSet` — sort the rendered form so
    // serialization is byte-stable across runs.
    out.sort_by_key(|(reifier, inner)| {
        render_reifying_statement(reifier, inner).unwrap_or_default()
    });
    out
}

/// Render every reifying statement of the graph, sorted, newline-terminated.
/// Valid as both a Turtle statement and an N-Triples line.
pub(crate) fn render_reifying_statements(ontology: &Ontology) -> Result<Vec<String>> {
    graph_reifying_triples(ontology)
        .iter()
        .map(|(reifier, inner)| render_reifying_statement(reifier, inner))
        .collect()
}

/// One `reifier rdf:reifies <<( s p o )>> .` statement (with trailing `\n`).
pub(crate) fn render_reifying_statement(reifier: &RdfTerm, inner: &Triple) -> Result<String> {
    Ok(format!(
        "{} <{}> <<( {} {} {} )>> .\n",
        render_resource(reifier)?,
        RDF_REIFIES.as_str(),
        render_resource(&inner.subject)?,
        render_predicate(&inner.predicate)?,
        render_term(&inner.object, 0)?,
    ))
}

/// Render a term that must be an IRI or blank node (statement subject or
/// inner-triple subject) in N-Triples syntax.
fn render_resource(term: &RdfTerm) -> Result<String> {
    match term {
        RdfTerm::Iri(url) => render_iri(url.as_str()),
        RdfTerm::BlankNode(id) => {
            let label = id.strip_prefix("_:").unwrap_or(id);
            Ok(format!("_:{label}"))
        }
        other => Err(Error::ontology_parsing(format!(
            "cannot serialize {other} as an RDF resource (IRI or blank node expected)"
        ))),
    }
}

/// Render the inner triple's predicate (an IRI by RDF 1.2 construction).
fn render_predicate(term: &RdfTerm) -> Result<String> {
    match term {
        RdfTerm::Iri(url) => render_iri(url.as_str()),
        other => Err(Error::ontology_parsing(format!(
            "cannot serialize {other} as an RDF predicate"
        ))),
    }
}

/// Render a term in object position: IRI, blank node, literal or (nested)
/// triple term.
///
/// `depth` bounds the recursion through nested triple terms (security
/// review F-1): a programmatically built graph deeper than
/// [`MAX_QUOTED_TRIPLE_DEPTH`] fails loudly instead of overflowing the
/// stack while serializing.
fn render_term(term: &RdfTerm, depth: usize) -> Result<String> {
    if depth >= MAX_QUOTED_TRIPLE_DEPTH {
        return Err(Error::excessive_quoted_triple_nesting(
            depth,
            MAX_QUOTED_TRIPLE_DEPTH,
        ));
    }
    match term {
        RdfTerm::Iri(_) | RdfTerm::BlankNode(_) => render_resource(term),
        RdfTerm::Literal {
            value,
            datatype,
            language,
            direction,
        } => {
            let mut out = format!("\"{}\"", escape_literal(value));
            match (language, direction) {
                (Some(lang), Some(dir)) => out.push_str(&format!("@{lang}--{dir}")),
                (Some(lang), None) => out.push_str(&format!("@{lang}")),
                (None, Some(dir)) => {
                    return Err(Error::ontology_parsing(format!(
                        "cannot serialize a base-directional literal without a language tag \
                         (direction {dir:?})"
                    )));
                }
                (None, None) => {
                    if let Some(dt) = datatype {
                        out.push_str(&format!("^^{}", render_iri(dt.as_str())?));
                    }
                }
            }
            Ok(out)
        }
        RdfTerm::TripleTerm(inner) => Ok(format!(
            "<<( {} {} {} )>>",
            render_resource(&inner.subject)?,
            render_predicate(&inner.predicate)?,
            render_term(&inner.object, depth + 1)?,
        )),
        RdfTerm::QuotedTriple(_) => Err(Error::ontology_parsing(
            "cannot serialize an RDF-star quoted triple in an RDF 1.2 reifying triple \
             (only triple terms are supported)",
        )),
    }
}

/// `<…>` an IRI, refusing characters our own N-Triples parser could not
/// round-trip (it does not decode IRI escapes), instead of emitting a line
/// that silently fails to re-parse.
fn render_iri(iri: &str) -> Result<String> {
    if iri.contains(['<', '>', '"', '\\']) || iri.chars().any(|c| c.is_control() || c == ' ') {
        return Err(Error::ontology_parsing(format!(
            "cannot serialize IRI '{iri}' losslessly (contains characters that must be \
             escaped in N-Triples)"
        )));
    }
    Ok(format!("<{iri}>"))
}

/// N-Triples / Turtle string-literal escaping (`\t \n \r \\ \"`).
///
/// Note: the N-Triples *parser* keeps `\<c>` sequences verbatim in literal
/// values (pre-existing behaviour, unrelated to reification), so values
/// containing control characters or quotes round-trip byte-stably through
/// Turtle but not through N-Triples.
fn escape_literal(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}
