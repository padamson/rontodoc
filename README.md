# panschema

[![skills.sh](https://skills.sh/b/padamson/panschema)](https://skills.sh/padamson/panschema)

> A universal CLI for schema conversion, documentation, verification, and comparison.

**Status:** Active Development

## Vision

**panschema** aims to be a universal tool for data modeling workflows:

- **Convert** between modeling languages (LinkML, OWL/TTL, JSON Schema, SHACL, SQL DDL)
- **Generate documentation** from any supported format
- **Verify** instance data against its schema (what other tools call validation) and check compatibility between schema versions
- **Compare** schemas and track changes

Think of it as **pandoc for data modeling** — a single tool that speaks all modeling languages.

## Current Features

- **Multi-format input/output** via Reader/Writer architecture
- **LinkML IR** as canonical internal representation
- **Fast**: Generate complete documentation in milliseconds
- **CI-native**: Single binary, no JVM or complex dependencies. A check that finds something (drift, violations, what `--strict` refuses) exits 1, and a command that cannot run exits 2, so a CI job can tell the two apart
- **Hot reload**: Development server with live preview
- **mdbook integration**: `mdbook-panschema install` adds a maintained toolbar link from an mdbook book to its schema docs
- **Loud about gaps**: warns on LinkML constructs it parses but doesn't model (so nothing is silently dropped); `generate --strict` fails the build instead
- **Postgres DDL**: `generate --format postgres` emits `CREATE TABLE`/`CREATE TYPE` DDL from the same LinkML schema your Rust structs come from — no hand-written SQL to keep in sync
- **Versioned migrations**: `migrate --schema schema.yaml --migrations db/migrations/` writes that DDL as a migration file a checksumming runner can apply — deterministic bytes, append-only, and no database connection
- **SHACL shapes**: `generate --format shacl` emits a SHACL shapes graph so a schema's value constraints are machine-checkable by any SHACL engine, not just visible in the docs; each concrete class's shape is closed, so a record with a property its class does not declare fails too
- **JSON Schema / OpenAPI**: `generate --format json-schema` (draft 2020-12) and `--format openapi` (3.1 `components/schemas`, plus the paths of a service over them when the manifest has an `operations` section) emit a structured-output/API contract from the same LinkML source — an LLM's structured output or a generated TS/Swift client shares the model the Rust types come from
- **Instance-data verification**: `verify --schema schema.yaml --data data.yaml` checks a LinkML instance-data file against the schema and exits 1 on any violation — a conformance gate for CI or an LLM authoring loop; `verify --entry <name> --data fixture.yaml --strict` checks a fixture as one manifest entry's data against its sibling graphs, so the claims a schema declares can be tested with must-pass and must-fail fixtures; `--message-format json` writes each finding as a line of JSON with a kind a script can match

See [CHANGELOG.md](CHANGELOG.md) for detailed version history.

## Installation

Download a pre-built binary from
[GitHub Releases](https://github.com/padamson/panschema/releases), or build
from source (requires [wasm-pack](https://rustwasm.github.io/wasm-pack/),
which builds the embedded visualization bundle):

```bash
cargo install wasm-pack
cargo install --git https://github.com/padamson/panschema --tag v0.7.2 panschema
```

### Working with an AI coding agent

panschema ships an [Agent Skill](https://agentskills.io) that teaches an
agent the CLI, the manifest format, and the traps that have actually bitten
consumers, so it works from what the tool does rather than from a guess:

```bash
npx skills add padamson/panschema
```

Works with [Claude Code](https://claude.ai/code),
[Codex](https://openai.com/codex/), [Cursor](https://cursor.com), and any
other [compatible agent](https://agentskills.io/clients). The install copies
the skill into your repo and records its source in `skills-lock.json`;
`npx skills update` takes a newer one. The skill carries its own version in
its frontmatter, bumped whenever its content changes and enforced by a hook,
so the installed copy always says which panschema it describes.

## Quick Start

Generate documentation from an OWL ontology:

```bash
panschema generate --schema ontology.ttl --output docs/
```

Start a development server with hot reload:

```bash
panschema serve --schema ontology.ttl
```

Open http://localhost:3000 to view the documentation.

## Supported Formats

### Input Formats
| Format | Status | Extension |
|--------|--------|-----------|
| OWL/Turtle | Full support | `.ttl` |
| LinkML YAML | Full support | `.yaml`, `.yml` |
| JSON Schema | Planned | `.json` |
| SHACL | Planned | `.ttl` |

### Output Formats
| Format | Status |
|--------|--------|
| HTML Documentation | Full support |
| OWL/Turtle, JSON-LD, RDF/XML, N-Triples | Full support |
| Rust types | Full support |
| Graph JSON (schema / T-box) | Full support |
| Instance graph JSON (A-box) | Full support |
| SHACL shapes | Full support |
| Postgres DDL | Partial support (concrete classes, scalars, enums, single-valued class references, and `unique_keys`/`pattern`/value-bound/`rules` constraints) |
| JSON Schema (draft 2020-12) | Full support |
| OpenAPI 3.1 (`components/schemas`, and a service's `paths` from a manifest) | Full support |
| LinkML YAML | Planned |
| Markdown | Planned |

## Architecture

panschema uses a Reader/Writer architecture with LinkML as the internal representation:

```
Input File → Reader → LinkML IR → Writer → Output
   (TTL)    (OwlReader)  (SchemaDefinition)  (HtmlWriter)  (HTML)
```

This design enables:
- Adding new input formats by implementing the `Reader` trait
- Adding new output formats by implementing the `Writer` trait
- Format-agnostic documentation and conversion

### Faithful to LinkML, idiomatic in the target

panschema reads a schema the way LinkML's reference implementation does,
and checks that against it with probes (`conformance/`). Each writer then
spells that meaning the way the target's own authors would. A validator, an
LLM, or a generated client gets the contract LinkML's tools would give it,
in the form a user of that language expects.

### The model as a library

The LinkML IR ships on its own as
[`panschema-model`](https://crates.io/crates/panschema-model): the schema
model, its `is_a`/mixin/`slot_usage` resolution, the LinkML YAML reader, the
instance model with anchor expansion, the IRI every projection mints for
a class, slot, enum, or record, and the checks `panschema verify --data`
runs, for a dataset or for one record a service received
(`validate::validate_record`). It carries no RDF, template, CLI, or async
dependency, so a Rust tool that reasons over schemas and instance data reads
the model directly instead of parsing a projection back out of Turtle:

```toml
[dependencies]
panschema-model = "0.7"
```

```rust
let loaded = panschema_model::load_dataset(&schema, &data, &YamlReader::new())?;
for record in &loaded.instances.instances {
    println!("{}", instance_iri_string(&loaded.schema, record));
}
```

When the schema and data belong to a dependency, have `generate` write them
where the tool reads them, resolved by name and pinned by the lock like any
other output:

```toml
[generate.cqa]
linkml_schema = "tests/fixtures/cqa.yaml"        # the schema, imports merged
linkml_data = "tests/fixtures/{dataset}.yaml"    # each dataset, as published
datasets = ["wine:benchmark"]
```

`linkml_schema` merges the schema's local and cross-package imports into one
file that loads on its own (`linkml:` imports stay imports). `linkml_data`
copies each dataset the entry ships byte for byte from the file its package
publishes, so the copy changes only when the producer's data does. A path
holding more than one dataset needs `{dataset}`. `generate --check` reports
either file once it is stale.

`panschema` re-exports every one of those modules at its own paths, so code
written against `panschema::linkml` keeps working.

## Graph Visualization

panschema includes an interactive force-directed graph visualization for exploring schema relationships directly in the browser.

### Browser Visualization (2D Canvas)

The generated HTML documentation includes an animated graph visualization:

```bash
# Generate documentation with graph (default)
panschema generate --schema schema.yaml --output docs/

# Disable graph visualization
panschema generate --schema schema.yaml --output docs/ --no-graph

# Force specific visualization mode
panschema generate --schema schema.yaml --output docs/ --viz-mode 2d
```

The visualization features:
- **Animated force layout**: Nodes organize themselves based on connections
- **Pan and zoom**: Mouse drag to pan, scroll wheel to zoom
- **Labels**: Node and edge labels with automatic positioning
- **Node selection**: Click a node to view its details (label, type, IRI, connections)
- **External groundings**: a class's external `subclass_of` grounding draws an edge to a muted, dashed upstream-category node (labelled by its cached upstream `rdfs:label`, CURIE fallback); classes sharing a grounding share one node
- **Drag to reposition**: Drag any node; release to rejoin the simulation, or shift+release to pin in place
- **Shift+click to toggle pin**: Pin/unpin nodes so they hold their position
- **Keyboard shortcuts**: `R` reset view · `F` focus · `Esc` deselect · `Delete` unpin
- **Touch support**: Pan, orbit, and pinch-zoom on mobile devices

### Instance graph (A-box)

In their Instances block, the docs can also draw an **instance graph** — the
records that populate the schema (its A-box), as a distinct force-directed viz.
It comes from either the schema's embedded OWL individuals, or a separate
**LinkML instance-data file** passed with `--instances`:

```bash
# Render a LinkML data file (a tree_root container of records) as the instance graph.
# Each collection slot on the root declares how it holds its records:
# `inlined_as_list: true` for a list, `inlined: true` for a dict keyed by id.
panschema generate --schema schema.yaml --instances data.yaml --output docs/

# Several curated graphs on one page — a small teaching preview and the full
# worked example — with a selector to switch between them in place
panschema generate --schema schema.yaml \
  --instances data/preview.yaml --instances data/worked-example.yaml \
  --output docs/
```

#### Page composition

A page built around its data can lead with the instance graph, or drop the
schema reference sections entirely. In a manifest's `[generate.<name>]`
table (and, for versioned sites, under `[publishing]` in
`panschema-publish.toml` as `layout` / `schema_sections`):

```toml
[generate.myschema]
html = "docs/"
html_page_layout = "instances-first"   # default: "schema-first"
html_schema_sections = false           # default: true — keep the class/slot/enum cards
```

The page is three blocks, and the sidebar shows them as three groups:
**Overview** (the page's metadata and its namespace table), **Schema** (the
graph, classes, slots, enumerations and types) and **Instances** (each
dataset's metadata, graph and instances). `instances-first` swaps the
Schema and Instances blocks whole; `schema_sections = false` drops the
Schema block, so a data-only page keeps its Overview — the instance cards'
CURIEs expand through the namespace table — and warns if it would
otherwise be empty.
(`panschema serve` does not yet apply composition keys; preview composed
pages with `generate`.)

#### Dependency pages

A versioned publish can also document a *dependency* schema alongside your
own — the contract-plus-local-records page. An `[[instances]]` entry that
names a dependency from the repo's `panschema.toml` moves its dataset onto
a second published page rendering that dependency's schema; entries naming
the same dependency share the page:

```toml
[[instances]]
name = "assessments"
data = "data/assessments.yaml"
schema = "cqa"                   # a [schemas.cqa] dependency

[publishing.pages.cqa]           # optional per-page settings
dir = "contracts"                # default: the dependency's name
layout = "instances-first"
schema_sections = false
```

The page lives in its own directory inside the publish output tree, with
the same per-version + `current/` layout as the main page. It is built
only for refs where both the dependency and some of its data exist, and
its version dropdown offers exactly those refs; when the configured
`current` version isn't among them, the page publishes without a
`current/` alias (noted on stderr). Each ref renders that ref's data
against the dependency version the ref's own manifest pins, resolved from
the local cache — publish never fetches over the network, so run
`panschema fetch` first for `github:` sources — and checked against the
ref's committed `panschema.lock`: cached content failing its checksums
(one for the schema's main file and one for every file in the package,
its `imports:` siblings and publish manifest included) skips the page at
that ref with the mismatch named. A lockfile written before panschema
recorded the package checksum is checked on the main file alone. (`path:` dependencies
carry no pin and always resolve from the working tree.) Naming a
dependency the manifest doesn't declare fails the publish.

One sizing note: dependency pages sit one directory deeper than the
main page. The parent-relative defaults for `url_pattern` and
`site_root_url` resolve correctly on every page, and a relative
`site_root_url` override (like `../../`, escaping into a containing
book) is re-based per page — a dependency page adds the extra `../`
its depth needs — while root-relative and scheme-carrying values pass
through unchanged. A relative override must climb (begin with `../`);
anything else resolves somewhere different on every page and is
refused at parse. An overridden `url_pattern`, by contrast, still
targets the main page's depth only — a dependency page's version
dropdown navigates that page's own version tree — so keep the
`url_pattern` default when publishing dependency pages; per-page URL
overrides can follow if a site needs them.

When a parent site fronts the pages, `site_title` names it: the header
brand link on every page — the main page and each dependency page —
carries that one site identity instead of each page's schema title,
while each page's heading and browser title keep the schema. Pair it
with a `site_root_url` override so the brand's text and target agree:

```toml
[publishing]
site_title = "Building wine"     # default: each page's schema title
site_root_url = "../../"         # the containing site's root
```

Once a site publishes more than one page, every page's header gains a
small nav listing the site's pages by schema name, with the page you
are on marked rather than linked. Links target each sibling's
`current/` alias — or, for a page publishing without one, the version
standing as its current (the first released ref present, in the
manifest's version order) — so they never point at a directory that
was not built. A single-page site keeps today's header untouched.

Repeat `--instances` to carry more than one curated graph. Each is labeled by
its file stem and gets its own metadata card (source, what it conforms to,
record count, and the data file's own declared fields), cards, and counts;
the first is shown until the reader picks another, and switching happens in the
page with no navigation. Curated graphs are teaching artifacts, so keep them
small — panschema warns per graph past a few hundred nodes. Formats that emit a
single A-box (`ttl`, `jsonld`, `rdfxml`, `ntriples`, `instance-graph-json`)
take exactly one file. In a manifest, `{dataset}` in one of their output paths
(`ttl = "site/{dataset}.ttl"`) writes one file per dataset in the entry
instead, each named by its `[[instances]]` name and holding that dataset alone,
so every file it writes must be a dataset some package declares.

Each record becomes a typed node keyed by its identifier; a class-valued slot
becomes an edge to the referenced record, and scalar values ride along as node
metadata — so the JSON an LLM emits against a class's JSON Schema (see
`generate --format json-schema`) is a LinkML instance you can read straight
back and visualize, no OWL detour.

A class-valued slot holds either references (id strings) or the records
themselves, and the schema says which, as LinkML does: a slot whose range
carries an `identifier` holds references unless it declares `inlined: true`
(a dict keyed by id) or `inlined_as_list: true` (a list of records); a range
with no identifier is always inlined. A `tree_root`'s collections hold their
records, so they declare it. A record authored inline where the slot holds
references still loads, and `verify` reports it.

A record whose class declares neither an `identifier` nor a `key` has no
identity, as in LinkML. It is a blank node in the RDF outputs, its card and
its graph node carry no IRI, and it is never merged with another record. A
finding names it by where it sits in the data: `p1.stamps[0]` is the first
entry (counting from 0) of the slot `stamps` on the record `p1`.

Whether the container itself becomes an instance is your call, made by
giving it an identifier. A `tree_root` class that declares an `identifier`
slot emits as a record like any other — RDF individual, graph node, card —
with references to what it contains; one that declares none emits nothing,
and its scalars surface as dataset metadata instead. A vessel that exists
only because a file needs a root stays silent; a domain root — an enterprise,
a study, a tenant — becomes the anchor another graph can point at.

A class-valued slot may also name something *outside* this data file: write
an absolute IRI or a CURIE against a prefix the schema declares, and it is
read as a cross-graph reference — an IRI object in RDF, exempt from the
dangling-reference check, drawn as a muted node, and listed in a summary of
what leaves the dataset. A bare identifier always means a record in this
file, and is still checked as one.

The same A-box also exports as machine-readable artifacts, one invocation per
artifact: fold it into the RDF outputs as `owl:NamedIndividual`s (a
self-contained knowledge graph a triple store loads directly), or render it as
a typed, traversable graph document:

```bash
# Schema + individuals as one Turtle knowledge graph
panschema generate --schema schema.yaml --instances data.yaml --format ttl --output kg.ttl

# The instance graph as its own graph-JSON document
panschema generate --schema schema.yaml --instances data.yaml \
  --format instance-graph-json --output instances.json
```

Individual IRIs mint identically across the docs, the RDF, and the graph
JSON, so a SPARQL query and a graph-JSON traversal agree on which node is
which.

When `generate` runs from a manifest and the data file is a dataset some
package declares in `[[instances]]`, the RDF outputs also name it, so a tool
handed the file alone knows which dataset it holds:

```turtle
[] a dcat:Dataset ;
   dcterms:identifier "worked-example" ;   # the [[instances]] name
   dcat:version "0.2.1" ;                  # the declaring package's version
   dcterms:conformsTo <https://w3id.org/wine-linkml/> .
```

See [examples/university/](examples/university/) for a sample schema and [docs/features/04-schema-force-graph-visualization.md](docs/features/04-schema-force-graph-visualization.md) for the full feature plan.

## Linking an mdbook book to the schema docs

If you publish both an mdbook book and panschema-generated schema docs on one site, the `mdbook-panschema` plugin installs a maintained toolbar button linking the book to the schema docs — the way `mdbook-admonish install` drops its assets, so you don't hand-roll (and re-fix on every mdbook release) per-book JavaScript.

Declare the link in `panschema-publish.toml`:

```toml
[book_link]
enabled = true
schema_path = "schema/current/"   # book-relative path to the schema docs
label = "Schema reference"         # button tooltip / aria-label
```

Then, from the book directory (the one containing `book.toml`) — the `mdbook-panschema` binary ships with panschema, so `cargo install panschema` provides it:

```bash
mdbook-panschema install          # or: mdbook-panschema install <book-dir>
```

This writes `schema-link.js` / `schema-link.css` into the book and wires them into `book.toml`'s `additional-js` / `additional-css`, idempotently — re-run after upgrading to refresh the asset. With `[book_link]` absent or `enabled = false`, `install` does nothing.

A book fronting a site with several published pages — the main schema plus dependency pages — writes one `[[book_link]]` entry per page instead; the button becomes a menu listing each entry by its label:

```toml
[[book_link]]
schema_path = "schema/current/"
label = "Catalog schema"

[[book_link]]
schema_path = "schema/cqa/current/"
label = "CQA contract"
```

Writing an entry is itself the opt-in, so the list form has no `enabled` switch; an empty list means off.

### Publishing the book in editions

A schema's book is edited in place as the schema moves on, so the day `main`'s book describes the next version, readers pinned to the last release lose the book that describes theirs. `mdbook-panschema editions` publishes the editions the book's author declares. Each edition is a book directory on `main` that covers a span of releases, and the current one is also served at the site root:

| Path | Serves |
|---|---|
| `/` | the current edition, as a copy |
| `book/1/`, `book/2/` | each declared edition, at its `id` |

Declare the editions and the site in `panschema-publish.toml`:

```toml
[publishing]
edge = "main"
output_dir = "site/schema"   # must lie inside the editions' output_dir

[editions]
output_dir = "site"          # the site root; editions land in site/book/

[[editions.edition]]
id = "1"                     # served at site/book/1/
name = "First edition"       # what the switcher shows; the id when absent
book = "book/editions/1"     # the directory holding book.toml
from = "v0.1.0"              # the first release it covers

[[editions.edition]]
id = "2"
name = "Second edition"
book = "book/editions/2"
from = "v0.3.0"
```

`from` is the first release an edition covers, and the next edition's `from` closes it, so every release belongs to exactly one edition. Here `v0.1.0` through the last `v0.2.z` belong to edition `1`, and `v0.3.0` onward, with `main`, to edition `2`. A pre-release belongs with the release it precedes (`v0.3.0-rc.1` to edition `2`). A release older than the first edition's `from` is refused, so start the first edition at or before the oldest release you publish.

To start a new edition, add a book directory and an `[[editions.edition]]` whose `from` is the next release. Until that release is tagged the edition is unreleased: it is published at `book/<id>/` from its first build and marked in the switcher, and its URL does not move when the tag is cut. Only the last edition may be unreleased. (A rewrite that changes only the prose still starts at a release, since the spans divide up the releases.)

New chapters and listings go into one edition, the authoring edition: the one marked `authoring = true`, or the last when none is marked. `mdbook-panschema editions --authoring` prints that edition's book directory as an absolute path and builds nothing, so a script finds the book without parsing the spec:

```bash
mdbook serve "$(mdbook-panschema editions --authoring)"
```

It reads only `panschema-publish.toml` and the working tree (no tag is read), and exits 2 when the spec is missing, does not parse, or has no `[editions]`, or when the directory holds no `book.toml`.

Every edition builds from `[publishing].edge`, not from a tag. A fix to an old edition is an ordinary commit on `main`, and the next run republishes that edition for every release in its span.

With no `versions` listed, every tag of the form `v<semver>` in the repository is a version, oldest first, and with no `current`, the newest release among them is current (never a pre-release; the edge when there is no release). Both are read when the command runs, by `panschema publish` and `mdbook-panschema editions` alike, so a release is a tag push: a patch tag cut on an old line publishes without a commit on `main` listing it. List `versions = ["v0.1.0", "v0.1.1", "v0.2.0"]` to leave a tag out, or `current = "v0.1.1"` to let the site lag a release in progress; either still wins. The tags are read from the checkout, so a publishing workflow needs the whole history (`fetch-depth: 0` for `actions/checkout`); a shallow clone is refused rather than read. Every such tag counts, so a tag from before the schema existed, one older than the first edition, or one that belongs to another component of a monorepo, fails the publish by name, with `versions` as the way to leave it out.

Then, from anywhere in the repo:

```bash
mdbook-panschema editions
```

The edge's tree is checked out through a scratch index, so the working tree is never touched (and an uncommitted edit is not published), and every edition builds before anything is written. Every page gets the toolbar asset from the running binary: a switcher listing the editions by name, a note on every page of an edition that is not the current one (it names the edition and the releases it covers), the `[book_link]` button, and a `<link rel="canonical">` to the page at its edition's stable path. For an entry aliasing `current/`, the button opens a list of every version's schema docs, the edge included, grouped by edition, with the page's own edition and the version its book describes marked (the newest release in the edition's span, or the edge for an unreleased edition). An entry naming a fixed path stays a plain link. In the other direction, `panschema publish` points each schema version's header brand at the edition that covers it (`schema/v0.1.1/` links to `book/1/`), so drop `site_root_url` from `[publishing]`: it is refused alongside `[editions]`, where it would be ignored.

To preview the site as it will publish, `mdbook-panschema editions --edge-from-worktree` builds every edition from the working tree instead. Uncommitted edits and files not yet added count, and ignored or deleted files do not, as in a commit of everything. It stages the working tree in a scratch index and object store and checks it out in a scratch directory, leaving out the site itself, so neither the working tree nor your index is touched and a watcher on the books does not loop. It needs git 2.35 or later. The edge must be named but need not exist as a ref yet. Run it beside `panschema publish --edge-from-worktree` and serve the site root:

```bash
panschema publish --edge-from-worktree && mdbook-panschema editions --edge-from-worktree
```

The tools come from `PATH` unless the publish spec pins them, and the pins hold for every edition, so a tool upgrade re-renders all of them:

```toml
[editions.toolchain]
mdbook = "0.5.2"

[[editions.toolchain.plugin]]
name = "mdbook-listings"
version = "0.2.2"
install = ["install"]        # run in each edition's book directory before building

[[editions.toolchain.plugin]]
name = "mdbook-admonish"
git = "https://github.com/padamson/mdbook-admonish"
rev = "f67dc47c24bc48dada3ae4decf055fdd6ba4a4ed"
install = ["install", "."]
```

Each pin is installed once with `cargo install --locked` under panschema's cache directory and reused by every later run that names it; `PANSCHEMA_CACHE_ROOT` moves the cache, which a CI job will want to keep between runs. mdbook is pinned to one version, and a plugin to one crates.io `version` (`0.2.2`, not `0.2` or `^0.2`) or to a `git` repository at a `rev` or a `branch`. A branch, or a `rev` that is a tag or branch name, is resolved to the commit at its tip once per run. A pin that says two things (`version` beside `git`, `rev` without `git`) is refused when the spec is read, and so is a `git` with neither a `rev` nor a `branch`. A `toolchain.toml` beside a book, where v0.5.0 kept the pins, is refused as well.

Anything the current edition's book has at its top level that the site reserves (`book/`, the schema docs' directory) is refused before anything is written, and the site root keeps a record of what the copy wrote so the next run removes exactly that.

## Generating a Postgres schema

If your application is backed by Postgres, `generate --format postgres` emits the `CREATE TABLE` / `CREATE TYPE` DDL for the same LinkML schema your Rust structs come from, so the two never drift apart by hand:

```bash
panschema generate --schema schema.yaml --output schema.sql --format postgres
```

Coverage today is concrete classes with scalar/enum/single-valued-class-reference slots; a class using `is_a`, a multivalued slot, or `any_of` is skipped with a warning naming why, rather than emitting broken DDL. See [docs/features/24-postgres-ddl-writer.md](docs/features/24-postgres-ddl-writer.md) for the full design and what's still to come.

`schema.sql` describes the *current* desired schema, not a diff, so it is useful exactly once — on an empty database. For a database that already has tables, `panschema migrate` writes the DDL as a versioned migration file instead:

```bash
panschema migrate --schema schema.yaml --migrations db/migrations/
# writes db/migrations/V1__my_schema.sql
```

The file lands in the layout a checksumming versioned runner (`refinery` and its family) discovers, and the SQL is byte-identical across runs and machines — no timestamp, no tool version — because such a runner hashes the raw text and aborts a deploy when the hash changes. Re-running against an unchanged schema is a no-op, and a directory that already holds other migrations is refused rather than guessed at. panschema writes migration files and never connects to a database; applying them is the runner's job, and the generated SQL is a draft to review, not an authoritative artifact.

Today `migrate` emits the *initial* migration. Incremental migrations, and a `diff` command that reports a schema delta with a compatibility verdict, are specced in [docs/features/39-schema-diff-and-migration-generation.md](docs/features/39-schema-diff-and-migration-generation.md). Until those land, a tool that introspects your live database covers the incremental case:

```bash
# Declarative, idempotent apply (no migration-file history)
psqldef mydb < schema.sql

# Or: generate a discrete, reviewable migration file (closer to alembic)
atlas migrate diff --to file://schema.sql --dev-url "docker://postgres/16"
```

## Why panschema?

Read our [WHY.md](WHY.md) to understand the full vision.

**TL;DR:** Data modeling is fragmented across many modeling languages. panschema reads any of them into one model and writes any other from it — one static binary, built for CI.

## Development

### Prerequisites

- Rust 1.88+ (edition 2024)
- `cargo-nextest` (recommended for testing)
- Playwright browsers (for E2E tests)
- `mdbook` 0.5 on `PATH` (for the E2E test that builds a book in editions; CI pins 0.5.4)

```bash
cargo run --example install-browsers                 # the build the crate's driver expects
cargo run --example install-browsers -- --with-deps  # Linux: the system libraries too
```

The example's own documentation explains why no Playwright version is
written down anywhere in this repository.

### Building & Testing

```bash
cargo install wasm-pack    # one-time prerequisite
cargo build
cargo nextest run --features dev
```

On a fresh checkout, `cargo build` invokes wasm-pack via `panschema/build.rs` to produce the WASM visualization bundle. Subsequent builds reuse that bundle — see the workflow below.

### Refreshing the WASM bundle after viz edits

The WASM bundle in `panschema-viz/pkg/` is cached across builds. If you edit `panschema-viz/src/`, rebuild it explicitly:

```bash
wasm-pack build panschema-viz --target web --dev
```

(Use `--release` instead of `--dev` for size-optimized bundles in CI / publish.) Schema authors who don't touch `panschema-viz/` can ignore this — `cargo build` keeps using the previously-built bundle.

### Faster builds (optional)

If the link time on the debug `panschema` binary becomes a bottleneck, uncomment the relevant block in `.cargo/config.toml` to point cargo at `lld` / `mold` / `sold`. Install instructions are in that file.

### Vendoring a dogfood schema release

panschema regression-tests itself against every released version of the real
dogfood schemas (`scimantic-schema`, `scidatica-schema`). Each
release is checked in as a frozen snapshot under
`panschema/tests/fixtures/dogfood/<repo>/<tag>.yaml` so the test suite runs
offline. When one of those schemas cuts a new release, vendor it and commit:

```bash
scripts/vendor-dogfood-schemas.sh scimantic-schema v0.2.0   # one tag
scripts/vendor-dogfood-schemas.sh scimantic-schema all      # every tag (needs gh)
```

The script is the only network path; it fetches the release via `panschema add`
and writes the snapshot. The weekly Dogfood Release Monitor workflow opens a
tracking issue when a release hasn't been vendored yet. A new release may use a
LinkML construct panschema doesn't support yet — do any needed panschema work
first, then vendor and commit.

### Manual Verification

```bash
panschema serve --schema panschema/tests/fixtures/reference.ttl
```

### UI Component Style Guide

```bash
cargo watch -w panschema/src -w panschema/templates -x 'run -p panschema --features dev -- styleguide --serve'
```

## Contributing

Contributions are welcome! Please follow our standards:
- **TDD First**: Write tests before implementation
- **Strict Linting**: Pass `cargo fmt` and `cargo clippy`
- **Pre-commit**: Use our pre-commit hooks

## License

Apache-2.0
