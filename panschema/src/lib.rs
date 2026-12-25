//! panschema - A universal CLI for schema conversion, documentation, validation, and comparison.
//!
//! This crate provides readers and writers for various schema formats, with LinkML as the
//! internal representation.

pub mod cache;
pub mod casing;
pub mod editions;
mod git_location;
pub mod graph_writer;
pub mod html_writer;
pub mod io;
// The model crate owns these; re-exported at the paths they have always had.
pub use panschema_model::{
    defaults, diagnostics, findings, import_resolve, instances, linkml, linkml_resolve,
    merged_schema, primitives, rules, server_assigned, validate, yaml_reader,
};
pub mod json_schema_writer;
pub mod labels;
pub mod load;
pub mod lockfile;
pub mod manifest;
/// Backs the `mdbook-panschema` binary; not part of the conversion API.
#[doc(hidden)]
pub mod mdbook;
pub mod openapi_operations;
pub mod openapi_writer;
pub mod owl_model;
pub mod owl_reader;
pub mod owl_writer;
pub mod postgres_writer;
pub mod publish;
pub mod rdf_serializers;
pub mod report;
pub mod rust_writer;
pub mod shacl_writer;
pub mod source;
