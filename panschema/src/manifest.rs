//! `panschema.toml` — the consumer-side schema manifest.
//!
//! Consumer projects place this file at their root to declare schema
//! dependencies and per-schema codegen configuration. It is the equivalent
//! of `Cargo.toml`'s `[dependencies]` for LinkML schemas.
//!
//! Reference: [`docs/features/05-schema-manager.md`](../../docs/features/05-schema-manager.md)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Filename used for the manifest. Cargo-style: walked up from CWD.
pub const MANIFEST_FILENAME: &str = "panschema.toml";

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("failed to read manifest: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid manifest: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid manifest field for `[generate.{schema}]`: {message}")]
    InvalidField { schema: String, message: String },
}

/// Top-level structure of `panschema.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Schema dependencies, keyed by schema name.
    #[serde(default)]
    pub schemas: BTreeMap<String, SchemaDep>,
    /// Per-schema codegen configuration, keyed by the same name as `schemas`.
    #[serde(default)]
    pub generate: BTreeMap<String, GenerateConfig>,
    /// Per-schema check policy, keyed by the same name as `schemas` — what
    /// bare `validate` checks, and what `generate --strict` additionally
    /// refuses to ship for entries it generates.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub check: BTreeMap<String, CheckConfig>,
    /// Per-prefix overrides for the upstream-label source URL,
    /// keyed by prefix name. Entries win over the built-in map.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub label_sources: BTreeMap<String, String>,
}

impl Manifest {
    /// The datasets `generate` ships for `name`: the `[generate.<name>]`
    /// path list, then the datasets it names, each file once. Writers take
    /// only these. A `[check.<name>]` list adds datasets to verification,
    /// never to an output, so a single-graph format still receives one and a
    /// published page carries nothing listed only to be checked.
    ///
    /// Listed paths come back joined to `manifest_dir`; named datasets
    /// resolve to absolute paths inside the dependency's package. A file
    /// reached both ways keeps the spelling it was first reached by.
    pub fn generated_instances(
        &self,
        name: &str,
        manifest_dir: &Path,
        resolved: &BTreeMap<String, crate::source::Resolved>,
    ) -> Result<Vec<PathBuf>, Box<crate::source::DatasetError>> {
        Ok(once_per_file(self.shipped(name, manifest_dir, resolved)?))
    }

    /// The datasets declared for `name`: what [`Self::generated_instances`]
    /// ships, then the `[check.<name>]` path list's additions, each file
    /// once. Verification consumes this union — conformance and cross-graph
    /// checks cover everything declared, so a check list can only add
    /// datasets, never hide the ones `generate` ships, and a dataset named
    /// rather than pathed is still one of them.
    pub fn declared_instances(
        &self,
        name: &str,
        manifest_dir: &Path,
        resolved: &BTreeMap<String, crate::source::Resolved>,
    ) -> Result<Vec<PathBuf>, Box<crate::source::DatasetError>> {
        let checked = self
            .check
            .get(name)
            .into_iter()
            .flat_map(|c| &c.instances)
            .map(|p| manifest_dir.join(p));
        Ok(once_per_file(
            self.shipped(name, manifest_dir, resolved)?
                .into_iter()
                .chain(checked),
        ))
    }

    /// `[generate.<name>]`'s listed paths, joined to `manifest_dir`, then the
    /// files of the datasets it names, with repeats.
    fn shipped(
        &self,
        name: &str,
        manifest_dir: &Path,
        resolved: &BTreeMap<String, crate::source::Resolved>,
    ) -> Result<Vec<PathBuf>, Box<crate::source::DatasetError>> {
        let Some(gen_cfg) = self.generate.get(name) else {
            return Ok(Vec::new());
        };
        let mut paths: Vec<PathBuf> = gen_cfg
            .instances
            .iter()
            .map(|p| manifest_dir.join(p))
            .collect();
        // No guard on this entry's own dependency: a name may qualify another
        // package, and a bare name with no dependency to resolve against is
        // the resolver's error to report, not a reason to skip silently.
        paths.extend(crate::source::resolve_named_datasets(
            name,
            resolved,
            &gen_cfg.datasets,
        )?);
        Ok(paths)
    }

    /// `[check.<name>]` entries naming no `[schemas]` entry — check
    /// policy nothing will ever run, which every manifest-driven command
    /// treats as a configuration error rather than a silent no-op.
    pub fn orphan_check_entries(&self) -> Vec<&str> {
        self.check
            .keys()
            .filter(|name| !self.schemas.contains_key(*name))
            .map(String::as_str)
            .collect()
    }
}

/// One entry under `[schemas]` — declares where a schema package lives.
///
/// Every schema dependency is a "package" consisting of a
/// `panschema-publish.toml` plus the main schema file it references at
/// `[files].main`. Two source shapes (semantic validation lives in
/// [`crate::source::SchemaSource::from_dep`], not in serde):
/// - `path:` source: `path = "./local-pkg"` — directory on disk
/// - `github:` source: `source = "github:owner/repo"` + `version = "0.1.3"`
///   — extracted from `codeload.github.com` tarball into the shared cache
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SchemaDep {
    /// Path to the schema file, resolved relative to the manifest's location.
    /// Required for `path:` sources; absent for remote sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Source specifier (e.g. `"github:owner/repo"`).
    /// Required for remote sources; absent for `path:` sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Version (tag for `github:` sources, modulo a leading `v`).
    /// Required when `source` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// One entry under `[generate.<name>]` — maps writer kinds to output paths.
/// Each field corresponds to a writer; absence means that writer isn't run.
///
/// To add a new single-file writer key, add an `Option<PathBuf>` field here
/// and an entry in the dispatch table in `main.rs::generate_from_manifest`.
/// HTML keeps a dedicated branch because it writes to a directory and takes
/// viz options; the other writers fan out uniformly over the table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct GenerateConfig {
    /// HTML documentation output directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<PathBuf>,
    /// Curated instance-data files (A-boxes) to render with this schema, in
    /// declaration order — the manifest analog of a repeated `--instances`.
    /// Paths resolve relative to the manifest's location. Several render
    /// behind the HTML page's in-page selector, each labelled by its file
    /// stem, with the first shown first. This is what lets a repository that
    /// authors *data* against a schema published elsewhere document its own
    /// A-box (ADR-009 decision 6).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instances: Vec<PathBuf>,
    /// Datasets to render, named as the dependency publishes them —
    /// each is an `[[instances]]` `name` in that package's
    /// `panschema-publish.toml`, resolved from wherever the dependency
    /// resolved to. This is what a consumer writes instead of a path
    /// into the dependency's checkout, which it has no stable path to
    /// once the source is a pinned release rather than a sibling. They
    /// render after the `instances` paths, in declaration order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub datasets: Vec<String>,
    /// Override the schema graph viz aspect ratio in HTML output. Format
    /// `"W:H"` (e.g. `"16:9"`, `"4:3"`). Only meaningful when `html` is set.
    /// Default is 16:8, chosen so a laptop screen fits the graph + browser
    /// chrome + OS task bar without overflow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_graph_aspect: Option<String>,
    /// Default layout algorithm for the HTML schema-graph viz picker.
    /// Accepted values: `force-directed`, `hierarchical`, `stress`,
    /// `kamada-kawai`, `sgd`, `circular`, `radial-tree`. All but
    /// `circular` and `radial-tree` resolve to real implementations;
    /// those two are accepted (and persisted) so a manifest can pin a
    /// producer's intended default before the algorithm lands, and
    /// render greyed out in the picker meanwhile. Only meaningful when
    /// `html` is set. Unset, the viz picks `sgd`, or `hierarchical`
    /// for an `is_a`-heavy schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_default_layout: Option<String>,
    /// Page composition for HTML output: which half of the page leads.
    /// A bad value fails at manifest parse, like every enum-valued key
    /// here. Only meaningful when `html` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_page_layout: Option<crate::html_writer::PageLayout>,
    /// Render the schema reference sections in HTML output — the schema
    /// graph and class/slot/enumeration/type cards. `false` builds the
    /// page around its instance data alone. Only meaningful when `html`
    /// is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_schema_sections: Option<bool>,
    /// Rust module output file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust: Option<PathBuf>,
    /// Time crate for the generated Rust module's temporal fields:
    /// `"chrono"` (the default) or `"jiff"`. The wire format is RFC 3339 /
    /// ISO 8601 strings through serde either way — the key only selects
    /// which crate the field types name, so a consumer picks the crate its
    /// workspace already carries. Only meaningful when `rust` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_time: Option<String>,
    /// Postgres DDL output file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postgres: Option<PathBuf>,
    /// SHACL shapes graph output file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shacl: Option<PathBuf>,
    /// JSON Schema output file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<PathBuf>,
    /// OpenAPI 3.1 output file path: the schema's `components/schemas`, and
    /// a service's paths when `operations` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openapi: Option<PathBuf>,
    /// OWL/Turtle output file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<PathBuf>,
    /// JSON-LD output file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jsonld: Option<PathBuf>,
    /// RDF/XML output file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdfxml: Option<PathBuf>,
    /// N-Triples output file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntriples: Option<PathBuf>,
    /// Graph JSON (panschema-viz wire format) output file path.
    #[serde(
        rename = "graph-json",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub graph_json: Option<PathBuf>,
    /// Instance (A-box) graph JSON output file path. Built from the
    /// schema's embedded OWL individuals; a manifest-declared instance-data
    /// input arrives with dataset-first support (ADR-009 decision 6).
    #[serde(
        rename = "instance-graph-json",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub instance_graph_json: Option<PathBuf>,
    /// Merged LinkML schema output file path: the entry's schema with its
    /// local and cross-package imports merged into one YAML document that
    /// loads on its own, for a tool that reads LinkML rather than a
    /// projection of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linkml_schema: Option<PathBuf>,
    /// LinkML data output file path: each dataset the entry ships, as a
    /// byte copy of the file its package publishes. A path holding several
    /// datasets must carry [`DATASET_PLACEHOLDER`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linkml_data: Option<PathBuf>,
    /// Directory holding this schema's versioned migration files.
    ///
    /// Unlike every other key here, this names a directory of append-only
    /// artifacts rather than a file regenerated on each run, so `generate`
    /// leaves it alone — `panschema migrate` is what writes into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrations: Option<PathBuf>,
    /// The operations of a service over the schema's records, written to
    /// the `openapi` output as its paths. Last, since it is a table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operations: Option<OperationsConfig>,
}

/// The `[generate.<name>.operations]` table: that the `openapi` output
/// describes a service, and how its URLs begin. An empty table takes every
/// default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct OperationsConfig {
    /// Settings for the resources each `tree_root` class holds, by the
    /// class's name. A root not named here takes the defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roots: BTreeMap<String, RootOperations>,
}

impl OperationsConfig {
    /// What is wrong with the section in an entry that does, or does not,
    /// write the `openapi` output.
    fn check(&self, writes_openapi: bool) -> Result<(), String> {
        if !writes_openapi {
            return Err(
                "`operations` describes the paths of the `openapi` output, which this entry \
                 does not write"
                    .to_string(),
            );
        }
        self.check_prefixes()
    }

    /// What is wrong with a prefix no URL could begin with.
    pub(crate) fn check_prefixes(&self) -> Result<(), String> {
        let begins_a_url = |prefix: &str| {
            prefix.is_empty()
                || prefix
                    .strip_prefix('/')
                    .is_some_and(|rest| rest.split('/').all(is_url_segment))
        };
        match self.roots.iter().find(|(_, r)| !begins_a_url(&r.prefix)) {
            Some((root, RootOperations { prefix })) => Err(format!(
                "`operations.roots` gives `{root}` the prefix `{prefix}`; a prefix is empty, or \
                 begins with `/`, does not end with one, and needs no escaping in a URL"
            )),
            None => Ok(()),
        }
    }
}

/// Whether `text` can be one segment of a URL, and of a path template,
/// unescaped.
pub(crate) fn is_url_segment(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~'))
}

/// One `[generate.<name>.operations.roots.<Class>]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RootOperations {
    /// What the URLs of the root's resources begin with, such as `/v2`.
    /// Empty by default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
}

/// The `[check.<name>]` table — validation policy for one schema's
/// datasets, deliberately separate from `[generate.<name>]` so checking
/// never requires declaring an output and the policy survives deleting a
/// generate block. Bare `validate` runs everything here; `generate
/// --strict` also refuses to ship what these checks reject for entries
/// it generates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CheckConfig {
    /// Datasets to check, unioned with the `[generate.<name>]` entry's
    /// `instances` list — a checked-and-generated schema declares its
    /// datasets once, and this list can add to them but never hide them.
    /// What it adds is checked by `verify` and by `generate` alike (a
    /// warning, refused under `--strict`) and shipped by no writer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instances: Vec<PathBuf>,
    /// Sibling entries whose datasets this entry's external references
    /// must resolve into. A cross-graph reference — an absolute IRI, or a
    /// CURIE against a declared prefix — is exempt from the
    /// within-dataset dangling check by design; this key closes the loop
    /// when the referenced graph lives in the same manifest: every
    /// external reference landing in a namespace a listed sibling owns
    /// must equal an IRI that sibling's datasets mint, computed by the
    /// sibling's own minting rules (`key`-scoped records mint beneath
    /// their dataset root, not at `namespace + id`). References into
    /// namespaces no sibling owns stay unchecked, so a dataset can still
    /// cite outside vocabularies. Unresolved references warn; `--strict`
    /// fails on them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolve_against: Vec<String>,
    /// Require every external reference to land in a namespace some
    /// `resolve_against` sibling owns. Off, references into outside
    /// vocabularies stay unchecked by design; on, a typo'd namespace —
    /// which otherwise reads as an outside vocabulary and escapes every
    /// check — warns, and `--strict` fails on it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_namespace_coverage: bool,
}

impl CheckConfig {
    /// Every key a `[check.<name>]` table accepts, as it must be spelled
    /// in TOML — same derivation as [`GenerateConfig::key_names`].
    pub fn key_names() -> Vec<String> {
        key_names_of(&CheckConfig {
            instances: vec![PathBuf::from("x")],
            resolve_against: vec!["x".to_string()],
            require_namespace_coverage: true,
        })
    }
}

/// The top-level TOML keys a fully-populated config table serializes to.
/// Through `toml::Value` rather than serialized text, so a table-valued
/// key (which serializes as its own `[section]`, not a `key = value`
/// line) is still listed as the top-level key it is.
fn key_names_of<T: Serialize>(populated: &T) -> Vec<String> {
    let value = toml::Value::try_from(populated).expect("config serializes");
    value
        .as_table()
        .expect("a struct serializes as a table")
        .keys()
        .cloned()
        .collect()
}

impl GenerateConfig {
    /// Every key a `[generate.<name>]` table accepts, as it must be spelled
    /// in TOML. Derived by round-tripping a fully-populated value through
    /// serde, so a renamed or added field cannot slip past the reference
    /// docs that assert against this list.
    pub fn key_names() -> Vec<String> {
        let populated = GenerateConfig {
            html: Some(PathBuf::from("x")),
            instances: vec![PathBuf::from("x")],
            datasets: vec!["x".to_string()],
            html_graph_aspect: Some("16:9".to_string()),
            html_default_layout: Some("sgd".to_string()),
            html_page_layout: Some(crate::html_writer::PageLayout::SchemaFirst),
            html_schema_sections: Some(true),
            rust: Some(PathBuf::from("x")),
            rust_time: Some("jiff".to_string()),
            postgres: Some(PathBuf::from("x")),
            shacl: Some(PathBuf::from("x")),
            json_schema: Some(PathBuf::from("x")),
            openapi: Some(PathBuf::from("x")),
            ttl: Some(PathBuf::from("x")),
            jsonld: Some(PathBuf::from("x")),
            rdfxml: Some(PathBuf::from("x")),
            ntriples: Some(PathBuf::from("x")),
            graph_json: Some(PathBuf::from("x")),
            instance_graph_json: Some(PathBuf::from("x")),
            linkml_schema: Some(PathBuf::from("x")),
            linkml_data: Some(PathBuf::from("x")),
            migrations: Some(PathBuf::from("x")),
            operations: Some(OperationsConfig::default()),
        };
        key_names_of(&populated)
    }
}

/// Canonical layout-algorithm identifiers accepted by
/// [`GenerateConfig::html_default_layout`]. Kept in sync with
/// `panschema-viz`'s `layout::LayoutAlgorithm::ALL` — when a new
/// variant lands there, add the same identifier here. The dual source
/// of truth is intentional: `panschema-viz` is a wasm-target crate
/// and `panschema` doesn't currently depend on it as a Rust crate, so
/// validation lives in both crates separately.
const KNOWN_LAYOUT_ALGORITHMS: &[&str] = &[
    "force-directed",
    "hierarchical",
    "stress",
    "kamada-kawai",
    "sgd",
    "circular",
    "radial-tree",
];

/// Validate a layout-algorithm identifier against
/// [`KNOWN_LAYOUT_ALGORITHMS`], returning a clear actionable error on
/// mismatch.
pub fn validate_layout_name(name: &str) -> Result<(), String> {
    if KNOWN_LAYOUT_ALGORITHMS.contains(&name) {
        Ok(())
    } else {
        Err(format!(
            "unknown layout `{}`; expected one of: {}",
            name,
            KNOWN_LAYOUT_ALGORITHMS.join(", ")
        ))
    }
}

/// The placeholder a [`PER_DATASET_OUTPUTS`] path carries to write one file
/// per dataset, the dataset's name substituted for it.
pub const DATASET_PLACEHOLDER: &str = "{dataset}";

/// Whether `output` carries [`DATASET_PLACEHOLDER`].
pub fn writes_per_dataset(output: &Path) -> bool {
    output
        .to_str()
        .is_some_and(|s| s.contains(DATASET_PLACEHOLDER))
}

/// The `[generate]` keys whose output holds exactly one dataset: the
/// outputs a [`DATASET_PLACEHOLDER`] path splits per dataset.
pub const PER_DATASET_OUTPUTS: [&str; 6] = [
    "ttl",
    "jsonld",
    "rdfxml",
    "ntriples",
    "instance-graph-json",
    "linkml_data",
];

/// The [`PER_DATASET_OUTPUTS`] that hold an instance graph, each also the
/// `--format` name that writes it.
pub const ONE_INSTANCE_GRAPH_OUTPUTS: &[&str] = PER_DATASET_OUTPUTS.split_at(5).0;

impl GenerateConfig {
    /// The configured outputs that hold no single dataset, by `[generate]`
    /// key: every output but [`PER_DATASET_OUTPUTS`].
    fn whole_entry_outputs(&self) -> impl Iterator<Item = (&'static str, &PathBuf)> {
        [
            ("html", &self.html),
            ("rust", &self.rust),
            ("postgres", &self.postgres),
            ("shacl", &self.shacl),
            ("json_schema", &self.json_schema),
            ("openapi", &self.openapi),
            ("graph-json", &self.graph_json),
            ("linkml_schema", &self.linkml_schema),
            ("migrations", &self.migrations),
        ]
        .into_iter()
        .filter_map(|(key, path)| path.as_ref().map(|path| (key, path)))
    }
}

impl FromStr for Manifest {
    type Err = ManifestError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let manifest: Manifest = toml::from_str(s)?;
        for (name, cfg) in &manifest.generate {
            if let Some(layout) = cfg.html_default_layout.as_deref() {
                validate_layout_name(layout).map_err(|message| ManifestError::InvalidField {
                    schema: name.clone(),
                    message,
                })?;
            }
            // Eager, like the layout check above: a typo'd `rust_time`
            // errors at parse — before any output is written — even when
            // no `rust` output is configured beside it.
            if let Some(value) = cfg.rust_time.as_deref()
                && crate::rust_writer::TimeCrate::from_manifest(value).is_none()
            {
                return Err(ManifestError::InvalidField {
                    schema: name.clone(),
                    message: format!(
                        "unsupported rust_time `{value}`: expected `chrono` or `jiff`"
                    ),
                });
            }
            if let Some(operations) = &cfg.operations {
                operations.check(cfg.openapi.is_some()).map_err(|message| {
                    ManifestError::InvalidField {
                        schema: name.clone(),
                        message,
                    }
                })?;
            }
            // Eager too, so a misplaced `{dataset}` stops the run before any
            // output is written.
            if let Some((key, path)) = cfg
                .whole_entry_outputs()
                .find(|(_, path)| writes_per_dataset(path))
            {
                return Err(ManifestError::InvalidField {
                    schema: name.clone(),
                    message: format!(
                        "`{key} = \"{}\"` carries `{DATASET_PLACEHOLDER}`, but only an output \
                         holding one dataset ({}) is written per dataset",
                        path.display(),
                        PER_DATASET_OUTPUTS.join(", ")
                    ),
                });
            }
        }
        Ok(manifest)
    }
}

impl Manifest {
    /// Parse a manifest from disk.
    pub fn from_path(path: &Path) -> Result<Self, ManifestError> {
        let content = std::fs::read_to_string(path)?;
        content.parse()
    }
}

/// A parsed positional spec for `panschema add` and (eventually)
/// `remove` / `update`.
///
/// Two shapes:
/// - `Source { uri, version }` — `github:owner/repo@0.1.3`. The
///   `@<version>` suffix is mandatory in v0.3 (HEAD tracking is
///   deferred to v0.4).
/// - `Path` — anything else; assumed to be a filesystem path to a
///   package directory (containing `panschema-publish.toml`).
///
/// Implements [`FromStr`] so clap parses the positional CLI arg
/// natively — malformed specs surface as parse errors before any
/// handler runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaSpec {
    /// Remote source URI with version, e.g. `github:owner/repo@0.1.3`.
    Source { uri: String, version: String },
    /// Local filesystem path to a package (file or directory).
    Path(PathBuf),
}

/// Errors raised while parsing a [`SchemaSpec`] from a CLI string.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SpecError {
    #[error("empty schema spec")]
    Empty,
    #[error("remote source `{uri}` requires a version: use `<uri>@<version>`")]
    SourceWithoutVersion { uri: String },
    #[error("empty version after `@` in spec `{0}`")]
    EmptyVersion(String),
    #[error(
        "unrecognized source protocol in spec `{0}`; \
         v0.3 supports `github:owner/repo@version` or a local filesystem path"
    )]
    UnknownProtocol(String),
}

/// Recognized source-URI protocols for [`SchemaSpec::Source`].
///
/// The detector distinguishes a URI-shaped spec from a filesystem
/// path. Keeping the list explicit (not "anything with a colon")
/// avoids accidentally parsing Windows-style `C:/...` paths as URIs.
const SOURCE_PROTOCOLS: &[&str] = &["github:"];

impl FromStr for SchemaSpec {
    type Err = SpecError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() {
            return Err(SpecError::Empty);
        }

        // URI form: <protocol>:<rest>[@<version>]
        if SOURCE_PROTOCOLS.iter().any(|p| s.starts_with(p)) {
            return match s.rsplit_once('@') {
                None => Err(SpecError::SourceWithoutVersion { uri: s.to_string() }),
                Some((_, "")) => Err(SpecError::EmptyVersion(s.to_string())),
                Some((uri, version)) => Ok(Self::Source {
                    uri: uri.to_string(),
                    version: version.to_string(),
                }),
            };
        }

        // Detect ambiguous specs that aren't paths but aren't recognised
        // protocols either — e.g. `unknown:foo`. Anything containing `:`
        // before the first `/` or `.` is treated as a protocol claim.
        if let Some(colon) = s.find(':') {
            let prefix = &s[..=colon];
            let first_sep = s.find(['/', '.', '\\']).unwrap_or(s.len());
            if colon < first_sep && !SOURCE_PROTOCOLS.contains(&prefix) {
                return Err(SpecError::UnknownProtocol(s.to_string()));
            }
        }

        Ok(Self::Path(PathBuf::from(s)))
    }
}

/// A validated "where does this new schema come from?" request, ready
/// to write into `panschema.toml`. Construct via [`AddRequest::from_cli`]
/// — by then the name has been inferred from `panschema-publish.toml`
/// (or supplied as an alias via `--name`), so both variants carry the
/// final manifest key.
///
/// The two variants mirror [`crate::source::SchemaSource`] but keep
/// the source URI string verbatim so it round-trips into the manifest
/// unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddRequest {
    /// Local path source. `path` is the *directory* containing
    /// `panschema-publish.toml`, already relativized to the manifest
    /// directory.
    Path { name: String, path: PathBuf },
    /// Remote source. `source` is the verbatim URI
    /// (e.g. `github:owner/repo`).
    Remote {
        name: String,
        source: String,
        version: String,
    },
}

impl AddRequest {
    /// The schema name. Same for both variants.
    pub fn name(&self) -> &str {
        match self {
            Self::Path { name, .. } | Self::Remote { name, .. } => name,
        }
    }
}

/// Outcome of [`insert_schema`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddOutcome {
    /// A new schema entry was inserted into `[schemas]`.
    Inserted,
    /// An entry already existed with the same shape — nothing was written.
    AlreadyPresent,
}

/// Errors raised by [`insert_schema`].
#[derive(Debug, thiserror::Error)]
pub enum AddError {
    #[error("manifest I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("manifest parse: {0}")]
    Parse(#[from] toml_edit::TomlError),
    #[error(
        "schema `{name}` is already in the manifest with a different version (`{existing}`); \
         `panschema update` would change it, but that command is not yet implemented \
         (v0.3 ships `add` only)"
    )]
    VersionMismatch { name: String, existing: String },
    #[error(
        "schema `{name}` is already in the manifest with a different source (`{existing}`); \
         remove it first if you really want to swap sources"
    )]
    SourceMismatch { name: String, existing: String },
}

/// Insert a new `[schemas.<name>]` entry into `panschema.toml`.
///
/// Uses `toml_edit` so comments, key order, and whitespace in the rest
/// of the manifest survive the edit. If the schema already exists with
/// the same shape, returns [`AddOutcome::AlreadyPresent`] without
/// touching the file. Conflicting version or source raises a structured
/// error rather than silently overwriting.
///
/// Only `[schemas]` is touched. `[generate.<name>]` is owned by the
/// `generate` command — consumers opt in by writing their own writer
/// keys (e.g. `html = "docs/"`) when they want codegen. `generate`
/// itself prints a clear "no [generate.<name>] block; skipping" hint
/// for any schema without one.
pub fn insert_schema(manifest_path: &Path, request: &AddRequest) -> Result<AddOutcome, AddError> {
    use toml_edit::{DocumentMut, InlineTable, Item, Table, value};

    let name = request.name();
    let content = std::fs::read_to_string(manifest_path)?;
    let mut doc: DocumentMut = content.parse()?;

    // Ensure `[schemas]` exists as a table.
    if doc.get("schemas").is_none() {
        doc["schemas"] = Item::Table(Table::new());
    }
    let schemas = doc["schemas"]
        .as_table_mut()
        .expect("schemas should be a table");

    // Idempotency / conflict detection.
    if let Some(existing) = schemas.get(name) {
        let existing_inline = existing.as_inline_table();
        let existing_table = existing.as_table();

        let read = |k: &str| -> Option<String> {
            let from_inline = existing_inline.and_then(|t| t.get(k));
            let from_table = existing_table
                .and_then(|t| t.get(k))
                .and_then(|i| i.as_value());
            from_inline
                .or(from_table)
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };

        let existing_path = read("path");
        let existing_source = read("source");
        let existing_version = read("version");

        let same_shape = match request {
            AddRequest::Path { path: want, .. } => {
                existing_path.as_deref() == Some(want.to_str().unwrap_or(""))
                    && existing_source.is_none()
            }
            AddRequest::Remote {
                source: want_source,
                version: want_version,
                ..
            } => {
                existing_source.as_deref() == Some(want_source.as_str())
                    && existing_version.as_deref() == Some(want_version.as_str())
            }
        };
        if same_shape {
            return Ok(AddOutcome::AlreadyPresent);
        }

        // Surface the most informative mismatch.
        if let AddRequest::Remote {
            source: want_source,
            version: want_version,
            ..
        } = request
            && existing_source.as_deref() == Some(want_source.as_str())
            && let Some(existing_v) = &existing_version
            && existing_v != want_version
        {
            return Err(AddError::VersionMismatch {
                name: name.to_string(),
                existing: existing_v.clone(),
            });
        }
        let existing_spec = existing_source
            .clone()
            .or_else(|| existing_path.clone().map(|p| format!("path:{p}")))
            .unwrap_or_else(|| "<unknown>".to_string());
        return Err(AddError::SourceMismatch {
            name: name.to_string(),
            existing: existing_spec,
        });
    }

    // Build the inline-table representation for the new entry.
    let mut entry = InlineTable::new();
    match request {
        AddRequest::Path { path, .. } => {
            entry.insert("path", path.to_string_lossy().into_owned().into());
        }
        AddRequest::Remote {
            source, version, ..
        } => {
            entry.insert("source", source.as_str().into());
            entry.insert("version", version.as_str().into());
        }
    }
    schemas.insert(name, value(entry));

    std::fs::write(manifest_path, doc.to_string())?;
    Ok(AddOutcome::Inserted)
}

/// Find a `panschema.toml` by walking up from `start_dir`. Returns the
/// absolute path to the manifest file, or `None` if no manifest is found
/// at any ancestor (mirrors cargo's manifest discovery).
pub fn discover_manifest(start_dir: &Path) -> Option<PathBuf> {
    discover_file(start_dir, MANIFEST_FILENAME)
}

/// Find `filename` by walking up from `start_dir` toward the filesystem
/// root, cargo-style. A relative `start_dir` is resolved against the
/// current directory first.
pub(crate) fn discover_file(start_dir: &Path, filename: &str) -> Option<PathBuf> {
    let mut dir = if start_dir.is_absolute() {
        start_dir.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(start_dir)
    };
    loop {
        let candidate = dir.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// `paths` in order, without a second spelling of a file already in it: a
/// manifest-relative path and a dependency's absolute one can name the same
/// file, and a dataset shipped twice is minted twice.
pub fn once_per_file(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::BTreeSet::new();
    paths
        .into_iter()
        .filter(|path| seen.insert(crate::source::on_disk(path)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_manifest_one_schema_no_generate() {
        let toml = r#"
[schemas]
my-local = { path = "./local-pkg" }
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert_eq!(m.schemas.len(), 1);
        assert_eq!(
            m.schemas.get("my-local").unwrap().path.as_deref(),
            Some(Path::new("./local-pkg"))
        );
        assert!(m.generate.is_empty());
    }

    #[test]
    fn parses_manifest_with_generate_section() {
        let toml = r#"
[schemas]
my-local = { path = "./local-pkg" }

[generate.my-local]
html = "docs/"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert_eq!(
            m.generate.get("my-local").unwrap().html,
            Some(PathBuf::from("docs/"))
        );
    }

    /// A dependency publishes its datasets by name; a consumer names one
    /// rather than pathing into the dependency's checkout, which it has no
    /// stable path to once the source is a pinned release.
    #[test]
    fn a_generate_entry_names_a_dependency_dataset() {
        let toml = r#"
[schemas]
wine = { path = "../wine" }

[generate.wine]
ttl = "out/wine.ttl"
datasets = ["worked-example", "preview"]
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert_eq!(
            m.generate.get("wine").unwrap().datasets,
            ["worked-example", "preview"],
            "datasets are named in declaration order"
        );
    }

    /// A manifest that names no dataset gets an empty list, not a default
    /// anyone has to check for.
    #[test]
    fn generate_datasets_defaults_to_none_named() {
        let toml = r#"
[schemas]
wine = { path = "../wine" }

[generate.wine]
ttl = "out/wine.ttl"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert!(m.generate.get("wine").unwrap().datasets.is_empty());
    }

    #[test]
    fn parses_generate_instances_as_an_ordered_list() {
        // The manifest analog of the repeatable `--instances`: several curated
        // A-boxes, rendered behind the in-page selector in declaration order.
        let toml = r#"
[schemas]
wine = { path = "./wine-pkg" }

[generate.wine]
html = "site/schema"
instances = ["data/preview.yaml", "data/worked-example.yaml"]
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert_eq!(
            m.generate.get("wine").unwrap().instances,
            vec![
                PathBuf::from("data/preview.yaml"),
                PathBuf::from("data/worked-example.yaml")
            ],
            "declaration order is preserved — it drives the selector"
        );
    }

    #[test]
    fn generate_instances_defaults_to_none_declared() {
        let toml = r#"
[schemas]
wine = { path = "./wine-pkg" }

[generate.wine]
html = "site/schema"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert!(
            m.generate.get("wine").unwrap().instances.is_empty(),
            "a manifest that declares no instance data renders the T-box alone"
        );
    }

    #[test]
    fn parses_manifest_with_label_sources_section() {
        let toml = r#"
[schemas]
my-local = { path = "./local-pkg" }

[label_sources]
cco = "https://example.org/pinned/cco-v1.5.ttl"
local = "https://example.org/own/terms.ttl"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert_eq!(
            m.label_sources.get("cco").map(String::as_str),
            Some("https://example.org/pinned/cco-v1.5.ttl")
        );
        assert_eq!(
            m.label_sources.get("local").map(String::as_str),
            Some("https://example.org/own/terms.ttl")
        );
    }

    #[test]
    fn manifest_without_label_sources_defaults_empty() {
        let toml = r#"
[schemas]
my-local = { path = "./local-pkg" }
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert!(m.label_sources.is_empty());
    }

    #[test]
    fn parses_generate_with_rust_writer_alone_and_alongside_html() {
        // Rust-only.
        let toml = r#"
[schemas]
foo = { path = "./foo-pkg" }

[generate.foo]
rust = "src/generated/foo.rs"
"#;
        let m = toml.parse::<Manifest>().expect("should parse rust-only");
        let cfg = m.generate.get("foo").unwrap();
        assert_eq!(cfg.html, None);
        assert_eq!(cfg.rust, Some(PathBuf::from("src/generated/foo.rs")));

        // Both writers.
        let toml = r#"
[schemas]
foo = { path = "./foo-pkg" }

[generate.foo]
html = "docs/"
rust = "src/generated/foo.rs"
"#;
        let m = toml.parse::<Manifest>().expect("should parse both");
        let cfg = m.generate.get("foo").unwrap();
        assert_eq!(cfg.html, Some(PathBuf::from("docs/")));
        assert_eq!(cfg.rust, Some(PathBuf::from("src/generated/foo.rs")));
    }

    #[test]
    fn parses_html_graph_aspect_override() {
        let toml = r#"
[schemas]
foo = { path = "./foo-pkg" }

[generate.foo]
html = "docs/"
html_graph_aspect = "21:9"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        let cfg = m.generate.get("foo").unwrap();
        assert_eq!(cfg.html_graph_aspect.as_deref(), Some("21:9"));
    }

    #[test]
    fn html_graph_aspect_is_optional_and_defaults_to_none() {
        let toml = r#"
[schemas]
foo = { path = "./foo-pkg" }

[generate.foo]
html = "docs/"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        let cfg = m.generate.get("foo").unwrap();
        assert!(cfg.html_graph_aspect.is_none());
    }

    #[test]
    fn parses_html_default_layout() {
        let toml = r#"
[schemas]
foo = { path = "./foo-pkg" }

[generate.foo]
html = "docs/"
html_default_layout = "force-directed"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        let cfg = m.generate.get("foo").unwrap();
        assert_eq!(cfg.html_default_layout.as_deref(), Some("force-directed"));
    }

    #[test]
    fn html_default_layout_is_optional_and_defaults_to_none() {
        let toml = r#"
[schemas]
foo = { path = "./foo-pkg" }

[generate.foo]
html = "docs/"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        let cfg = m.generate.get("foo").unwrap();
        assert!(cfg.html_default_layout.is_none());
    }

    #[test]
    fn html_default_layout_accepts_every_canonical_name() {
        for name in &[
            "force-directed",
            "hierarchical",
            "stress",
            "kamada-kawai",
            "sgd",
            "circular",
            "radial-tree",
        ] {
            let toml = format!(
                r#"
[schemas]
foo = {{ path = "./foo-pkg" }}

[generate.foo]
html = "docs/"
html_default_layout = "{name}"
"#
            );
            let m = toml.parse::<Manifest>().expect("should parse");
            assert_eq!(
                m.generate
                    .get("foo")
                    .unwrap()
                    .html_default_layout
                    .as_deref(),
                Some(*name),
            );
        }
    }

    #[test]
    fn html_default_layout_rejects_unknown_value() {
        let toml = r#"
[schemas]
foo = { path = "./foo-pkg" }

[generate.foo]
html = "docs/"
html_default_layout = "wat"
"#;
        let err = toml.parse::<Manifest>().expect_err("should reject `wat`");
        match err {
            ManifestError::InvalidField { schema, message } => {
                assert_eq!(schema, "foo");
                assert!(
                    message.contains("wat") && message.contains("force-directed"),
                    "error should mention the bad value AND list valid options; got: {message}"
                );
            }
            other => panic!("expected InvalidField, got {other:?}"),
        }
    }

    #[test]
    fn only_a_path_carrying_the_placeholder_writes_per_dataset() {
        assert_eq!(
            (
                writes_per_dataset(Path::new("out/{dataset}.ttl")),
                writes_per_dataset(Path::new("out/all.ttl")),
            ),
            (true, false)
        );
    }

    #[test]
    fn a_dataset_placeholder_on_an_output_without_one_instance_graph_is_refused_at_parse() {
        for key in [
            "html",
            "rust",
            "postgres",
            "shacl",
            "json_schema",
            "openapi",
            "graph-json",
            "linkml_schema",
            "migrations",
        ] {
            let toml = format!(
                "[schemas]\nfoo = {{ path = \"./foo-pkg\" }}\n\n[generate.foo]\n\
                 {key} = \"out/{{dataset}}\"\n"
            );
            match toml.parse::<Manifest>() {
                Err(ManifestError::InvalidField { schema, message }) => assert_eq!(
                    (schema.as_str(), message.contains(&format!("`{key} = "))),
                    ("foo", true),
                    "{key}: {message}"
                ),
                other => panic!("{key}: expected InvalidField, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_dataset_placeholder_on_a_per_dataset_output_parses() {
        for key in PER_DATASET_OUTPUTS {
            let toml = format!(
                "[schemas]\nfoo = {{ path = \"./foo-pkg\" }}\n\n[generate.foo]\n\
                 {key} = \"out/{{dataset}}\"\n"
            );
            assert!(toml.parse::<Manifest>().is_ok(), "{key}");
        }
    }

    /// A typo'd `rust_time` fails at parse — before any output is
    /// written — even when no `rust` output is configured beside it.
    #[test]
    fn a_typoed_rust_time_is_rejected_at_parse() {
        let toml = r#"
[schemas]
foo = { path = "./foo-pkg" }

[generate.foo]
html = "docs/"
rust_time = "chrono2"
"#;
        let err = toml
            .parse::<Manifest>()
            .expect_err("should reject `chrono2`");
        match err {
            ManifestError::InvalidField { schema, message } => {
                assert_eq!(schema, "foo");
                assert!(
                    message.contains("chrono2") && message.contains("jiff"),
                    "error should name the bad value and the valid options; got: {message}"
                );
            }
            other => panic!("expected InvalidField, got {other:?}"),
        }
    }

    #[test]
    fn a_root_prefix_the_urls_could_not_begin_with_is_refused_at_parse() {
        let parse = |prefix: &str| {
            Manifest::from_str(&format!(
                "[schemas]\na = {{ path = \"a\" }}\n[generate.a]\nopenapi = \"o.json\"\n\
                 [generate.a.operations.roots.R]\nprefix = \"{prefix}\"\n"
            ))
        };

        for good in ["", "/v2", "/api/v2.1"] {
            assert!(parse(good).is_ok(), "`{good}`: {:?}", parse(good));
        }
        for bad in ["v2", "/", "/v2/", "/a//b", "/v2/{depot}", "/my api"] {
            let error = parse(bad).expect_err(bad).to_string();
            assert!(
                error.contains(&format!("`{bad}`")) && error.contains("`R`"),
                "`{error}` names `{bad}` and its root"
            );
        }
    }

    #[test]
    fn operations_with_no_openapi_output_to_carry_them_are_refused_at_parse() {
        let error = Manifest::from_str(
            "[schemas]\na = { path = \"a\" }\n[generate.a]\nrust = \"a.rs\"\n\
             [generate.a.operations]\n",
        )
        .expect_err("refused")
        .to_string();

        assert!(
            error.contains("`operations`") && error.contains("`openapi`"),
            "{error}"
        );
    }

    #[test]
    fn parses_multiple_schemas() {
        let toml = r#"
[schemas]
a = { path = "./a-pkg" }
b = { path = "./b-pkg" }
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        assert_eq!(m.schemas.len(), 2);
        assert!(m.schemas.contains_key("a"));
        assert!(m.schemas.contains_key("b"));
    }

    #[test]
    fn empty_manifest_is_valid() {
        let m = "".parse::<Manifest>().expect("empty manifest should parse");
        assert!(m.schemas.is_empty());
        assert!(m.generate.is_empty());
    }

    #[test]
    fn errors_on_unknown_top_level_key() {
        let toml = r#"
[unrecognized]
foo = "bar"
"#;
        let err = toml.parse::<Manifest>().expect_err("should reject");
        assert!(matches!(err, ManifestError::Parse(_)));
    }

    #[test]
    fn errors_on_unknown_schema_field() {
        let toml = r#"
[schemas]
my-local = { path = "./local-pkg", colour = "blue" }
"#;
        let err = toml.parse::<Manifest>().expect_err("should reject");
        assert!(matches!(err, ManifestError::Parse(_)));
    }

    #[test]
    fn parses_github_source_with_version() {
        let toml = r#"
[schemas]
remote = { source = "github:padamson/scimantic-schema", version = "0.1.3" }
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        let dep = m.schemas.get("remote").unwrap();
        assert!(dep.path.is_none());
        assert_eq!(
            dep.source.as_deref(),
            Some("github:padamson/scimantic-schema")
        );
        assert_eq!(dep.version.as_deref(), Some("0.1.3"));
    }

    #[test]
    fn errors_on_unknown_writer_in_generate() {
        // A writer key with no corresponding registered writer (here `avro`)
        // must be rejected by `deny_unknown_fields`, not silently ignored.
        let toml = r#"
[schemas]
x = { path = "./x-pkg" }

[generate.x]
avro = "schema/x.avsc"
"#;
        let err = toml.parse::<Manifest>().expect_err("should reject");
        assert!(matches!(err, ManifestError::Parse(_)));
    }

    #[test]
    fn parses_all_registered_writer_keys_in_generate() {
        // Every writer key the generate fan-out dispatches must parse.
        let toml = r#"
[schemas]
x = { path = "./x-pkg" }

[generate.x]
html = "docs/"
rust = "src/x.rs"
postgres = "x.sql"
shacl = "x.shacl.ttl"
ttl = "x.ttl"
jsonld = "x.jsonld"
rdfxml = "x.rdf"
ntriples = "x.nt"
graph-json = "x.json"
"#;
        let m = toml.parse::<Manifest>().expect("should parse");
        let cfg = m.generate.get("x").expect("generate.x present");
        assert_eq!(cfg.postgres.as_deref(), Some(Path::new("x.sql")));
        assert_eq!(cfg.shacl.as_deref(), Some(Path::new("x.shacl.ttl")));
        assert_eq!(cfg.ttl.as_deref(), Some(Path::new("x.ttl")));
        assert_eq!(cfg.jsonld.as_deref(), Some(Path::new("x.jsonld")));
        assert_eq!(cfg.rdfxml.as_deref(), Some(Path::new("x.rdf")));
        assert_eq!(cfg.ntriples.as_deref(), Some(Path::new("x.nt")));
        assert_eq!(cfg.graph_json.as_deref(), Some(Path::new("x.json")));
    }

    #[test]
    fn empty_schema_dep_parses_but_is_semantically_invalid() {
        // Serde accepts the empty table now that all fields are optional.
        // Semantic validation (must have either `path` or `source`+`version`)
        // lives in the `source` module.
        let toml = r#"
[schemas]
x = {}
"#;
        let m = toml
            .parse::<Manifest>()
            .expect("should parse at serde layer");
        let dep = m.schemas.get("x").unwrap();
        assert!(dep.path.is_none());
        assert!(dep.source.is_none());
        assert!(dep.version.is_none());
    }

    #[test]
    fn discover_finds_manifest_in_start_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let manifest_path = tmp.path().join(MANIFEST_FILENAME);
        std::fs::write(&manifest_path, "").expect("write");

        let found = discover_manifest(tmp.path()).expect("should find manifest");
        // Canonicalize both: macOS /tmp resolves to /private/tmp.
        let found = found.canonicalize().unwrap();
        let expected = manifest_path.canonicalize().unwrap();
        assert_eq!(found, expected);
    }

    #[test]
    fn discover_walks_up_to_ancestor_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let manifest_path = tmp.path().join(MANIFEST_FILENAME);
        std::fs::write(&manifest_path, "").expect("write");

        // Manifest is at tmp/, search starts at tmp/sub/sub2/.
        let nested = tmp.path().join("sub").join("sub2");
        std::fs::create_dir_all(&nested).expect("mkdir");

        let found = discover_manifest(&nested)
            .expect("should walk up and find manifest")
            .canonicalize()
            .unwrap();
        assert_eq!(found, manifest_path.canonicalize().unwrap());
    }

    // -----------------------------------------------------------------
    // SchemaSpec parsing
    // -----------------------------------------------------------------

    #[test]
    fn spec_parses_github_with_version() {
        let s: SchemaSpec = "github:padamson/scimantic-schema@0.1.3".parse().unwrap();
        assert_eq!(
            s,
            SchemaSpec::Source {
                uri: "github:padamson/scimantic-schema".to_string(),
                version: "0.1.3".to_string(),
            }
        );
    }

    #[test]
    fn spec_parses_local_dir_path() {
        let s: SchemaSpec = "./local-pkg".parse().unwrap();
        assert_eq!(s, SchemaSpec::Path(PathBuf::from("./local-pkg")));
    }

    #[test]
    fn spec_parses_bare_name_as_path() {
        // A bare name like `foo` (no `:`, `/`, `.`) is just a relative path.
        let s: SchemaSpec = "foo".parse().unwrap();
        assert_eq!(s, SchemaSpec::Path(PathBuf::from("foo")));
    }

    #[test]
    fn spec_rejects_empty_string() {
        assert_eq!("".parse::<SchemaSpec>().unwrap_err(), SpecError::Empty);
    }

    #[test]
    fn spec_rejects_github_without_version() {
        let e = "github:padamson/scimantic-schema"
            .parse::<SchemaSpec>()
            .unwrap_err();
        assert!(matches!(e, SpecError::SourceWithoutVersion { .. }));
    }

    #[test]
    fn spec_rejects_github_with_empty_version() {
        let e = "github:padamson/scimantic-schema@"
            .parse::<SchemaSpec>()
            .unwrap_err();
        assert!(matches!(e, SpecError::EmptyVersion(_)));
    }

    #[test]
    fn spec_rejects_unknown_protocol() {
        let e = "gitlab:foo/bar@0.1.0".parse::<SchemaSpec>().unwrap_err();
        assert!(matches!(e, SpecError::UnknownProtocol(_)));
    }

    #[test]
    fn spec_handles_windows_style_path_without_misparsing_protocol() {
        // `C:/foo` has a colon BEFORE the path separator, but `C:` isn't
        // a recognised protocol — so it should fall through to UnknownProtocol
        // rather than be silently treated as a source URI.
        let e = "C:foo".parse::<SchemaSpec>().unwrap_err();
        assert!(matches!(e, SpecError::UnknownProtocol(_)));
    }

    #[test]
    fn spec_parses_path_with_colon_after_separator_as_path() {
        // A relative path can legitimately contain a `:` if it appears
        // after the first path separator (e.g. a filename with a colon).
        // The ambiguity check at line 167 only fires when the colon
        // comes BEFORE the separator (suggesting a protocol prefix).
        // This test pins down that boundary — the colon at position 5
        // is after the `.` at position 0, so the spec is a Path, not
        // an UnknownProtocol error.
        let s: SchemaSpec = "./foo:bar".parse().unwrap();
        assert_eq!(s, SchemaSpec::Path(PathBuf::from("./foo:bar")));
    }

    // -----------------------------------------------------------------
    // insert_schema (Slice 4)
    // -----------------------------------------------------------------

    fn write_manifest(dir: &std::path::Path, body: &str) -> PathBuf {
        let p = dir.join(MANIFEST_FILENAME);
        std::fs::write(&p, body).unwrap();
        p
    }

    fn remote_req(name: &str, source: &str, version: &str) -> AddRequest {
        AddRequest::Remote {
            name: name.to_string(),
            source: source.to_string(),
            version: version.to_string(),
        }
    }

    fn path_req(name: &str, p: &str) -> AddRequest {
        AddRequest::Path {
            name: name.to_string(),
            path: PathBuf::from(p),
        }
    }

    #[test]
    fn insert_schema_adds_github_entry_without_generate_block() {
        let tmp = tempfile::tempdir().unwrap();
        let m = write_manifest(tmp.path(), "[schemas]\n");
        let outcome = insert_schema(
            &m,
            &remote_req(
                "scimantic-schema",
                "github:padamson/scimantic-schema",
                "0.1.3",
            ),
        )
        .unwrap();
        assert_eq!(outcome, AddOutcome::Inserted);
        let after = std::fs::read_to_string(&m).unwrap();
        assert!(after.contains("scimantic-schema"));
        assert!(after.contains(r#"source = "github:padamson/scimantic-schema""#));
        assert!(after.contains(r#"version = "0.1.3""#));
        // `[generate.<name>]` is owned by the user, not auto-written by add.
        assert!(
            !after.contains("[generate.scimantic-schema]"),
            "add must not write a starter [generate.<name>] block: {after}"
        );
    }

    #[test]
    fn insert_schema_adds_path_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let m = write_manifest(tmp.path(), "[schemas]\n");
        let outcome = insert_schema(&m, &path_req("local", "./schema/local")).unwrap();
        assert_eq!(outcome, AddOutcome::Inserted);
        let after = std::fs::read_to_string(&m).unwrap();
        assert!(after.contains(r#"path = "./schema/local""#));
        assert!(!after.contains("[generate.local]"));
    }

    #[test]
    fn insert_schema_is_idempotent_for_same_shape() {
        let tmp = tempfile::tempdir().unwrap();
        let m = write_manifest(tmp.path(), "[schemas]\n");
        insert_schema(&m, &remote_req("x", "github:a/b", "0.1.0")).unwrap();
        let before = std::fs::read_to_string(&m).unwrap();
        let outcome = insert_schema(&m, &remote_req("x", "github:a/b", "0.1.0")).unwrap();
        assert_eq!(outcome, AddOutcome::AlreadyPresent);
        let after = std::fs::read_to_string(&m).unwrap();
        assert_eq!(before, after, "idempotent call must not rewrite the file");
    }

    #[test]
    fn insert_schema_rejects_version_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let m = write_manifest(tmp.path(), "[schemas]\n");
        insert_schema(&m, &remote_req("x", "github:a/b", "0.1.0")).unwrap();
        let err = insert_schema(&m, &remote_req("x", "github:a/b", "0.2.0")).unwrap_err();
        assert!(matches!(err, AddError::VersionMismatch { .. }));
    }

    #[test]
    fn insert_schema_rejects_source_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let m = write_manifest(tmp.path(), "[schemas]\n");
        insert_schema(&m, &remote_req("x", "github:a/b", "0.1.0")).unwrap();
        let err = insert_schema(&m, &remote_req("x", "github:c/d", "0.1.0")).unwrap_err();
        assert!(matches!(err, AddError::SourceMismatch { .. }));
    }

    #[test]
    fn insert_schema_path_request_rejects_when_existing_has_source() {
        // If an existing entry has the same `path` but ALSO a `source`
        // field (e.g. a corrupt manifest the user hand-edited), a new
        // Path-typed `add` of the same path must NOT be treated as
        // "same shape" — it should raise a `SourceMismatch` rather than
        // silently accept. The Path arm's same-shape check requires
        // BOTH path-match AND `source.is_none()`.
        let tmp = tempfile::tempdir().unwrap();
        let m = write_manifest(
            tmp.path(),
            r#"[schemas]
x = { path = "./local", source = "github:a/b", version = "0.1.0" }
"#,
        );
        let err = insert_schema(&m, &path_req("x", "./local")).unwrap_err();
        assert!(
            matches!(err, AddError::SourceMismatch { .. }),
            "expected SourceMismatch when existing entry has a stray source field; got {err:?}"
        );
    }

    #[test]
    fn insert_schema_preserves_existing_comments_and_other_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let body = r#"# top-level comment
[schemas]
# already-there
existing = { path = "./e" }
"#;
        let m = write_manifest(tmp.path(), body);
        insert_schema(&m, &path_req("newone", "./n")).unwrap();
        let after = std::fs::read_to_string(&m).unwrap();
        assert!(after.contains("# top-level comment"));
        assert!(after.contains("# already-there"));
        assert!(after.contains("existing"));
        assert!(after.contains("newone"));
    }

    #[test]
    fn insert_schema_preserves_label_sources_section_and_comments() {
        let tmp = tempfile::tempdir().unwrap();
        let body = r#"[schemas]
existing = { path = "./e" }

# pin CCO to the release we authored against
[label_sources]
cco = "https://example.org/pinned/cco-v1.5.ttl"
"#;
        let m = write_manifest(tmp.path(), body);
        insert_schema(&m, &path_req("newone", "./n")).unwrap();
        let after = std::fs::read_to_string(&m).unwrap();
        assert!(after.contains("# pin CCO to the release we authored against"));
        assert!(after.contains(r#"cco = "https://example.org/pinned/cco-v1.5.ttl""#));
        assert!(after.contains("newone"));
        after
            .parse::<Manifest>()
            .expect("edited manifest must still parse, label_sources intact");
    }

    #[test]
    fn discover_returns_none_when_no_manifest_anywhere() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // No panschema.toml anywhere under tmp.
        let nested = tmp.path().join("a").join("b");
        std::fs::create_dir_all(&nested).expect("mkdir");
        // Discovery walks up to filesystem root; we can't guarantee no
        // panschema.toml exists higher up on the dev machine, so just verify
        // discovery didn't error or return something inside the tempdir.
        let result = discover_manifest(&nested);
        if let Some(path) = result {
            assert!(
                !path.starts_with(tmp.path().canonicalize().unwrap()),
                "no manifest should be found inside the tempdir"
            );
        }
    }

    #[test]
    fn from_path_reads_disk() {
        let mut tmp = tempfile::Builder::new()
            .suffix(".toml")
            .tempfile()
            .expect("temp file");
        use std::io::Write;
        tmp.write_all(
            br#"
[schemas]
x = { path = "./x-pkg" }
"#,
        )
        .expect("write");
        let m = Manifest::from_path(tmp.path()).expect("read");
        assert!(m.schemas.contains_key("x"));
    }

    #[test]
    fn declared_instances_unions_generate_and_check_lists() {
        let manifest: Manifest = toml::from_str(
            r#"
[schemas]
x = { path = "./x" }

[generate.x]
instances = ["a.yaml", "b.yaml", "a.yaml"]

[check.x]
instances = ["b.yaml", "c.yaml"]
"#,
        )
        .expect("parse");
        assert_eq!(
            manifest
                .generated_instances("x", Path::new("m"), &BTreeMap::new())
                .expect("resolves"),
            vec![PathBuf::from("m/a.yaml"), PathBuf::from("m/b.yaml")],
            "writers ship generate's list once each, and none of check's additions"
        );
        assert_eq!(
            manifest
                .declared_instances("x", Path::new("m"), &BTreeMap::new())
                .expect("resolves"),
            vec![
                PathBuf::from("m/a.yaml"),
                PathBuf::from("m/b.yaml"),
                PathBuf::from("m/c.yaml")
            ],
            "generate's list first, check's additions after, shared paths once"
        );
        assert_eq!(
            manifest
                .declared_instances("ghost", Path::new("m"), &BTreeMap::new())
                .expect("resolves"),
            Vec::<PathBuf>::new(),
            "an undeclared name declares nothing"
        );
    }

    /// `dep`, resolved to `pkg_dir`, publishing one dataset at `written`.
    fn one_dataset_dep(
        dep: &str,
        pkg_dir: &Path,
        dataset: &str,
        written: &str,
    ) -> BTreeMap<String, crate::source::Resolved> {
        let resolved = crate::source::Resolved {
            pkg_dir: pkg_dir.to_path_buf(),
            schema_path: pkg_dir.join(format!("{dep}.yaml")),
            version: "1.0.0".to_string(),
            published_name: dep.to_string(),
            datasets: vec![crate::source::PublishedDataset {
                name: dataset.to_string(),
                data: pkg_dir.join(written),
                written: PathBuf::from(written),
                schema: None,
            }],
            revision: None,
        };
        BTreeMap::from([(dep.to_string(), resolved)])
    }

    /// A dataset named rather than pathed is still declared: `verify` and
    /// the cross-graph pass read this union, so a named dataset that only
    /// reached `generate` would be data the checks never saw.
    #[test]
    fn declared_instances_includes_a_named_dataset() {
        let manifest: Manifest = toml::from_str(
            "[schemas]\nwine = { path = \"../wine\" }\n\n             [generate.wine]\nttl = \"out.ttl\"\ninstances = [\"local.yaml\"]\n             datasets = [\"worked-example\"]\n",
        )
        .expect("parse");
        let resolved = one_dataset_dep(
            "wine",
            Path::new("/pkg/wine"),
            "worked-example",
            "data/wine-instances.yaml",
        );
        assert_eq!(
            manifest
                .declared_instances("wine", Path::new("m"), &resolved)
                .expect("resolves"),
            vec![
                PathBuf::from("m/local.yaml"),
                PathBuf::from("/pkg/wine/data/wine-instances.yaml"),
            ],
            "the authored path first, then the named dataset's own file"
        );
        assert_eq!(
            manifest
                .generated_instances("wine", Path::new("m"), &resolved)
                .expect("resolves"),
            vec![
                PathBuf::from("m/local.yaml"),
                PathBuf::from("/pkg/wine/data/wine-instances.yaml"),
            ],
            "a named dataset ships, not only gets checked"
        );
    }

    #[test]
    fn a_dataset_listed_by_path_and_named_ships_once() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pkg = tmp.path().join("catalog-pkg");
        let consumer = tmp.path().join("consumer");
        std::fs::create_dir_all(pkg.join("data")).expect("mkdir pkg");
        std::fs::create_dir_all(&consumer).expect("mkdir consumer");
        std::fs::write(pkg.join("data/records.yaml"), "").expect("write data");
        let manifest: Manifest = toml::from_str(
            "[schemas]\ncatalog = { path = \"../catalog-pkg\" }\n\n\
             [generate.catalog]\ninstances = [\"../catalog-pkg/data/records.yaml\"]\n\
             datasets = [\"records\"]\n\n\
             [check.catalog]\ninstances = [\"../consumer/../catalog-pkg/data/records.yaml\"]\n",
        )
        .expect("parse");
        let resolved = one_dataset_dep("catalog", &pkg, "records", "data/records.yaml");
        let listed = vec![consumer.join("../catalog-pkg/data/records.yaml")];
        assert_eq!(
            (
                manifest
                    .generated_instances("catalog", &consumer, &resolved)
                    .expect("resolves"),
                manifest
                    .declared_instances("catalog", &consumer, &resolved)
                    .expect("resolves"),
            ),
            (listed.clone(), listed),
            "one file reached by a path and by its dataset's name is one dataset, \
             in the spelling the manifest gave it"
        );
    }

    #[test]
    fn declared_instances_reads_a_check_only_entry() {
        let manifest: Manifest = toml::from_str(
            "[schemas]\nx = { path = \"./x\" }\n\n[check.x]\ninstances = [\"c.yaml\"]\n",
        )
        .expect("parse");
        assert_eq!(
            manifest
                .declared_instances("x", Path::new("m"), &BTreeMap::new())
                .expect("resolves"),
            vec![PathBuf::from("m/c.yaml")]
        );
        assert_eq!(
            manifest
                .generated_instances("x", Path::new("m"), &BTreeMap::new())
                .expect("resolves"),
            Vec::<PathBuf>::new(),
            "a check-only entry ships nothing"
        );
    }

    #[test]
    fn orphan_check_entries_names_only_unmatched_sections() {
        let manifest: Manifest = toml::from_str(
            r#"
[schemas]
x = { path = "./x" }

[check.x]
resolve_against = []

[check.ghost]
resolve_against = []
"#,
        )
        .expect("parse");
        assert_eq!(manifest.orphan_check_entries(), vec!["ghost"]);

        let matched: Manifest =
            toml::from_str("[schemas]\nx = { path = \"./x\" }\n\n[check.x]\n").expect("parse");
        assert_eq!(matched.orphan_check_entries(), Vec::<&str>::new());
    }

    /// Absence semantics live on the schema's slots (`asserts_absence`),
    /// not in consumer manifests; the old binding key is refused so a
    /// stale manifest cannot silently re-state a claim more weakly.
    #[test]
    fn a_manifest_carrying_verify_absences_fails_to_parse() {
        let err = "[schemas.a]\npath = \"a.yaml\"\n\n[schemas.b]\npath = \"b.yaml\"\n\n\
                   [check.a]\nresolve_against = [\"b\"]\nverify_absences = { slot = \
                   \"unconnected\" }\n"
            .parse::<Manifest>()
            .expect_err("the retired key is refused");
        assert!(
            err.to_string().contains("verify_absences"),
            "the error names the retired key; got: {err}"
        );
    }

    #[test]
    fn check_key_names_lists_every_accepted_check_key() {
        let keys = CheckConfig::key_names();
        let expected = ["instances", "require_namespace_coverage", "resolve_against"];
        assert_eq!(
            keys.len(),
            expected.len(),
            "every CheckConfig field appears once; got: {keys:?}"
        );
        for key in expected {
            assert!(keys.contains(&key.to_string()), "missing `{key}`");
        }
    }

    #[test]
    fn key_names_lists_every_accepted_generate_key() {
        // The agent-facing reference asserts against this list, so an empty
        // or truncated one would make that check pass vacuously. Pin the
        // whole set, and pin it by the TOML spelling rather than the Rust
        // field name — the two differ for several keys, and the TOML
        // spelling is what a manifest author has to type.
        let keys = GenerateConfig::key_names();
        let expected = [
            "html",
            "instances",
            "datasets",
            "html_graph_aspect",
            "html_default_layout",
            "rust",
            "rust_time",
            "postgres",
            "shacl",
            "json_schema",
            "openapi",
            "html_page_layout",
            "html_schema_sections",
            "ttl",
            "jsonld",
            "rdfxml",
            "ntriples",
            "graph-json",
            "instance-graph-json",
            "linkml_schema",
            "linkml_data",
            "migrations",
            "operations",
        ];
        for key in expected {
            assert!(
                keys.iter().any(|k| k == key),
                "`{key}` is an accepted [generate] key but key_names() omits it; got: {keys:?}"
            );
        }
        assert_eq!(
            keys.len(),
            expected.len(),
            "key_names() should list exactly the accepted keys; got: {keys:?}"
        );
        assert!(
            keys.iter().all(|k| !k.is_empty()),
            "no key may be empty; got: {keys:?}"
        );
    }
}
