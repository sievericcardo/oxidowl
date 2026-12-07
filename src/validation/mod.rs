pub mod owl2_dl;
// The SHACL engine evaluates every constraint through the in-process SPARQL
// store (`query::sparql_store`), so the module is compiled only when that
// store exists (`sparql-store` feature, on by default).
#[cfg(feature = "sparql-store")]
pub mod shacl;

pub use owl2_dl::*;
