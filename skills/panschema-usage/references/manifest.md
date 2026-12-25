# `panschema.toml` — the consumer manifest

Drives `panschema generate` when run with **no `--schema`**. Discovered
cargo-style by walking up from the current directory.

> Every table is `deny_unknown_fields`. A misspelled key is a **hard parse
> error**, not a silently ignored line.

## The one thing that trips everyone

`[generate.<name>]` only runs if there is a **matching `[schemas.<name>>]`**.
The generate loop iterates the *schemas* table; a `[generate]` block with no
counterpart prints `no [generate.<name>] block; skipping` for the schemas it
does know, produces nothing, and **exits 0**. A silent no-op, not an error.

## A complete, working manifest

This exact example is extracted from this file and executed by panschema's
test suite, so it cannot rot.

```toml
[schemas.demo]
path = "."

[generate.demo]
ttl = "out/demo.ttl"
json_schema = "out/demo.schema.json"
```

Run `panschema generate` from the directory holding this file.

## `[schemas.<name>]` — where a schema comes from

Exactly one of two forms. **`path` and `source` are different fields.**

| Form | Keys | Meaning |
|---|---|---|
| Local package | `path = "./pkg"` | a directory containing `panschema-publish.toml`, resolved relative to the manifest |
| Remote package | `source = "github:owner/repo"` + `version = "1.2.3"` | `version` is required; matches the git tag modulo a leading `v` |

- `source` is the **remote** field and understands `github:` only. There is
  no `path:` protocol — `source = "path:."` fails with "unrecognized source
  protocol." Use the `path` field instead.
- **A repo can generate from its own package**: `path = "."` when
  `panschema-publish.toml` sits at the repo root. This is the normal way to
  emit non-HTML artifacts for your own schema.
- `panschema.lock` records pins only — `github:` sources at a version. A
  `path:` source (that self-reference, or a sibling checkout) is the working
  tree: `fetch` resolves it, so a broken package still fails, but does not
  record it, and `fetch --check` never compares it, so editing it is not
  drift. A manifest with no pins needs no lockfile and passes `fetch
  --check`. To catch a schema edited without regenerating its outputs, use
  `generate --check`; `generate` never consults the lockfile either way.

## `[generate.<name>]` — what to emit

Every key is optional; an absent key means that writer does not run. Paths
are manifest-relative.

| Key | Output |
|---|---|
| `html` | **A directory** — the docs site, plus the viz assets |
| `instances` | Array of LinkML instance-data files (A-boxes). Declaration order drives the in-page selector |
| `datasets` | Array of dataset **names** a dependency publishes — each an `[[instances]]` `name` in that package's `panschema-publish.toml`, resolved wherever the dependency resolved to. Write these instead of pathing into a dependency's checkout, which a `github:` source has no stable path into. They render after the `instances` paths. They join the entry's declared set, so `verify` and `resolve_against` see them too. A name the package doesn't publish fails listing the ones it does. A bare name resolves against this entry's own dependency; `<dep>:<name>` names the package that publishes it, for a dataset one package ships against another's schema (a benchmark written in the grader's schema but shipped with the ontology it grades). Either way the dataset must conform to *this* block's schema — the publish entry's `schema`, or the publishing package's own when it names none — so one that doesn't is refused, naming the block it belongs under |
| `html_graph_aspect` | `"W:H"`, default `16:8`. Only meaningful with `html` |
| `html_default_layout` | Layout name; see the formats reference |
| `html_page_layout` | `"schema-first"` (default) or `"instances-first"` — which half of the page leads |
| `html_schema_sections` | `false` omits the schema graph and class/slot/enum/type cards (metadata + namespaces stay); default `true` |
| `rust` | Rust structs/enums |
| `rust_time` | Time crate for generated temporal fields: `"chrono"` (default) or `"jiff"`. Wire format (RFC 3339 / ISO 8601 strings) is identical either way; pick the crate the consuming workspace already carries. Only meaningful beside `rust` |
| `postgres` | Postgres DDL — **the key is `postgres`, there is no `sql`** |
| `shacl` | SHACL shapes graph |
| `json_schema` | JSON Schema — **underscore**, though the CLI flag is `--format json-schema` |
| `openapi` | OpenAPI 3.1 `components/schemas`, and `paths` when the entry has `operations` |
| `operations` | **A table**, only beside `openapi`: the service the document describes. See below |
| `ttl` | OWL/Turtle |
| `jsonld` | JSON-LD |
| `rdfxml` | RDF/XML |
| `ntriples` | N-Triples |
| `graph-json` | Schema graph wire format — **hyphen** |
| `instance-graph-json` | A-box graph wire format — **hyphen** |
| `linkml_schema` | The entry's schema as **one LinkML YAML file**, its local and cross-package imports merged, that loads standalone. The root's definitions and prefix bindings win; an imported element without a URI is written with the IRI its own file gives it; `linkml:` imports stay imports. Constructs the IR does not model (`comments`, `subsets`) survive. Every file merged must be LinkML YAML, and two imports defining one name differently are refused |
| `linkml_data` | Each dataset the entry ships (its `instances` paths and named `datasets`), as a **byte copy** of the file its package publishes, so a consumer's fixtures change only when the producer's data does. Every file must be a dataset some package declares. A path holding several datasets must contain `{dataset}` (`linkml_data = "fixtures/{dataset}.yaml"`), and is refused otherwise, naming them |
| `migrations` | **A directory** of versioned migration files. Written by `panschema migrate`, *not* by `generate` |

Note the naming is not uniform: `json_schema` and `html_graph_aspect` use
underscores, `graph-json` and `instance-graph-json` use hyphens. With
`deny_unknown_fields`, guessing wrong is a parse error.

**One file per dataset.** `ttl`, `jsonld`, `rdfxml`, `ntriples` and
`instance-graph-json` each hold one instance graph, so an entry with several
datasets fails on them, unless the path contains `{dataset}`
(`ttl = "site/{dataset}.ttl"`). Then each dataset is written to its own file,
named by its `[[instances]]` name, holding only its records and its own
`dcat:Dataset` node, and `generate --check` compares each file. Every file
in the entry must be a dataset some package declares, and two datasets that
would write one path are refused. `linkml_data` takes `{dataset}` the same
way. On any other key it is a parse error, and `--output` with `{dataset}`
outside a manifest is refused.

**The dataset node.** When the data file is a dataset some package declares
in `[[instances]]`, the RDF outputs carry one `dcat:Dataset` blank node: the
`[[instances]]` name as `dcterms:identifier`, the declaring package's
`[schema] version` as `dcat:version`, and the schema's `id` as
`dcterms:conformsTo`. A tool handed the file alone reads which dataset it
holds from there. A file no package declares gets no node.

`migrations` is the odd one out in a second way. Every other key names an
output regenerated from scratch on each run, so `generate` owns it. A
migration directory is append-only — a runner checksums each file it has
applied and aborts when the bytes change — so `generate` never writes there.
Run `panschema migrate` to add to it.

### `[generate.<name>.operations]` — a service's paths

```toml
[generate.depot]
openapi = "api/openapi.json"

[generate.depot.operations.roots.Depot]
prefix = "/v2"
```

Each key under `roots` is a `tree_root` class; a root left out of it has
the prefix `""`. Every class with an identifier that a root holds inline in
a multivalued slot gets a list at
`<prefix>/<slot>` and read, put, and delete at `<prefix>/<slot>/{id}`.
`prefix` is `""`, or a path that begins with `/` and does not end
with one. `generate` warns with the reason for each held class that gets no
paths (no identifier, abstract, held in two places), for identified records
that another record holds rather than a root, and for a schema with no
`tree_root` class. It refuses the entry
when two classes would share a URL or a schema class has the name of a
component the document adds, such as `ShipmentInput`.

Mark what the server fills in on the schema's slots, so that no client can
send it:

```yaml
revision: {range: integer, annotations: {server_assigned: revision}}
created_at: {range: datetime, annotations: {server_assigned: created_at}}
updated_at: {range: datetime, annotations: {server_assigned: updated_at}}
```

Such a slot is `readOnly` in the record and absent from the request's
component. A class with a `revision` slot also gets an `ETag`, and a stale
`If-Match` answers `412` with the current record.

## `[check.<name>]` — what gets verified

Verification policy, deliberately separate from `[generate.<name>]`: checking
never requires declaring an output, and the policy survives deleting a
generate block. **Bare `panschema verify`** (no flags) reads the manifest
and runs everything here plus instance conformance for every declared
dataset, writing nothing — findings warn, `--strict` fails on them.
`verify --entry <name> --data <file>` runs the same checks for one entry
with the named files in place of its datasets, so a fixture is checked
against the siblings without a copy of the manifest. Pass `--strict` there
too: without it a failing claim warns and exits 0.
`generate --strict` also refuses to ship what these checks reject for the
entries it generates, and bare `verify --strict` additionally promotes
the schema-level diagnostics `generate --strict` refuses (untyped slots,
types with no `base` LinkML knows, dangling schema references), so the check verb covers what the build verb
would reject. A `[check.<name>]` naming no `[schemas]` entry is a
configuration error in every manifest-driven command, not a silent no-op.

| Key | Meaning |
|---|---|
| `instances` | Datasets to check, **unioned** with the `[generate.<name>]` entry's list — this can add datasets but never hide the ones `generate` ships. What it adds is checked by `verify` and by `generate` alike (warned, refused under `--strict`) but never shipped: no writer receives it, so a check-only dataset can sit beside a single-graph `ttl` target and stays off the published page |
| `resolve_against` | An **array** of sibling entries whose datasets this entry's external references must resolve into (e.g. `resolve_against = ["catalog"]`). Only references landing in a namespace a listed sibling owns are checked — outside vocabularies stay unchecked, so one schema.org IRI can't fail the run. Each checked reference must equal an IRI the sibling's datasets mint under the sibling's own rules — a `key`-scoped record mints beneath its dataset root, so `namespace + bare id` guesses miss. Unresolved references warn; `--strict` fails on them. Naming the entry itself, or a name with no `[schemas]` entry, is an error |
| *(absence claims)* | There is no manifest key: the **schema** marks the claiming slot with an `asserts_absence` annotation (`annotations: {asserts_absence: {value: {via_slot: connecting_class}}}`, or `value: null` for a bare assertion), and claims are verified whenever `resolve_against` is set. A record listing anchors under a marked slot (references or IRI scalars) claims no single sibling record references them all — a single anchor claims no record references it at all ("references" = authored object-reference edges, not scalar IRI citations); `via_slot` (optional) names a slot whose value — a class IRI, CURIE or absolute — narrows the claim to joining records of that class or an `is_a` descendant of it. With `via_slot`, `narrowed_by: {values_slot: <slot>, slot_slot: <slot>, value_slot: <slot>}` narrows it further by the joining record's own values: each entry at `values_slot` on the claiming record names a slot of the connecting class and a value, and a record joins only if it carries every one, read by the slot's range as a value claim's value is (an unset slot carries nothing). A listed slot that neither the connecting class nor an `is_a` descendant carries fails the claim (`absence-claim/slot-not-carried`); a value the range cannot read, an entry with no single slot or value, or values listed with no connecting class leave it uncheckable. Holding is not joining at any depth: a container's collection slots and inlined children are containment, not citation (restating an already-declared record inline is a citation). A claim the check can't evaluate — a null or malformed anchor or via value, several via values, anchors collapsing to fewer distinct IRIs than authored, an anchor no sibling mints, a via naming no sibling class — is reported uncheckable, never as holding. Contradicted and uncheckable claims warn; `--strict` fails. Declaration scope follows LinkML: a top-level slot declaration binds every carrying class; an attribute's binds its class and the classes inheriting it (`is_a` or mixin); `slot_usage` overrides. Declaration defects (unknown fields, a non-string or uncarried `via_slot`, an annotated slot no class carries, `narrowed_by` without `via_slot`, a malformed `narrowed_by`, a `values_slot` the carrying class does not carry or that is not class-ranged, a `slot_slot` or `value_slot` its entry class does not carry) are load warnings that `--strict` refuses, and a schema declaring claims with no `resolve_against` gets a note that nothing verifies them. LinkML-YAML schemas only: a Turtle-authored schema cannot express the annotation until the RDF projection round-trips it |
| *(anchor expansion)* | Also schema-declared, no manifest key: a slot annotated `expand_against: <slot>` reads its scheme-less values as the named slot's value on the same record concatenated with the bare value (`target_schema: https://ns/` + `cabernet` → `https://ns/cabernet`); the base resolves on the record itself or, when absent there, on the nearest containing record — a benchmark states its target once above its questions. Values carrying a `:` — absolute IRIs, CURIEs — stay as authored, so out-of-namespace anchors remain expressible. Scope and overrides follow the absence declarations, except that a class's own declaration governs that class alone, not its subclasses. A record supplying no single string base keeps its bare values and gets a verification finding. A class-ranged slot's declaration binds when no local record of its range class (or its `is_a` family) can exist: every ranging site is itself declared external and the family holds no `tree_root`; bare values then read as external references, and the base must form an absolute IRI (a relative base is a per-record finding). Otherwise — and for a self-referential base, an uncarried base, or a non-string value — the declaration is a load warning and does not expand |
| *(version pins)* | Also schema-declared, no manifest key: a slot annotated `records_version_of` (value `{sibling_slot: <slot>}`) holds the package version a record was written against, and `sibling_slot` names the slot whose value says which `resolve_against` sibling — by entry key, published name, its schema's `id` IRI, or a dataset name its publish manifest lists. The check compares it with the version the sibling resolved to: a mismatch warns per record and fails `--strict`; a pin it cannot evaluate (no single string version, an unknown sibling) is reported uncheckable, never as agreeing; versions match when they name the same semver release (`v` prefix allowed, build metadata ignored) |
| *(value claims)* | Also schema-declared, no manifest key: a class-ranged slot annotated `asserts_value` (value `{record_slot: <slot>, slot_slot: <slot>, value_slot: <slot>, among: <slot>}`, `among` optional) makes each of its entries a claim that the sibling record named at `record_slot` carries the value at `value_slot` at the slot named at `slot_slot` (a slot name of the sibling's schema). The value is written as a string and read by that slot's range: an enum's permissible value, a number by numeric equality (`"0.9"` equals `0.9`), a class reference as the IRI the sibling mints for a bare id, read in the dataset that holds the claimed record (a value with a `:` expands against the claiming schema), a `uri`/`uriorcurie` value as the IRI it expands to (a scheme neither schema declares as a prefix, such as `mailto:`, compares as written), an integer exactly, a `decimal` through a float, anything else (a date or time included) by string equality, so write it as the sibling's data does; at a multivalued slot the value must be among the record's values. With `among`, the claimed record must also be among the containing record's values at that slot or at a slot specializing it through `is_a`; that part needs no sibling, so per-file `verify` and an entry naming no `resolve_against` sibling fail a claim outside `among` too (`value-claim/not-among`), and count only the rest as unchecked. A claim fails, warning per entry and failing `--strict`, when the record carries a different value, carries none at the slot, or its class does not carry the slot, or when the record is not among `among`; a record several sibling datasets mint must agree in each. A claim it cannot evaluate (no single record, slot, or value, a value written unquoted as a number, a record no sibling mints or that its sibling defines more than once, a value the range cannot read, a prefix the claiming schema does not declare, an `any_of` range) is reported uncheckable, never as holding. Declaration defects (not a mapping, a missing, non-string, or unknown field, a slot that is not class-ranged, a named slot its entry class or container does not carry, judged by the classes that can have records) are load warnings that `--strict` refuses |
| *(empty claims)* | Also schema-declared, no manifest key: a class-ranged slot annotated `asserts_empty` (value `{record_slot: <slot>, slot_slot: <slot>, among: <slot>}`, `among` optional) makes each of its entries a claim that the sibling record named at `record_slot` carries no value at the slot named at `slot_slot` (unset, null, or an empty list at a multivalued slot). The record and `among` are read as a value claim reads them. A claim fails, warning per entry and failing `--strict`, when the record carries a value there (each value is named), when its class does not carry the slot (a misspelled slot would otherwise always be empty), or when the record is not among `among`, which is checked without a sibling as a value claim's is. A claim it cannot evaluate (no single record or slot, a record no sibling mints or that its sibling defines more than once, a list at a single-valued slot) is reported uncheckable, never as holding. Declaration defects are those of a value claim, `value_slot` being an unknown field here, plus a slot that also carries `asserts_value` |
| *(count bounds)* | Also schema-declared, no manifest key, and checked per file with no sibling: an integer slot annotated `bounds_count_of` (value `{counted_slot: <slot>}`) says a record's value there is the most distinct values `counted_slot` may hold on that record or any record it holds inline, at any depth; values at slots specializing `counted_slot` through `is_a` count with it, and a value repeated counts once. The bound comes from the nearest record that sets the slot: the record itself, then each record holding it, outward, so a benchmark can state one budget above its questions and a question can state its own. A value that is not an integer, or that falls outside the slot's `minimum_value`/`maximum_value` for the setting record's class, bounds nothing and does not let an outer bound through: conformance reports it, once (a value only a class rule rejects still bounds). A record over its bound is a conformance error (`count-bound/exceeded`, exit 1), naming the record, its count, the bound, and the record the bound came from; a record with no bound above it is not counted. Declaration defects (not a mapping, a missing, non-string, or unknown field, a `counted_slot` naming the slot itself, a slot or `counted_slot` no class carries, a multivalued slot or a range that is not an integer, the slot on a `tree_root` class with no identifier, whose container is no record) are load warnings that `--strict` refuses |
| `require_namespace_coverage` | Opt-in: every external reference must land in a namespace some `resolve_against` sibling owns. Off, outside vocabularies stay unchecked by design; on, a typo'd namespace — which otherwise reads as an outside vocabulary and escapes every check — warns, and `--strict` fails on it |

## `[label_sources]`

Maps a **prefix name** (not a namespace IRI) to a label-source URL,
overriding the built-in map. Used to resolve labels for external groundings.

## `panschema.lock`

Written by `fetch`, checked by `fetch --check`. Records each **pin** — a
`github:` source at a version — with its resolved source, a `sha256:`
checksum of its main file, and a `package_checksum` over every file in the
package, so an edited `imports:` sibling or publish manifest is drift too.
`fetch` re-downloads a pin whose cache disagrees with its entry instead of
locking the edit, and refuses a tag re-published since it was locked (remove
the entry to accept it);
`path:` sources are never recorded, and with no pins the file is not
written. `generate` does not read it.
