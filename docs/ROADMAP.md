# Panschema Roadmap

> **Note:** This project evolved from `rontodoc` (OWL documentation generator) to `panschema` (a "pandoc for data modeling" tool). The rename happened at v0.2.0.

## Vision

**Panschema** aims to be the universal tool for data modeling workflows:
- Convert between modeling languages (LinkML, OWL/TTL, JSON Schema, SHACL, SQL DDL)
- Generate documentation, language-native types (Rust, …), and machine-readable schemas from any supported format
- Manage schemas as versioned, pinned packages (Cargo-style)
- Validate schemas and check compatibility
- Compare schemas and track changes

Like pandoc for documents, panschema provides a single binary that bridges the data modeling ecosystem.

## Architecture

See ADRs for architectural decisions:
- [ADR-003: LinkML as Internal Representation](adr/003-linkml-as-internal-representation.md)
- [ADR-004: Reader/Writer Architecture](adr/004-reader-writer-architecture.md)

### Core Pipeline

```
Input → Reader → LinkML IR → [Filters] → Writer → Output
```

| Component | Description |
|-----------|-------------|
| **Readers** | Parse input formats into LinkML IR (`OwlReader`, `YamlReader`) |
| **Writers** | Generate output formats from LinkML IR (`HtmlWriter`, `OwlWriter`, RDF serializers, `GraphWriter`, `RustWriter`, `PostgresWriter`, `ShaclWriter`) |
| **Filters** | Transform IR (optional, user-customizable; not yet implemented) |

## Release Strategy

### v0.1.0 — OWL Documentation MVP ✅
*Released as `rontodoc`*

- Turtle (.ttl) parser for OWL ontologies
- Documentation generation: classes, properties, individuals
- Development server with hot reload
- Cross-platform binaries (Linux, macOS, Windows)

### v0.2.0 — Reader/Writer Architecture ✅
*Renamed to `panschema`*

- LinkML internal representation (`SchemaDefinition`, `ClassDefinition`, …)
- Reader/Writer traits + `FormatRegistry`
- `OwlReader` (.ttl) + `YamlReader` (.yaml LinkML)
- `HtmlWriter`, `OwlWriter`, RDF serializers (TTL, JSON-LD, N-Triples, RDF/XML), `GraphWriter`
- Interactive schema graph visualization (`panschema-viz` wasm crate)
- E2E browser tests via playwright-rs

### v0.3.0 — Schema Package Manager + Rust Codegen + Dogfood Fixes ✅ (released 2026-08-13)

**Goal:** Make panschema usable as a versioned schema dependency in downstream Rust applications.

- **Schema package manager** ([feature 05](features/05-schema-manager.md)): `panschema init`, `add`, `release`, `fetch` (and `fetch --check`), `generate` with `panschema-publish.toml` + `panschema.toml` + `panschema.lock`. `path:` and `github:` sources. Slices 1–4.6 shipped; slice 5 (docs + dogfood + tag) remaining.
- **Rust types writer** ([feature 06](features/06-rust-codegen.md)): `panschema generate` emits a single flat Rust module per schema (structs, marker traits, `<Name>Kind` closed enums, `any_of` unions, `Box` recursion, `Eq + Hash` via recursive trait analysis, `pub fn new()` constructors). Slices 6.1–6.9 shipped; slice 6.10 (structured error surfaces) optional, not started.
- **RDF emitter correctness** ([feature 03 slice 7](features/03-reader-writer-architecture.md)): expand CURIE prefixes in TTL / JSON-LD / N-Triples / RDF/XML; emit `@prefix` / `@context` declarations; emit mixin `rdfs:subClassOf` alongside the `is_a` parent. Shipped.
- **HTML class card content** ([feature 02 slice 5](features/02-core-ontology-documentation.md)): surface direct slots + `slot_usage` overrides (including `any_of` and `required` narrowing), list mixins, and resolve `[[Name]]` xrefs in descriptions to anchor links. Shipped (β.1 mixins, β.2 xrefs, β.3 slots).
- **Responsive layout + fillable graph viz** ([feature 02 slices 6–7](features/02-core-ontology-documentation.md)): fluid `.content-area` + responsive card grid; graph viz fills the configured aspect-ratio container at all 3 viewport scales (phone / laptop / 4K) via anisotropic axial centering + √N collide-padding scaling. Shipped.
- **Layout-picker chrome** ([feature 09 slice 1](features/09-graph-layout-selection.md)): `<select>` in the graph chrome; force-directed selectable, other algorithm identifiers exposed as disabled options so the wire format stabilizes ahead of the algorithm slices. Shipped.
- **Kamada-Kawai layout** ([feature 09 slices 2–3](features/09-graph-layout-selection.md)): the Kamada-Kawai implementation from the `egraph-rs` workspace, wired end-to-end (`to_petgraph` + `kamada_kawai` helpers, wasm32 CI canary, picker exposes "Kamada-Kawai (slower init)" in 2D mode). Shipped.
- **Mode-aware picker** ([feature 09 slice 3](features/09-graph-layout-selection.md)): shipped, then retired 2026-09-04 with the 3D renderer — the picker now has a single mode, so every implemented layout is selectable and unimplemented ones stay disabled.
- **Hierarchical (Sugiyama) layout** ([feature 09 slice 6](features/09-graph-layout-selection.md)): `rust-sugiyama` over the `is_a` / `mixin` sub-DAG. Property edges (range / domain / inverse / typeof) overlay the layered output without participating in layering, so cyclic property graphs don't break the render. Orphan nodes fall back to a grid below the layered region. The literature's answer for "minimize crossings on layered DAGs." Shipped.
- **Dep bump: sophia 0.9 → 0.10**: RDF 1.2 ground-truth migration. `LiteralLanguage` becomes a 3-tuple (adds optional direction); `FastGraph::Triple` now uses `IndexedTerm` rather than `SimpleTerm`. `owl_reader` and RDF serializers migrated to use Term trait methods (`iri()`, `lexical_form()`) uniformly across any Term implementation rather than pattern-matching on `SimpleTerm` variants. `NtSerializer` renamed to `NTriplesSerializer` upstream. Shipped.
- **`cargo install --git` bootstrap**: `build.rs` runs `wasm-pack build` when the viz artifacts are missing, so consumer installs Just Work. Shipped.
- **Instance graphs end to end** ([features 33](features/33-linkml-instance-reader.md)–[38](features/38-instance-graph-shared-renderer-and-typed-encoding.md), [ADR-009](adr/009-instance-graph-publishing-and-addressing.md)): a LinkML data file (`--instances`, repeatable; manifest `instances` key; publish `[[instances]]`) renders as a first-class, navigable instance graph — typed encoding where instances wear their class's symbol and used enum values become shared nodes, the full renderer with toolbar, hover cards, and adaptive auto-sized legends — and exports through the RDF family and `instance-graph-json` (wire format 1.2) with one shared IRI minting. Instance data is conformance-checked on the way into every output, with undeclared fields reported rather than silently minted into the schema's namespace. Shipped.
- **SHACL rule projection** ([feature 17 slice 4](features/17-class-validation-constructs.md)): `rules` → conditional `sh:or ( [sh:not pre] post )` shapes, including `value_presence` and both `any_of` forms. Shipped.
- **Versioned docs** ([feature 11](features/11-versioned-docs-publish.md)): `panschema publish` command + `[publishing]` manifest section. Orchestrates per-version HTML builds (`/schema/v0.1.0/`, `/schema/v0.2.0/`, `/schema/main/`, `/schema/current/`) and injects a version dropdown + "you're viewing X; current is Y" banner into each rendered page. `--edge-from-worktree` flag lets local dev preview reflect uncommitted edits. Default `url_pattern` is parent-relative so GitHub-Pages-style subpath deploys work out of the box. Slices 1–4, 6, 7 shipped; slice 5 (scimantic-schema dogfood + panschema release) remaining.

### v0.4.0 — The Model Crate, Verification, and One Graph Component ✅ (released 2026-09-27)

**Goal:** Let another tool reason over a schema and its data without running the CLI, and make `verify` something a program can act on rather than a wall of sentences.

- **`panschema-model` crate** ([feature 46](features/46-panschema-model-crate.md)): the schema model, its inheritance and `slot_usage` resolution, the LinkML YAML reader, the `Reader` trait, the instance model, the element-identity rules every projection mints IRIs by, class rules, `imports:` resolution, and the diagnostics now ship as a library that depends on no RDF, template, CLI, or async crate. `panschema` re-exports every moved module at its old path and the two crates version together. `load_dataset` is the one documented entry point: it loads a schema with its imports and reads a dataset against it, so a caller gets each record's minted IRI without composing anything. Shipped.
- **`validate` is now `verify`, with policy in the manifest** ([feature 34](features/34-validate-instance-data.md), [feature 50](features/50-structured-verify-findings.md)): a hard rename with no alias. Bare `panschema verify` checks the whole manifest, and each `[check.<name>]` entry carries its own policy. Every finding is a record with a `kind` — which check failed, and what it found — instead of a prose string a consumer would have to parse. Shipped.
- **Schema-declared slot semantics** ([feature 44](features/44-schema-declared-slot-semantics.md)): `asserts_absence`, `asserts_empty`, `asserts_value`, `bounds_count_of`, `expand_against`, and `records_version_of` are read from the schema that declares the slot rather than from each consumer's manifest, so a contract schema states its own meanings once. `resolve_against` on a check entry verifies that a dataset's cross-graph references land in a sibling's data. Shipped.
- **Datasets by name** ([feature 47](features/47-datasets-by-name.md)): `datasets = ["worked-example"]` on a `[generate.<dep>]` entry renders the dataset that dependency publishes under that name, resolved from wherever the dependency resolved to. The manifest keeps working when the source moves from a sibling checkout to a pinned release the consumer has no path into. Shipped.
- **Published-page composition and dependency docs** ([feature 43](features/43-published-pages-composition-and-dependency-docs.md)): a versioned publish can document a dependency schema beside its own, and each page chooses whether to lead with the schema reference or the instance graph. `[publishing] site_title` puts one site identity on every page's brand link. Shipped.
- **One graph component, two surfaces** ([feature 45](features/45-one-graph-component-two-surfaces.md)): the schema and instance canvases now share a toolbar, a hover card, and a page-side control shell, and the visualization module is fetched once per page rather than twice. The 3D renderer and the GPU force-simulation are gone; the schema graph is 2D. Shipped.
- **Generative and fuzz testing** ([feature 42](features/42-generative-and-fuzz-testing.md)): properties checked over generated schemas, and the readers hardened against arbitrary bytes. Shipped (scaffolding and a smoke campaign; long campaigns run on dispatch).
- **In-process e2e serving** ([feature 49](features/49-in-process-e2e-serving.md)): the browser suite serves its pages from an in-process service instead of binding a port per test. Shipped.
- **LinkML coverage**: `designates_type` chooses a union member outright; an omitted `default_range` means `string`, as LinkML's derivation rules specify; an annotation value may be any object, as LinkML 1.6 allows; a declared URI that no prefix expands is a load warning; a slot left untyped is reported and `--strict` refuses it. Enumerations participate in the rules that key on their values, on the cards, in the graph, and in the linting. Shipped.
- **Agent skill** ([feature 40](features/40-agent-facing-skill-that-cannot-drift.md)): named `panschema-usage` (`panschema-development` until skill version 0.5.20), installed through the Agent Skills CLI as the one channel, and carrying its own version rather than the crate's, so it moves when its content does. Slice 1 shipped.

### v0.5.0 — Book Editions, Self-Describing Datasets, and Exit Codes ✅ (released 2026-11-11)

**Goal:** Keep every released line of a schema's book published next to the schema it describes, let a tool that reads published graphs learn which dataset each one holds from the file itself, and let a CI job tell a finding from an error.

- **Book editions** ([feature 52](features/52-book-editions.md)): `mdbook-panschema editions` builds a schema repo's book once per minor line (a major line after 1.0) from the line's newest tag, with the toolchain the tag pins, and puts an edition switcher, an out-of-date note, and a canonical link on every page. `panschema publish` points each schema version at the edition that describes it. A release is a tag push: `[publishing].versions` and `current` may be left out and are read from the `v<semver>` tags. Shipped.
- **Self-describing datasets** ([feature 53](features/53-self-describing-datasets.md)): every instance graph `generate` writes names its dataset, the dataset's version, and its schema; `{dataset}` in an output path writes one file per dataset; and `linkml_schema` and `linkml_data` write a dependency's schema, with its imports merged, and its data as published. Shipped.
- **Exit codes**: a check that finds something (`generate --check` drift, `verify` violations, what `--strict` refuses) exits 1, and a command that cannot run exits 2. Shipped.
- **Published page information architecture** ([feature 51](features/51-published-page-information-architecture.md)): the schema page is grouped into Overview, Schema, and Instances, and each dataset has its own metadata card. Slices 1 and 2 shipped.
- **Release binaries**: a statically linked `x86_64-unknown-linux-musl` binary ships with each release, and the glibc build states its floor (glibc 2.39). Shipped.
- **Writers follow LinkML more closely**: JSON Schema and OpenAPI give a class-ranged slot the shape its inlining declares; generated Rust gives each identified class an id type that references hold; a Postgres table for a class its `key` names keys on a synthetic `uuid`, with the key unique within its scope; Rust and Postgres DDL follow a slot's cardinality bounds, not only its flags. Shipped.
- **Graph layout**: the layout numerics are vendored rather than taken from a git dependency, a long, thin graph lies along the canvas, and Kamada-Kawai settles further, runs far faster on larger graphs, handles graphs with more than one connected piece, and stops when it cannot converge. Shipped.

### v0.6.0 — Book Editions as Declared Spans ✅ (released 2026-11-14)

**Goal:** Publish the books a schema's author actually writes, each covering the releases it describes, rather than one book per release line.

- **Book editions as declared spans** ([feature 54](features/54-book-editions-as-declared-spans.md)): `mdbook-panschema editions` publishes the editions the book's author declares, each a book directory on `main` covering a span of releases, in place of feature 52's one edition per release line. Every edition builds from the edge with one optional pinned toolchain. The switcher names the editions, the banner names the releases an older edition covers, and the schema button lists every version's schema docs grouped by edition. `mdbook-panschema editions --authoring` prints the book new chapters go into. Shipped.
- **Exit codes**: `mdbook-panschema` exits 2 when a command cannot run, as `panschema` does. Shipped.

### v0.7.0 — Outputs That Agree With LinkML ✅ (released 2026-12-18)

**Goal:** Make the records, the SHACL shapes, the OWL, and `verify` say what a schema means as LinkML reads it, so panschema's records pass its own shapes, and let a library or a CI job check data without the CLI.

- **SHACL and OWL as LinkML writes them** ([features 58](features/58-structural-nodes-as-blank-nodes.md)–[60](features/60-closed-node-shapes.md)): list cells, unions, property shapes, and rule shapes are blank nodes, so the schema's namespace names only its own terms; each class's node shape is the class IRI; concrete classes' shapes are closed as `gen-shacl` closes them, and records carry no `rdfs:label`. Shipped.
- **Property shapes that match `verify`** ([feature 62](features/62-property-shapes-that-match-verify.md)): a single-valued slot is bounded by `sh:maxCount 1`, a rule triggered by an enum value applies, an `any_of` union is constrained branch by branch, and `verify` checks a union, and a reference's class at every class range, as LinkML's validator does. Shipped.
- **Custom types** ([feature 63](features/63-custom-types-in-rdf-and-verify.md)): a slot ranged on a `types:` entry holds the type's datatype, `pattern`, and value bounds in `verify`, the shapes, and the records' RDF, a type is read by its `base`, and the OWL declares each type as an `rdfs:Datatype`. Shipped.
- **Borrowed slot terms** ([feature 61](features/61-foreign-slot-terms-in-owl.md)): a slot mapped to another vocabulary's term is declared in the OWL by its property type alone, judged against the namespace of the schema that defines it. Shipped.
- **Testing declared claims and checking one record** ([features 56](features/56-testing-declared-claims.md) and [57](features/57-checking-one-record.md)): `verify --entry` checks a fixture against a manifest's graphs, `verify --message-format json` writes findings a script matches by kind, and `panschema-model` checks a dataset or one record with `verify`'s findings. Shipped.
- **Mixin classes** ([feature 55](features/55-mixin-classes.md)): `mixin: true` is modeled, with no Postgres table, a Rust trait, and a docs badge. Shipped.

### v0.8.0+ — Future Directions
*Planned, and further out, aspirational.*

- **Bootstrap LinkML IR from the metaschema** ([feature 08](features/08-bootstrap-linkml-ir.md), inside the `panschema-model` crate of [feature 46](features/46-panschema-model-crate.md)): replace the hand-rolled `panschema-model/src/linkml.rs` types with types generated from the LinkML metaschema YAML via panschema's own `RustWriter`. Closes the drift between panschema's IR and the LinkML spec by construction, and doubles as the most aggressive `RustWriter` dogfood we have — the metaschema is the hardest schema we'll feed it. Pairs with feature 07: once the IR is metaschema-derived, validation rules can be coded against canonical field names. The [LinkML coverage matrix](linkml-coverage.md) tracks today's per-metaslot, per-writer support and the prioritized gaps this would close.
- **Schema validation** ([feature 07](features/07-schema-validation.md)): a `panschema verify --schema <schema>` form that checks a LinkML schema against the metaschema and surfaces actionable diagnostics. A flag on `fetch --check` can gate CI on it (feature 07 slice 3).
- **Authoring experience** (feature 10 (spec not yet written)): idiomatic-LinkML and OBO-Foundry-aligned authoring guidance, surfaced as actionable diagnostics. Slice 1 is a friction-gathering pass over a real schema, with no code, so the rule set is grounded in observed pain rather than invented rules.
- **The OWL reader reads `owl:FunctionalProperty`**: a property is multivalued unless it is functional, where the reader now builds every slot single-valued. It changes every output for an OWL source (arrays in JSON Schema and Rust, link tables in Postgres), and lets the SHACL writer drop its exception for OWL-read schemas ([feature 62](features/62-property-shapes-that-match-verify.md) notes).
- **Round-trip OWL ↔ LinkML conversion** (`panschema convert`).
- **JSON Schema reader + writer** (`JsonSchemaReader`, `JsonSchemaWriter`).
- **`Filter` trait** for user-customizable IR transformations.
- **Cross-graph instance identity** ([feature 41](features/41-cross-graph-instance-identity.md)): make "many datasets per schema" safe. Every individual currently mints into the *schema's* namespace regardless of dataset, so two datasets sharing an id silently merge. Filed and co-designed by three consuming repos, whose convergent finding is that instance data splits into per-dataset scoped facts and globally-shared reference vocabulary — a blanket per-dataset namespace would break already-published cross-dataset competency questions. Also covers external-IRI references (a record pointing into another graph) and cross-dataset collision detection.
- **A generated data store and service** ([ADR-016](adr/016-generating-a-data-store-and-a-service.md)): the `openapi` output gains a service's operations ([feature 66](features/66-operations-in-the-openapi-output.md)), then `panschema generate` writes the persistence code for Postgres ([feature 64](features/64-data-store-generator.md)) and the handlers that connect the two ([feature 65](features/65-service-generator.md)), over an `axum` router that `openapi-to-rust` generates from the same document. LinkML's own generators stop at types and DDL.
- **Schema diff + migration generation** ([feature 39](features/39-schema-diff-and-migration-generation.md)): `panschema diff` reports a semantic, format-agnostic delta between two schema versions with a compatibility verdict (fulfilling the "comparison" half of the project's own description); `panschema migrate` writes what changed in the generated tables, from a schema edit or a panschema upgrade, as the next versioned Postgres migration. Specced 2026-07-28 — the delta layer is greenfield in the LinkML ecosystem, which has no schema-diff of any kind, while the diff→versioned-migration *pipeline* is mature prior art worth borrowing from rather than reinventing.

### v1.0.0 — Production Ready

- Comprehensive format support
- Full OWL 2 and LinkML metamodel coverage
- Stable CLI and library API
- Plugin architecture for custom formats

## Feature Specifications

| # | Feature | Description | Status |
|---|---------|-------------|--------|
| 01 | [Foundational UI Stack](features/01-foundational-ui-stack.md) | Walking skeleton: CLI, Turtle parsing, HTML output, dev server | **Released v0.1.0** |
| 02 | [Core Ontology Documentation](features/02-core-ontology-documentation.md) | Classes, properties, individuals — plus v0.3.0 class card content + responsive layout extensions | **Released v0.1.0; slices 5–7 shipped for v0.3.0** |
| 03 | [Reader/Writer Architecture](features/03-reader-writer-architecture.md) | LinkML IR + OwlReader + writers — plus v0.3.0 RDF emitter correctness | **Released v0.2.0; slice 7 shipped for v0.3.0** |
| 04 | [Schema Force Graph Visualization](features/04-schema-force-graph-visualization.md) | Schema graph viz (`panschema-viz` wasm crate); 3D/WebGPU path removed 2026-09-04 | **Released v0.2.0** |
| 05 | [Schema Package Manager](features/05-schema-manager.md) | `init` / `add` / `release` / `fetch` / `fetch --check` / `generate` with manifest + lockfile | **In progress (v0.3.0): slices 1–4.6 shipped, slice 5 remaining** |
| 06 | [Rust Codegen + Multi-Writer Fan-Out](features/06-rust-codegen.md) | `RustWriter` producing typed Rust modules; multi-writer dispatch in `generate` | **In progress (v0.3.0): slices 6.1–6.9 shipped, slice 6.10 optional** |
| 07 | [Schema Validation](features/07-schema-validation.md) | `panschema verify --schema` against the LinkML metaschema | **Planned** |
| 08 | [Bootstrap LinkML IR from the metaschema](features/08-bootstrap-linkml-ir.md) | Replace hand-rolled LinkML types with codegen from the metaschema | **Planned** |
| 09 | [Graph Layout Selection](features/09-graph-layout-selection.md) | Layout-algorithm picker + egraph-rs / rust-sugiyama adoption (KK, stress, SGD, Sugiyama, circular, radial) | **In progress (v0.3.0+): slices 1–3 + 6 shipped (FD, KK, Hierarchical); slices 4–5, 7–8 planned** |
| 10 | Authoring Experience | Schema/ontology authoring lints + diagnostics (friction-gathered from real authoring passes) | **Planned** |
| 11 | [Versioned Docs (`panschema publish`)](features/11-versioned-docs-publish.md) | Multi-version HTML orchestration + in-page version dropdown/banner | **In progress (v0.3.0+): slices 1–4, 6, 7 shipped; slice 5 (dogfood) remaining** |
| 12 | [LinkML IR Resolver Services](features/12-linkml-ir-resolver-services.md) | Shared `is_a`/mixin/`slot_usage` resolver + effective cardinality | **Shipped for v0.3.0** |
| 13 | [Upstream Ontology Label Cache](features/13-upstream-label-cache.md) | Cache upstream ontology labels for cross-references | **Shipped for v0.3.0** |
| 14 | [Slot Constraints](features/14-slot-constraints.md) | OWL property characteristics + `minimum_value`/`maximum_value` bounds | **Shipped for v0.3.0** |
| 15 | [Multi-file Schema Modularity](features/15-multi-file-schema-modularity.md) | Local `imports:` resolution + merge (CURIE/cross-schema imports pending, see feature 29) | **Shipped for v0.3.0 (local imports)** |
| 16 | [Lifecycle & Editorial Metadata](features/16-lifecycle-editorial-metadata.md) | `deprecated`, `aliases`, `see_also`, `examples` — render + RDF round-trip | **Shipped for v0.3.0** |
| 17 | [Class Validation Constructs](features/17-class-validation-constructs.md) | `unique_keys` + `rules` across HTML/Postgres/SHACL, incl. `value_presence` and `any_of` rule conditions in SHACL | **In progress (v0.3.0): `unique_keys` + `rules` shipped across writers; class boolean expressions deferred pending a concrete consumer** |
| 18 | [Exemplar Individuals in the Graph](features/18-exemplar-individuals-in-graph.md) | Worked-example individuals in the schema graph | **Shipped for v0.3.0 as the separate instance graph (with features 33/36–38)** |
| 19 | [Slot Defaults (`ifabsent`)](features/19-ifabsent-slot-defaults.md) | `ifabsent` → Rust field defaults + HTML "Default" row | **Shipped for v0.3.0** |
| 20 | [Dogfood Schema Regression Fixtures](features/20-dogfood-schema-regression-fixtures.md) | Downstream-schema regression fixtures + release monitoring | **Planned** |
| 21 | [mdbook → Schema Cross-Link](features/21-book-to-schema-link.md) | `mdbook-panschema install` toolbar link from a book to its schema docs | **Shipped for v0.3.0** |
| 22 | [Silently-dropped Construct Diagnostics](features/22-unsupported-construct-diagnostics.md) | Warn on LinkML constructs parsed but not IR-modeled; `--strict` fails | **Shipped for v0.3.0** |
| 23 | [Cross-writer Construct Coverage Diagnostics](features/23-cross-writer-construct-coverage-diagnostics.md) | Warn on IR-modeled constructs a writer doesn't project | **Shipped for v0.3.0** |
| 24 | [Postgres DDL Writer](features/24-postgres-ddl-writer.md) | `generate --format postgres` — tables, enums, FKs, constraints | **In progress (v0.3.0): scalar/enum/FK/constraint slices shipped; multivalued + `is_a` deferred** |
| 25 | [Rust Writer Output Verification](features/25-rust-writer-output-verification.md) | Compile-and-run V&V oracle for the Rust writer | **Planned** |
| 26 | [HTML + Graph Viz Output Verification](features/26-html-graph-viz-output-verification.md) | HTML5-conformance + browser V&V for HTML/graph output | **Shipped for v0.3.0** |
| 27 | [RDF/OWL Family Output Verification](features/27-rdf-owl-family-output-verification.md) | `oxigraph` load-and-query V&V for the RDF writers | **Shipped for v0.3.0** |
| 28 | [Postgres DDL Output Verification](features/28-postgres-ddl-writer-output-verification.md) | `pg_query` syntax + `testcontainers` apply V&V for Postgres DDL | **Shipped for v0.3.0** |
| 29 | [Shared Schema Load Pipeline + Writer Consistency](features/29-schema-load-pipeline-and-writer-consistency.md) | Unify the load path + reconcile writer projections | **Shipped (slices 1–5); writer-diagnostics surface deferred** |
| 30 | [Cross-package Schema Imports + Codegen Composition](features/30-cross-package-schema-imports-and-composition.md) | Consume a schema across the fetch/cache boundary — inline-merge or shared-crate — with exact-version pinning | **In progress: slices 1–3 (writer coverage, cross-package imports, layering) shipped** |
| 31 | [Rule Visualization in the Schema Graph](features/31-rule-visualization-in-the-schema-graph.md) | Pinned node cards, rule highlight-on-hover, persistent amber rings on rule participants | **Shipped for v0.3.0** |
| 32 | [JSON Schema Writer](features/32-json-schema-writer.md) | `generate --format json-schema` (draft 2020-12) + OpenAPI 3.1 components | **Shipped for v0.3.0** |
| 33 | [LinkML Instance Reader](features/33-linkml-instance-reader.md) | `--instances data.yaml` — a `tree_root` container A-box into the instance model | **Shipped for v0.3.0** |
| 34 | [Verify Instance Data](features/34-validate-instance-data.md) | `verify --schema --data` native conformance checks; the same checks run on the way into `generate`/`publish`; undeclared fields reported | **In progress: slices 1–6 shipped; `any_of` polymorphic ranges pending** |
| 35 | [External Groundings in the Graph](features/35-external-groundings-in-graph.md) | `subclass_of` groundings as shared muted external nodes with cached upstream labels + hover definitions | **Shipped for v0.3.0** |
| 36 | [Instance-Graph Publishing and Exports](features/36-instance-graph-publishing-and-exports.md) | A-box through RDF + `instance-graph-json`, navigable docs section, `publish [[instances]]`, manifest `instances` key | **Shipped for v0.3.0 (slices 1–5)** |
| 37 | [In-page Instance-Graph Selector](features/37-in-page-instance-graph-selector.md) | Several curated A-boxes on one schema page, switchable client-side; `default = true` picks the one that opens | **Shipped for v0.3.0** |
| 38 | [Instance Graph: Shared Renderer + Typed Encoding](features/38-instance-graph-shared-renderer-and-typed-encoding.md) | Consistent graph badges, full renderer + toolbar + hover card on the A-box canvas, adaptive auto-sized legends, typed encoding (class-symbol instances, shared enum-value nodes), graph-first section with per-dataset metadata | **Shipped for v0.3.0 (slices 1–6)** |
| 41 | [Cross-Graph Instance Identity](features/41-cross-graph-instance-identity.md) | Per-class dataset scoping (scoped facts vs global vocabulary), cross-dataset collision detection, external-IRI references, `tree_root` record emission | **Specced, not started** |
| 40 | [Agent-Facing Skill That Cannot Drift](features/40-agent-facing-skill-that-cannot-drift.md) | A shipped Claude Code skill whose examples CI executes and whose coverage the code's own enumerations assert | **In progress: slice 1 shipped** |
| 39 | [Schema Diff + Migration Generation](features/39-schema-diff-and-migration-generation.md) | `diff` reports a semantic schema delta with a compatibility verdict; `migrate` writes what changed in the generated tables as the next versioned Postgres migration (append-only, never applied by panschema) | **Slice 1 (initial migration) complete; slices 2–6 specced** |
| 46 | [panschema-model Crate](features/46-panschema-model-crate.md) | The LinkML IR, instance model, element identity, and diagnostics in their own crate; `panschema` re-exports it | **Shipped for v0.4.0** |
| 47 | [Datasets by Name](features/47-datasets-by-name.md) | A consumer manifest names a dependency's published dataset instead of pathing into its checkout, so the manifest survives the move from sibling checkout to pinned release | **Shipped for v0.4.0** |
| 49 | [In-Process E2E Serving](features/49-in-process-e2e-serving.md) | The browser suite serves its pages from an in-process service instead of binding a port per test, removing the port race and the start-up sleep | **Shipped for v0.4.0** |
| 42 | [Generative and Fuzz Testing](features/42-generative-and-fuzz-testing.md) | Property tests over generated schemas; the readers fuzzed against arbitrary bytes | **Shipped for v0.4.0** (long campaigns run on dispatch) |
| 43 | [Published Pages: Composition and Dependency Docs](features/43-published-pages-composition-and-dependency-docs.md) | A publish documents dependency schemas beside its own; each page leads with schema docs or the instance graph | **Shipped for v0.4.0** |
| 44 | [Schema-Declared Slot Semantics](features/44-schema-declared-slot-semantics.md) | `asserts_absence`, `expand_against`, `records_version_of`, `asserts_value`, `asserts_empty`, `bounds_count_of` read from the declaring schema; `resolve_against` cross-graph checks | **Shipped for v0.4.0; `asserts_value` (slice 7), `bounds_count_of` (slice 8), `narrowed_by` (slice 9), and `asserts_empty` (slice 10) on `main`, unreleased** |
| 45 | [One Graph Component, Two Surfaces](features/45-one-graph-component-two-surfaces.md) | One implementation behind the schema and instance canvases: shared toolbar, hover card, and control shell | **Shipped for v0.4.0** |
| 50 | [Structured Verify Findings](features/50-structured-verify-findings.md) | Every `verify` finding is a record with a `kind` and fields, not a sentence to parse | **Shipped for v0.4.0** |
| 48 | CLI distribution for agents ([ADR-012](adr/012-cli-distribution-for-agents.md)) | Prebuilt binaries as npm platform packages, so an agent runs `npx -y panschema` with nothing installed; needs an arm64 Linux target and the crates.io publish first; a feature spec arrives when the prerequisites clear | **Decided, sequenced** |
| 53 | [Self-Describing Datasets](features/53-self-describing-datasets.md) | Instance graphs name their dataset, version, and schema; one file per dataset; a dependency's merged schema and data as outputs | **Shipped for v0.5.0** |
| 52 | [Book Editions](features/52-book-editions.md) | `mdbook-panschema editions` publishes the book once per schema release line, each edition built from its tag with the toolchain the tag pins | **Shipped for v0.5.0; superseded by 54** |
| 54 | [Book Editions as Declared Spans](features/54-book-editions-as-declared-spans.md) | `mdbook-panschema editions` publishes the editions the author declares, each a book directory on `main` covering a span of releases | **Shipped for v0.6.0** |
| 51 | [Published Page Information Architecture](features/51-published-page-information-architecture.md) | The schema page grouped into Overview, Schema, and Instances, with a metadata card per dataset | **Slices 1–2 shipped for v0.5.0; slice 3 proposed** |
| 55 | [Mixin Classes](features/55-mixin-classes.md) | A `mixin: true` class is modeled: no unmodeled warning, no Postgres table, always a Rust trait, a docs badge | **Shipped for v0.7.0** |
| 56 | [Testing Declared Claims](features/56-testing-declared-claims.md) | `verify --entry <name> --data <file>` checks a fixture against the manifest's graphs; `verify --message-format json` writes every finding with a kind; per-file `verify` notes claims it did not check | **Shipped for v0.7.0** |
| 57 | [Checking One Record](features/57-checking-one-record.md) | `panschema-model` checks one record (a request body or a generated struct) against its class's rules and slot constraints, with `verify`'s findings | **Shipped for v0.7.0** |
| 58 | [Structural Nodes as Blank Nodes](features/58-structural-nodes-as-blank-nodes.md) | OWL and SHACL write list cells, a union's range, property shapes, and rule shapes as blank nodes, so the schema's namespace names only its own terms | **Shipped for v0.7.0** |
| 59 | [Classes as Their Own Node Shapes](features/59-classes-as-their-own-node-shapes.md) | Each class's SHACL node shape is the class IRI, as `gen-shacl` writes it, so the shapes mint no IRI of their own | **Shipped for v0.7.0** |
| 60 | [Closed Node Shapes](features/60-closed-node-shapes.md) | Concrete classes' shapes are closed as `gen-shacl` closes them, and records' RDF carries no `rdfs:label`, so panschema's records pass its shapes | **Shipped for v0.7.0** |
| 61 | [Foreign Slot Terms in OWL](features/61-foreign-slot-terms-in-owl.md) | A slot mapped to another vocabulary's term (`dcterms:title`) is declared in the OWL by its property type alone, judged against the namespace of the schema that defines it | **Shipped for v0.7.0** |
| 62 | [Property Shapes That Match `verify`](features/62-property-shapes-that-match-verify.md) | SHACL property shapes bound a single-valued slot with `sh:maxCount 1`, apply a rule triggered by an enum value, and constrain an `any_of` union; `verify` checks a union as the shapes do, and a reference's class at every class range | **Shipped for v0.7.0** |
| 63 | [Custom Types in RDF and `verify`](features/63-custom-types-in-rdf-and-verify.md) | A slot ranged on a custom type holds the type's datatype, `pattern`, and value bounds in `verify`, the SHACL shapes, the records' RDF, and the OWL, which declares the type as an `rdfs:Datatype` | **Shipped for v0.7.0** |
| 64 | [Data Store Generator](features/64-data-store-generator.md) | `generate` writes a repository trait for each kind of record, and its `tokio-postgres` implementation, over the tables the `postgres` output declares | **Proposed** |
| 65 | [Service Generator](features/65-service-generator.md) | `generate` writes the handlers that connect an `axum` router, generated by `openapi-to-rust`, to the data store, and check each record against the schema | **Proposed** |
| 66 | [Operations in the OpenAPI Output](features/66-operations-in-the-openapi-output.md) | The `openapi` output describes a service's operations: paths, requests, responses, and errors for each kind of record, merged with a hand-written fragment. Comes before 64 and 65 | **In progress: slice 1 (the operations of what a root holds) on `main`, unreleased** |

## Delivery Approach

Each feature is a **vertical slice** that delivers working functionality:

1. **Incremental Refactoring** — each release preserves or improves on existing behavior.
2. **TDD Throughout** — every slice includes tests before implementation.
3. **Spec-Driven** — LinkML implementation follows the official specification.
4. **Outside-In Development** — start with user-facing behavior, work inward.
5. **Dogfood-Driven** — features and bug fixes are exercised against real downstream schemas (scimantic-schema, t2t) before tagging.
