# LinkML specification coverage

Tracks which LinkML metamodel metaslots panschema supports, and — for the
ones it does — **which writers actually surface them**. The goal is to make
the silent-drop class of bug visible: a field can exist in the IR yet render
nowhere (e.g. `any_of`, `exact_mappings`, and `subclass_of` each parsed-and-
vanished before they were wired through). This is the measurable backstop
[ADR-003](adr/003-linkml-as-internal-representation.md) gestured at ("expand
toward full SpecificationSubset coverage") but never operationalized, and the
target for [feature 08](features/08-bootstrap-linkml-ir.md) (metaschema-
bootstrapped IR, which would make column **IR** hold by construction).

## How to read this

Two different kinds of "support" are tracked separately:

1. **IR** — is the metaslot modeled as a field on the Rust IR
   ([linkml.rs](../panschema/src/linkml.rs))? A field that isn't modeled is
   parsed-and-dropped by serde with no error (no `deny_unknown_fields`).
2. **Render/emit** — does each writer actually surface a modeled field?
   - **HTML** — [html_writer.rs](../panschema/src/html_writer.rs) + templates
   - **Graph** — [graph_writer.rs](../panschema/src/graph_writer.rs) (nodes/edges/hover metadata)
   - **RDF** — [rdf_serializers.rs](../panschema/src/rdf_serializers.rs) + [owl_writer.rs](../panschema/src/owl_writer.rs)
   - **Rust** — [rust_writer.rs](../panschema/src/rust_writer.rs) codegen
   - **Postgres** — [postgres_writer.rs](../panschema/src/postgres_writer.rs) DDL ([feature 24](features/24-postgres-ddl-writer.md))
   - **SHACL** — [shacl_writer.rs](../panschema/src/shacl_writer.rs) validation shapes ([feature 17 slice 4](features/17-class-validation-constructs.md)); a cross-cutting constraints projection (each class its own `sh:NodeShape`, at the class IRI as `gen-shacl` writes it ([feature 59](features/59-classes-as-their-own-node-shapes.md)), with property shapes for slot value-constraints (`sh:maxCount 1` on a single-valued slot, an `any_of` as `sh:or` ([feature 62](features/62-property-shapes-that-match-verify.md))), closed on a concrete class and open on an abstract class or mixin, ignoring `rdf:type` and the slots only its subclasses carry ([feature 60](features/60-closed-node-shapes.md))), not tracked as a per-construct column in the table below
   - **JSON Schema** — [json_schema_writer.rs](../panschema/src/json_schema_writer.rs) draft-2020-12 structured-output/validation contract ([feature 32](features/32-json-schema-writer.md)); a cross-cutting projection (one closed `object` per class under `$defs`), not tracked as a per-construct column in the table below. A class-ranged slot takes the shape LinkML's own generator gives its inlining: a reference is the range's identifier, typed as that slot is, a list holds `$ref`s to the record, and a dict is an `object` whose values are a `<Class>__identifier_optional` variant, or a bare scalar only where the class has one slot for it, the compact form the reader accepts (LinkML admits any string). The OpenAPI writer reuses these definitions, and adds a service's paths over them when the manifest has an `operations` section ([feature 66](features/66-operations-in-the-openapi-output.md)). A slot with an `any_of` range keeps a `$ref` per class branch, whatever its inlining, and its own range (unless it is the default range) and facets beside the `anyOf`, as `gen-json-schema` writes them

Legend: ● full · ◐ partial / indirect · ○ modeled but inert (silent-drop
risk) · — not applicable to this writer · ✗ not modeled in the IR.

A cell may also carry a **V&V square**, marking whether *that writer's
output* has been checked against an independent oracle for the target
language — not just against this codebase's own expectations of what
correct output looks like (see
[feature 25](features/25-rust-writer-output-verification.md)–[28](features/28-postgres-ddl-writer-output-verification.md)
for what each writer's oracle actually is): ■ verified (a real
parser/compiler/browser/reasoner has checked it) · ◨ partially verified
(fast syntax-tier only, no thorough/behavioral tier yet) · no square =
not yet audited for V&V, not "unverified" — **this axis is being
introduced starting with the Postgres column** (the newest writer, added
alongside its V&V harness in the same change) and extended to the other
four columns only as each is actually audited; a blank square there is
not a claim either way yet.

The metaslot inventory below is resolved from the upstream LinkML metaschema
(`linkml/linkml-model`, `metamodel_version` 1.11.0) — direct slots plus those
inherited via `is_a` / `mixins` (`element` → `common_metadata` / `extensible`
/ `annotatable`; `definition`; `slot_expression`; etc.). Only metaslots
relevant to the entities panschema models are listed; the editorial/provenance
long tail is collapsed (see each section's last row).

---

## Common metadata (applies to every definition)

LinkML's `common_metadata` mixin gives ~35 shared metaslots to schema, class,
slot, enum, type, and permissible-value alike. panschema models only a few:

| Metaslot | IR | HTML | Graph | RDF | Rust | Postgres | Notes |
|---|:--:|:--:|:--:|:--:|:--:|:--:|---|
| `description` | ● | ● | ● | ● | ● | ✗ | markdown + `[[xref]]` in HTML; tooltip in graph; `rdfs:comment`; doc-comment; not emitted as `COMMENT ON` |
| `annotations` | ● | ◐ | ◐ | ◐ | ○ | ✗ | tag→value map, values of any shape (LinkML 1.6+); compact, expanded-map, and list spellings all load, validated as the reference implementation reads them (structured values under `value:`; foreign body keys and contradicting tags refused); bare scalars read lexically as strings; `panschema:*` keys consumed (label, individuals, owl_property_type), all string-valued, plus the six schema-declared slot semantics `asserts_absence` (narrowed by a connecting class with `via_slot`, and by the joining record's values with `narrowed_by`), `asserts_empty`, `asserts_value`, `bounds_count_of`, `expand_against`, and `records_version_of` (structured values, read by the loader and enforced by the strict gate), and `server_assigned` (`revision`, `created_at`, or `updated_at`), which the strict gate checks too and the OpenAPI output reads: the slot is `readOnly` in its class's component and absent from a request's; a value panschema does not read is preserved but projected nowhere; nested annotations on an annotation warn and drop |
| `title` | ◐ | ● | ◐ | ● | ✗ | ✗ | modeled on schema only; `rdfs:label` on the ontology |
| `exact_mappings` `close_mappings` `related_mappings` `narrow_mappings` `broad_mappings` | ● | ● | ○ | ● | ○ | ✗ | modeled on class + slot + type (a type's in HTML only, until the OWL declares types); HTML "Mappings" row; RDF `skos:*Match` (round-trips: OWL reader reads them back); graph/Rust/postgres ignore |
| `deprecated` | ● | ● | — | ● | — | ✗ | modeled on schema/class/slot/enum/type; HTML "Deprecated" badge + note; `owl:deprecated true` on class/slot IRI (round-trips as a boolean — OWL reader reads it back into the flag; the note text is RDF-lossy); graph/Rust/postgres ignore |
| `aliases` `see_also` | ● | ● | — | ● | — | ✗ | modeled on schema/class/slot/enum/type; HTML "Aliases" row + "See also" CURIE-expanded links; RDF `skos:altLabel` + `rdfs:seeAlso` on class/slot IRI (round-trips: OWL reader reads them back); graph/Rust/postgres ignore |
| `examples` | ● | ● | — | n/a | — | ✗ | modeled on schema/class/slot/enum/type; HTML "Examples" section listing each `value`, or `object` as YAML, + optional `description`; no standard RDF predicate; graph/Rust/postgres ignore |
| `comments` `notes` `todos` `in_subset` `rank` `status` `keywords` `categories` `created_by` `modified_by` `source` `structured_aliases` `alt_descriptions` `contributors` `created_on` `last_updated_on` … | ✗ | — | — | — | — | — | not modeled (except `contributors`/`created`/`modified` on schema, RDF-only — see below). Editorial/provenance long tail; biggest doc-completeness gap |

---

## SchemaDefinition

| Metaslot | IR | HTML | Graph | RDF | Rust | Postgres | Notes |
|---|:--:|:--:|:--:|:--:|:--:|:--:|---|
| `name` | ● | ● | ● | ◐ | ● | ✗ | sidebar/title; node label; codegen comment |
| `id` | ● | ● | — | ● | ✗ | ✗ | metadata card IRI; ontology IRI subject; `owl:versionIRI` base |
| `title` | ● | ● | ● | ● | ✗ | ✗ | |
| `description` | ● | ● | — | ● | ✗ | ✗ | `rdfs:comment` on ontology |
| `version` | ● | ● | — | ● | ● | ✗ | `owl:versionInfo`; codegen comment |
| `license` | ● | ○ | — | ● | ✗ | ✗ | **RDF-only** (`dcterms:license`); HTML drops it |
| `contributors` | ● | ○ | — | ● | ✗ | ✗ | **RDF-only** (`dcterms:creator`); HTML drops it |
| `created` `modified` | ● | ○ | — | ● | ✗ | ✗ | **RDF-only** (`dcterms:created`/`modified`); HTML drops them |
| `prefixes` | ● | ● | ◐ | ● | ✗ | ✗ | namespace table; CURIE expansion; `@prefix` |
| `default_prefix` | ● | ● | ◐ | ◐ | ✗ | ✗ | bare-name CURIE resolution; an element an import defines without a URI keeps its own file's default-prefix IRI, as `gen-owl` mints it for the unmerged schema. **Divergence:** a schema with no `default_prefix` mints `{id}#{name}` where linkml-runtime mints under its `id` (with `/` appended unless it ends in `/` or `#`), and an import with no `default_prefix` mints under the root's |
| `default_range` | ● | ● | ● | ● | ● | ●◨ | materialized into rangeless slot definitions at load, from the root schema's default wherever the slot is declared (an import's own `default_range` is ignored, as linkml-runtime ignores it), so every writer and the validator see a populated range; an unresolvable default is a dangling-reference warning |
| `imports` | ● | ◐ | ◐ | ◐ | ◐ | ✗ | local file imports resolved + merged at load time (every writer sees one schema); CURIE/remote/builtin imports + provenance rendering still pending |
| `classes` `slots` `enums` `types` | ● | ● | ● | ● | ● | ●◨ | the indexes the writers walk; Postgres walks `classes`/`enums` ([feature 24 slice 1](features/24-postgres-ddl-writer.md) ✅, syntax-verified via `pg_query` — [feature 28 slice 1](features/28-postgres-ddl-writer-output-verification.md) ✅); `slots`/`types` not applicable (no top-level slot or type table) |
| `subsets` `settings` `bindings` `emit_prefixes` `source_file` `metamodel_version` `generation_date` … | ✗ | — | — | — | — | — | not modeled |

---

## ClassDefinition

| Metaslot | IR | HTML | Graph | RDF | Rust | Postgres | Notes |
|---|:--:|:--:|:--:|:--:|:--:|:--:|---|
| `name` | ● | ● | ● | ● | ● | ●◨ | struct/trait name in codegen; Rust keyword names emitted as raw identifiers; Postgres table name ([feature 24 slice 1](features/24-postgres-ddl-writer.md) ✅, syntax-verified via `pg_query`) |
| `description` | ● | ● | ● | ● | ● | ✗ | not emitted as `COMMENT ON TABLE` |
| `is_a` | ● | ● | ● | ● | ● | ◐ | "Subclass of"; edge; `rdfs:subClassOf`; trait + impl; Postgres: a class using `is_a` is detected and skipped with a diagnostic, not silently dropped, but not yet projected to a table (deferred, [feature 24 slice 6](features/24-postgres-ddl-writer.md)) |
| `mixins` | ● | ● | ● | ● | ● | ●◨ | "Mixes in"; edges; per-mixin `rdfs:subClassOf`; supertraits; Postgres flattens mixin attributes into the mixing class's table, matching how Rust flattens them (feature 24 slice 1 ✅, syntax-verified) |
| `abstract` | ● | ● | ● | ○ | ● | ●◨ | badge; dashed node; Rust: always a trait, doc-commented as abstract, and a slot ranging over it takes the closed enum of its concrete descendants (no variant, so no value, while there are none); Postgres emits no table for an abstract class (deliberate — nothing to instantiate), verified via `pg_query` |
| `mixin` | ● | ● | ○ | ○ | ● | ●◨ | a class that holds no records of its own and lends its slots to the classes listing it under `mixins` (the row above covers that inheritance): "mixin" badge on the card; the graph neither dims the node nor marks its hover card, as it does for `abstract`; no RDF form; Rust: always a trait, doc-commented as a mixin, even before any class lists it, with the same closed enum for a slot ranging over it; Postgres: no table, its columns on each mixing class's table, and a class ranging over it (a mixing class included, when the mixin's own slot does) skipped with a diagnostic, as for `abstract` (verified via `pg_query`). SHACL keeps its shape and JSON Schema its definition, as for `abstract` and as `gen-shacl` and `gen-json-schema` do; `verify --data` accepts a record typed as a mixin, as `linkml-validate` does (`conformance/probe_mixin_flag.py`) |
| `slots` | ● | ● | ● | ● | ● | ●◨ | resolved effective set (HTML/graph/Rust/Postgres); the RDF family now declares a property per effective slot too (type/label/range + `rdfs:domain` from the owning class), so OWL and SHACL describe the same vocabulary |
| `attributes` | ● | ◐ | ● | ● | ● | ●◨ | folded into the resolved slot set (every writer, including the RDF family, shares the same resolver) — an inline attribute emits as an `owl:{Datatype,Object}Property` with its owning class as `rdfs:domain` |
| `slot_usage` | ● | ● | ● | ○ | ◐ | ◐ | scalar overrides + "refined here"; each field takes the first value set along LinkML's `class_ancestors` order (a class's mixins before its `is_a` parent), measured by `conformance/probe_mixin_merge.py`, `ifabsent` included, and a stated `false` for `required` or `multivalued` wins over a farther `true` (`conformance/probe_slot_usage_overrides.py`), while `designates_type`, `identifier`, and `key` can be set by a nearer `slot_usage` and not cleared; a subclass that relaxes `required` gets a shape with no `sh:minCount`, but its parent's shape, which targets the subclass's records through `rdfs:subClassOf`, keeps it, as `gen-shacl`'s does (the same probe), so SHACL validation with the OWL loaded rejects a record `verify` accepts; except `minimum_value` and `maximum_value`, which each take the tightest bound any of them states; induced per-class range computed in the resolver (slice 12.5), rendered on the class card (slice 19) and as per-class graph range edges (slice 22). Rust codegen still flattens scalar overrides only; Postgres shares the same resolver as Rust (scalar overrides flow through to column type/required) but has no dedicated test pinning this yet |
| `class_uri` | ● | ● | ● | ● | ✗ | ✗ | card IRI; node URI; subject IRI; not applicable to DDL |
| `subclass_of` (external) | ● | ● | ● | ● | ✗ | ✗ | "Subclass of (external)"; `rdfs:subClassOf <external>`; graph draws an edge to a muted/dashed shared external category node ([feature 35](features/35-external-groundings-in-graph.md) ✅), labelled by the cached upstream `rdfs:label` (CURIE fallback), classes sharing a grounding sharing one node |
| `*_mappings` (5) | ● | ● | ○ | ● | ○ | ✗ | see Common metadata |
| `rules` | ● | ● | ● | ✗ | ✗ | ●◨ | class-level conditional constraints: card renders each rule's title/description plus a "when … then …" sentence built from its pre/postcondition `slot_conditions` (`range`/`required`/cardinality/value bounds/`pattern`/`equals_string`/`equals_number`) ([feature 17 slice 1](features/17-class-validation-constructs.md) ✅). Graph surfaces rules directly ([feature 31](features/31-rule-visualization-in-the-schema-graph.md) ✅): every node a rule touches (a trigger or governed slot, or the class that declares it) wears a persistent amber ring (explained in the graph legend), and hovering a rule entry in any card highlights the rule's participant nodes (trigger/governed slots + owning class) with an amber ring; the node hover also reuses the rendered HTML card for the full Rules section. No dedicated edge — a rule's conditional, multi-slot, `any_of` structure isn't a binary relation. SHACL emits a conditional `sh:or ( [sh:not <pre>] <post> )` shape per rule ([feature 17 slice 4](features/17-class-validation-constructs.md) ✅, `oxigraph`-verified — see the SHACL writer bullet above), typing an `equals_number` `sh:hasValue` from the slot's range (an integer range gets an `xsd:integer` literal, not `xsd:double`) and projecting `value_presence` (`PRESENT`→`sh:minCount 1`, `ABSENT`→`sh:maxCount 0`) and both `any_of` forms (alternative slot values and alternative condition sets) as `sh:or` shapes, and skipping with a diagnostic any rule it still can't express — one-sided, a condition side with neither `slot_conditions` nor `any_of`, or a condition naming a slot the class lacks; Postgres emits a conditional `CONSTRAINT <table>_rule<n>_check CHECK (NOT (pre) OR (post))` per rule ([feature 24 slice 3](features/24-postgres-ddl-writer.md) ✅, syntax-verified via `pg_query`), skipping with a diagnostic any rule with no single-column CHECK form (one-sided, a `range`/cardinality condition, or a pattern/value bound on an array column). `verify --data` enforces rules natively too ([feature 34 slice 7](features/34-validate-instance-data.md) ✅): a record whose precondition holds must satisfy the postcondition, over the same facets SHACL projects (`equals_string`/`equals_number`, `value_presence`, `required`, both `any_of` forms) plus bounds, `pattern`, and cardinality inside a condition — so the single-tool check and the SHACL check agree on what a rule means; a `range:` inside a condition is a type assertion and is not evaluated. **Equals semantics, all projections:** `equals_string`/`equals_number` test membership (`sh:hasValue`'s at-least-one reading) — `verify` checks any-value-equals, SHACL's `sh:hasValue` is existential by definition, and Postgres emits `'v' = ANY(col)` on an array column — and an absent slot never satisfies an equals condition. One recorded divergence: SQL's three-valued logic lets a `CHECK` pass when the governed column is `NULL`, so a record whose postcondition slot is absent inserts into the generated database while `verify` and the shapes reject it — SQL `CHECK` cannot express "must be present" the way `sh:minCount`/`value_presence` can. Upstream note: linkml's own JSON-Schema generator has mapped `equals_string` to a per-item `const` (an all-values reading) in some paths; panschema's membership reading follows its SHACL projection, which is the semantics the rules feature was built against |
| `unique_keys` | ● | ● | ◐ | ✗ | ✗ | ●◨ | uniqueness constraints: card renders a "Unique keys" row per key with its slot tuple; each key slot is checked against the class's effective slot set and an unresolved slot warns at generate time ([feature 17 slice 2](features/17-class-validation-constructs.md) ✅). Graph is indirect — the class-node hover reuses the rendered HTML card, so the Unique keys row shows there too; no dedicated node/edge. No RDF/Rust projection (instance-data enforcement is the consumer's job); Postgres emits a table-level `CONSTRAINT <table>_<key>_key UNIQUE (...)` per key ([feature 24 slice 2](features/24-postgres-ddl-writer.md) ✅, syntax-verified via `pg_query`), dropping any key that names a slot the class lacks |
| `tree_root` | ● | ● | ● | ● | — | — | modeled on the IR ([feature 33](features/33-linkml-instance-reader.md)): marks the data-container class an instance-data file is a single instance of. Drives the JSON-Schema writer's document root `$ref` and is the entry point for the LinkML instance reader (`generate --instances data.yaml`), which walks the container into the first-class instance model and renders it as the HTML instance graph. `panschema verify --data` walks the same container to check each record against its class's constraints ([feature 34](features/34-validate-instance-data.md)). Feature 36 wires the resulting A-box through the outputs: RDF-family emission as `owl:NamedIndividual`s, an `instance-graph-json` document, the navigable HTML instance section with unified cards, and `publish` `[[instances]]` carriage — all sharing one IRI minting. Rust/Postgres don't surface it |
| `union_of` `defining_slots` `classification_rules` `disjoint_with` `class_expression` (`any_of`/`all_of`/`exactly_one_of`/`none_of`) | ✗ | — | — | — | — | — | not modeled, but no longer *silent*: `generate` warns on any unmodeled class key by default (`crate::diagnostics`, ignore-list starts empty) — so these and any not-yet-enumerated construct are reported. Class-level boolean expressions are the remaining high-value validation gap ([feature 17 slice 3](features/17-class-validation-constructs.md)) |

---

## SlotDefinition

The metaschema's largest class (~117 resolved metaslots). panschema models a
focused subset of the structural ones.

| Metaslot | IR | HTML | Graph | RDF | Rust | Postgres | Notes |
|---|:--:|:--:|:--:|:--:|:--:|:--:|---|
| `name` | ● | ● | ● | ● | ● | ●◨ | field name (snake_case) in codegen; Rust keyword names emitted as raw identifiers; Postgres column name ([feature 24 slice 1](features/24-postgres-ddl-writer.md) ✅, syntax-verified via `pg_query`) |
| `description` | ● | ● | ● | ● | ● | ✗ | not emitted as `COMMENT ON COLUMN` |
| `range` | ● | ● | ● | ● | ● | ●◨ | "Range" row; edge; `rdfs:range` (a scalar's XSD datatype or a class range's IRI; an **enum** range emits no `rdfs:range` — enums have no RDF form yet, so it's guarded rather than fabricating a nonexistent `xsd:{EnumName}`); field type; Postgres column type — scalar mapping, enum type, or FK to the target's primary key (feature 24 slice 1 ✅, syntax-verified) |
| `domain` | ● | ◐ | ● | ● | ○ | ◐ | HTML infers from class membership; `rdfs:domain`; Rust uses class-side `slots:`; Postgres likewise determines table membership via the shared resolver rather than modeling `domain` distinctly |
| `required` | ● | ● | ● | ○ | ● | ●◨ | characteristic badge; Rust frames a bare field rather than `Option<T>`, and Postgres emits `NOT NULL`, both from the *effective* lower bound so an explicit `minimum_cardinality ≥ 1` also drives it (feature 24 slice 1 ✅, syntax-verified). SHACL reconciles `required` and `minimum_cardinality` into a single `sh:minCount` (explicit cardinality wins) rather than emitting a contradictory pair. JSON Schema lets a slot that is not required be `null`, a type designator excepted, as `gen-json-schema` does (`conformance/probe_json_schema_null.py`), and generated Rust reads an optional list or dict field set to `null` as empty and an optional `ifabsent` field set to `null` as its default. A required list or dict gets no serde default and is a constructor parameter, so generated Rust refuses it left out or set to `null`, as LinkML's validator and runtime do, and accepts it empty, as the validator does (`conformance/probe_required_collections.py`); `gen-rust` defaults it to empty instead. For a list or dict, generated Rust reads `required` from the flag alone, as LinkML does: `minimum_cardinality` does not make one required, and `minimum_cardinality: 0` does not waive `required: true` |
| `multivalued` | ● | ● | ● | ○ | ● | ◐ | characteristic badge; `Vec<T>` framing, from the flag or a `maximum_cardinality` above one; Postgres emits an **array column** for a scalar or enum range (`text[]`, `integer[]`, enum arrays — [feature 24 slice 4](features/24-postgres-ddl-writer.md) ✅, syntax-verified), and a **linking table** for a multivalued class range — `<owner>_<slot>`, both sides `NOT NULL`, the pair as primary key, named for the slot so two slots onto one class stay distinct ([slice 5](features/24-postgres-ddl-writer.md) ✅, syntax-verified). A collection that owns its records (declaring `inlined` or `inlined_as_list` onto a class with an identifier) instead gives each part a **holder column**, `<owner table>_<owner key>`, a foreign key to the owner, `NOT NULL` when the part always has that one owner, as `gen-sqlddl` does (`conformance/probe_identifier_columns.py`; [slice 9](features/24-postgres-ddl-writer.md) ✅, applied to real Postgres in CI). A `pattern` or value bound on a multivalued slot is per-element and has no `CHECK` form over an array column, so it is dropped and reported rather than emitted. List **order is not preserved** in either form |
| `minimum_cardinality` `maximum_cardinality` | ● | ● | ● | ○ | ● | ◐ | `min..max` badge; effective-cardinality overlay, which the Rust writer frames a single value from (`minimum_cardinality: 1` bare, `0` an `Option` even over `required`); a list's bounds do not decide whether generated Rust requires it, since LinkML holds a list to its `minimum_cardinality` only where the record carries it (`conformance/probe_required_collections.py`), and a `Vec` does not enforce the bounds. Postgres projects `minimum_cardinality` indirectly — `min ≥ 1` folds into the column's `NOT NULL` via the shared effective-cardinality view; a `maximum_cardinality` above one is the multivalued case — an array column, or a linking table for a class range ([feature 24 slices 4-5](features/24-postgres-ddl-writer.md)) — and its exact value has no column form |
| `pattern` | ● | ● | ● | ○ | ○ | ●◨ | "Pattern" row (truncated + tooltip); not enforced in RDF/Rust; Postgres emits an inline `CHECK (col ~ 'pattern')` (single quotes escaped) on a `text` column, an identifier's primary key included; on any other column type it is dropped with a diagnostic ([feature 24 slice 2](features/24-postgres-ddl-writer.md) ✅, syntax-verified via `pg_query`) |
| `identifier` | ● | ● | ● | ○ | ● | ●◨ | characteristic badge; required without the `required` flag (bare Rust field that blocks `Default`, JSON Schema `required`, SHACL `sh:minCount 1`, `verify`), as linkml-runtime has it; Rust gives each identified class a transparent `<Class>Id` newtype, which its identifier field and every reference to it take; not surfaced in RDF; Postgres: the effective `identifier` slot becomes the primary key (feature 24 slice 1 ✅, syntax-verified) |
| `inverse` | ● | ● | ● | ● | ○ | ✗ | "Inverse of"; edge; `owl:inverseOf` |
| `slot_uri` | ● | ● | ● | ● | ✗ | ✗ | card IRI; node URI; subject IRI; the records' predicate and the shapes' `sh:path`, as `linkml-convert` and `gen-shacl` use it. A term outside the namespace of the slot's defining schema is declared in the OWL by its property type alone, and a term of RDF, RDFS, OWL, or XSD not at all ([feature 61](features/61-foreign-slot-terms-in-owl.md), `conformance/probe_foreign_slot_uris.py`); `gen-owl` declares the slot's native IRI instead |
| `definition_uri` (slot) | ● | ○ | ○ | ● | ○ | ✗ | the slot's native IRI, its underscored name in the file that defines it, as `get_uri(native=True)` gives it; pinned on an imported slot and attribute on load, written into the merged `linkml_schema`, and set by the OWL reader to the IRI of each property in the ontology's own namespace. Its namespace (the IRI less the slot's name, else up to its last `/` or `#`), else the schema's (its default prefix, or its `id` and `/` or `#`), decides whether the `slot_uri` is a borrowed term; one no prefix expands is reported and ignored |
| `any_of` | ● | ● | ● | ● | ● | ◐ | union on card; one range edge per member; `#[serde(untagged)]` enum; a union whose branches name only classes, or only enums, emits in RDF as an `owl:ObjectProperty` whose `rdfs:range` is a class expression over `owl:unionOf` of the members, and its values are IRIs (instance values at a union of classes ingest as references, [feature 34 slice 4b](features/34-validate-instance-data.md) ✅); any other union is an `owl:DatatypeProperty` whose values are literals, each written as the first range it meets, unless the slot's own range beside it is a class or an enum; a record inlined at a union that holds literals is still a node; SHACL writes the union as `sh:or`, one member per branch with its own facets, and `verify` takes a value one branch accepts (its range, facets, and own `any_of`), with a range beside the union binding as well unless it is the `default_range`, and a slot whose binding range is a class, or whose branches name only classes, holds references, a reference's class checked against that range (mixins included) and the value citing it, as written, against the identifier's kind and a union of other branches; a rule testing that value is skipped in SHACL ([feature 62](features/62-property-shapes-that-match-verify.md)); Postgres detects and skips a class with a polymorphic `any_of` slot (diagnostic) — no clean single mapping, deferred indefinitely ([feature 24 slice 7](features/24-postgres-ddl-writer.md)) |
| `*_mappings` (5) | ● | ● | ○ | ● | ○ | ✗ | see Common metadata |
| `symmetric` `asymmetric` `reflexive` `irreflexive` `transitive` | ● | ● | — | ● | — | — | OWL relationship characteristics: card badge + `owl:<Name>Property` axiom; round-trips (OWL reader reads the axioms back into the flags); not applicable to relational modeling |
| `ifabsent` | ● | ● | — | — | ● | ✗ | schema-encoded default; a class's `slot_usage` replaces the slot's, or supplies one, for that class and its subclasses (`conformance/probe_slot_usage_overrides.py`). Rust: the slot's range decides the field's type and how the text reads, whatever type the form names (`conformance/probe_ifabsent_ranges.py`), and an enum, string, number, or boolean range generates a non-`Option` field with `#[serde(default)]` + default fn; a list takes the value as its one element; an identifier, a key, a reference, a record, a union, a date or time, a computed form (`class_curie`, `bnode`), text the range cannot hold, and a form or quoted value with a parenthesis or that quote inside it take no default, and the field carries a `// WARNING:` comment saying so; a struct no field of which must be given gets an `impl Default` holding the declared values; the HTML "Default" row shows the value the same reading gives, text in quotes and a list in brackets, or the `ifabsent` as declared where it gives none; Postgres doesn't yet emit a column `DEFAULT` from it |
| `key` | ● | ○ | ○ | ○ | ● | ●◨ | identifies records within their container: the record-id slot for instance data (scoping per dataset — see feature 41), and in Postgres an ordinary `NOT NULL` column of a table keyed on a synthetic `uuid`, unique within the root holding its records: `UNIQUE NULLS NOT DISTINCT (<root>_<id>, <key>)` when one root with an identifier holds the class, the key alone when none does, and no table when two do ([feature 24 slice 8](features/24-postgres-ddl-writer.md)). Required without the `required` flag, as `identifier` is, so the card and the graph mark it required and Rust frames it bare; not yet surfaced as a key badge. A key beside an `identifier` is a plain `NOT NULL` column and the identifier keeps the primary key |
| `is_a` (slot) | ● | ● | — | ● | — | — | slot specialization: "Specializes" card line; `rdfs:subPropertyOf` (read back by the OWL reader for parents the ontology itself defines; several axioms project deterministically onto the single-valued field); `verify` enforces per-record value containment; a class using the child without the parent is warned; the parent chain's unset option/list metaslots (`range`, `description`, `pattern`, bounds, …) are inherited at load. **Divergences:** `required`, `multivalued`, and `designates_type` are not inherited, where LinkML's `induced_slot` inherits `required` and `multivalued`, so a child slot of a multivalued parent reads as single-valued at load, and instance data authoring it as an identifier-keyed dict is misread as one inline record; a `slot_usage`-declared `is_a` is class-scoped — enforced by `verify`, deliberately not emitted as a global RDF axiom |
| `designates_type` | ● | ○ | ○ | ○ | ● | ○ | read into the IR and consulted first when a **union** range must choose an inline record's member: every member's designator key is evaluated, a string value naming a member — or, on a key no member reads as plain data, exactly one key-owning member's `is_a` descendant, choosing that member and building as the named subclass — wins over the key-match heuristic (by name, IRI, or CURIE), and a conflict, a non-string value, or a value naming nothing on an all-designator key leaves the record a reported unusable entry, never a guess. Carried by `slot_usage` overrides (set-only, like the other boolean metaslots); **not** inherited through slot-level `is_a`, and lost when a child's `attributes:` redeclares a slot that carried it at the top level (the redeclaration replaces that base, though an ancestor's `slot_usage` still applies over it, as in LinkML). The canonical single-class use is modeled: a value naming a *subclass* of the declared range (by name, IRI, or CURIE, through the class's `is_a` chain) types the record as that subclass at load, while an unresolvable value leaves the declared range standing for `verify` to judge. `verify` checks agreement: a designator value that does not name the record's own class — or is not a string — is a violation. The Rust projection dispatches on it: designated unions and subclass enums get a generated deserializer that peeks the designator (the struct keeps its field), resolves every spelling the loader's matcher accepts (name, IRI, CURIEs, the default-prefix bare local name — pinned by an equivalence test), subclasses answering for their union member through `is_a` alone, and falls back to shape when the value is absent (or, on a subclass enum, unanswerable); an unanswerable or non-string union designator errors, as the loader refuses there. Such modules require `serde_json`, with documented limits: non-JSON data models degrade through the buffer (a YAML `NaN` reads as null); a subclassed union member carries its `<Name>Kind` enum, so subclass designations keep their fields, while designating an abstract parent or intermediate is refused — the projection cannot instantiate it. Serde's own tag machinery is deliberately not used — it would reject spellings the loader accepts. The absence check's `via` narrowing resolves through the same name-or-IRI matcher, the spelling expanded against the claiming schema. Every writer emits the slot as ordinary data |
| `subproperty_of` `singular_name` `recommended` `slot_group` `unit` `implicit_prefix` `readonly` `shared` `list_elements_unique`/`_ordered` | ✗ | — | — | — | — | — | not modeled. `subproperty_of` (an *external* `rdfs:subPropertyOf` target URI) would complement slot-level `is_a`, which covers the in-schema case |
| `minimum_value` `maximum_value` | ● | ● | — | ○ | — | ●◨ | numeric value bounds: `≥`/`≤` card badge (feature 14 slice 2); a class's `slot_usage` tightens either side for its records and never loosens it, as `induced_slot` does (measured by `conformance/probe_slot_usage_value_range.py`), which `verify`, JSON Schema, OpenAPI, SHACL, and Postgres read while the HTML badge shows the slot's own range; RDF `owl:withRestrictions` facet deferred (slice 2b); Postgres emits one inline `CHECK (col >= min AND col <= max)`, or just the set side, on a numeric column, an identifier's primary key included; on any other column type they are dropped with a diagnostic ([feature 24 slice 2](features/24-postgres-ddl-writer.md) ✅, syntax-verified via `pg_query`) |
| `equals_string` `equals_string_in` `equals_number` `equals_expression` `exact_cardinality` `has_member` `all_members` `structured_pattern` `range_expression` `all_of` `exactly_one_of` `none_of` `array` | ✗ | — | — | — | — | — | not modeled. Value/boolean-expression constraints (a validation-feature family) |

---

## EnumDefinition + PermissibleValue

The HTML **Enumerations** section ([feature 02 slice 18](features/02-core-ontology-documentation.md))
renders an enum card per enum; the graph hover reuses it.

| Metaslot | IR | HTML | Graph | RDF | Rust | Postgres | Notes |
|---|:--:|:--:|:--:|:--:|:--:|:--:|---|
| `EnumDefinition.name` | ● | ● | ● | ✗ | ● | ●◨ | `#enum-` card; node; Rust enum (keyword names → raw identifiers); Postgres `CREATE TYPE ... AS ENUM` name ([feature 24 slice 1](features/24-postgres-ddl-writer.md) ✅, syntax-verified via `pg_query`) |
| `EnumDefinition.description` | ● | ● | ● | ✗ | ● | ✗ | card; tooltip; doc-comment |
| `permissible_values` | ● | ● | ● | ● | ● | ●◨ | card list; graph hover; Rust variants (keyword names → raw identifiers). RDF emits the enum as an `owl:Class` closed by `owl:oneOf` over its values, each a labelled `owl:NamedIndividual` of that class (a value's `meaning:` CURIE supplies its IRI when given; otherwise it is `{enum IRI}#{key}` with the key percent-encoded, as gen-owl mints it, and `/` in place of the `#` when the enum IRI already has a fragment, since gen-owl's second `#` is not a valid IRI); an enum-ranged slot is therefore an `owl:ObjectProperty` over those individuals with the enum class as its `rdfs:range`, and an individual's enum-valued assertion names the value's IRI rather than a literal (a value the enum doesn't permit stays a literal and is reported by validation); the SHACL shape for an enum-ranged slot closes the value set with `sh:in` over those same value IRIs, so data carrying an unlisted value fails validation instead of passing unconstrained — a rule *condition* on such a slot is deliberately not closed this way, since the condition's own `sh:hasValue` would then be unsatisfiable; Postgres enum value list (feature 24 slice 1 ✅, syntax-verified) |
| `PermissibleValue.text` | ● | ● | ● | ✗ | ● | ●◨ | card; variant ident; Postgres enum value literal (feature 24 slice 1 ✅, syntax-verified) |
| `PermissibleValue.description` | ● | ● | ● | ✗ | ● | ✗ | |
| `PermissibleValue.meaning` | ● | ● | ● | ✗ | ○ | ✗ | CURIE-expanded hyperlink on the card + graph; Rust ignores |
| `enum_uri` | ● | ✗ | ✗ | ● | ✗ | ✗ | the enum's IRI in RDF and SHACL, CURIE-expanded; without one, LinkML's default `{default_prefix}:{camelcase(name)}`. The OWL reader records an enum's IRI here, so it round-trips |
| `code_set` `pv_formula` `include` `minus` `inherits` `reachable_from` `matches` `concepts` | ✗ | — | — | — | — | — | not modeled. Dynamic/derived enums |

---

## TypeDefinition

The HTML **Types** section ([feature 02 slice 18](features/02-core-ontology-documentation.md))
renders a type card per type; the graph hover reuses it. A custom type's
primitive is the one the nearest `base` up its `typeof` chain names,
whatever its `uri`, and where no type on the chain states one, the
built-in the chain ends at; a type whose `base` LinkML does not know,
and a root type with none, is a string, as LinkML's validator reads it,
and is reported. A slot ranged on
a custom type takes the type's datatype (the nearest `uri` up its
`typeof` chain that names an XSD datatype, else its primitive's) in
the SHACL shapes and the records' literals, and its nearest `pattern`,
`minimum_value`, and `maximum_value` (the slot's own first, each read on
its own) in `verify`, the shapes, and JSON Schema, all read through the
model ([feature 63](features/63-custom-types-in-rdf-and-verify.md)). A
`uri` outside XSD types no literal, where `linkml-convert` writes one. The
OWL declares each type an `rdfs:Datatype` at its `uri`, or at its
CamelCased name in its defining file (its `definition_uri`) where that
`uri` is a term of RDF, RDFS, OWL, or XSD, equal to that datatype
restricted by the type's nearest pattern (where the datatype is text, in
XSD's anchored form, and left out with a warning where XSD has no form
for it) and bounds (where it is a number), and ranges a slot on the type
there; the OWL reader reads it back as a type. A type whose IRI a class, an enum, or
another type mints is reported, and declared no datatype. The Postgres
writer takes only the base primitive, with no `CHECK` for the type's
pattern or bounds. A key on a
type that panschema does not model is reported, as one on a class is,
and fails `--strict`.

| Metaslot | IR | HTML | Graph | RDF | Rust | Postgres | Notes |
|---|:--:|:--:|:--:|:--:|:--:|:--:|---|
| `name` | ● | ● | ● | ● | ◐ | ✗ | `#type-` card; node; the datatype's `rdfs:label`, and its CamelCased IRI where the type has no `uri` of its own outside XSD |
| `description` | ● | ● | ● | ● | ○ | ✗ | card; tooltip; the datatype's `rdfs:comment` |
| `typeof` | ● | ● | ● | ● | ○ | ✗ | "Type of" row; `type_of` edge in graph; SHACL, the records, and the OWL datatype read the chain's base, datatype, and facets, each the nearest one, as `verify` does (`gen-owl` intersects a type with its parent) |
| `uri` | ● | ● | ● | ● | ○ | ✗ | card URI row; node URI; the nearest one up the chain that names an XSD datatype is a typed slot's `sh:datatype`, its records' literal datatype, and what its OWL datatype equals, and one outside XSD is neither; the type's own `uri` outside RDF, RDFS, OWL, and XSD is its OWL datatype's IRI (`gen-owl` declares a datatype at an XSD `uri` too); one no declared prefix expands draws `schema/unexpandable-uri` |
| `definition_uri` | ● | ○ | ○ | ● | ○ | ✗ | the type's IRI in the file that defines it, which LinkML's `get_uri(native=True)` gives: its OWL datatype's IRI where its `uri` is a built-in term or absent. An imported type's is pinned on load and written into the merged `linkml_schema`, and the OWL reader sets it where a datatype's `uri` names a narrower XSD datatype; LinkML's merge ignores it when comparing two declarations, and so does panschema's |
| `pattern` | ● | ● | ○ | ● | ○ | ✗ | card Pattern row; the nearest one binds a typed slot's text values in `verify` and its `sh:pattern`, unless the slot states its own, and restricts the OWL datatype by `xsd:pattern` where that datatype is text OWL 2 matches patterns against (a string or `xsd:anyURI`), translated to XSD's anchored form (`^9` as `9.*`; `gen-owl` writes it verbatim) and left out with a warning where XSD has no form for it |
| `minimum_value` `maximum_value` | ● | ● | ○ | ● | ○ | ✗ | card Bounds row; the nearest of each binds a typed slot's numbers in `verify`, its `sh:minInclusive`/`sh:maxInclusive`, JSON Schema's `minimum`/`maximum`, and the OWL datatype's `xsd:minInclusive`/`xsd:maxInclusive`, unless the slot states its own, which replaces the type's rather than tightening it (`conformance/probe_custom_types.py`; `gen-shacl` states neither) |
| `exact_mappings` `close_mappings` `related_mappings` `narrow_mappings` `broad_mappings` | ● | ● | ○ | ● | ✗ | ✗ | card Mappings row, as on a class card; SKOS mappings on the OWL datatype, as on a class |
| `base` | ● | ● | ○ | ● | ● | ● | card Base row; the primitive a type's values have (`str`, `int`, `Bool`, `XSDDate`, ..., matched in any case, with `integer`, `boolean`, `double`, and `decimal` read as LinkML's validator reads them), the nearest one up the `typeof` chain, which decides a typed slot's kind in `verify`, its JSON type, Rust field, and column, and its shape's and literals' datatype unless an XSD `uri` names another. A type whose `base` LinkML does not know, or a root type with none, is a string and draws `schema/type-without-base`, which `--strict` refuses (`conformance/probe_custom_types.py`). The pattern `base: NCName` implies in LinkML's validator is not applied |
| `repr` `type_uri` `union_of` | ✗ | — | — | — | — | — | not modeled, and reported as such |

---

## Priority gaps

Ordered by impact, with the slices already filed against each:

1. ~~**`slot_usage` induced ranges**~~ **(done).** Per-class range narrowing
   (`range ∩ any_of`, `maximum_cardinality: 0`) is computed by the resolver as
   an `InducedRange` view
   ([feature 12 slice 12.5](features/12-linkml-ir-resolver-services.md) ✅),
   rendered on the class card
   ([feature 02 slice 19](features/02-core-ontology-documentation.md) ✅), and
   drawn as per-class graph range edges
   ([feature 04 slice 22](features/04-schema-force-graph-visualization.md) ✅).
   Remaining tail: Rust codegen still applies only scalar `slot_usage`
   overrides, not the induced-range narrowing.
2. ~~**Enum + Type HTML sections**~~ **(done).** Enumerations and Types now
   render as doc-body card sections, and the graph hover reuses them
   ([feature 02 slice 18](features/02-core-ontology-documentation.md) ✅) —
   every node kind the graph draws has a matching HTML card.
3. **Schema metadata in HTML** (`license`, `contributors`, `created`,
   `modified` render in RDF but not the doc body). Unfiled — a "Schema info"
   card would close it.
4. **Validation-feature families** (mostly not modeled): slot value bounds
   `minimum_value` / `maximum_value` are modeled + rendered as card badges
   ([feature 14 slice 2](features/14-slot-constraints.md) ✅; their RDF
   `owl:withRestrictions` facet is deferred, slice 2b). Class `rules` and
   `unique_keys` are modeled, rendered, and projected to the constraint
   writers ([feature 17](features/17-class-validation-constructs.md) slices
   1, 2, 4 ✅): `rules` become Postgres conditional `CHECK`s and SHACL
   conditional shapes, `unique_keys` become Postgres `UNIQUE` constraints;
   a format that projects neither warns of the gap, and a `unique_keys`
   slot the class lacks warns at generate time. Cross-instance `unique_keys`
   in SHACL (needs SPARQL) is still to come. Still not
   modeled: `equals_string_in` / `equals_expression` / other slot-condition
   equality forms beyond `equals_string` / `equals_number`, and class-level
   boolean expressions (`all_of` / `exactly_one_of` / `none_of`, slice 3).
   Route to [feature 17](features/17-class-validation-constructs.md)
   (class-level) / [feature 07](features/07-schema-validation.md)
   (structural validation).
5. **Editorial/provenance metadata** (not modeled): `comments`,
   `in_subset`. Documentation completeness; low individual cost, high
   collective coverage. (`aliases`, `see_also`, `deprecated`, and
   `examples` are now modeled — see Common metadata; the first three also
   round-trip through RDF.)
6. ~~**Property characteristics**~~ **(mostly done).** The five OWL
   relationship characteristics — `symmetric`, `asymmetric`, `reflexive`,
   `irreflexive`, `transitive` — are modeled and emit `owl:<Name>Property`
   axioms + card badges ([feature 14 slice 1](features/14-slot-constraints.md) ✅).
   Remaining tail: `subproperty_of` (an external `rdfs:subPropertyOf`
   target URI; slot-level `is_a` covers the in-schema case).
7. **Dynamic enums / imports resolution**: `reachable_from`, `code_set`;
   `imports` of local files now resolve + merge at load time, so a schema
   split across files renders as one. CURIE/remote/builtin (`linkml:*`)
   imports and import provenance in the rendered docs are still pending.
8. **Subsets** (not modeled): `subsets` on the schema + `in_subset` per
   element would enable subset-scoped documentation (render only the terms in
   a named profile). Self-contained, additive.

The structural answer to columns **IR** drifting from the spec is
[feature 08](features/08-bootstrap-linkml-ir.md) — generate the IR from the
metaschema so every field is modeled by construction. It does not fill the
render columns; those stay per-writer work tracked here.

## Spec-conformance findings (audited 2026-08-04)

Checked against the LinkML metamodel docs (tree_root, slots, inlining,
URIs-and-mappings), not against this file's own claims. Ranked by impact.

1. ~~**T-box fallback IRIs diverge from LinkML's rule.**~~ **Resolved
   2026-08-04:** the fallback now expands `{default_prefix}:{Name}` exactly
   as linkml-runtime does, unified across every site that names a class or
   slot; the fragment form survives only for schemas with no usable
   `default_prefix`. The name's casing was missed until 2026-10-31: LinkML
   spells a class or enum `camelcase(name)` and a slot `underscore(name)`
   (`item_status` → `ItemStatus`, `has owner` → `has_owner`), which
   panschema now does too, as measured by
   `conformance/probe_permissible_value_iri.py`. Original finding: When `class_uri` /
   `slot_uri` is absent, LinkML mints `{default_prefix}:{Name}` — e.g.
   `https://example.org/estate/Provider`. panschema mints
   `{schema.id}#{Name}` — `https://example.org/estate#Provider`
   (`class_iri_string` / `slot_iri_string` / `enum_iri_string`). Every
   element without an explicit URI therefore gets a *different IRI* than
   linkml-runtime or gen-owl would produce for the same schema, so
   cross-tool RDF joins fail silently. panschema is also internally split:
   **instance** ids already expand via `default_prefix` (conforming), so the
   A-box follows the spec while the T-box does not. Aligning is a breaking
   change to every consumer's emitted IRIs — the cheapest moment is before
   v0.3.0, while nothing published depends on the fragment form.

2. ~~**`identifier` means globally unique; the container-scoped construct is
   `key`.**~~ **Resolved 2026-08-04:** `key` is modeled, identifies records,
   and is what per-dataset scoping keys on; `identifier` recovered its
   global meaning — an identifier-carrying record mints unscoped in the
   schema namespace, the same individual wherever it appears. Original
   finding: The metamodel: an identifier value cannot recur *anywhere*; a
   `key` value must be unique only within its container. Per-dataset scoping
   deliberately gives `identifier` key-like semantics (unique per dataset,
   scope from the root's IRI) because consumers' data reuses generic ids
   across datasets. Under strict LinkML that data is non-conforming and the
   idiomatic modeling is `key` — which panschema does not model. Recorded as
   a **deliberate deviation**; modeling `key` would let spec-conscious
   authors express the same thing idiomatically, with `identifier` keeping
   its global meaning.

3. ~~**More than one `tree_root` deviates from a metamodel "should".**~~
   **Addressed 2026-08-04:** loading a multi-root schema now warns once,
   naming the roots and the metamodel's recommendation; deliberately not an
   error and not promoted by `--strict`. The interop caveat stands.
   Original finding: The
   spec: "each schema should have at most one tree root." Per-dataset root
   selection intentionally supports several, because a separate reference
   schema would duplicate or import the model's hub classes. Advisory, not
   normative — but upstream LinkML tooling may warn on or mishandle a
   two-root schema, so a consumer round-tripping through linkml-runtime
   should expect friction there.

4. ~~**Inlining is inferred from data shape; the spec's flags are not
   modeled.**~~ **Addressed 2026-08-04 and 2026-10-09:** `inlined`/`inlined_as_list`
   are modeled (tri-state, as declared), the SimpleDict form is read —
   a scalar dict entry expands into the class's one non-identifying slot,
   closing the silent-data-loss hole — and `verify` enforces the one
   direction the reference validator is strict about that data in the
   wild gets wrong: a record authored inline at a slot that declares
   references (identifier-bearing range, neither flag) is a violation
   naming the slot. Measured against `linkml.validator`
   (`conformance/probe_inlining.py`): a class with no identifier, or with
   only a `key`, is always inlined, so slots ranged on those are never
   flagged; a union mixing the two kinds is left alone. The other
   direction holds too: a slot that declares `inlined` or
   `inlined_as_list` takes no scalar in place of a record, an id string
   included, as LinkML refuses one (`conformance/probe_scalar_citations.py`).
   A union of classes follows the declaration as one class does. LinkML
   1.12 reads every branch of a union as a reference whatever the slot
   declares, taking an id or an integer and refusing a record written
   inline; its `main` branch (`102c12fb7`, unreleased) reads an inlined
   union as panschema does, so this divergence closes when the pin moves
   past that release. **Still lenient, deliberately:** reading stays
   shape-inferred, so records authored inline load either way; a string
   at a slot ranged on a class with only a `key`, or with no identifier,
   that declares no inlining is read as a citation, where LinkML refuses
   it;
   and the list-versus-dict spelling
   (`inlined_as_list`) is not enforced. The reference direction is tied
   to how references to key-only classes should work and waits on a
   consumer settling that.
   The JSON Schema and OpenAPI writers follow the declarations exactly
   (see the writer list above), so their contract is stricter than the
   reader: a document they describe validates as `linkml.validator`
   validates it, measured over the probe's grid.
   Original finding: LinkML: a class-ranged slot whose range has no identifier is
   *always* inlined; with one, it defaults to a reference unless `inlined:
   true`; `inlined_as_list` selects list vs identifier-keyed dict; and a
   one-extra-slot class may serialize as a **SimpleDict**
   (`{key: primary_value}`). panschema reads list and keyed-dict forms by
   shape, does not consult `inlined`/`inlined_as_list`, and does not read
   the SimpleDict form at all — a conforming LinkML file using it would
   lose those records. Reading permissively is defensible; not reading
   SimpleDict is a gap.

5. ~~**A record with no identifier was given one.**~~ **Resolved
   2026-11-17:** a record whose class declares neither an `identifier` nor
   a `key`, or that omits the value, has no IRI. The RDF writers emit it as
   a blank node typed by its class, with no `owl:NamedIndividual` and no
   `rdfs:label`, as `linkml-convert` does
   (`conformance/probe_anonymous_records.py`); the HTML card and the graph
   node carry no IRI; two such records are never one record; and a finding
   names it by its place in the data (`p1.stamps[0]`, entries counted from
   0 as the reference validator's paths count them). A dict spelling of
   such records, which the reference validator rejects, loads the records
   and `verify` reports each key, since the class has no identifier for it
   to be. **Still lenient:** an authored string that spells a record's
   place resolves to that record. Original finding: such a record was
   named by a slot called `name`, `label` or `title`, or else
   `<Class>-<n>` by its count in the file, and minted as a named individual
   at that name in the schema's namespace. The first such record of every
   dataset shared one IRI, so two datasets merged them in a combined graph,
   and two records sharing a `name` were a "duplicate identifier" with the
   second dropped.

Confirmed conforming, for the record: declared `class_uri`/`slot_uri` are
honored and CURIE-expanded; bare instance ids resolve via `default_prefix`
and CURIE ids via declared prefixes, exactly the documented identifier
behavior; and the guidance that identifiers be `uriorcurie`-shaped is what
the shared-dataset CURIE convention leans on.

## Maintaining this matrix

Regenerate by diffing the IR ([linkml.rs](../panschema/src/linkml.rs))
against the upstream metaschema (`linkml/linkml-model`,
`linkml_model/model/schema/meta.yaml`) and re-walking each writer. The render
columns shift whenever a writer learns a new field; update the relevant row in
the same change.

The **V&V square** (■/◨) is being introduced incrementally, starting
with the Postgres column ([features 24](features/24-postgres-ddl-writer.md)
and [28](features/28-postgres-ddl-writer-output-verification.md) landed
together, so its cells could be marked honestly from day one). Extend it
to HTML/Graph/RDF/Rust only once each is actually audited against its own
V&V doc ([25](features/25-rust-writer-output-verification.md)–[27](features/27-rdf-owl-family-output-verification.md)) —
don't backfill a square from assumption. When a writer gains a new V&V
tier (e.g. Postgres's `testcontainers` apply test, feature 28 slice 2),
upgrade ◨ to ■ for the cells that tier actually covers, in the same
change that adds the tier.
