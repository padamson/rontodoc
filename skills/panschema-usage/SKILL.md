---
name: panschema-usage
description: Use when working with LinkML or OWL schemas — generating schema documentation or a schema graph, converting a schema to RDF/Turtle, JSON Schema, OpenAPI, SHACL shapes, Rust types or Postgres DDL, verifying instance data against a schema, wiring a `panschema.toml` manifest, or publishing versioned schema docs. Also use when a repo contains `panschema.toml`, `panschema-publish.toml`, or `panschema.lock`.
license: Apache-2.0
metadata:
  version: "0.5.42"
---

# panschema

A universal CLI for schema conversion, documentation, and verification —
pandoc for data modeling. One schema in, many artifacts out.

    Input file → Reader → LinkML IR → Writer → Output

Readers cover OWL/Turtle and LinkML YAML. Writers cover HTML docs, the
RDF/OWL family, graph JSON, Rust, Postgres DDL, SHACL, JSON Schema and
OpenAPI. Any reader pairs with any writer.

The IR itself is a library, `panschema-model` on crates.io: the schema
model, its inheritance resolution, the LinkML YAML reader, the instance
model, the IRIs every projection mints, and the checks `verify --data`
runs, for a dataset or for one record (`validate::validate_record`, which
takes a request body or a generated struct). A Rust tool that needs to
reason over a schema or a dataset should depend on that crate rather than
shelling out to the CLI and parsing an output — and never re-derive the
model by reading a projection back in.

## Start here

- **Generate something once** — `panschema generate --schema <file>
  --format <fmt> --output <path>`. Formats and their quirks:
  [references/formats.md](references/formats.md).
- **Generate a repo's declared artifacts** — `panschema generate` with no
  `--schema`, driven by `panschema.toml`:
  [references/manifest.md](references/manifest.md).
- **Check instance data** — `panschema verify --schema <s> --data <d>`;
  against a manifest's sibling graphs, `panschema verify --entry <name>
  --data <d> --strict` (without `--strict`, findings only warn). Add
  `--message-format json` for findings a script matches by kind.
- **Full CLI surface and recipes** — [references/cli.md](references/cli.md).

## Four things that reliably go wrong

Each of these has actually bitten a consumer. Reading these four lines is
worth more than skimming everything else.

1. **`[generate.<name>]` does nothing without a matching
   `[schemas.<name>]`.** The generate loop iterates the *schemas* table, so
   a lone `[generate]` block emits nothing and exits 0 — a silent no-op.

2. **`path` and `source` are different fields.** `source` is for remote
   packages and understands `github:` only; there is no `path:` protocol.
   To generate from the repo's own package, use `path = "."`.

3. **Manifest key names are not uniform**, and every table is
   `deny_unknown_fields`, so a wrong guess is a hard parse error — not a
   skipped line. It is `postgres` (never `sql`), `json_schema` with an
   underscore although the CLI flag is `--format json-schema`, and
   `graph-json` / `instance-graph-json` with hyphens.

4. **`--strict` is narrower than it sounds.** It fails on unmodeled
   constructs, dangling references, colliding slot definitions, untyped
   slots, rule constants outside their enum's values, defective
   `asserts_absence`/`expand_against`/`records_version_of`/`asserts_value`/`asserts_empty`/`bounds_count_of`/`server_assigned` declarations,
   and instance-data violations. It does *not* fail on
   unprojected-construct, Postgres-skip, or SHACL-skip warnings — those
   stay warnings.

## Instance data (A-boxes)

To render or verify instance data, the schema needs a class marked
`tree_root: true` whose class-ranged slots hold the records; records need an
`identifier: true` slot. Each such collection declares that it holds its
records rather than referencing them, `inlined_as_list: true` for a list or
`inlined: true` for a dict keyed by id, since a slot ranged on an
identifier-bearing class holds id strings otherwise and `verify` reports a
record authored inline there. The declaration works both ways: a slot that
declares inlining takes records only, and `verify` refuses an id string
there, as LinkML does. Then `--instances <file>` (repeatable for `html`)
draws the instance graph and cards in the page's Instances block, folds the
instances into the RDF output, and runs the same conformance check `verify`
runs — so nothing ships violations.

**Identity follows LinkML's two uniqueness forms.** Mark a class's id slot
`key: true` when its records are unique **within their dataset** — they mint
beneath the root's IRI (`.../acme/api-gateway`), so the same key in two
datasets is two individuals. Mark it `identifier: true` when the record is
the same thing **everywhere** — it mints unscoped in the schema namespace,
one individual wherever it appears. The `tree_root` itself carries an
`identifier` (it is globally one entity), and that identifier is what makes
it the scope; a root without one is a vessel and nothing scopes. To share a
record across datasets, put it in its own dataset with an `identifier` —
optionally a **CURIE id** (`id: catalog:aws`) to mint it into a shared
namespace — and reference it from the others.

**A record's RDF is its types and its slot values, as LinkML's is.** It
carries no `rdfs:label`, and the SHACL shapes close each concrete class, so
a property that neither the class nor a subclass declares fails validation.
(A shape cannot tell a record of its class from a subclass's, so only
`verify` catches a subclass's slot on a parent's record.) For records a
SPARQL query or an RDF browser can label, map the naming slot:
`name: {slot_uri: rdfs:label}`. The OWL leaves a term it borrows to its
vocabulary: `rdfs:label` is not declared, and a `slot_uri` outside the
namespace of the schema that defines the slot (`dcterms:title`) is
declared by its property type alone, so the shapes, not the OWL, say
which class takes it.

**A class with neither flag has records with no identity.** A value object
(a size, a dataset at a version) declares no `identifier` and no `key`, is
held inline wherever it is used, and cannot be referenced. Its records are
blank nodes in the RDF outputs, with no IRI and no `rdfs:label`, as in
LinkML's own RDF, and two of them are never merged, whatever their slots
say. A finding names one by where it sits: `p1.stamps[0]` is the first
entry (counting from 0) of `stamps` on the record `p1`. Do not add a `key`
only to give such a record a name; a key puts it in the dataset's id scope,
where it can collide with a record of another class.

**When record classes share one `id` slot, put neither flag on the slot.**
Set `identifier: true` or `key: true` per class through `slot_usage`, or
once on an abstract parent or mixin the classes inherit. Do not mark the
shared slot `identifier` and narrow a class to `key` (or the reverse):
`slot_usage` adds to the slot rather than replacing it, so the slot ends up
both, and LinkML's loader and panschema both refuse the schema.

**A schema may declare several `tree_root` classes** — typically a scoped
root plus a shared reference root. Each data file is read against the root
whose slots its own top-level keys name, so the roots need distinct
collections; a file matching none of them, or two equally, is a verification
error naming the candidates rather than a silently empty dataset.

**Whether the root itself becomes an instance is your decision, made by
giving it an identifier.** A `tree_root` class that declares an
`identifier: true` slot emits as an instance like any other record — RDF,
graph node, card — and its collection slots draw references to what it
holds. One that declares none emits nothing, and its scalars surface only as
dataset metadata. So a bare vessel that exists because a file needs a root
stays silent, while a domain root (an enterprise, a study, a tenant) becomes
the anchor another graph can reference. Adding an identifier later changes
the output; that is the intended signal, not a side effect.

**Declare every top-level field a data file carries on its `tree_root`
class**, including a `title:` or `description:` that only describes the
dataset. The root's fields are checked like a record's whether or not it has
an identifier, so an undeclared one is `conformance/undeclared-field` and
fails `verify --strict`, as LinkML's validator refuses it.

## Keeping this skill honest

The manifest example in `references/manifest.md` is **extracted and executed
by panschema's test suite**, and tests assert that every output format, CLI
subcommand, and `[generate]` key the code offers is mentioned in these
references. A doc example that stops working, or a new feature that ships
undocumented, fails CI.

## Installing and updating

    npx skills add padamson/panschema

The Agent Skills CLI works with any compatible agent. It copies the skill
into the repo — `.agents/skills/`, linked from `.claude/skills/` for Claude
Code — and records the source in `skills-lock.json`. Re-run it, or `npx
skills update`, to take a newer one, and read `metadata.version` from the
installed `SKILL.md` to see which one you have. That version is this
skill's own, bumped whenever its content changes; it is not the tool's,
because the skill describes the panschema on the default branch, which is
ahead of the last release.

The binary is separate: install it with `cargo install --git
https://github.com/padamson/panschema panschema` (or from a local checkout
with `./scripts/dev-install.sh`, which also rebuilds the viz bundle).
`panschema --version` prints the commit for a non-release build, so you can
tell what you are actually running.
