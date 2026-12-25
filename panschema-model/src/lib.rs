//! The LinkML model panschema reads and writes.
//!
//! Every reader in the toolchain turns a format into this model and every
//! writer turns it into a projection; a tool that reasons over schemas and
//! instance data depends on this crate and never on a projection. It
//! carries no format library, no template engine, and no CLI.
//!
//! # Reading a schema and its dataset
//!
//! [`load_dataset`] is the entry: it loads a schema with its `imports:`
//! resolved, reads a dataset's records against it, and hands back both,
//! so each record's minted IRI — the same string panschema's RDF and graph
//! outputs name it by — is one call away.
//!
//! ```
//! use std::fs;
//!
//! use panschema_model::instances::instance_iri_string;
//! use panschema_model::yaml_reader::YamlReader;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let dir = tempfile::tempdir()?;
//! let schema_path = dir.path().join("catalog.yaml");
//! fs::write(
//!     &schema_path,
//!     "\
//! name: catalog
//! id: https://example.org/catalog
//! default_prefix: cat
//! prefixes:
//!   cat: https://example.org/catalog/
//! default_range: string
//! classes:
//!   Catalog:
//!     tree_root: true
//!     attributes:
//!       wines:
//!         range: Wine
//!         multivalued: true
//!   Wine:
//!     attributes:
//!       id:
//!         identifier: true
//!       name: {}
//! ",
//! )?;
//! let data_path = dir.path().join("catalog-data.yaml");
//! fs::write(
//!     &data_path,
//!     "wines:\n  - id: chateauMorgon\n    name: Château Morgon\n",
//! )?;
//!
//! // A consumer that reads only LinkML YAML is its own reader lookup.
//! let loaded = panschema_model::load_dataset(&schema_path, &data_path, &YamlReader::new())?;
//! for warning in &loaded.warnings {
//!     eprintln!("warning: {warning}");
//! }
//! for record in &loaded.instances.instances {
//!     // A record the data gives no identifier has no IRI.
//!     if let Some(iri) = instance_iri_string(&loaded.schema, record) {
//!         println!("{iri}");
//!     }
//! }
//! # let iris: Vec<String> = loaded
//! #     .instances
//! #     .instances
//! #     .iter()
//! #     .filter_map(|record| instance_iri_string(&loaded.schema, record))
//! #     .collect();
//! # assert_eq!(iris, ["https://example.org/catalog/chateauMorgon"]);
//! # Ok(())
//! # }
//! ```
//!
//! Prints:
//!
//! ```text
//! https://example.org/catalog/chateauMorgon
//! ```

use std::path::Path;

pub mod defaults;
pub mod diagnostics;
pub mod findings;
pub mod import_resolve;
pub mod instances;
pub mod io;
pub mod linkml;
pub mod linkml_resolve;
pub mod merged_schema;
pub mod primitives;
pub mod rules;
pub mod server_assigned;
pub mod validate;
pub mod yaml_reader;

use import_resolve::{LoadFailure, LoadWarning, LoadedSchema};
use instances::InstanceSet;
use io::{IoError, IoResult, ReaderLookup};
use linkml::SchemaDefinition;

/// A schema, the dataset read against it, and the warnings the load raised.
#[derive(Debug)]
pub struct LoadedDataset {
    pub schema: SchemaDefinition,
    pub instances: InstanceSet,
    /// What the load reported, in the order a command prints it. Returning
    /// them is the library's whole job here; deciding where they go is the
    /// caller's.
    pub warnings: Vec<LoadWarning>,
}

/// Load a schema with its `imports:` resolved and read a LinkML dataset —
/// a `tree_root` container of records — against it, expanding anchors and
/// resolving every name the way panschema's own commands do.
///
/// `readers` supplies the reader for each schema file by extension; a
/// consumer that reads only LinkML YAML passes a [`yaml_reader::YamlReader`],
/// which is its own lookup. The dataset itself is LinkML YAML.
///
/// A failure carries the warnings raised before it, so nothing a reader
/// reported is lost to the error. A load that reads no records warns
/// rather than handing back an empty set as if it had succeeded, unless
/// the dataset is the container with an empty collection, which holds
/// none. See the crate documentation for a worked example.
pub fn load_dataset(
    schema_path: &Path,
    data: &Path,
    readers: &dyn ReaderLookup,
) -> Result<LoadedDataset, LoadFailure> {
    let LoadedSchema {
        schema,
        mut warnings,
    } = import_resolve::load_schema(schema_path, readers)?;
    let read = || -> IoResult<serde_norway::Value> {
        let text = std::fs::read_to_string(data)
            .map_err(|e| IoError::Parse(format!("could not read `{}`: {e}", data.display())))?;
        serde_norway::from_str(&text)
            .map_err(|e| IoError::Parse(format!("could not parse `{}`: {e}", data.display())))
    };
    let value = match read() {
        Ok(value) => value,
        Err(error) => return Err(LoadFailure { warnings, error }),
    };
    let instances = InstanceSet::from_linkml_data(&schema, &value);
    // Records anchor on the schema's `tree_root` container, so a schema
    // without one reads nothing from any dataset, and a dataset shaped for
    // some other schema reads nothing from this one. Both come back as an
    // empty set, which is indistinguishable from success unless the load
    // says so.
    if !schema.classes.values().any(|class| class.tree_root) {
        warnings.push(LoadWarning::new(
            schema_path,
            findings::kind::SCHEMA_NO_TREE_ROOT,
            format!(
                "the schema declares no `tree_root` container, so no records can be read from \
                 `{}`",
                data.display()
            ),
        ));
    } else if instances.instances.is_empty() {
        let unread = match value.as_mapping() {
            None => Some((
                findings::kind::DATA_NOT_A_MAPPING,
                "it is not a mapping of the `tree_root` container's slots",
            )),
            // The container with an empty collection (`wines: []`) holds
            // no records, and reading none is reading it right.
            Some(container) => {
                let holds_none = instances.unusable_collection_entries.is_empty()
                    && instances
                        .root
                        .as_ref()
                        .and_then(|root| schema.classes.get(root))
                        .is_some_and(|class| {
                            instances::names_an_empty_collection(class, &schema, container)
                        });
                (!holds_none).then_some((
                    findings::kind::NO_ROOT_MATCHED,
                    "its shape does not match the schema's `tree_root` container",
                ))
            }
        };
        if let Some((kind, why)) = unread {
            warnings.push(LoadWarning::new(
                data,
                kind,
                format!("no records read from `{}`; {why}", data.display()),
            ));
        }
    }
    Ok(LoadedDataset {
        schema,
        instances,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::yaml_reader::YamlReader;

    /// A dataset file that is not there fails the load, naming the file.
    #[test]
    fn a_dataset_that_is_not_there_names_the_file() {
        let failure = load_dataset(
            Path::new("tests/fixtures/catalog.yaml"),
            Path::new("tests/fixtures/no_such_dataset.yaml"),
            &YamlReader::new(),
        )
        .expect_err("a missing dataset fails the load");
        let message = failure.error.to_string();
        assert!(
            message.contains("could not read") && message.contains("no_such_dataset.yaml"),
            "the error names the file it could not read: {message}"
        );
    }

    /// A dataset that is not YAML fails the load naming that file — not the
    /// schema, the other YAML path in play — and the warnings the schema's own
    /// load raised come back with the error rather than vanishing.
    #[test]
    fn a_dataset_that_does_not_parse_names_it_and_keeps_the_schema_warnings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("catalog_data.yaml");
        std::fs::write(
            &data,
            "wines:\n  - id: chateauMorgon\n   name: bad indent\n",
        )
        .expect("write the dataset");

        let failure = load_dataset(
            Path::new("tests/fixtures/dangling_range.yaml"),
            &data,
            &YamlReader::new(),
        )
        .expect_err("a dataset that is not YAML fails the load");
        let message = failure.error.to_string();
        assert!(
            message.contains("could not parse") && message.contains("catalog_data.yaml"),
            "the error names the dataset it could not parse: {message}"
        );
        assert!(
            failure
                .warnings
                .iter()
                .any(|w| w.kind == findings::kind::SCHEMA_DANGLING_REFERENCE
                    && w.message.contains("Customer")),
            "the schema's own load warnings survive the failure; got {:?}",
            failure.warnings
        );
    }

    /// Records anchor on a `tree_root` container, so a schema without one and a
    /// dataset shaped for another schema both read nothing. Either way the load
    /// says which it was, rather than returning an empty set as a success.
    #[test]
    fn a_load_that_reads_no_records_says_why() {
        let no_container = load_dataset(
            Path::new("tests/fixtures/dangling_range.yaml"),
            Path::new("tests/fixtures/catalog_data.yaml"),
            &YamlReader::new(),
        )
        .expect("a schema without a container still loads");
        assert!(no_container.instances.instances.is_empty());
        assert!(
            no_container
                .warnings
                .iter()
                .any(|w| w.kind == findings::kind::SCHEMA_NO_TREE_ROOT
                    && w.file == Path::new("tests/fixtures/dangling_range.yaml")
                    && w.message.contains("declares no `tree_root` container")),
            "the load names the missing container; got {:?}",
            no_container.warnings
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("grapes.yaml");
        std::fs::write(&data, "grapes:\n  - id: zinfandel\n").expect("write the dataset");
        let mismatched = load_dataset(
            Path::new("tests/fixtures/catalog.yaml"),
            &data,
            &YamlReader::new(),
        )
        .expect("a mismatched dataset still loads");
        assert!(mismatched.instances.instances.is_empty());
        assert!(
            mismatched
                .warnings
                .iter()
                .any(|w| w.kind == findings::kind::NO_ROOT_MATCHED
                    && w.file == data
                    && w.message.contains("no records read from")),
            "the load names the dataset that matched nothing; got {:?}",
            mismatched.warnings
        );
    }

    /// The kinds a dataset that read no records is reported under, by what
    /// it holds, against a container with a `title` and a `wines` collection.
    #[test]
    fn a_dataset_that_reads_no_records_warns_unless_it_is_the_container_holding_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        let schema = dir.path().join("cellar.yaml");
        std::fs::write(
            &schema,
            "name: cellar\nid: https://example.org/cellar\ndefault_range: string\nclasses:\n  \
             Cellar:\n    tree_root: true\n    attributes:\n      title: {}\n      wines:\n        \
             range: Wine\n        multivalued: true\n        inlined_as_list: true\n  Wine:\n    \
             attributes:\n      id:\n        identifier: true\n",
        )
        .expect("write the schema");
        let data = dir.path().join("data.yaml");
        for (yaml, kind) in [
            ("wines: []\n", None),
            ("wines: {}\n", None),
            ("wines:\n", None),
            ("title: Reds\nwines: []\n", None),
            ("wines: oops\n", Some(findings::kind::NO_ROOT_MATCHED)),
            (
                "title: Reds\ngrapes:\n  - id: zinfandel\n",
                Some(findings::kind::NO_ROOT_MATCHED),
            ),
            ("title: Reds\n", Some(findings::kind::NO_ROOT_MATCHED)),
            ("title:\n", Some(findings::kind::NO_ROOT_MATCHED)),
            (
                "- id: zinfandel\n",
                Some(findings::kind::DATA_NOT_A_MAPPING),
            ),
            ("", Some(findings::kind::DATA_NOT_A_MAPPING)),
        ] {
            std::fs::write(&data, yaml).expect("write the dataset");
            let loaded = load_dataset(&schema, &data, &YamlReader::new()).expect("the load runs");
            assert!(
                loaded.instances.instances.is_empty(),
                "{yaml:?} holds no records"
            );
            assert_eq!(
                loaded
                    .warnings
                    .iter()
                    .map(|w| (w.kind, w.file.as_path()))
                    .collect::<Vec<_>>(),
                kind.map(|kind| (kind, data.as_path()))
                    .into_iter()
                    .collect::<Vec<_>>(),
                "{yaml:?}; got {:?}",
                loaded.warnings
            );
        }
    }
}
