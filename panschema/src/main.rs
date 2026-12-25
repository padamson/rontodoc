use std::path::{Path, PathBuf};

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;

#[cfg(feature = "dev")]
mod components;
mod server;

use panschema::findings::kind;
use panschema::io::FormatRegistry;
use panschema::report::{Effect, File, MessageFormat, Reporter, Text};

/// A check that ran to the end and found something: drift, instance-data
/// violations, or what `--strict` refuses. `main` exits 1 for it (see
/// [`EXIT_STATUS`]).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Findings(String);

/// The exit-status contract, shown under `--help` for the top level and for
/// each command that can exit 1.
const EXIT_STATUS: &str = "Exit status: 0 when the command did what it was asked and found \
                           nothing, 1 when a check found something (drift, violations, or \
                           what --strict refuses), 2 when the command could not run.";

// musl's allocator is markedly slower than glibc's; see Cargo.toml.
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// `panschema release --level <X>` choices.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ReleaseLevel {
    Patch,
    Minor,
    Major,
}

impl From<ReleaseLevel> for panschema::publish::BumpLevel {
    fn from(r: ReleaseLevel) -> Self {
        match r {
            ReleaseLevel::Patch => panschema::publish::BumpLevel::Patch,
            ReleaseLevel::Minor => panschema::publish::BumpLevel::Minor,
            ReleaseLevel::Major => panschema::publish::BumpLevel::Major,
        }
    }
}

/// A universal CLI for schema conversion, documentation, verification, and comparison.
///
/// One canonical spelling per action: every invocation goes through a
/// subcommand (`generate`, `serve`, `verify`, …) — there is no bare
/// no-subcommand form, so flags belong to exactly one command and each
/// command's `--help` shows only its own surface.
#[derive(Parser)]
#[command(name = "panschema")]
#[command(version = env!("PANSCHEMA_VERSION"), about, long_about = None)]
#[command(arg_required_else_help = true)]
#[command(after_help = EXIT_STATUS)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate documentation or convert to other formats. With no `--schema`,
    /// discovers a `panschema.toml` (cargo-style walk up from CWD) and runs
    /// codegen for each manifested schema.
    #[command(after_help = EXIT_STATUS)]
    Generate {
        /// Schema file (.ttl, .yaml, .yml). When omitted, uses the manifest.
        #[arg(short, long)]
        schema: Option<PathBuf>,

        /// LinkML instance-data file (a `tree_root` container A-box) to render
        /// as the instance graph in the HTML output, in place of the schema's
        /// embedded OWL individuals. Repeat to carry several curated example
        /// graphs on the page, switchable by the reader; the first is shown
        /// first. Formats that emit a single A-box take exactly one.
        #[arg(long)]
        instances: Vec<PathBuf>,

        /// Output path (file for RDF formats, directory for HTML)
        #[arg(short, long, default_value = "output")]
        output: PathBuf,

        /// Output format: html, ttl, jsonld, rdfxml, ntriples, graph-json, instance-graph-json, rust, postgres, shacl, json-schema, openapi
        #[arg(short, long, default_value = "html")]
        format: String,

        /// Disable interactive graph visualization (HTML output only)
        #[arg(long = "no-graph")]
        no_graph: bool,

        /// Check mode: regenerate to a temporary location and compare
        /// against each declared output byte-for-byte. Exits 1
        /// naming every drifted or missing output; writes nothing. The
        /// committed-codegen CI gate, without wrapping git.
        #[arg(long)]
        check: bool,

        /// Time crate for generated Rust temporal fields: chrono (default)
        /// or jiff. The wire format is identical either way. Only
        /// meaningful with --format rust; keep it in step with the
        /// manifest's `rust_time` so a by-hand regenerate can't silently
        /// flip a jiff module back to chrono.
        #[arg(long = "rust-time")]
        rust_time: Option<String>,

        /// Skip fetching upstream ontology labels (cached labels
        /// still render; uncached external references show CURIEs).
        #[arg(long)]
        offline: bool,

        /// Delete cached upstream labels for this schema's sources
        /// and refetch them before rendering.
        #[arg(long = "refresh-labels")]
        refresh_labels: bool,

        /// Fail (exit 1) instead of only warning when the schema uses
        /// a LinkML construct panschema parses but does not model, contains
        /// a dangling reference (a `range`, `is_a`, `mixin`, or `inverse`
        /// naming nothing the schema defines), or defines the same slot name
        /// at several sites that would collide at one RDF property IRI.
        #[arg(long)]
        strict: bool,

        /// List every cross-graph reference a dataset makes, not only the
        /// first five.
        #[arg(long)]
        verbose: bool,
    },
    /// Scaffold `panschema-publish.toml` in the current directory.
    ///
    /// Producer-side counterpart to `panschema add`. Three input modes:
    ///   panschema init --name X --version 0.1.0 --main schema.yaml
    ///   panschema init --from path/to/schema.yaml   # pre-fill from a LinkML file
    ///   panschema init                              # bare defaults
    Init {
        /// Schema package name (defaults to the CWD's basename or, with
        /// `--from`, the name declared in the LinkML file).
        #[arg(long)]
        name: Option<String>,

        /// Initial version (defaults to `0.1.0` or, with `--from`, the
        /// version declared in the LinkML file).
        #[arg(long)]
        version: Option<String>,

        /// Path to the main schema file, relative to the publish file
        /// (defaults to `schema.yaml` or, with `--from`, the path passed).
        #[arg(long)]
        main: Option<PathBuf>,

        /// Target LinkML metamodel version (defaults to `1.7.0`).
        #[arg(long, default_value = "1.7.0")]
        linkml: String,

        /// Pre-fill name/version (and `--main` default) from an existing
        /// LinkML schema file at the given path.
        #[arg(long)]
        from: Option<PathBuf>,

        /// Overwrite an existing `panschema-publish.toml`.
        #[arg(long)]
        force: bool,
    },
    /// Add a schema dependency to `panschema.toml` and fetch it.
    ///
    /// Examples:
    ///   panschema add github:padamson/scimantic-schema@0.1.3
    ///   panschema add ./local-pkg
    ///   panschema add ./local-pkg --name custom-alias
    ///
    /// Re-runs `fetch` afterwards, which locks a `github:` source and may
    /// remove a lockfile with nothing left to pin.
    ///
    /// The schema name is read from `panschema-publish.toml` at the
    /// resolved location. Pass `--name` to install under a different
    /// local key.
    Add {
        /// Source spec: `<protocol>:<args>@<version>` (e.g.
        /// `github:owner/repo@0.1.3`) or a filesystem path to a package
        /// directory containing `panschema-publish.toml`.
        spec: panschema::manifest::SchemaSpec,

        /// Install under a local alias instead of the name declared in
        /// `panschema-publish.toml`. Useful when two schemas would
        /// otherwise collide on name.
        #[arg(long)]
        name: Option<String>,
    },
    /// Cut a new release of the schema package in CWD.
    ///
    /// Producer-side counterpart to `cargo release`. By default, just bumps
    /// `[schema].version` in `panschema-publish.toml` and prints the
    /// suggested git commands. `--git` runs commit + tag; `--push` also
    /// pushes.
    Release {
        /// Semver bump level (mutually exclusive with `--version`).
        #[arg(long, value_enum)]
        level: Option<ReleaseLevel>,

        /// Set the version to an exact value (mutually exclusive with `--level`).
        #[arg(long, conflicts_with = "level")]
        version: Option<String>,

        /// After bumping, stage publish.toml, commit `release: v<ver>`, and
        /// tag `v<ver>`. Refuses on a dirty working tree or an existing tag.
        #[arg(long)]
        git: bool,

        /// After committing + tagging, also `git push --follow-tags`.
        /// Requires `--git`.
        #[arg(long, requires = "git")]
        push: bool,

        /// Print the plan without writing files or running any git commands.
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    /// Resolve every schema in the manifest and write the pins to
    /// `panschema.lock`. A pin is a `github:` source at a version; a `path:`
    /// source is resolved (a broken one still fails) but not recorded. With
    /// no pins the lockfile is not written, and a leftover one is removed.
    /// Run this when you add or update a schema dependency.
    ///
    /// With `--check`, resolve the same way but write no lockfile: compare
    /// each pin `fetch` would record against `panschema.lock` — checksum,
    /// version, source, revision — and exit 1 on any drift. A
    /// lockfile entry recording a `path:` source is a leftover: noted, with
    /// `fetch` as the remedy, not failed. Run that form in CI. (Resolving a
    /// `github:` source can still populate the local cache.)
    #[command(after_help = EXIT_STATUS)]
    Fetch {
        /// Compare against `panschema.lock` instead of writing it.
        #[arg(long)]
        check: bool,
    },
    /// Retired name for `verify`; fails, pointing at the replacement.
    #[command(hide = true)]
    Validate {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        rest: Vec<String>,
    },
    /// Verify instance data against its schema, reporting every violation.
    ///
    /// With `--schema`/`--data`, checks the given file(s) and exits 1
    /// on any violation. With no flags, reads `panschema.toml` instead and
    /// checks everything it declares — instance conformance for every
    /// dataset, cross-graph resolution, stated absences — writing nothing;
    /// findings warn, and `--strict` fails on them. `--entry`/`--data` does
    /// the same for one manifest entry, reading the given file(s) in place
    /// of its datasets; its siblings load as the manifest declares them,
    /// and the result holds those files' findings alone.
    #[command(after_help = EXIT_STATUS)]
    #[command(group = clap::ArgGroup::new("checked_as").args(["schema", "entry"]))]
    Verify {
        /// Schema file (.yaml, .yml, .ttl) the data must conform to.
        #[arg(short, long, requires = "data")]
        schema: Option<PathBuf>,
        /// Manifest entry the data is checked as, with its `[check.<name>]`
        /// policy and `resolve_against` siblings.
        #[arg(long, requires = "data")]
        entry: Option<String>,
        /// LinkML instance-data file (a `tree_root` container A-box), read
        /// relative to the working directory. Repeatable: several datasets
        /// are each verified, and ids that mint to the same IRI across them
        /// are reported.
        #[arg(short, long, requires = "checked_as")]
        data: Vec<PathBuf>,
        /// Manifest mode only: treat findings as errors.
        #[arg(long, conflicts_with = "schema")]
        strict: bool,

        /// List every cross-graph reference a dataset makes, not only the
        /// first five.
        #[arg(long)]
        verbose: bool,

        /// How findings are reported: `human` lines on stderr, or `json`,
        /// which adds one JSON object per line on stdout (findings, the
        /// root and record count each data file was read with, family
        /// summaries, and a closing `verify-finished` object) and leaves out
        /// the `conforms` lines the per-file form writes there.
        #[arg(long, value_enum, default_value_t = MessageFormat::Human)]
        message_format: MessageFormat,
    },
    /// Write the schema's Postgres DDL as a versioned migration file.
    ///
    /// This command only writes files. It never connects to a database and
    /// has no apply or rollback mode — running the migrations is the
    /// migration runner's job.
    ///
    /// With no `--schema`, discovers a `panschema.toml` and emits for each
    /// schema whose `[generate.<name>]` block declares a `migrations`
    /// directory.
    ///
    /// A generated migration is a draft to review, not an authoritative
    /// artifact. Read it before you apply it.
    Migrate {
        /// Schema file (.ttl, .yaml, .yml). When omitted, uses the manifest.
        #[arg(short, long)]
        schema: Option<PathBuf>,

        /// Directory to write the migration into. Required with `--schema`;
        /// the manifest supplies it otherwise.
        #[arg(short, long)]
        migrations: Option<PathBuf>,
    },
    /// Build versioned HTML docs from a `panschema-publish.toml` with a
    /// `[publishing]` section. Produces `<output>/<tag>/` per version,
    /// `<output>/<edge>/` if edge is configured, and a `<output>/current/`
    /// alias that mirrors the configured version's output.
    Publish {
        /// Path to `panschema-publish.toml`. Defaults to the file in CWD.
        #[arg(long, default_value = "panschema-publish.toml")]
        manifest: PathBuf,
        /// Output directory for per-version doc trees. Overrides the
        /// manifest's `[publishing].output_dir`. Resolved relative to the
        /// manifest's parent directory when relative.
        ///
        /// Distinct long name (`--output-dir`) avoids collision with the
        /// global `--output` flag, whose `default_value` would otherwise
        /// shadow a `None` here through clap's arg propagation.
        #[arg(long = "output-dir")]
        output_dir: Option<PathBuf>,
        /// Read the `edge` ref's schema from the working tree instead
        /// of `git show <ref>:<path>`. Local dev preview pattern: the
        /// edit-and-refresh loop reflects uncommitted state. CI should
        /// NOT set this — released builds must stay reproducible from
        /// committed refs. Tagged versions in `[publishing].versions`
        /// are unaffected by this flag.
        #[arg(long = "edge-from-worktree")]
        edge_from_worktree: bool,
    },
    /// Start development server with hot reload
    Serve {
        /// Schema file (.ttl, .yaml, .yml)
        #[arg(short, long)]
        schema: PathBuf,

        /// Output directory for generated documentation
        #[arg(short, long, default_value = "output")]
        output: PathBuf,

        /// Port to run the server on
        #[arg(short, long, default_value = "3000")]
        port: u16,

        /// Bind all interfaces (0.0.0.0) instead of loopback only, exposing
        /// the server to the local network. Off by default.
        #[arg(long = "host-all")]
        host_all: bool,
    },
    /// Generate shell completion script (source the output, e.g. `panschema completions zsh > ~/.zfunc/_panschema`)
    Completions {
        /// Shell to generate completions for
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Generate style guide showing all UI components (dev feature only)
    #[cfg(feature = "dev")]
    Styleguide {
        /// Output directory for style guide
        #[arg(short, long, default_value = "output")]
        output: PathBuf,

        /// Start dev server to preview style guide
        #[arg(long)]
        serve: bool,

        /// Port for dev server (requires --serve)
        #[arg(short, long, default_value = "3000")]
        port: u16,
    },
}

/// Label-cache behavior for one generate run: offline skips fetching,
/// refresh evicts cached sources first, and overrides remap a prefix
/// to a custom source URL (from the manifest's `[label_sources]`).
struct LabelOptions<'a> {
    offline: bool,
    refresh: bool,
    overrides: &'a std::collections::BTreeMap<String, String>,
}

/// Resolve every `[schemas]` entry to its main file up front, so an
/// `imports:` entry naming another `[schemas]` dependency can resolve to
/// that dependency's schema across the package boundary. Import-only
/// dependencies (no `[generate]` block) still populate the map.
fn resolved_deps(
    manifest: &panschema::manifest::Manifest,
    manifest_dir: &Path,
) -> anyhow::Result<std::collections::BTreeMap<String, panschema::source::Resolved>> {
    let mut deps = std::collections::BTreeMap::new();
    for (name, dep) in &manifest.schemas {
        deps.insert(name.clone(), resolve_source(name, dep, manifest_dir)?);
    }
    Ok(deps)
}

/// A manifest with every `[schemas]` entry resolved: where a per-entry
/// check finds the entry's policy, its datasets, and its siblings.
#[derive(Clone, Copy)]
struct ResolvedManifest<'a> {
    manifest: &'a panschema::manifest::Manifest,
    dir: &'a Path,
    resolved: &'a std::collections::BTreeMap<String, panschema::source::Resolved>,
}

/// The main-file path of every resolved dependency — the map the loader
/// resolves cross-package `imports:` against.
fn dep_paths(
    resolved: &std::collections::BTreeMap<String, panschema::source::Resolved>,
) -> std::collections::BTreeMap<String, PathBuf> {
    resolved
        .iter()
        .map(|(name, r)| (name.clone(), r.schema_path.clone()))
        .collect()
}

/// The `[check.<name>]` cross-graph pass: every external reference in this
/// entry's datasets that lands in a namespace a declared sibling owns must
/// equal an IRI the sibling's datasets mint — computed by the sibling
/// schema's own minting rules, so a `key`-scoped record's dataset-rooted
/// IRI is what a reference must match. References into namespaces no
/// sibling owns (a shared vocabulary, a graph published outside this
/// manifest) stay in the cross-graph summary, unchecked — unless
/// `require_namespace_coverage` is set, which flags them so a typo'd
/// namespace cannot pass as an outside vocabulary. When the schema
/// declares absence claims (`asserts_absence` slot annotations), each
/// record's stated claim is additionally verified against the sibling
/// graphs; declaration defects are load warnings, and a schema that
/// declares claims nothing verifies gets a note here. Version pins
/// (`records_version_of` slot annotations) are checked the same way
/// against the version each sibling resolved to, which resolution
/// already recorded, so no sibling is resolved twice, and value claims
/// and empty claims (`asserts_value` and `asserts_empty` slot
/// annotations) against the sibling records they name, read from the
/// same sibling graphs the absence pass loads. Findings warn as
/// they stream; the returned problem summaries are what a caller's
/// `--strict` promotes, so one entry's findings never hide another's. A
/// sibling naming no `[schemas]` entry, or the entry itself, is a
/// configuration error; a sibling with no datasets yet resolves
/// nothing, so references into its namespace warn like any other
/// unresolved ones.
fn check_resolve_against(
    name: &str,
    declared: &[PathBuf],
    resolved_manifest: ResolvedManifest,
    schema: &panschema::linkml::SchemaDefinition,
    registry: &FormatRegistry,
    reporter: &mut Reporter,
) -> anyhow::Result<Vec<String>> {
    let ResolvedManifest {
        manifest,
        dir: manifest_dir,
        resolved,
    } = resolved_manifest;
    let deps = &dep_paths(resolved);
    // The schema itself declares which slots carry absence claims
    // (`asserts_absence` annotations); the manifest contributes only
    // enablement — which sibling entries to verify against. Declaration
    // defects are load warnings from the shared diagnostics; declared
    // claims nothing verifies are noted below, so a consumer cannot
    // silently weaken the contract to nothing by omitting one line.
    // (The bindings walk runs before the early returns because those
    // notes are exactly about the early-return cases.)
    let bindings = panschema::diagnostics::absence_bindings(schema);
    let pins = panschema::diagnostics::version_bindings(schema);
    let value_claims = panschema::diagnostics::value_claim_bindings(schema);
    let empty_claims = panschema::diagnostics::empty_claim_bindings(schema);
    // Only the absence, value-claim, and empty-claim passes read the
    // sibling records.
    let keep_sibling_graphs =
        !bindings.is_empty() || !value_claims.is_empty() || !empty_claims.is_empty();
    let unverified_note = |reporter: &mut Reporter| -> std::io::Result<()> {
        for family in panschema::diagnostics::SLOT_SEMANTICS_FAMILIES {
            let Some(check) = &family.sibling_check else {
                continue;
            };
            let count = (check.declared)(schema);
            if count > 0 {
                reporter.finding(
                    Effect::Informs,
                    File::None,
                    &Text {
                        kind: kind::CHECK_NO_RESOLVE_AGAINST,
                        message: format!(
                            "schema `{name}` declares {count} {} slot(s) (`{}`), but \
                             [check.{name}] names no resolve_against siblings, so what they \
                             claim of sibling records is not checked",
                            family.noun, family.annotation
                        ),
                    },
                )?;
            }
        }
        Ok(())
    };
    let Some(check_cfg) = manifest.check.get(name) else {
        unverified_note(reporter)?;
        return Ok(Vec::new());
    };
    if check_cfg.resolve_against.is_empty() {
        if check_cfg.require_namespace_coverage {
            anyhow::bail!(
                "require_namespace_coverage needs resolve_against — coverage means the \
                 namespaces the listed siblings own"
            );
        }
        unverified_note(reporter)?;
        return Ok(Vec::new());
    }

    let mut owned_namespaces: Vec<String> = Vec::new();
    let mut minted: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut sibling_graphs: Vec<(
        &str,
        panschema::linkml::SchemaDefinition,
        Vec<panschema::instances::InstanceSet>,
    )> = Vec::new();
    // What each sibling resolved to — read only when a pin can name it.
    let mut sibling_versions: Vec<panschema::diagnostics::SiblingVersion> = Vec::new();
    for sibling in &check_cfg.resolve_against {
        if sibling == name {
            anyhow::bail!(
                "resolve_against names the entry itself — a dataset's own references are \
                 covered by the dangling check"
            );
        }
        let Some(sibling_path) = deps.get(sibling) else {
            anyhow::bail!(
                "resolve_against names `{sibling}`, which is not a [schemas] entry in this \
                 manifest"
            );
        };
        // The sibling's own entry is the one its defects count against.
        let sibling_schema = panschema::load::load_schema_reported(
            sibling_path,
            registry,
            deps,
            Effect::Warns,
            reporter,
        )?;
        if !pins.is_empty()
            && let Some(r) = resolved.get(sibling)
        {
            sibling_versions.push(panschema::diagnostics::SiblingVersion {
                entry: sibling.clone(),
                published: r.published_name.clone(),
                schema_id: sibling_schema.id.clone().filter(|id| !id.is_empty()),
                datasets: r.datasets.iter().map(|d| d.name.clone()).collect(),
                version: r.version.clone(),
            });
        }
        let mut sibling_sets: Vec<panschema::instances::InstanceSet> = Vec::new();
        let sibling_instances = manifest.declared_instances(sibling, manifest_dir, resolved)?;
        if sibling_instances.is_empty() {
            reporter.finding(
                Effect::Informs,
                File::None,
                &Text {
                    kind: kind::CHECK_SIBLING_DECLARES_NO_DATASETS,
                    message: format!(
                        "resolve_against `{sibling}` declares no datasets (no `instances` or \
                         `datasets` in [check.{sibling}] or [generate.{sibling}]); references \
                         into its namespace cannot resolve"
                    ),
                },
            )?;
        }
        for path in &sibling_instances {
            let set = read_instance_set(&sibling_schema, path)?;
            // A dataset that matched no single root produced no records; an
            // empty minted set here would misreport every reference as
            // unresolved, hiding the real problem under a cascade.
            if let Some(candidates) = &set.root_candidates {
                anyhow::bail!(
                    "sibling dataset {} matches no single tree_root (candidates: {}); fix \
                     the dataset before resolving against it",
                    path.display(),
                    candidates.join(", ")
                );
            }
            // A collided container loads degraded — no container record, its
            // citations unreliable — so resolving or verifying against it
            // would report authoritative results off a broken graph.
            if let Some(id) = &set.root_collision {
                anyhow::bail!(
                    "sibling dataset {} container id `{id}` collides with a record's id; \
                     fix the dataset before resolving against it",
                    path.display()
                );
            }
            minted.extend(panschema::diagnostics::minted_instance_iris(
                &sibling_schema,
                std::slice::from_ref(&set),
            ));
            if keep_sibling_graphs {
                sibling_sets.push(set);
            }
        }
        owned_namespaces.push(panschema::instances::instance_namespace(&sibling_schema));
        if keep_sibling_graphs {
            sibling_graphs.push((sibling, sibling_schema, sibling_sets));
        }
    }
    let siblings: Vec<panschema::diagnostics::SiblingGraph> = sibling_graphs
        .iter()
        .map(
            |(entry, schema, sets)| panschema::diagnostics::SiblingGraph {
                entry,
                schema,
                sets,
            },
        )
        .collect();
    // Indexed once here, read for every referring file below.
    let sibling_records =
        keep_sibling_graphs.then(|| panschema::diagnostics::SiblingRecords::index(&siblings));

    let sibling_names = check_cfg.resolve_against.join("`, `");
    let mut total = panschema::diagnostics::SiblingResolution::default();
    let mut absences = panschema::diagnostics::AbsenceVerification::default();
    let mut versions = panschema::diagnostics::VersionVerification::default();
    let mut claims = panschema::diagnostics::ValueClaimVerification::default();
    let mut empties = panschema::diagnostics::EmptyClaimVerification::default();
    // The references in no covered namespace, which nothing could check:
    // counted, and reported, only where the entry requires coverage.
    let mut uncovered = 0usize;
    // One streamed pass per referring file: each file's warnings flush
    // before the next file is even opened, and nothing is retained.
    for path in declared {
        let set = read_instance_set(schema, path)?;
        let label = path.display().to_string();
        let file = File::Named(&label);
        let resolution = panschema::diagnostics::resolve_sibling_references(
            schema,
            &set,
            &owned_namespaces,
            &minted,
        );
        reporter.findings(Effect::FailsUnderStrict, file, &resolution.unresolved)?;
        total.checked += resolution.checked;
        total.unresolved.extend(resolution.unresolved);
        if check_cfg.require_namespace_coverage {
            reporter.findings(Effect::FailsUnderStrict, file, &resolution.uncovered)?;
            uncovered += resolution.uncovered.len();
        }
        if let Some(sibling_records) = &sibling_records
            && !bindings.is_empty()
        {
            let verification = panschema::diagnostics::unverified_absences(
                schema,
                &set,
                &bindings,
                sibling_records,
            );
            reporter.findings(Effect::FailsUnderStrict, file, &verification.uncheckable)?;
            reporter.findings(Effect::FailsUnderStrict, file, &verification.unverified)?;
            reporter.findings(Effect::FailsUnderStrict, file, &verification.uncarried)?;
            absences.claims += verification.claims;
            absences.contradicted_claims += verification.contradicted_claims;
            absences.uncheckable.extend(verification.uncheckable);
            absences.unverified.extend(verification.unverified);
            absences.uncarried.extend(verification.uncarried);
        }
        if !pins.is_empty() {
            let checked = panschema::diagnostics::version_pins(&set, &pins, &sibling_versions);
            reporter.findings(Effect::FailsUnderStrict, file, &checked.uncheckable)?;
            reporter.findings(Effect::FailsUnderStrict, file, &checked.mismatched)?;
            versions.pins += checked.pins;
            versions.mismatched.extend(checked.mismatched);
            versions.uncheckable.extend(checked.uncheckable);
        }
        if let Some(sibling_records) = &sibling_records
            && !value_claims.is_empty()
        {
            let checked =
                panschema::diagnostics::value_claims(schema, &set, &value_claims, sibling_records);
            reporter.findings(Effect::FailsUnderStrict, file, &checked.uncheckable)?;
            reporter.findings(Effect::FailsUnderStrict, file, &checked.failures)?;
            claims.absorb(checked);
        }
        if let Some(sibling_records) = &sibling_records
            && !empty_claims.is_empty()
        {
            let checked =
                panschema::diagnostics::empty_claims(schema, &set, &empty_claims, sibling_records);
            reporter.findings(Effect::FailsUnderStrict, file, &checked.uncheckable)?;
            reporter.findings(Effect::FailsUnderStrict, file, &checked.failures)?;
            empties.absorb(checked);
        }
    }

    let resolved = total.checked - total.unresolved.len();
    reporter.summary(
        &format!(
            "schema `{name}`: {resolved} of {} cross-graph reference(s) into \
             `{sibling_names}` namespace(s) resolve",
            total.checked
        ),
        kind::family(kind::REFERENCE_UNRESOLVED),
        total.checked,
        total.unresolved.len(),
        uncovered,
    )?;
    // "K of N <what> <verb> <sibling names>; U <unit> could not be checked"
    let mut family_summary = |family: &str,
                              what: &str,
                              unit: &str,
                              verb: &str,
                              total: usize,
                              failed: usize,
                              uncheckable: usize| {
        let mut summary = format!(
            "schema `{name}`: {} of {total} {what} {verb} `{sibling_names}`",
            total - failed
        );
        if uncheckable > 0 {
            summary.push_str(&format!("; {uncheckable} {unit} could not be checked"));
        }
        reporter.summary(&summary, family, total, failed, uncheckable)
    };
    if !bindings.is_empty() {
        family_summary(
            kind::family(kind::ABSENCE_CLAIM_CONTRADICTED),
            "stated absence claim(s)",
            "claim(s)",
            "hold against",
            absences.claims,
            absences.contradicted_claims,
            absences.uncheckable.len(),
        )?;
    }
    if !pins.is_empty() {
        family_summary(
            kind::family(kind::VERSION_PIN_MISMATCHED),
            "version pin(s)",
            "pin(s)",
            "agree with",
            versions.pins,
            versions.mismatched.len(),
            versions.uncheckable.len(),
        )?;
    }
    if !value_claims.is_empty() {
        family_summary(
            kind::family(kind::VALUE_CLAIM_DIFFERS),
            "value claim(s)",
            "claim(s)",
            "hold against",
            claims.claims,
            claims.failed_claims,
            claims.uncheckable.len(),
        )?;
    }
    if !empty_claims.is_empty() {
        family_summary(
            kind::family(kind::EMPTY_CLAIM_HAS_VALUE),
            "empty claim(s)",
            "claim(s)",
            "hold against",
            empties.claims,
            empties.failed_claims,
            empties.uncheckable.len(),
        )?;
    }

    let mut problems = Vec::new();
    if !total.unresolved.is_empty() {
        problems.push(format!(
            "{} of {} cross-graph reference(s) do not resolve against `{sibling_names}`",
            total.unresolved.len(),
            total.checked
        ));
    }
    // "N <what> <fail phrase>" and "U <what> could not be checked", each
    // only when nonzero: the strict-promoted half of each family.
    let mut family_problems = |what: &str, fail_phrase: &str, failed: usize, uncheckable: usize| {
        if failed > 0 {
            problems.push(format!("{failed} {what} {fail_phrase}"));
        }
        if uncheckable > 0 {
            problems.push(format!("{uncheckable} {what} could not be checked"));
        }
    };
    family_problems(
        "stated absence claim(s)",
        "do not hold",
        absences.contradicted_claims,
        absences.uncheckable.len(),
    );
    family_problems(
        "version pin(s)",
        "disagree with the sibling they name",
        versions.mismatched.len(),
        versions.uncheckable.len(),
    );
    family_problems(
        "value claim(s)",
        "do not hold",
        claims.failed_claims,
        claims.uncheckable.len(),
    );
    family_problems(
        "empty claim(s)",
        "do not hold",
        empties.failed_claims,
        empties.uncheckable.len(),
    );
    if uncovered > 0 {
        problems.push(format!(
            "{uncovered} external reference(s) land in no covered namespace"
        ));
    }
    Ok(problems)
}

/// Read and parse a LinkML instance-data file into the instance model —
/// the one prologue every loading path shares, so the resolve-against
/// check, the writers, and `verify` cannot read the same file
/// differently.
fn read_instance_set(
    schema: &panschema::linkml::SchemaDefinition,
    path: &Path,
) -> anyhow::Result<panschema::instances::InstanceSet> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("reading instances file {}: {}", path.display(), e))?;
    let data: serde_norway::Value = serde_norway::from_str(&content)
        .map_err(|e| anyhow::anyhow!("parsing instances file {}: {}", path.display(), e))?;
    Ok(panschema::instances::InstanceSet::from_linkml_data(
        schema, &data,
    ))
}

/// How many outbound references a note names before counting the rest;
/// `--verbose` names them all.
const OUTBOUND_LISTED: usize = 5;

/// How many of `total` outbound references a note names, and whether it
/// points at `--verbose` for the ones it only counts.
fn outbound_listing(total: usize, verbose: bool) -> (usize, bool) {
    if verbose {
        (total, false)
    } else {
        (OUTBOUND_LISTED, total > OUTBOUND_LISTED)
    }
}

/// Print the note on references that leave `set`, if any do.
fn print_external_references(set: &panschema::instances::InstanceSet, verbose: bool) {
    let (listed, hint) = outbound_listing(set.external_references.len(), verbose);
    if let Some(summary) = set.external_reference_summary(listed) {
        let hint = if hint {
            " (--verbose lists them all)"
        } else {
            ""
        };
        eprintln!("note: {summary}{hint}");
    }
}

/// What is worth saying about rendering a dataset whole: its size against
/// the curated-dataset guideline, and which `tree_root` it was read against
/// when the schema has several.
fn print_rendering_notes(
    schema: &panschema::linkml::SchemaDefinition,
    label: &str,
    set: &panschema::instances::InstanceSet,
) {
    // ADR-009's role boundary: a declared dataset is a curated teaching
    // artifact, rendered whole. A large A-box still renders, but loudly —
    // the query-driven path (subgraph extraction) is the intended tool at
    // scale. Each dataset is judged on its own size: a teaching preview and
    // a worked example sit side by side, and either can outgrow it.
    const CURATED_DATASET_SOFT_LIMIT: usize = 500;
    if set.instances.len() > CURATED_DATASET_SOFT_LIMIT {
        eprintln!(
            "warning: {label}: {} instances exceed the ~{CURATED_DATASET_SOFT_LIMIT}-node \
             guideline for a curated dataset; a declared dataset is a teaching artifact \
             rendered whole — consider a subset",
            set.instances.len()
        );
    }
    // With several roots in play, which one a dataset was read against is a
    // real choice — show it rather than leaving it to be inferred from output.
    if schema.classes.values().filter(|c| c.tree_root).count() > 1
        && let Some(root) = &set.root
    {
        eprintln!("note: {label} read against `tree_root` class `{root}`");
    }
}

/// Whether `format` carries instance data: HTML holds several datasets
/// behind a selector, the RDF formats and `instance-graph-json` one.
fn format_reads_instances(format: &str) -> bool {
    format.eq_ignore_ascii_case("html") || format_writes_one_instance_graph(format)
}

/// Whether `format` writes exactly one instance graph, the outputs a
/// `{dataset}` path splits per dataset.
fn format_writes_one_instance_graph(format: &str) -> bool {
    panschema::manifest::ONE_INSTANCE_GRAPH_OUTPUTS
        .iter()
        .any(|f| f.eq_ignore_ascii_case(format))
}

/// The schema-level findings `--strict` refuses, as one clause.
fn strict_blocking_summary(blocking: &panschema::diagnostics::StrictBlocking) -> String {
    format!(
        "{} unmodeled LinkML construct(s), {} dangling reference(s), {} IRI \
         collision(s), {} untyped slot(s), {} type(s) with no base LinkML knows, {} rule \
         constant(s) outside their enum's values, and {} slot-semantics declaration \
         issue(s) present",
        blocking.unmodeled,
        blocking.dangling,
        blocking.colliding,
        blocking.untyped,
        blocking.baseless,
        blocking.impossible,
        blocking.slot_semantics
    )
}

/// Options for rendering an output ([`write_output`]) — HTML's viz knobs,
/// the Rust writer's time crate, `--check`, and the dataset a graph names —
/// plus `strict` and `verbose`, which govern the `--schema` path's checks
/// before it writes. One struct, so a new writer option extends this
/// instead of growing every signature and call site.
#[derive(Default)]
struct GenerateOptions<'a> {
    include_graph: bool,
    html_graph_aspect: Option<&'a str>,
    html_default_layout: Option<&'a str>,
    html_page_layout: Option<panschema::html_writer::PageLayout>,
    html_schema_sections: Option<bool>,
    rust_time: Option<&'a str>,
    /// The operations the OpenAPI document describes, as the manifest
    /// configures them.
    operations: Option<&'a panschema::manifest::OperationsConfig>,
    /// Promote load-time diagnostics to hard errors.
    strict: bool,
    /// Name every outbound reference when this run verifies instances.
    verbose: bool,
    /// Compare a fresh generation against the declared output instead of
    /// writing it; the drifted path is returned rather than printed.
    check: bool,
    /// The dataset the one instance file is, when a package declares it,
    /// so an RDF output names it. `None` outside a manifest.
    dataset: Option<&'a panschema::source::DeclaredDataset>,
}

fn generate(
    input: &Path,
    instances: &[PathBuf],
    output: &Path,
    format: &str,
    opts: &GenerateOptions<'_>,
    labels: &LabelOptions,
) -> anyhow::Result<Vec<PathBuf>> {
    let GenerateOptions {
        strict, verbose, ..
    } = *opts;
    let registry = FormatRegistry::with_defaults();

    // Read the input and fold in any `imports:` through the shared load path,
    // so `generate` renders the same merged schema as `serve`/`publish`.
    let schema =
        panschema::load::load_schema(input, &registry).map_err(|e| anyhow::anyhow!("{}", e))?;

    // The shared load path above prints every load warning (so
    // `serve`/`publish` surface them too). Under `--strict`, the ones
    // `strict_blocking` counts are additionally a hard error here.
    if strict {
        let blocking = panschema::diagnostics::strict_blocking(&schema);
        if panschema::diagnostics::should_fail_strict(strict, blocking.total()) {
            anyhow::bail!(Findings(format!(
                "{}; failing because --strict is set",
                strict_blocking_summary(&blocking)
            )));
        }
    }

    // The same conformance check `verify --data` runs, once, before the
    // writer, so embedding an A-box into an output can't ship violations
    // the standalone command would have caught.
    if !instances.is_empty() && format_reads_instances(format) {
        let (violations, datasets) = verify_datasets(
            &schema,
            instances,
            instances.len() > 1,
            Effect::FailsUnderStrict,
            &mut Reporter::human(),
            verbose,
        )?;
        for (label, set) in &datasets {
            print_rendering_notes(&schema, label, set);
        }
        if strict && violations > 0 {
            anyhow::bail!(Findings(format!(
                "{violations} instance-data violation(s) present; failing because --strict is set"
            )));
        }
    }

    print_projection_gaps(&registry, &schema, format);
    write_output(&schema, &registry, instances, output, format, opts, labels)
}

/// Each writer owns its own gap story — what it drops or degrades when
/// projecting this schema — and reports it through one surface, so a new
/// writer or a new gap class never needs another format-gated block here.
/// The cross-format unprojected-construct diagnostic is the default;
/// Postgres and SHACL extend it with their own classes.
fn print_projection_gaps(
    registry: &FormatRegistry,
    schema: &panschema::linkml::SchemaDefinition,
    format: &str,
) {
    if let Some(writer) = registry.writer_for_format(format) {
        for gap in writer.projection_gaps(schema) {
            eprintln!("warning: {gap}");
        }
    }
}

/// The `openapi` writer, for a service where the entry has `operations`.
fn openapi_writer(
    operations: Option<&panschema::manifest::OperationsConfig>,
) -> panschema::openapi_writer::OpenApiWriter {
    let writer = panschema::openapi_writer::OpenApiWriter::new();
    match operations {
        Some(operations) => writer.with_operations(operations.clone()),
        None => writer,
    }
}

/// Render an already-loaded `schema` to `output` in `format`, or under
/// `--check` compare a fresh rendering with it and return it when it drifted.
fn write_output(
    schema: &panschema::linkml::SchemaDefinition,
    registry: &FormatRegistry,
    instances: &[PathBuf],
    output: &Path,
    format: &str,
    opts: &GenerateOptions<'_>,
    labels: &LabelOptions,
) -> anyhow::Result<Vec<PathBuf>> {
    let GenerateOptions {
        include_graph,
        html_graph_aspect,
        html_default_layout,
        html_page_layout,
        html_schema_sections,
        rust_time,
        operations,
        check,
        dataset,
        ..
    } = *opts;
    // Check mode renders to a scratch path and byte-compares against the
    // declared output. HTML is a directory artifact and is not compared;
    // that skip is stated, never silent.
    if check && format.eq_ignore_ascii_case("html") {
        eprintln!(
            "warning: html output `{}` is not compared by --check (directory output); \
             rerun without --check to refresh it",
            output.display()
        );
        return Ok(Vec::new());
    }
    let scratch = if check {
        Some(tempfile::tempdir().map_err(|e| anyhow::anyhow!("scratch dir: {e}"))?)
    } else {
        None
    };
    let declared = output.to_path_buf();
    let render_target = match &scratch {
        Some(dir) => dir.path().join(
            declared
                .file_name()
                .unwrap_or_else(|| std::ffi::OsStr::new("output")),
        ),
        None => declared.clone(),
    };
    let output: &Path = &render_target;

    // For HTML format, use HtmlWriter with custom options
    if format.eq_ignore_ascii_case("html") {
        use panschema::html_writer::{HtmlWriter, parse_graph_aspect};
        use panschema::io::Writer;
        use panschema::manifest::validate_layout_name;
        let (aw, ah) = match html_graph_aspect {
            Some(s) => parse_graph_aspect(s).map_err(|e| anyhow::anyhow!("{}", e))?,
            None => (16, 8),
        };
        // `auto` is the not-pinned sentinel: the viz picks a default
        // from the graph's inheritance density at render time. An
        // explicit manifest layout still validates and pins.
        let layout = html_default_layout.unwrap_or("auto");
        if layout != "auto" {
            validate_layout_name(layout).map_err(|e| anyhow::anyhow!("{}", e))?;
        }
        let mut writer = HtmlWriter::with_options(include_graph)
            .with_graph_aspect(aw, ah)
            .with_default_layout(layout)
            .with_instances_first(matches!(
                html_page_layout.unwrap_or_default(),
                panschema::html_writer::PageLayout::InstancesFirst
            ))
            .with_schema_sections(html_schema_sections.unwrap_or(true));
        // A LinkML instance-data file overrides the schema's embedded OWL
        // individuals as the source for the instance graph.
        for inst_path in instances {
            let set = read_instance_set(schema, inst_path)?;
            // The file's stem labels the selector; publish names entries
            // explicitly instead.
            let label = inst_path
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("instances");
            let mut dataset = panschema::html_writer::InstanceDataset::new(label, set);
            if let Some(name) = inst_path.file_name().and_then(|n| n.to_str()) {
                dataset = dataset.with_provenance(name);
            }
            writer = writer.with_instance_dataset(dataset);
        }
        if let Some(store) = panschema::labels::open_default_store(
            schema,
            labels.offline,
            labels.overrides,
            labels.refresh,
        ) {
            writer = writer.with_label_store(store);
        }
        writer
            .write(schema, output)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
    } else if format_writes_one_instance_graph(format)
        && let [inst_path, rest @ ..] = instances
    {
        // An output with an A-box attached: RDF formats fold the instance
        // set into the same graph the T-box serializes from (one
        // self-contained knowledge graph); instance-graph-json renders the
        // A-box as its own artifact (one invocation, one named output —
        // the schema graph stays `graph-json`'s).
        //
        // These formats each describe exactly one A-box, so several
        // `--instances` files have no unambiguous meaning here — merging
        // them silently would invent a dataset nobody declared. Only the
        // HTML page holds several, behind its selector.
        if !rest.is_empty() {
            anyhow::bail!(
                "format `{format}` emits a single instance graph, but {} instance-data files \
                 were supplied; supply one for this format, write one file per dataset with \
                 `{{dataset}}` in a manifest output path, or render several on one page as \
                 HTML",
                rest.len() + 1
            );
        }
        use panschema::io::Writer;
        use panschema::rdf_serializers::{
            DatasetDescription, JsonLdWriter, NTriplesWriter, RdfXmlWriter,
        };
        let set = read_instance_set(schema, inst_path)?;
        let dataset = dataset.map(|declared| DatasetDescription::declared(declared, schema));
        let writer: Box<dyn Writer> = match format.to_lowercase().as_str() {
            "ttl" => Box::new(
                panschema::owl_writer::OwlWriter::new()
                    .with_instances(set)
                    .with_dataset(dataset),
            ),
            "instance-graph-json" => {
                Box::new(panschema::graph_writer::InstanceGraphWriter::new().with_instances(set))
            }
            "jsonld" => Box::new(
                JsonLdWriter::new()
                    .with_instances(set)
                    .with_dataset(dataset),
            ),
            "rdfxml" => Box::new(
                RdfXmlWriter::new()
                    .with_instances(set)
                    .with_dataset(dataset),
            ),
            _ => Box::new(
                NTriplesWriter::new()
                    .with_instances(set)
                    .with_dataset(dataset),
            ),
        };
        writer
            .write(schema, output)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
    } else if format.eq_ignore_ascii_case("rust") {
        use panschema::io::Writer;
        use panschema::rust_writer::{RustWriter, TimeCrate};
        // `rust_time` selects which crate the module's temporal fields
        // name; the wire format (RFC 3339 / ISO 8601 strings) is the
        // same either way. A typo is an error, never a chrono fallback.
        let time = match rust_time {
            Some(value) => TimeCrate::from_manifest(value).ok_or_else(|| {
                anyhow::anyhow!("unsupported rust_time `{value}`: expected `chrono` or `jiff`")
            })?,
            None => TimeCrate::default(),
        };
        RustWriter::with_time_crate(time)
            .write(schema, output)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
    } else if format.eq_ignore_ascii_case("openapi") {
        use panschema::io::Writer;
        openapi_writer(operations)
            .write(schema, output)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
    } else {
        let writer = registry
            .writer_for_format(format)
            .ok_or_else(|| anyhow::anyhow!("Unsupported output format: {}", format))?;
        writer
            .write(schema, output)
            .map_err(|e| anyhow::anyhow!("{}", e))?;
    }

    if check {
        let fresh = std::fs::read(&render_target)
            .map_err(|e| anyhow::anyhow!("read fresh generation: {e}"))?;
        return Ok(drift(&declared, &fresh));
    }

    let title = schema.title.as_deref().unwrap_or(&schema.name);
    let format_desc = match format.to_lowercase().as_str() {
        "html" => "documentation",
        "ttl" => "Turtle",
        "jsonld" => "JSON-LD",
        "rdfxml" => "RDF/XML",
        "ntriples" => "N-Triples",
        _ => format,
    };
    println!(
        "Generated {} for '{}' at {}",
        format_desc,
        title,
        output.display()
    );
    Ok(Vec::new())
}

/// Discover the manifest and load it. Returns the parsed manifest plus the
/// directory it lives in (paths in the manifest are resolved relative to this).
fn load_manifest() -> anyhow::Result<(panschema::manifest::Manifest, PathBuf)> {
    use panschema::manifest::{Manifest, discover_manifest};

    let cwd = std::env::current_dir()?;
    let manifest_path = discover_manifest(&cwd).ok_or_else(|| {
        anyhow::anyhow!(
            "no `panschema.toml` found in `{}` or any ancestor directory. \
             Create a manifest, or pass `--schema <file>` for one-off generate. \
             See docs/features/05-schema-manager.md.",
            cwd.display()
        )
    })?;
    let manifest_dir = manifest_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("manifest path has no parent directory"))?
        .to_path_buf();
    eprintln!("Using manifest: {}", manifest_path.display());
    let manifest = Manifest::from_path(&manifest_path)?;
    Ok((manifest, manifest_dir))
}

/// Dispatch on a schema's source kind and resolve it.
///
/// `path:` sources resolve relative to the manifest directory; `github:`
/// sources resolve through the local cache (populating it from
/// `codeload.github.com` if absent).
fn resolve_source(
    name: &str,
    dep: &panschema::manifest::SchemaDep,
    manifest_dir: &Path,
) -> anyhow::Result<panschema::source::Resolved> {
    use panschema::source::{CodeloadGithubSource, resolve_dep};
    resolve_dep(name, dep, manifest_dir, &CodeloadGithubSource).map_err(|e| anyhow::anyhow!("{e}"))
}

/// The version every first migration carries. A runner rejects a migration
/// whose version is at or below the highest already applied, so emission is
/// append-only from here and never renumbers what came before.
const FIRST_MIGRATION_VERSION: u32 = 1;

/// The filename a versioned runner discovers: `V<version>__<name>.sql`.
///
/// The name half must be word characters only — a runner's discovery
/// pattern is `^([U|V])(\d+(?:\.\d+)?)__(\w+)`, and a file it cannot parse
/// is skipped in silence rather than reported. Snake-casing the schema name
/// keeps it inside that set.
fn migration_filename(schema_name: &str, version: u32) -> String {
    format!(
        "V{version}__{}.sql",
        panschema::casing::snake_case(schema_name)
    )
}

/// Write `schema`'s DDL into `migrations_dir` as the first migration.
///
/// Three outcomes, and the distinction between the last two is the point:
/// an empty directory gets the migration; a directory already holding
/// exactly this migration is a no-op, so re-running is safe; a directory
/// holding anything else is refused, because emitting an incremental
/// migration against existing history is a later slice and guessing here
/// would produce a file a runner might apply.
fn emit_initial_migration(
    schema_path: &Path,
    migrations_dir: &Path,
    deps: &std::collections::BTreeMap<String, PathBuf>,
) -> anyhow::Result<()> {
    let registry = FormatRegistry::with_defaults();
    let schema = panschema::load::load_schema_with_deps(schema_path, &registry, deps)
        .map_err(|e| anyhow::anyhow!("{}", e))?;

    // The DDL covers the classes the Postgres writer can project; surface
    // what it drops through the writer's own gap surface — the same one
    // `generate` renders — rather than emitting a thinner script in silence.
    print_projection_gaps(&registry, &schema, "postgres");

    let filename = migration_filename(&schema.name, FIRST_MIGRATION_VERSION);
    let body = panschema::postgres_writer::render_migration_body(&schema);
    let target = migrations_dir.join(&filename);

    let existing = existing_migrations(migrations_dir)?;
    match existing.as_slice() {
        [] => {}
        [only] if only == &filename && std::fs::read_to_string(&target)? == body => {
            println!(
                "{} already records this schema; nothing to write.",
                target.display()
            );
            return Ok(());
        }
        _ => {
            anyhow::bail!(
                "{} is not empty: it already contains {}. \
                 panschema only writes the first migration into an empty directory; \
                 emitting an incremental migration against existing history is not \
                 supported yet.",
                migrations_dir.display(),
                existing.join(", ")
            );
        }
    }

    std::fs::create_dir_all(migrations_dir)?;
    std::fs::write(&target, &body)?;
    println!("Wrote {}", target.display());
    Ok(())
}

/// Migration filenames already in `dir`, sorted. A missing directory reads
/// as empty — that is the ordinary first run, not an error.
fn existing_migrations(dir: &Path) -> anyhow::Result<Vec<String>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".sql"))
        .collect();
    names.sort();
    Ok(names)
}

/// `panschema migrate` (no --schema): emit for each manifested schema that
/// declares a migrations directory.
fn migrate_from_manifest() -> anyhow::Result<()> {
    use anyhow::Context as _;
    let (manifest, manifest_dir) = load_manifest()?;

    if manifest.schemas.is_empty() {
        eprintln!("Manifest has no `[schemas]` entries; nothing to do.");
        return Ok(());
    }

    let resolved = resolved_deps(&manifest, &manifest_dir)?;
    let deps = dep_paths(&resolved);

    let mut emitted_anything = false;
    for name in manifest.schemas.keys() {
        let Some(dir) = manifest
            .generate
            .get(name)
            .and_then(|cfg| cfg.migrations.as_ref())
        else {
            continue;
        };
        emit_initial_migration(&deps[name], &manifest_dir.join(dir), &deps)
            .with_context(|| format!("schema `{name}`"))?;
        emitted_anything = true;
    }

    if !emitted_anything {
        eprintln!(
            "No migrations emitted. Add `migrations = \"<dir>/\"` to an `[generate.<schema>]` block."
        );
    }
    Ok(())
}

/// `panschema generate` (no --schema): walk the manifest and run configured writers.
fn generate_from_manifest(
    offline: bool,
    refresh_labels: bool,
    strict: bool,
    verbose: bool,
    check: bool,
) -> anyhow::Result<()> {
    let mut drifted: Vec<PathBuf> = Vec::new();
    use anyhow::Context as _;
    let (manifest, manifest_dir) = load_manifest()?;
    let labels = LabelOptions {
        offline,
        refresh: refresh_labels,
        overrides: &manifest.label_sources,
    };

    if manifest.schemas.is_empty() {
        eprintln!("Manifest has no `[schemas]` entries; nothing to do.");
        return Ok(());
    }

    let orphans = manifest.orphan_check_entries();
    if !orphans.is_empty() {
        anyhow::bail!(
            "[check.{}] names no [schemas] entry; check policy nothing will run is a \
             configuration error",
            orphans.join("], [check.")
        );
    }
    let resolved = resolved_deps(&manifest, &manifest_dir)?;
    let deps = dep_paths(&resolved);
    let registry = FormatRegistry::with_defaults();
    let declared = panschema::source::DeclaredDatasets::from_resolved(&resolved);

    let mut produced_anything = false;
    for name in manifest.schemas.keys() {
        let schema_path = &deps[name];
        let Some(gen_cfg) = manifest.generate.get(name) else {
            if manifest.check.contains_key(name) {
                eprintln!(
                    "schema `{name}`: no [generate.{name}] block; skipping — its \
                     [check.{name}] policy runs under `panschema verify`"
                );
            } else {
                eprintln!("schema `{name}`: no [generate.{name}] block; skipping");
            }
            continue;
        };
        // What the writers ship: this entry's listed paths, then the
        // datasets it names, resolved inside the dependency's own package.
        // No added context on the error: it already names its block.
        let instances = manifest.generated_instances(name, &manifest_dir, &resolved)?;
        // `linkml_data` is resolved and read before any writer runs, so an
        // entry it refuses writes nothing.
        let data_copies = match &gen_cfg.linkml_data {
            Some(template) => {
                let context = || format!("schema `{name}`, `linkml_data` `{}`", template.display());
                declared
                    .data_copies(template, &instances)
                    .with_context(context)?
                    .into_iter()
                    .map(|copy| {
                        let bytes = std::fs::read(copy.instance).with_context(context)?;
                        Ok((manifest_dir.join(&copy.output), &copy.dataset.name, bytes))
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?
            }
            None => Vec::new(),
        };
        // The entry is verified once here, by the pass `verify` runs, before
        // any writer: so a dataset is checked whatever outputs the entry
        // declares, reported once however many writers read it, and
        // `generate --strict` refuses what `verify --strict` would. The
        // writers then read the shipped datasets without reporting again.
        // It writes nothing, so `--check` runs it too. The schema is loaded
        // once for the entry, so its load warnings are reported once, and
        // every writer renders that one load.
        let (schema, imports) =
            panschema::load::load_schema_with_report(schema_path, &registry, &deps)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
        {
            let declared = manifest.declared_instances(name, &manifest_dir, &resolved)?;
            let entry = verify_entry(
                name,
                &declared,
                ResolvedManifest {
                    manifest: &manifest,
                    dir: &manifest_dir,
                    resolved: &resolved,
                },
                &schema,
                &registry,
                verbose,
                &mut Reporter::human(),
            )?;
            for (label, set) in &entry.datasets {
                print_rendering_notes(&schema, label, set);
            }
            if strict {
                let mut parts = Vec::new();
                if entry.schema.total() > 0 {
                    parts.push(strict_blocking_summary(&entry.schema));
                }
                if entry.violations > 0 {
                    parts.push(format!("{} instance-data violation(s)", entry.violations));
                }
                parts.extend(entry.problems);
                if !parts.is_empty() {
                    anyhow::bail!(Findings(format!(
                        "schema `{name}`, check: {}; failing because --strict is set",
                        parts.join("; ")
                    )));
                }
            }
        }
        // The document is built before any output is written, so an entry it
        // refuses writes nothing.
        if gen_cfg.openapi.is_some() {
            if gen_cfg.operations.is_some() {
                for note in panschema::openapi_operations::classes_without_operations(&schema) {
                    eprintln!("warning: {note}");
                }
            }
            openapi_writer(gen_cfg.operations.as_ref())
                .document(&schema)
                .map_err(|e| anyhow::anyhow!("{e}"))
                .with_context(|| format!("schema `{name}`, format `openapi`"))?;
        }
        if let Some(html_out) = &gen_cfg.html {
            let html_out = manifest_dir.join(html_out);
            print_projection_gaps(&registry, &schema, "html");
            write_output(
                &schema,
                &registry,
                &instances,
                &html_out,
                "html",
                &GenerateOptions {
                    include_graph: true,
                    html_graph_aspect: gen_cfg.html_graph_aspect.as_deref(),
                    html_default_layout: gen_cfg.html_default_layout.as_deref(),
                    html_page_layout: gen_cfg.html_page_layout,
                    html_schema_sections: gen_cfg.html_schema_sections,
                    check,
                    ..Default::default()
                },
                &labels,
            )
            .with_context(|| format!("schema `{name}`, format `html`"))?;
            produced_anything = true;
        }
        // Every non-HTML writer is a single output file with a uniform call
        // shape; fan out over the configured ones. HTML stays separate above
        // because it writes a directory and takes viz options.
        for (format, out_opt) in [
            ("rust", &gen_cfg.rust),
            ("postgres", &gen_cfg.postgres),
            ("shacl", &gen_cfg.shacl),
            ("json-schema", &gen_cfg.json_schema),
            ("openapi", &gen_cfg.openapi),
            ("ttl", &gen_cfg.ttl),
            ("jsonld", &gen_cfg.jsonld),
            ("rdfxml", &gen_cfg.rdfxml),
            ("ntriples", &gen_cfg.ntriples),
            ("graph-json", &gen_cfg.graph_json),
            ("instance-graph-json", &gen_cfg.instance_graph_json),
        ] {
            let Some(out) = out_opt else { continue };
            let context = || format!("schema `{name}`, format `{format}`");
            // `rust_time` and `operations` ride along unconditionally; only
            // the branch of `write_output` for their format reads each.
            print_projection_gaps(&registry, &schema, format);
            let write = |out: &Path, instances: &[PathBuf], dataset| {
                write_output(
                    &schema,
                    &registry,
                    instances,
                    &manifest_dir.join(out),
                    format,
                    &GenerateOptions {
                        rust_time: gen_cfg.rust_time.as_deref(),
                        operations: gen_cfg.operations.as_ref(),
                        check,
                        dataset,
                        ..Default::default()
                    },
                    &labels,
                )
                .with_context(context)
            };
            // A `{dataset}` path, which the manifest allows only on a
            // single-graph output, writes each dataset to its own file, so
            // each file names exactly one dataset; any other path takes the
            // whole entry at once, and names a dataset only when it holds one.
            if panschema::manifest::writes_per_dataset(out) {
                for o in declared
                    .per_dataset_outputs(out, &instances)
                    .with_context(context)?
                {
                    drifted.extend(write(
                        &o.output,
                        std::slice::from_ref(o.instance),
                        Some(o.dataset),
                    )?);
                }
            } else {
                let dataset = match instances.as_slice() {
                    [only] => declared.of(only),
                    _ => None,
                };
                drifted.extend(write(out, &instances, dataset)?);
            }
            produced_anything = true;
        }
        // The merged schema is built from the YAML documents the entry's
        // load read, so constructs the loaded schema drops still reach it.
        if let Some(out) = &gen_cfg.linkml_schema {
            let out = manifest_dir.join(out);
            let document =
                panschema::merged_schema::merged_schema_document(schema_path, &schema, &imports)
                    .with_context(|| {
                        format!("schema `{name}`, `linkml_schema` `{}`", out.display())
                    })?;
            drifted.extend(write_or_drift(
                &out,
                document.as_bytes(),
                check,
                &format!("schema `{name}`, `linkml_schema`"),
                &format!("Generated merged LinkML schema for '{name}'"),
            )?);
            produced_anything = true;
        }
        // Copied byte for byte, so a consumer's fixtures change only when
        // the producer's data does.
        for (out, dataset, bytes) in &data_copies {
            drifted.extend(write_or_drift(
                out,
                bytes,
                check,
                &format!("schema `{name}`, `linkml_data`"),
                &format!("Copied dataset '{dataset}' for '{name}'"),
            )?);
            produced_anything = true;
        }
    }

    if !produced_anything {
        eprintln!(
            "No outputs generated. Add an `[generate.<schema>]` block with at least one writer key (e.g. `html = \"docs/\"` or `rust = \"src/generated.rs\"`)."
        );
    }
    bail_on_drift(&drifted)
}

/// `declared`, when its bytes are not `fresh` (or it is missing): the
/// output `--check` reports as drifted.
fn drift(declared: &Path, fresh: &[u8]) -> Vec<PathBuf> {
    if std::fs::read(declared).ok().as_deref() == Some(fresh) {
        Vec::new()
    } else {
        vec![declared.to_path_buf()]
    }
}

/// Write `bytes` to `out` and say so after `done`, or under `--check`
/// return `out` when it has drifted from them. A failure names `out` after
/// `context`.
fn write_or_drift(
    out: &Path,
    bytes: &[u8],
    check: bool,
    context: &str,
    done: &str,
) -> anyhow::Result<Vec<PathBuf>> {
    use anyhow::Context as _;
    if check {
        return Ok(drift(out, bytes));
    }
    let context = || format!("{context} `{}`", out.display());
    panschema::io::ensure_output_parent(out).with_context(context)?;
    std::fs::write(out, bytes).with_context(context)?;
    println!("{done} at {}", out.display());
    Ok(Vec::new())
}

/// Fail a `--check` run that found outputs out of date, naming each.
fn bail_on_drift(drifted: &[PathBuf]) -> anyhow::Result<()> {
    if !drifted.is_empty() {
        anyhow::bail!(Findings(format!(
            "{} output(s) out of date with a fresh generation:\n{}\nrun `panschema generate` to refresh",
            drifted.len(),
            drifted
                .iter()
                .map(|p| format!("  {}", p.display()))
                .collect::<Vec<_>>()
                .join("\n")
        )));
    }
    Ok(())
}

/// `panschema init`: scaffold `panschema-publish.toml` in CWD.
///
/// Argument-resolution precedence (highest first):
///   1. Explicit `--name` / `--version` / `--main` flags
///   2. Values extracted from `--from <linkml-file>`
///   3. Defaults: name = CWD basename, version = "0.1.0", main = "schema.yaml"
///
/// After writing, parses the file back and tries to read the main file
/// via the format registry. Validation failures print a warning but
/// don't undo the write — the user may be mid-edit.
fn init_schema_package(
    name: Option<&str>,
    version: Option<&str>,
    main: Option<&Path>,
    linkml: &str,
    from: Option<&Path>,
    force: bool,
) -> anyhow::Result<()> {
    use panschema::io::FormatRegistry;
    use panschema::publish::init_publish_file;

    let cwd = std::env::current_dir()?;

    // Extract defaults from `--from` if provided.
    let (from_name, from_version) = match from {
        Some(path) => {
            let registry = FormatRegistry::with_defaults();
            let reader = registry
                .reader_for_path(path)
                .map_err(|e| anyhow::anyhow!("--from `{}`: {e}", path.display()))?;
            let schema = reader
                .read(path)
                .map_err(|e| anyhow::anyhow!("--from `{}`: {e}", path.display()))?;
            (Some(schema.name), schema.version)
        }
        None => (None, None),
    };

    // Fix 4: track provenance so the user can see which fields were
    // explicit vs derived from --from vs defaulted.
    let (resolved_name, name_src) = match name {
        Some(n) => (n.to_string(), "explicit"),
        None => match from_name {
            Some(n) => (n, "from --from"),
            None => (
                cwd.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("schema")
                    .to_string(),
                "default (CWD basename)",
            ),
        },
    };
    let (resolved_version, version_src) = match version {
        Some(v) => (v.to_string(), "explicit"),
        None => match from_version {
            Some(v) => (v, "from --from"),
            None => ("0.1.0".to_string(), "default"),
        },
    };
    let (resolved_main, main_src) = match main {
        Some(m) => (m.to_path_buf(), "explicit"),
        None => match from {
            Some(p) => (p.to_path_buf(), "from --from"),
            None => (PathBuf::from("schema.yaml"), "default"),
        },
    };
    // The `--linkml` flag has a clap-level default of "1.7.0", so we can't
    // tell whether the user passed it explicitly. Label it as "(default
    // unless overridden)" — better to be slightly under-precise than to
    // claim provenance we don't know.
    let linkml_src = "default unless overridden via --linkml";

    let path = init_publish_file(
        &cwd,
        &resolved_name,
        &resolved_version,
        &resolved_main,
        linkml,
        force,
    )?;
    println!("Wrote {}", path.display());
    println!("    name    = \"{resolved_name}\"  ({name_src})");
    println!("    version = \"{resolved_version}\"  ({version_src})");
    println!(
        "    main    = \"{}\"  ({main_src})",
        resolved_main.display()
    );
    println!("    linkml  = \"{linkml}\"  ({linkml_src})");

    // Post-write validation — informational only.
    let main_full = cwd.join(&resolved_main);
    if !main_full.exists() {
        eprintln!(
            "warning: `{}` does not exist yet. Create it before running \
             `panschema fetch` or `panschema add`.",
            main_full.display()
        );
    } else {
        let registry = FormatRegistry::with_defaults();
        if let Ok(reader) = registry.reader_for_path(&main_full)
            && let Err(e) = reader.read(&main_full)
        {
            eprintln!(
                "warning: `{}` exists but failed to parse as a schema: {e}",
                main_full.display()
            );
        }
    }

    Ok(())
}

/// `panschema release`: bump the version in `panschema-publish.toml`,
/// optionally commit + tag (with `--git`), optionally push (with `--push`).
fn release_schema(
    level: Option<ReleaseLevel>,
    version: Option<&str>,
    git: bool,
    push: bool,
    dry_run: bool,
) -> anyhow::Result<()> {
    use panschema::publish::{
        BumpLevel, PUBLISH_FILENAME, PublishConfig, bump_version, set_version,
    };

    let cwd = std::env::current_dir()?;
    let publish_path = cwd.join(PUBLISH_FILENAME);
    if !publish_path.exists() {
        anyhow::bail!(
            "no `{PUBLISH_FILENAME}` in `{}`. Run `panschema init` first.",
            cwd.display()
        );
    }

    // Require exactly one of --level / --version.
    let action: ReleaseAction = match (level, version) {
        (Some(l), None) => ReleaseAction::Bump(BumpLevel::from(l)),
        (None, Some(v)) => ReleaseAction::Set(v.to_string()),
        (None, None) => {
            anyhow::bail!("must pass either `--level <patch|minor|major>` or `--version <x.y.z>`");
        }
        (Some(_), Some(_)) => unreachable!("clap conflicts_with prevents this"),
    };

    // Compute what the new version *would* be (read-only) so dry-run + git
    // safety checks can report it without writing.
    let current_cfg = PublishConfig::from_path(&publish_path)?;
    let projected_new = match &action {
        ReleaseAction::Bump(level) => {
            let mut v = semver::Version::parse(&current_cfg.schema.version).map_err(|_| {
                anyhow::anyhow!(
                    "`[schema].version` `{}` is not valid semver",
                    current_cfg.schema.version
                )
            })?;
            match level {
                BumpLevel::Patch => v.patch += 1,
                BumpLevel::Minor => {
                    v.minor += 1;
                    v.patch = 0;
                }
                BumpLevel::Major => {
                    v.major += 1;
                    v.minor = 0;
                    v.patch = 0;
                }
            }
            v.pre = semver::Prerelease::EMPTY;
            v.build = semver::BuildMetadata::EMPTY;
            v.to_string()
        }
        ReleaseAction::Set(s) => {
            semver::Version::parse(s)
                .map_err(|_| anyhow::anyhow!("`{s}` is not a valid semver version"))?;
            s.clone()
        }
    };

    let old_version = current_cfg.schema.version.clone();
    let new_tag = format!("v{projected_new}");

    // Fix 1: refuse no-op bumps. `--version <V>` when publish.toml is
    // already at V plans a `git commit` with nothing staged, which would
    // fail at runtime. Catch it up-front with a clear message.
    if old_version == projected_new {
        anyhow::bail!(
            "version is already `{old_version}`; nothing to bump. \
             Either pass `--level patch|minor|major` to advance it, \
             or tag the current commit manually:\n    \
             git tag -a -m 'release v{old_version}' v{old_version} && git push --follow-tags"
        );
    }

    // Fix 3: refuse if the LinkML main file has a version field that
    // disagrees with publish.toml. The two are both versions of the
    // same package; releasing while they drift produces a published
    // schema with inconsistent self-description.
    enforce_linkml_version_in_sync(&cwd, &current_cfg)?;

    if git {
        ensure_git_available()?;
        ensure_working_tree_clean(&cwd)?;
        ensure_tag_does_not_exist(&cwd, &new_tag)?;
    }
    // After the clean-tree check, so with `--git` the files judged are the
    // ones the tag will hold.
    panschema::publish::check_dataset_paths(&cwd, &current_cfg)?;

    if dry_run {
        println!("Dry run: would bump {old_version} → {projected_new}");
        if git {
            println!("Would run:");
            println!("    git add {PUBLISH_FILENAME}");
            println!("    git commit -m 'release: {new_tag}'");
            println!("    git tag -a -m 'release {new_tag}' {new_tag}");
            if push {
                println!("    git push --follow-tags");
            }
        } else {
            println!("(bump-only — no git operations would run)");
        }
        return Ok(());
    }

    // Apply the bump.
    let (_old, new) = match action {
        ReleaseAction::Bump(level) => bump_version(&publish_path, level)?,
        ReleaseAction::Set(s) => (set_version(&publish_path, &s)?, s),
    };
    debug_assert_eq!(new, projected_new);
    println!("Bumped {PUBLISH_FILENAME}: {old_version} → {new}");

    if git {
        run_git(&cwd, &["add", PUBLISH_FILENAME])?;
        let commit_msg = format!("release: {new_tag}");
        run_git(&cwd, &["commit", "-m", &commit_msg])?;
        // Fix 2: annotated tag (-a -m) instead of lightweight. Annotated
        // tags carry author/date/message and — crucially — are the only
        // tag kind that `git push --follow-tags` will push.
        let tag_msg = format!("release {new_tag}");
        run_git(&cwd, &["tag", "-a", "-m", &tag_msg, &new_tag])?;
        println!("Committed and tagged {new_tag}.");
        if push {
            run_git(&cwd, &["push", "--follow-tags"])?;
            println!("Pushed.");
        } else {
            println!("To publish the release:");
            println!("    git push --follow-tags");
        }
    } else {
        println!("Suggested next steps:");
        println!("    git commit -am 'release: {new_tag}'");
        println!("    git tag -a -m 'release {new_tag}' {new_tag}");
        println!("    git push --follow-tags");
    }

    Ok(())
}

/// Read the LinkML main file referenced by publish.toml and, if it
/// declares a `version:` field, refuse to release while it disagrees
/// with publish.toml's `[schema].version`. Files without a declared
/// version skip the check.
fn enforce_linkml_version_in_sync(
    cwd: &Path,
    publish: &panschema::publish::PublishConfig,
) -> anyhow::Result<()> {
    use panschema::io::FormatRegistry;

    let main_path = cwd.join(&publish.files.main);
    if !main_path.exists() {
        // `init` is allowed to write publish.toml before the main file
        // exists; the same lenience applies here. The user will notice
        // soon enough when nothing parses.
        return Ok(());
    }
    let registry = FormatRegistry::with_defaults();
    let reader = registry
        .reader_for_path(&main_path)
        .map_err(|e| anyhow::anyhow!("schema main file `{}`: {e}", main_path.display()))?;
    let schema = reader
        .read(&main_path)
        .map_err(|e| anyhow::anyhow!("schema main file `{}`: {e}", main_path.display()))?;
    if let Some(linkml_version) = schema.version
        && linkml_version != publish.schema.version
    {
        anyhow::bail!(
            "version drift: `panschema-publish.toml` declares `{}` \
             but `{}` declares `version: {linkml_version}`. \
             Bring them into sync before releasing (the two must agree).",
            publish.schema.version,
            main_path.display()
        );
    }
    Ok(())
}

enum ReleaseAction {
    Bump(panschema::publish::BumpLevel),
    Set(String),
}

fn ensure_git_available() -> anyhow::Result<()> {
    let out = std::process::Command::new("git")
        .arg("--version")
        .output()
        .map_err(|e| anyhow::anyhow!("`git` is not on PATH (required for --git): {e}"))?;
    if !out.status.success() {
        anyhow::bail!("`git --version` failed; is git installed?");
    }
    Ok(())
}

fn ensure_working_tree_clean(cwd: &Path) -> anyhow::Result<()> {
    // First check we're in a git repo.
    let inside = std::process::Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(cwd)
        .output()
        .map_err(|e| anyhow::anyhow!("failed to run git: {e}"))?;
    if !inside.status.success() {
        anyhow::bail!(
            "not inside a git repository (`{}` not under git control). \
             Re-run without --git, or `git init` first.",
            cwd.display()
        );
    }
    let status = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(cwd)
        .output()
        .map_err(|e| anyhow::anyhow!("failed to run git status: {e}"))?;
    if !status.stdout.is_empty() {
        anyhow::bail!(
            "git working tree is not clean. Commit or stash changes before `release --git`."
        );
    }
    Ok(())
}

fn ensure_tag_does_not_exist(cwd: &Path, tag: &str) -> anyhow::Result<()> {
    let out = std::process::Command::new("git")
        .args(["tag", "--list", tag])
        .current_dir(cwd)
        .output()
        .map_err(|e| anyhow::anyhow!("failed to run git tag --list: {e}"))?;
    if !out.stdout.is_empty() {
        anyhow::bail!("tag `{tag}` already exists. Pick a different version.");
    }
    Ok(())
}

fn run_git(cwd: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|e| anyhow::anyhow!("failed to run git {args:?}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("git {args:?} failed: {stderr}");
    }
    Ok(())
}

/// `panschema add <spec>`: read the package's `panschema-publish.toml`
/// to learn the schema's name + version, insert an entry into
/// `panschema.toml`, then run `fetch` to populate the cache and update
/// the lockfile.
///
/// `name_override` (`--name <alias>`) installs the schema under a
/// different local key than what `panschema-publish.toml` declares.
fn add_schema(
    spec: panschema::manifest::SchemaSpec,
    name_override: Option<&str>,
) -> anyhow::Result<()> {
    use panschema::manifest::{
        AddOutcome, AddRequest, MANIFEST_FILENAME, SchemaSpec, discover_manifest, insert_schema,
    };

    // Find the manifest first — we'll need its directory for path
    // relativization, and we want to fail fast if there isn't one.
    let cwd = std::env::current_dir()?;
    let manifest_path = discover_manifest(&cwd).ok_or_else(|| {
        anyhow::anyhow!(
            "no `{MANIFEST_FILENAME}` found in `{}` or any ancestor.\n\
             \n\
             Run this to create one, then re-run `panschema add`:\n\
             \n    \
             echo '[schemas]' > {MANIFEST_FILENAME}",
            cwd.display()
        )
    })?;
    let manifest_dir = manifest_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("manifest path has no parent directory"))?;

    let request = match spec {
        SchemaSpec::Path(pkg) => {
            // Resolve the user's input from CWD (where they typed it),
            // not from the manifest dir.
            let resolved = if pkg.is_absolute() {
                pkg.clone()
            } else {
                cwd.join(&pkg)
            };
            let (canon_pkg, publish) = panschema::source::open_package("(new)", &resolved)
                .map_err(|e| anyhow::anyhow!("{e}"))?;

            let name = name_override
                .map(str::to_string)
                .unwrap_or_else(|| publish.schema.name.clone());

            // Re-relativize the canonical package dir to the manifest's
            // directory so the stored `path` is stable regardless of
            // where the user typed it from.
            let canon_manifest_dir = manifest_dir.canonicalize().map_err(|e| {
                anyhow::anyhow!(
                    "canonicalize manifest dir `{}`: {e}",
                    manifest_dir.display()
                )
            })?;
            let stored = relative_path(&canon_manifest_dir, &canon_pkg);

            AddRequest::Path { name, path: stored }
        }
        SchemaSpec::Source { uri, version } => {
            // Resolve through the cache so we can read publish.toml and
            // discover the canonical name. resolve_github also verifies
            // the version matches.
            let source = parse_github_uri(&uri)?;
            let cache = panschema::cache::cache_root().map_err(|e| anyhow::anyhow!("{e}"))?;
            let github = panschema::source::CodeloadGithubSource;
            let resolved = panschema::source::resolve_github(
                name_override.unwrap_or("(new)"),
                &source.owner,
                &source.repo,
                &version,
                &cache,
                &github,
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;
            // Reach into the cached publish file to grab the canonical name.
            // resolve_github already validated version + symlink hygiene.
            // Use `pkg_dir` (the package root) rather than
            // `schema_path.parent()`, which only points at the package root
            // for flat layouts (`[files].main = "schema.yaml"`) and lands
            // inside a subdirectory for the recommended nested layout
            // (`[files].main = "schema/<name>.yaml"`).
            let publish = panschema::publish::PublishConfig::from_path(
                &resolved.pkg_dir.join("panschema-publish.toml"),
            )?;
            let name = name_override
                .map(str::to_string)
                .unwrap_or_else(|| publish.schema.name.clone());
            AddRequest::Remote {
                name,
                source: uri,
                version,
            }
        }
    };

    let outcome = insert_schema(&manifest_path, &request)?;
    match outcome {
        AddOutcome::Inserted => {
            println!("Added `{}` to {}", request.name(), manifest_path.display());
        }
        AddOutcome::AlreadyPresent => {
            println!(
                "`{}` is already present in {} with the same source; nothing changed.",
                request.name(),
                manifest_path.display()
            );
        }
    }

    // Always re-run fetch so the new schema lands in the cache and, when it
    // is a pin, in the lockfile (which goes away when nothing is left to
    // pin), and so an idempotent `add` still gives a freshly-verified state.
    fetch_from_manifest()?;
    Ok(())
}

#[derive(Debug)]
struct GithubOwnerRepo {
    owner: String,
    repo: String,
}

/// Lightweight parser for `github:owner/repo` strings shared by `add`
/// (which uses `SchemaSpec::Source { uri, .. }`) and `SchemaSource`
/// (which has a richer parser of its own). Keeps `add` from depending
/// on `SchemaSource::from_dep`'s `SchemaDep` plumbing.
fn parse_github_uri(uri: &str) -> anyhow::Result<GithubOwnerRepo> {
    let rest = uri
        .strip_prefix("github:")
        .ok_or_else(|| anyhow::anyhow!("expected `github:owner/repo`, got `{uri}`"))?;
    let (owner, repo) = rest.split_once('/').ok_or_else(|| {
        anyhow::anyhow!("malformed github URI `{uri}`: expected `github:owner/repo`")
    })?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        anyhow::bail!("malformed github URI `{uri}`: expected `github:owner/repo`");
    }
    Ok(GithubOwnerRepo {
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

/// Compute `target` relative to `base`, returning a relative `PathBuf`.
/// Both arguments must be canonical absolute paths. Falls back to the
/// absolute target if there's no shared ancestor (cross-volume etc.).
fn relative_path(base: &Path, target: &Path) -> PathBuf {
    use std::path::Component;

    let base_components: Vec<_> = base.components().collect();
    let target_components: Vec<_> = target.components().collect();

    let common_prefix = base_components
        .iter()
        .zip(target_components.iter())
        .take_while(|(a, b)| a == b)
        .count();

    // No shared ancestor? Just return the absolute target.
    if common_prefix == 0
        || !matches!(
            base_components.first(),
            Some(Component::RootDir) | Some(Component::Prefix(_))
        )
    {
        return target.to_path_buf();
    }

    let mut rel = PathBuf::new();
    for _ in base_components.iter().skip(common_prefix) {
        rel.push("..");
    }
    for c in target_components.iter().skip(common_prefix) {
        rel.push(c);
    }
    if rel.as_os_str().is_empty() {
        rel.push(".");
    }
    rel
}

/// What `panschema fetch` would record: every entry under `[schemas]`
/// resolved — so a broken one fails here as it would in `generate` — and
/// the pins among them checksummed and described, each beside the content
/// its checksums were taken from. Shared by the write and `--check` paths
/// so they cannot disagree.
fn resolve_pins(
    manifest: &panschema::manifest::Manifest,
    manifest_dir: &Path,
    locked: Option<&panschema::lockfile::Lockfile>,
) -> anyhow::Result<Vec<(panschema::lockfile::LockEntry, panschema::lockfile::Content)>> {
    use panschema::lockfile::LockEntry;
    use panschema::source::{CodeloadGithubSource, SchemaSource, resolve_pin_against_lock};

    let cache = panschema::cache::cache_root().map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut pins = Vec::new();
    for (name, dep) in &manifest.schemas {
        let source = SchemaSource::from_dep(name, dep)?;
        if !source.is_pinned() {
            resolve_source(name, dep, manifest_dir)?;
            continue;
        }
        let (resolved, content) = resolve_pin_against_lock(
            name,
            &source,
            &cache,
            locked.and_then(|lock| lock.entry(name)),
            &CodeloadGithubSource,
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
        let entry = LockEntry {
            name: name.clone(),
            version: Some(resolved.version),
            source: source.source_spec(),
            revision: resolved.revision,
            checksum: content.checksum.clone(),
            package_checksum: Some(content.package_checksum.clone()),
        };
        pins.push((entry, content));
    }
    Ok(pins)
}

/// The repair for cached content that drifted from the lock: `fetch`
/// downloads it again, and refuses when the tag itself moved.
const RESTORE_HINT: &str = "`panschema fetch` downloads it again, and refuses if the tag \
                            itself was re-published";

/// The parenthetical naming the entries `fetch` and `--check` leave alone.
fn unpinned_clause(unpinned: &[&str]) -> String {
    if unpinned.is_empty() {
        return String::new();
    }
    format!(
        " (path source(s) resolved from the working tree, not locked: `{}`)",
        unpinned.join("`, `")
    )
}

/// `panschema fetch`: resolve every entry under `[schemas]` and write the
/// pins to `panschema.lock`. With no pins there is nothing to lock, so the
/// file is not written, and one left over from before is removed.
fn fetch_from_manifest() -> anyhow::Result<()> {
    use panschema::lockfile::LOCKFILE_FILENAME;

    let (manifest, manifest_dir) = load_manifest()?;
    // A pin the lock already records is checked against it, so an edited
    // cache is downloaded again rather than locked. A lockfile that does not
    // read is rewritten, as before, but said so: its pins go unchecked.
    let lock_path = manifest_dir.join(LOCKFILE_FILENAME);
    let previous = match panschema::lockfile::Lockfile::from_path(&lock_path) {
        Ok(lockfile) => Some(lockfile),
        Err(panschema::lockfile::LockfileError::Io(e))
            if e.kind() == std::io::ErrorKind::NotFound =>
        {
            None
        }
        Err(e) => {
            eprintln!(
                "warning: {} does not read ({e}); its pins are not checked against the cache \
                 before it is rewritten",
                lock_path.display()
            );
            None
        }
    };
    let lockfile = panschema::lockfile::Lockfile {
        entries: resolve_pins(&manifest, &manifest_dir, previous.as_ref())?
            .into_iter()
            .map(|(entry, _)| entry)
            .collect(),
    };
    let (_, unpinned) =
        panschema::source::partition_pins(&manifest.schemas).map_err(|e| anyhow::anyhow!("{e}"))?;
    let clause = unpinned_clause(&unpinned);
    if lockfile.entries.is_empty() {
        if lock_path.exists() {
            std::fs::remove_file(&lock_path)?;
            println!(
                "No pinned dependencies to lock{clause}; removed {}",
                lock_path.display()
            );
        } else {
            println!("No pinned dependencies to lock{clause}; nothing written");
        }
        return Ok(());
    }
    lockfile.write_to_path(&lock_path)?;
    println!(
        "Locked {} pinned dependency(ies) in {}{clause}",
        lockfile.entries.len(),
        lock_path.display()
    );
    Ok(())
}

/// What checking one manifest entry found: the schema-level diagnostics
/// `--strict` refuses (the shared load path already printed them), the
/// instance-data violations across every dataset the entry declares, and
/// its `[check.<name>]` policy problems. `verify` and `generate` both run
/// this, so the build verb refuses what the check verb would. `unchecked`
/// is each dataset's claims that nothing checked because the entry names
/// no `resolve_against` sibling, by file and family.
struct EntryFindings {
    schema: panschema::diagnostics::StrictBlocking,
    violations: usize,
    problems: Vec<String>,
    datasets: Vec<(String, panschema::instances::InstanceSet)>,
    unchecked: Vec<(String, panschema::diagnostics::UncheckedClaims)>,
}

/// Check one manifest entry, printing each finding as it goes. The
/// `[check.<name>]` pass runs even without a table: it owns the early
/// return, and it is where a schema that declares absence claims nothing
/// verifies gets its note. `data` is what is checked as the entry's
/// datasets: the ones it declares, or files named in their place. Its
/// siblings load as the manifest declares them either way.
fn verify_entry(
    name: &str,
    data: &[PathBuf],
    resolved_manifest: ResolvedManifest,
    schema: &panschema::linkml::SchemaDefinition,
    registry: &FormatRegistry,
    verbose: bool,
    reporter: &mut Reporter,
) -> anyhow::Result<EntryFindings> {
    use anyhow::Context as _;
    let resolved = resolved_manifest.resolved;
    panschema::source::DeclaredDatasets::from_resolved(resolved)
        .check_listed(name, resolved, data)?;
    let (violations, datasets) = verify_datasets(
        schema,
        data,
        true,
        Effect::FailsUnderStrict,
        reporter,
        verbose,
    )
    .with_context(|| format!("schema `{name}`, check"))?;
    let mut problems =
        check_resolve_against(name, data, resolved_manifest, schema, registry, reporter)
            .with_context(|| format!("schema `{name}`, check"))?;
    let (failed, unchecked) = entry_claims_without_siblings(
        name,
        resolved_manifest.manifest,
        schema,
        &datasets,
        reporter,
    )?;
    if failed > 0 {
        problems.push(format!("{failed} stated claim(s) do not hold"));
    }
    Ok(EntryFindings {
        schema: panschema::diagnostics::strict_blocking(schema),
        violations,
        problems,
        datasets,
        unchecked,
    })
}

/// Bare `verify`: read the manifest and check everything it declares,
/// writing nothing — each schema's own diagnostics (the same ones
/// `generate --strict` refuses), every declared dataset's conformance
/// with the cross-dataset overlap notes, and the `[check.<name>]`
/// policy. Findings warn as they stream; `--strict` fails once at the
/// end, after every entry has reported. With `only`, the one entry it
/// names is checked, reading the given files in place of its datasets,
/// and the run reports that data's findings alone: the schema's own
/// diagnostics still print, but only the bare form counts them.
fn verify_manifest(
    only: Option<(&str, &[PathBuf])>,
    strict: bool,
    verbose: bool,
    reporter: &mut Reporter,
) -> anyhow::Result<()> {
    let (manifest, manifest_dir) = load_manifest()?;
    let named = match only {
        Some((entry, _)) if !manifest.schemas.contains_key(entry) => anyhow::bail!(
            "--entry names `{entry}`, which is not a [schemas] entry in this manifest"
        ),
        Some((entry, files)) => Some((
            entry,
            panschema::manifest::once_per_file(files.iter().cloned()),
        )),
        None => None,
    };
    if manifest.schemas.is_empty() {
        eprintln!("Manifest has no `[schemas]` entries; nothing to check.");
        reporter.finish(true)?;
        return Ok(());
    }
    let orphans = manifest.orphan_check_entries();
    if !orphans.is_empty() {
        anyhow::bail!(
            "[check.{}] names no [schemas] entry; check policy nothing will run is a \
             configuration error",
            orphans.join("], [check.")
        );
    }
    let resolved = resolved_deps(&manifest, &manifest_dir)?;
    let deps = dep_paths(&resolved);
    let registry = FormatRegistry::with_defaults();
    let resolved_manifest = ResolvedManifest {
        manifest: &manifest,
        dir: &manifest_dir,
        resolved: &resolved,
    };
    let mut findings = 0usize;
    let mut problems: Vec<String> = Vec::new();
    // Bare `verify` checks each schema, so under `--strict` a defect it
    // refuses fails the run; `--entry` checks the named data.
    let refused = if named.is_none() {
        Effect::FailsUnderStrict
    } else {
        Effect::Warns
    };
    let entries: Vec<&str> = match &named {
        Some((entry, _)) => vec![entry],
        None => manifest.schemas.keys().map(String::as_str).collect(),
    };
    for name in entries {
        reporter.set_entry(Some(name));
        let schema = panschema::load::load_schema_reported(
            &deps[name],
            &registry,
            &deps,
            refused,
            reporter,
        )?;
        let data = match &named {
            Some((_, files)) => files.clone(),
            None => manifest.declared_instances(name, &manifest_dir, &resolved)?,
        };
        let entry = verify_entry(
            name,
            &data,
            resolved_manifest,
            &schema,
            &registry,
            verbose,
            reporter,
        )?;
        findings += entry.violations;
        if named.is_none() {
            findings += entry.schema.total();
        }
        problems.extend(entry.problems);
        // Bare `verify` notes a schema's unchecked families once; a named
        // file's claims never pass unread.
        if named.is_some() {
            problems.extend(warn_unchecked_claims(name, &entry.unchecked, reporter)?);
        }
    }
    reporter.set_entry(None);
    let fails = strict && (findings > 0 || !problems.is_empty());
    reporter.finish(!fails)?;
    if fails {
        let mut parts = problems;
        if findings > 0 {
            let found = if named.is_some() {
                "conformance"
            } else {
                "schema or conformance"
            };
            parts.insert(0, format!("{findings} {found} finding(s)"));
        }
        anyhow::bail!(Findings(format!(
            "{}; failing because --strict is set",
            parts.join("; ")
        )));
    }
    Ok(())
}

/// Verify labeled datasets against a loaded schema — per-file
/// conformance (a file that cannot be read as instance data is itself a
/// violation, never a vacuous pass) plus the cross-dataset overlap
/// notes — reporting each violation through `reporter` and returning the
/// count alongside the loaded sets. `effect` is what a violation does to
/// the run, which sets both its human prefix and its JSON level;
/// `label_lines` is whether the human line names the file.
fn verify_datasets(
    schema: &panschema::linkml::SchemaDefinition,
    data_paths: &[PathBuf],
    label_lines: bool,
    effect: Effect,
    reporter: &mut Reporter,
    verbose: bool,
) -> anyhow::Result<(usize, Vec<(String, panschema::instances::InstanceSet)>)> {
    let mut violation_count = 0usize;
    let mut sets: Vec<(String, panschema::instances::InstanceSet)> = Vec::new();

    for data_path in data_paths {
        let content = std::fs::read_to_string(data_path)
            .map_err(|e| anyhow::anyhow!("reading data file {}: {}", data_path.display(), e))?;
        let value: serde_norway::Value = serde_norway::from_str(&content)
            .map_err(|e| anyhow::anyhow!("parsing data file {}: {}", data_path.display(), e))?;

        let label = data_path.display().to_string();
        let violations = match panschema::validate::instance_set_for(schema, &value) {
            Ok(set) => {
                reporter.dataset_read(&label, set.root.as_deref(), set.instances.len())?;
                print_external_references(&set, verbose);
                let violations = panschema::validate::validate_instances(schema, &set);
                sets.push((label.clone(), set));
                violations
            }
            Err(v) => vec![*v],
        };
        reporter.findings(effect, File::labeled(&label, label_lines), &violations)?;
        violation_count += violations.len();
    }

    // Overlap across datasets is legitimate when it is deliberate — a teaching
    // preview that is a subset of a worked example — so this reports rather
    // than fails, and the author decides.
    let borrowed: Vec<(&str, &panschema::instances::InstanceSet)> = sets
        .iter()
        .map(|(label, set)| (label.as_str(), set))
        .collect();
    for c in panschema::diagnostics::cross_dataset_iri_collisions(schema, &borrowed) {
        reporter.finding(Effect::Informs, File::None, &c)?;
    }
    // The inverse hazard, which scoping introduces and the collision check
    // cannot see: one entity each dataset defined for itself.
    for split in panschema::diagnostics::cross_dataset_unintended_splits(schema, &borrowed) {
        reporter.finding(Effect::Informs, File::None, &split)?;
    }
    Ok((violation_count, sets))
}

/// Check the claims the data states as far as the per-file form can: it
/// reads no sibling graph, so it fails a claim the file alone decides (a
/// record outside `among`) and notes, per file and claim family, the
/// claims it leaves unchecked, which would otherwise pass as conforming.
/// Returns the number of failures.
fn report_claims_without_siblings(
    schema: &panschema::linkml::SchemaDefinition,
    sets: &[(String, panschema::instances::InstanceSet)],
    label_lines: bool,
    reporter: &mut Reporter,
) -> std::io::Result<usize> {
    let mut failed = 0usize;
    let mut stating: Vec<&str> = Vec::new();
    for (label, set) in sets {
        let found = panschema::diagnostics::claims_without_siblings(schema, set);
        // Labeled as the file's conformance violations are.
        let file = File::labeled(label, label_lines);
        reporter.findings(Effect::Fails, file, &found.failures)?;
        failed += found.failures.len();
        for family in &found.unchecked {
            reporter.finding(Effect::Informs, File::Named(label), family)?;
        }
        if !found.unchecked.is_empty() {
            stating.push(label);
        }
    }
    if !stating.is_empty() {
        eprintln!(
            "note: checking them needs the sibling graphs they name, which `panschema verify \
             --entry <name> --data {} --strict` loads from a manifest's `resolve_against`",
            stating.join(" --data ")
        );
    }
    Ok(failed)
}

/// The claims an entry's datasets state when the entry names no
/// `resolve_against` siblings, as far as a dataset alone decides them. A
/// claim it fails (a record outside `among`) warns and is counted in the
/// first return, which `--strict` refuses; the rest are returned by file
/// and family, unreported. An entry with siblings returns nothing: its
/// claims are checked whole against them.
fn entry_claims_without_siblings(
    name: &str,
    manifest: &panschema::manifest::Manifest,
    schema: &panschema::linkml::SchemaDefinition,
    datasets: &[(String, panschema::instances::InstanceSet)],
    reporter: &mut Reporter,
) -> std::io::Result<(
    usize,
    Vec<(String, panschema::diagnostics::UncheckedClaims)>,
)> {
    let has_siblings = manifest
        .check
        .get(name)
        .is_some_and(|check| !check.resolve_against.is_empty());
    let mut failed = 0usize;
    let mut unchecked = Vec::new();
    if has_siblings {
        return Ok((failed, unchecked));
    }
    for (label, set) in datasets {
        let found = panschema::diagnostics::claims_without_siblings(schema, set);
        reporter.findings(
            Effect::FailsUnderStrict,
            File::Named(label),
            &found.failures,
        )?;
        failed += found.failures.len();
        unchecked.extend(
            found
                .unchecked
                .into_iter()
                .map(|family| (label.clone(), family)),
        );
    }
    Ok((failed, unchecked))
}

/// Warn, per file and family, of the claims `--entry` data states that
/// nothing checked for want of a sibling, and return the summary `--strict`
/// refuses.
fn warn_unchecked_claims(
    name: &str,
    unchecked: &[(String, panschema::diagnostics::UncheckedClaims)],
    reporter: &mut Reporter,
) -> std::io::Result<Option<String>> {
    let mut unread = 0usize;
    for (label, family) in unchecked {
        reporter.finding(
            Effect::FailsUnderStrict,
            File::Named(label),
            &Text {
                kind: family.kind,
                message: format!(
                    "{}: [check.{name}] names no resolve_against siblings",
                    family.message()
                ),
            },
        )?;
        unread += family.count;
    }
    Ok((unread > 0).then(|| format!("{unread} claim(s) not checked for want of sibling graphs")))
}

/// Verify LinkML instance-data files against their schema, printing every
/// violation and exiting 1 when the data does not conform. Given more
/// than one file, each is verified on its own and the set is then checked for
/// ids that mint to the same IRI across files.
fn verify_data(
    schema_path: &Path,
    data_paths: &[PathBuf],
    verbose: bool,
    reporter: &mut Reporter,
) -> anyhow::Result<()> {
    let registry = FormatRegistry::with_defaults();
    // Load through the shared path so `imports:` merge and `is_a`/mixin slots
    // resolve, matching what every other command reads.
    let schema = panschema::load::load_schema_reported(
        schema_path,
        &registry,
        &std::collections::BTreeMap::new(),
        Effect::Warns,
        reporter,
    )?;

    // One file's violations read as its own list; several need labelling, or a
    // reader cannot tell which dataset each line came from.
    let label_lines = data_paths.len() > 1;
    let (violation_count, sets) = verify_datasets(
        &schema,
        data_paths,
        label_lines,
        Effect::Fails,
        reporter,
        verbose,
    )?;
    let violation_count =
        violation_count + report_claims_without_siblings(&schema, &sets, label_lines, reporter)?;
    reporter.finish(violation_count == 0)?;

    if violation_count == 0 {
        // With several roots in play, "conforms" alone is ambiguous: a file
        // read against the wrong root conforms vacuously, having ingested
        // nothing. Name the reading on the line the author actually reads.
        let several_roots = schema.classes.values().filter(|c| c.tree_root).count() > 1;
        let root_of = |path: &Path| -> Option<&str> {
            sets.iter()
                .find(|(label, _)| label == &path.display().to_string())
                .and_then(|(_, set)| set.root.as_deref())
        };
        for data_path in data_paths {
            let line = match root_of(data_path).filter(|_| several_roots) {
                Some(root) => format!(
                    "{} conforms to {} (read against `{root}`, {} record(s))",
                    data_path.display(),
                    schema_path.display(),
                    sets.iter()
                        .find(|(label, _)| label == &data_path.display().to_string())
                        .map(|(_, set)| set.instances.len())
                        .unwrap_or(0)
                ),
                None => format!(
                    "{} conforms to {}",
                    data_path.display(),
                    schema_path.display()
                ),
            };
            reporter.result_line(&line)?;
        }
        Ok(())
    } else if let [only] = data_paths {
        anyhow::bail!(Findings(format!(
            "{violation_count} violation(s) in {}",
            only.display()
        )));
    } else {
        anyhow::bail!(Findings(format!(
            "{violation_count} violation(s) across {} data files",
            data_paths.len()
        )));
    }
}

/// `panschema fetch --check`: compare what `fetch` would record with the
/// committed lockfile and write nothing. Only pins are recorded, so only
/// pins are compared; every entry is still resolved, so a broken path
/// source fails here as it would in `generate`. A lockfile entry is judged
/// by what it records: one recording a path source is a leftover to drop,
/// one recording a pin the manifest no longer pins is drift. Membership is
/// checked first, from the two files alone, so a pin missing from the lock
/// is reported without resolving anything; only then is every entry
/// resolved and each pin compared field by field.
fn check_lockfile() -> anyhow::Result<()> {
    use panschema::lockfile::{LOCKFILE_FILENAME, Lockfile};

    use panschema::lockfile::{ContentDrift, LockEntry, LockfileError};
    use panschema::source::{SchemaSource, partition_pins};

    let (manifest, manifest_dir) = load_manifest()?;
    let (pinned, unpinned) =
        partition_pins(&manifest.schemas).map_err(|e| anyhow::anyhow!("{e}"))?;
    let lock_path = manifest_dir.join(LOCKFILE_FILENAME);
    let locked = if !lock_path.exists() {
        if pinned.is_empty() {
            Lockfile::default()
        } else {
            anyhow::bail!(Findings(format!(
                "no `{}` next to the manifest. Run `panschema fetch` first.",
                LOCKFILE_FILENAME
            )));
        }
    } else {
        match Lockfile::from_path(&lock_path) {
            Ok(locked) => locked,
            // With nothing to check the file is a leftover whatever it holds;
            // `fetch` removes it, so say that rather than fail on its contents.
            Err(e @ LockfileError::Parse(_)) if pinned.is_empty() => {
                eprintln!(
                    "note: {LOCKFILE_FILENAME} does not parse ({e}); there are no pinned \
                     dependencies, so it is a leftover — `panschema fetch` removes it."
                );
                Lockfile::default()
            }
            Err(e) => return Err(e.into()),
        }
    };
    // A leftover recording a path source never stands in for a pin.
    let locked_pin = |name: &str| locked.entry(name).filter(|e| e.records_a_pin());

    let mut findings = Vec::new();
    for name in &pinned {
        if locked_pin(name).is_none() {
            findings.push(format!(
                "  - `{name}`: in manifest but not in lockfile (run `panschema fetch`)"
            ));
        }
    }
    for entry in &locked.entries {
        let name = &entry.name;
        if !entry.records_a_pin() {
            eprintln!(
                "note: `{name}` records a path source, which carries no pin and is not \
                 locked. Run `panschema fetch` to drop the entry."
            );
        } else if let Some(dep) = manifest.schemas.get(name) {
            if !pinned.contains(&name.as_str()) {
                let declared = SchemaSource::from_dep(name, dep)
                    .map(|source| source.source_spec())
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                findings.push(format!(
                    "  - `{name}`: lockfile records source `{}`, the manifest declares `{declared}` \
                     (run `panschema fetch` to refresh)",
                    entry.source
                ));
            }
        } else {
            findings.push(format!(
                "  - `{name}`: in lockfile but not in manifest (stale; run `panschema fetch` to refresh)"
            ));
        }
    }
    if findings.is_empty() {
        for (want, content) in resolve_pins(&manifest, &manifest_dir, None)? {
            let Some(have): Option<&LockEntry> = locked_pin(&want.name) else {
                continue;
            };
            let name = &want.name;
            if have.package_checksum.is_none() {
                eprintln!(
                    "note: `{name}`'s lock entry records no package checksum, so only its main \
                     schema file is checked. Run `panschema fetch` to record one."
                );
            }
            // `fetch` downloads again only a pin its entry still holds, at
            // the same source and version; otherwise the entry is stale and
            // that finding, below, is the one to act on.
            let hint = if have.source == want.source && have.version == want.version {
                format!("; {RESTORE_HINT}")
            } else {
                String::new()
            };
            match have.content_drift(content) {
                Some(ContentDrift::MainFile { locked, observed }) => findings.push(format!(
                    "  - `{name}`: lockfile has {locked}, on-disk is {observed}{hint}"
                )),
                Some(ContentDrift::Package { locked, observed }) => findings.push(format!(
                    "  - `{name}`: lockfile has package {locked}, on-disk is {observed} \
                     (a file beside the main schema changed{hint})"
                )),
                None => {}
            }
            if have.version != want.version {
                findings.push(format!(
                    "  - `{name}`: lockfile records version {}, the package now says {}",
                    have.version.as_deref().unwrap_or("none"),
                    want.version.as_deref().unwrap_or("none")
                ));
            }
            if have.source != want.source {
                findings.push(format!(
                    "  - `{name}`: lockfile records source `{}`, the manifest declares `{}`",
                    have.source, want.source
                ));
            }
            if have.revision != want.revision {
                findings.push(format!(
                    "  - `{name}`: lockfile records revision {}, the source resolves to {}",
                    have.revision.as_deref().unwrap_or("none"),
                    want.revision.as_deref().unwrap_or("none")
                ));
            }
        }
    }
    if findings.is_empty() {
        let clause = unpinned_clause(&unpinned);
        if pinned.is_empty() {
            println!("Nothing to check: no pinned dependencies{clause}.");
        } else {
            println!(
                "Checked {} pinned dependency(ies) against {}{clause}.",
                pinned.len(),
                LOCKFILE_FILENAME
            );
        }
        return Ok(());
    }
    anyhow::bail!(Findings(format!(
        "schema dependencies drifted from the lockfile:\n{}",
        findings.join("\n")
    )));
}

/// `panschema publish`: build versioned HTML docs from a
/// `panschema-publish.toml` with a `[publishing]` section. Each entry
/// in `versions` (and `edge` if set) becomes `<output>/<ref>/`, and
/// `<output>/current/` mirrors the configured version.
///
/// Thin CLI plumbing around [`panschema::publish::publish_versioned`].
/// `#[mutants::skip]` because the real orchestration logic lives in
/// the library function (which has full unit coverage); CLI-level
/// regressions are caught by the integration test that shells out
/// to this binary, but those tests aren't visible to
/// `cargo mutants --lib`.
#[mutants::skip]
fn publish_command(
    manifest: &Path,
    output_override: Option<&Path>,
    edge_from_worktree: bool,
) -> anyhow::Result<()> {
    use panschema::publish::{PublishConfig, publish_versioned};

    let manifest = if manifest.is_absolute() {
        manifest.to_path_buf()
    } else {
        std::env::current_dir()?.join(manifest)
    };
    if !manifest.exists() {
        anyhow::bail!(
            "publish file not found: {}\n\
             Create one with `panschema init` or pass `--manifest <path>`.",
            manifest.display()
        );
    }
    let manifest_dir = manifest.parent().ok_or_else(|| {
        anyhow::anyhow!(
            "publish file has no parent directory: {}",
            manifest.display()
        )
    })?;

    let cfg = PublishConfig::from_path(&manifest)?;
    let publishing = cfg.publishing.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "`{}` has no [publishing] section — `panschema publish` requires one. \
             See docs/features/11-versioned-docs-publish.md.",
            manifest.display()
        )
    })?;

    // Output dir precedence: CLI flag > manifest field. Relative paths
    // resolve against the manifest's parent (the repo root, typically).
    let output_dir = output_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| publishing.output_dir.clone());
    let output_dir = if output_dir.is_absolute() {
        output_dir
    } else {
        manifest_dir.join(output_dir)
    };

    let built = publish_versioned(manifest_dir, &cfg, &output_dir, edge_from_worktree)?;

    println!("Published {built} versions to {}", output_dir.display());
    Ok(())
}

#[cfg(feature = "dev")]
fn generate_styleguide(output: &Path) -> anyhow::Result<()> {
    use std::fs;

    let data = components::SampleData::default();
    let html = components::ComponentRenderer::styleguide(&data)?;

    fs::create_dir_all(output)?;
    let output_path = output.join("styleguide.html");
    fs::write(&output_path, html)?;

    println!("Generated style guide at {}", output_path.display());
    Ok(())
}

/// Exits by [`EXIT_STATUS`] (clap exits 2 for a bad flag on its own),
/// printing the error the way `anyhow` prints one returned from `main`.
#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {err:?}");
            std::process::ExitCode::from(if err.is::<Findings>() { 1 } else { 2 })
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Commands::Generate {
            schema,
            instances,
            output,
            format,
            no_graph,
            check,
            rust_time,
            offline,
            refresh_labels,
            strict,
            verbose,
        } => match schema {
            Some(schema_path) => {
                if !instances.is_empty() && !format_reads_instances(&format) {
                    eprintln!(
                        "warning: --instances only affects the HTML, RDF, and \
                         instance-graph-json outputs; ignored for format `{}`",
                        format
                    );
                }
                // The graph-rendering flag shapes the HTML artifact only;
                // like --instances above, deviating from its default for
                // another format is ignored loudly, not silently.
                if format.to_lowercase() != "html" && no_graph {
                    eprintln!(
                        "warning: --no-graph only affects HTML output; \
                         ignored for format `{}`",
                        format
                    );
                }
                if panschema::manifest::writes_per_dataset(&output) {
                    anyhow::bail!(
                        "`--output {}` carries `{{dataset}}`, which takes each dataset's name \
                         from the package that declares it; write per-dataset files from a \
                         manifest's [generate] block",
                        output.display()
                    );
                }
                let no_overrides = std::collections::BTreeMap::new();
                let labels = LabelOptions {
                    offline,
                    refresh: refresh_labels,
                    overrides: &no_overrides,
                };
                let drifted = generate(
                    &schema_path,
                    &instances,
                    &output,
                    &format,
                    &GenerateOptions {
                        include_graph: !no_graph,
                        rust_time: rust_time.as_deref(),
                        strict,
                        verbose,
                        check,
                        ..Default::default()
                    },
                    &labels,
                )?;
                bail_on_drift(&drifted)?;
            }
            None => generate_from_manifest(offline, refresh_labels, strict, verbose, check)?,
        },
        Commands::Init {
            name,
            version,
            main,
            linkml,
            from,
            force,
        } => init_schema_package(
            name.as_deref(),
            version.as_deref(),
            main.as_deref(),
            &linkml,
            from.as_deref(),
            force,
        )?,
        Commands::Add { spec, name } => add_schema(spec, name.as_deref())?,
        Commands::Release {
            level,
            version,
            git,
            push,
            dry_run,
        } => release_schema(level, version.as_deref(), git, push, dry_run)?,
        Commands::Fetch { check } => {
            if check {
                check_lockfile()?
            } else {
                fetch_from_manifest()?
            }
        }
        Commands::Validate { .. } => anyhow::bail!(
            "`panschema validate` was renamed to `panschema verify`; the flags are unchanged"
        ),
        Commands::Verify {
            schema,
            entry,
            data,
            strict,
            verbose,
            message_format,
        } => {
            let mut reporter = Reporter::new(message_format, strict);
            match schema {
                Some(schema) => verify_data(&schema, &data, verbose, &mut reporter)?,
                None => verify_manifest(
                    entry.as_deref().map(|entry| (entry, data.as_slice())),
                    strict,
                    verbose,
                    &mut reporter,
                )?,
            }
        }
        Commands::Migrate { schema, migrations } => match (schema, migrations) {
            (Some(schema_path), Some(dir)) => {
                emit_initial_migration(&schema_path, &dir, &std::collections::BTreeMap::new())?;
            }
            (Some(_), None) => anyhow::bail!("--migrations <dir> is required with --schema"),
            (None, Some(_)) => anyhow::bail!(
                "--migrations names the directory for one schema, so it needs --schema; \
                 a manifest run takes the directory from each `[generate.<name>].migrations`"
            ),
            (None, None) => migrate_from_manifest()?,
        },
        Commands::Publish {
            manifest,
            output_dir,
            edge_from_worktree,
        } => publish_command(&manifest, output_dir.as_deref(), edge_from_worktree)?,
        Commands::Serve {
            schema,
            output,
            port,
            host_all,
        } => {
            server::serve(&schema, &output, port, host_all).await?;
        }
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "panschema", &mut std::io::stdout());
        }
        #[cfg(feature = "dev")]
        Commands::Styleguide {
            output,
            serve,
            port,
        } => {
            generate_styleguide(&output)?;
            if serve {
                println!("Starting style guide server on port {port}...");
                server::serve_static(&output, port).await?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_invocation_requires_a_subcommand() {
        // There is no bare no-subcommand form: every action has exactly one
        // spelling. `panschema` alone errors (clap shows help), it does not
        // silently default to generate.
        let Err(err) = Cli::try_parse_from(["panschema"]) else {
            panic!("bare `panschema` should not parse");
        };
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
    }

    #[test]
    fn help_text_lists_every_registered_writer_format() {
        // The `--format` help string is hand-written, disconnected from
        // `FormatRegistry` — it can silently drift when a writer is added
        // (this is how `rust` was found missing from the help text).
        // `generate` owns the only `--format`; assert every registered
        // format id appears in its help.
        let registry = panschema::io::FormatRegistry::with_defaults();
        let format_ids = registry.writer_format_ids();

        let generate_help = Cli::command()
            .find_subcommand("generate")
            .expect("generate subcommand")
            .clone()
            .render_long_help()
            .to_string();

        for id in &format_ids {
            assert!(
                generate_help.contains(id),
                "generate --help must list format `{id}`; got:\n{generate_help}"
            );
        }
    }

    #[test]
    fn outbound_notes_name_five_and_point_at_verbose_for_the_rest() {
        assert_eq!(
            outbound_listing(7, false),
            (5, true),
            "seven: five named, flag hinted"
        );
        assert_eq!(
            outbound_listing(5, false),
            (5, false),
            "exactly five: all named, nothing to hint at"
        );
        assert_eq!(
            outbound_listing(7, true),
            (7, false),
            "verbose names every one"
        );
    }

    #[test]
    fn cli_parses_generate_subcommand() {
        let cli = Cli::try_parse_from([
            "panschema",
            "generate",
            "--schema",
            "test.ttl",
            "--output",
            "docs",
        ])
        .unwrap();
        match cli.command {
            Commands::Generate {
                schema,
                instances,
                output,
                format,
                no_graph,
                check,
                rust_time,
                offline,
                refresh_labels,
                strict,
                verbose,
            } => {
                assert_eq!(schema, Some(PathBuf::from("test.ttl")));
                assert_eq!(rust_time, None, "rust_time defaults to unset");
                assert!(!check, "check defaults to off");
                assert!(instances.is_empty(), "no instance-data file by default");
                assert_eq!(output, PathBuf::from("docs"));
                assert_eq!(format, "html");
                assert!(!no_graph); // default false (graph enabled)
                assert!(!offline); // default false (labels fetched)
                assert!(!refresh_labels); // default false (cache reused)
                assert!(!strict); // default false (warn, don't fail)
                assert!(!verbose, "outbound references are summarized by default");
            }
            _ => panic!("Expected Generate command"),
        }
    }

    #[test]
    fn cli_parses_generate_with_format() {
        let cli = Cli::try_parse_from([
            "panschema",
            "generate",
            "--schema",
            "test.ttl",
            "--output",
            "output.jsonld",
            "--format",
            "jsonld",
        ])
        .unwrap();
        match cli.command {
            Commands::Generate {
                schema,
                output,
                format,
                ..
            } => {
                assert_eq!(schema, Some(PathBuf::from("test.ttl")));
                assert_eq!(output, PathBuf::from("output.jsonld"));
                assert_eq!(format, "jsonld");
            }
            _ => panic!("Expected Generate command"),
        }
    }

    #[test]
    fn cli_parses_generate_no_graph() {
        let cli = Cli::try_parse_from([
            "panschema",
            "generate",
            "--schema",
            "test.ttl",
            "--no-graph",
        ])
        .unwrap();
        match cli.command {
            Commands::Generate { no_graph, .. } => {
                assert!(no_graph);
            }
            _ => panic!("Expected Generate command"),
        }
    }

    #[test]
    fn cli_parses_generate_with_no_schema_for_manifest_mode() {
        let cli = Cli::try_parse_from(["panschema", "generate"]).unwrap();
        match cli.command {
            Commands::Generate { schema, .. } => {
                assert!(
                    schema.is_none(),
                    "schema should be None to trigger manifest discovery"
                );
            }
            _ => panic!("Expected Generate command"),
        }
    }

    #[test]
    fn cli_parses_serve_subcommand() {
        let cli = Cli::try_parse_from([
            "panschema",
            "serve",
            "--schema",
            "test.ttl",
            "--port",
            "8080",
        ])
        .unwrap();
        match cli.command {
            Commands::Serve { schema, port, .. } => {
                assert_eq!(schema, PathBuf::from("test.ttl"));
                assert_eq!(port, 8080);
            }
            _ => panic!("Expected Serve command"),
        }
    }

    #[test]
    #[cfg(feature = "dev")]
    fn cli_parses_styleguide_subcommand() {
        let cli = Cli::try_parse_from([
            "panschema",
            "styleguide",
            "--output",
            "styleguide-output",
            "--serve",
            "--port",
            "4000",
        ])
        .unwrap();
        match cli.command {
            Commands::Styleguide {
                output,
                serve,
                port,
            } => {
                assert_eq!(output, PathBuf::from("styleguide-output"));
                assert!(serve);
                assert_eq!(port, 4000);
            }
            _ => panic!("Expected Styleguide command"),
        }
    }

    // ----- parse_github_uri --------------------------------------------

    #[test]
    fn parse_github_uri_accepts_well_formed_spec() {
        let g = parse_github_uri("github:padamson/scimantic-schema").unwrap();
        assert_eq!(g.owner, "padamson");
        assert_eq!(g.repo, "scimantic-schema");
    }

    #[test]
    fn parse_github_uri_rejects_empty_owner() {
        let err = parse_github_uri("github:/repo").unwrap_err();
        assert!(err.to_string().contains("malformed"));
    }

    #[test]
    fn parse_github_uri_rejects_empty_repo() {
        let err = parse_github_uri("github:owner/").unwrap_err();
        assert!(err.to_string().contains("malformed"));
    }

    #[test]
    fn parse_github_uri_rejects_repo_containing_slash() {
        // `repo.contains('/')` rejects three-segment paths so the
        // url builder doesn't silently produce a malformed URL.
        let err = parse_github_uri("github:owner/sub/repo").unwrap_err();
        assert!(err.to_string().contains("malformed"));
    }

    #[test]
    fn parse_github_uri_rejects_missing_protocol_prefix() {
        let err = parse_github_uri("gitlab:owner/repo").unwrap_err();
        assert!(
            err.to_string().contains("expected `github:owner/repo`"),
            "got: {err}"
        );
    }

    #[test]
    fn parse_github_uri_rejects_missing_slash() {
        let err = parse_github_uri("github:owner-only").unwrap_err();
        assert!(err.to_string().contains("malformed"));
    }

    // ----- relative_path -----------------------------------------------

    #[test]
    fn relative_path_returns_absolute_target_when_no_shared_ancestor() {
        // When the two paths share no common root, fall back to the
        // absolute target rather than building a `../` walk that
        // crosses volume / filesystem boundaries.
        let base = Path::new("foo/bar"); // no RootDir prefix
        let target = Path::new("baz/qux");
        let rel = relative_path(base, target);
        // Without a RootDir prefix, the function returns the target as-is.
        assert_eq!(rel, target.to_path_buf());
    }

    #[test]
    fn relative_path_walks_up_to_common_ancestor() {
        let base = Path::new("/a/b/c");
        let target = Path::new("/a/x/y");
        let rel = relative_path(base, target);
        // From /a/b/c to /a/x/y: up twice (to /a), then down into x/y.
        assert_eq!(rel, PathBuf::from("../../x/y"));
    }

    #[test]
    fn relative_path_emits_dot_when_paths_equal() {
        // base == target: zero ../, zero descents → an empty PathBuf
        // becomes "." so callers can `.join()` against it.
        let base = Path::new("/a/b");
        let target = Path::new("/a/b");
        assert_eq!(relative_path(base, target), PathBuf::from("."));
    }

    #[test]
    fn relative_path_target_under_base_is_pure_descent() {
        // Sibling-of-self: target nested under base produces a
        // forward-only path.
        let base = Path::new("/a/b");
        let target = Path::new("/a/b/c/d");
        assert_eq!(relative_path(base, target), PathBuf::from("c/d"));
    }

    #[test]
    fn relative_path_anchored_base_relative_target_returns_target_as_is() {
        // Mixing an anchored base with a relative target produces
        // `common_prefix == 0` even though the base IS anchored. The
        // early-return must fire on the "no shared prefix" condition
        // alone — otherwise we'd build a meaningless `../../../c/d`
        // by walking up from every base component.
        let base = Path::new("/a/b");
        let target = Path::new("c/d");
        assert_eq!(relative_path(base, target), PathBuf::from("c/d"));
    }
}
