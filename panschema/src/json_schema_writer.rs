//! JSON Schema writer
//!
//! Projects the LinkML IR to a [JSON Schema](https://json-schema.org/)
//! (draft 2020-12): one closed `object` schema per class under `$defs`, with
//! each class's effective slots as typed, required-aware properties. The
//! language-agnostic structured-output contract — an LLM (via `rig`,
//! Anthropic, or OpenAI structured output) can be constrained to valid
//! instances, and any JSON validator can check instance data against it.
//!
//! A scalar range projects to its typed property (with `pattern` / numeric
//! bounds applied), an enum range to a JSON `enum` of its permissible values, a
//! class range to the shape its inlining gives it (see [`slot_property`]), a
//! custom `types:` range to its resolved base scalar + facets (following the
//! `typeof` chain to a root type's `base`), and an `any_of` range to
//! `anyOf` over its branches, a class branch as a `$ref` to its `$def`.
//! Inherited/mixed-in slots flatten onto each subclass. A range that resolves
//! to none of these is emitted permissively (`true`) so
//! `additionalProperties: false` never rejects an otherwise-valid instance.
//!
//! A slot holding its records as a dict is an open `object` keyed by id,
//! which strict structured output (every object closed) rejects; a slot an
//! LLM fills under strict mode declares `inlined_as_list`.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use serde_json::{Value, json};

use crate::io::{IoError, IoResult, Writer};
use crate::linkml::{ClassDefinition, SchemaDefinition, SlotDefinition};
use crate::linkml_resolve::Holding;
use crate::server_assigned::{ServerAssigned, server_assigned_slots};

/// The JSON Schema dialect the emitted documents declare.
const DIALECT_2020_12: &str = "https://json-schema.org/draft/2020-12/schema";

/// Writer for a JSON Schema document (`.json`).
pub struct JsonSchemaWriter;

impl JsonSchemaWriter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for JsonSchemaWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl Writer for JsonSchemaWriter {
    fn write(&self, schema: &SchemaDefinition, output: &Path) -> IoResult<()> {
        let doc = build_json_schema(schema);
        crate::io::ensure_output_parent(output)?;
        let file = File::create(output).map_err(IoError::Io)?;
        let writer = BufWriter::new(file);
        serde_json::to_writer_pretty(writer, &doc)
            .map_err(|e| IoError::Write(format!("JSON serialization failed: {e}")))?;
        Ok(())
    }

    fn format_id(&self) -> &str {
        "json-schema"
    }

    /// The cross-format default plus this format's own drop: JSON Schema
    /// has no sub-property form, so a slot-level `is_a` is not carried and
    /// the document accepts data the native validator rejects.
    fn projection_gaps(&self, schema: &SchemaDefinition) -> Vec<String> {
        let mut gaps =
            crate::diagnostics::classes_with_unprojected_constructs(schema, "json-schema")
                .into_iter()
                .map(|u| u.message("json-schema"))
                .collect::<Vec<_>>();
        gaps.extend(crate::diagnostics::slot_specialization_gaps(
            schema,
            "json-schema",
        ));
        gaps
    }
}

/// Build the JSON Schema document: `$schema` + `$defs` with one `object`
/// schema per class. Deterministic — `$defs` and each class's `properties`
/// come out in `serde_json::Map` (sorted) order, and `required` follows the
/// resolver's alphabetical slot order, so the output is byte-stable.
pub fn build_json_schema(schema: &SchemaDefinition) -> Value {
    let defs = build_class_defs(schema, Projection::Record);

    let mut root = serde_json::Map::new();
    root.insert("$schema".to_string(), json!(DIALECT_2020_12));
    // When the schema declares a `tree_root` container class, the document
    // roots at it (a conforming instance is an instance of that class);
    // otherwise it is `$defs`-only and a consumer refs the class it wants.
    if let Some((name, _)) = schema.classes.iter().find(|(_, c)| c.tree_root) {
        root.insert("$ref".to_string(), json!(format!("#/$defs/{name}")));
    }
    root.insert("$defs".to_string(), Value::Object(defs));
    Value::Object(root)
}

/// What a class's object describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Projection {
    /// The record as it is stored and returned.
    Record,
    /// What a client sends to store it: without the slots the server
    /// assigns, and requiring none that holds identified parts, which an
    /// update leaves out.
    Request,
}

impl Projection {
    /// The slots of `class` its object leaves out.
    fn left_out(self, schema: &SchemaDefinition, class: &str) -> BTreeMap<String, ServerAssigned> {
        match self {
            Projection::Record => BTreeMap::new(),
            Projection::Request => server_assigned_slots(schema, class),
        }
    }

    /// Whether its object requires `slot`, one it does not leave out.
    fn requires(self, schema: &SchemaDefinition, slot: &SlotDefinition) -> bool {
        crate::linkml_resolve::effective_cardinality(slot).required
            && !(self == Projection::Request && holds_identified_parts(slot, schema))
    }
}

/// Whether `slot` holds records inline, of its range or of a member of its
/// union, that have identifiers of their own.
fn holds_identified_parts(slot: &SlotDefinition, schema: &SchemaDefinition) -> bool {
    let ranges: Vec<_> = if slot.any_of.is_empty() {
        vec![slot.range.as_deref()]
    } else {
        slot.any_of.iter().map(|b| b.range.as_deref()).collect()
    };
    ranges
        .into_iter()
        .flatten()
        .filter_map(|range| schema.classes.get(range))
        .any(|class| {
            let slots = crate::linkml_resolve::resolve_effective_slots(class, schema);
            slots.values().any(|slot| slot.identifier)
                && crate::linkml_resolve::is_inlined(slot, &slots)
        })
}

/// Build one closed `object` schema per class, keyed by class name — the
/// `$defs` map. `$ref`s between classes point at `#/$defs/<Class>`; the OpenAPI
/// writer retargets those to `#/components/schemas/<Class>`. Deterministic
/// (`serde_json::Map` and the resolver's slot order are both sorted).
pub(crate) fn build_class_defs(
    schema: &SchemaDefinition,
    projection: Projection,
) -> serde_json::Map<String, Value> {
    let mut defs = serde_json::Map::new();
    let mut dict_held = BTreeMap::new();

    for (class_name, class_def) in &schema.classes {
        let mut properties = serde_json::Map::new();
        let mut required: Vec<Value> = Vec::new();
        let left_out = projection.left_out(schema, class_name);

        // Effective slots: the same resolver the HTML/Rust/Postgres writers
        // use, so JSON Schema describes the same shape (inherited, mixed-in,
        // and refined slots included).
        for (slot_name, resolved) in
            crate::linkml_resolve::resolve_effective_slots_with_provenance(class_def, schema)
        {
            if left_out.contains_key(&slot_name) {
                continue;
            }
            let property = slot_property(&resolved.definition, schema, projection, &mut dict_held);
            if projection.requires(schema, &resolved.definition) {
                properties.insert(slot_name.clone(), property);
                required.push(Value::String(slot_name));
            } else if resolved.definition.designates_type {
                // A type designator names a class, which a null does not
                // (`conformance/probe_null_values.py`).
                properties.insert(slot_name, property);
            } else {
                properties.insert(slot_name, or_null(property));
            }
        }

        let mut obj = serde_json::Map::new();
        obj.insert("type".to_string(), json!("object"));
        if let Some(desc) = &class_def.description {
            obj.insert("description".to_string(), json!(desc));
        }
        obj.insert("properties".to_string(), Value::Object(properties));
        if !required.is_empty() {
            obj.insert("required".to_string(), Value::Array(required));
        }
        // Closed object: a stray property is a bug, not silently accepted —
        // what strict LLM structured output and instance validation want.
        obj.insert("additionalProperties".to_string(), json!(false));

        defs.insert(class_name.clone(), Value::Object(obj));
    }

    // A dict entry's key carries the slot it is keyed by, so the value may
    // leave that slot out.
    for (class_name, key) in dict_held {
        let mut def = defs[&class_name].clone();
        if let Some(required) = def.get_mut("required").and_then(Value::as_array_mut) {
            required.retain(|r| r.as_str() != Some(key.as_str()));
        }
        defs.insert(id_optional_def(&class_name), def);
    }

    defs
}

/// The `$defs` name of a class's variant whose identifier is optional, the
/// value schema of a dict entry; LinkML's own generator names it this way.
pub(crate) fn id_optional_def(class_name: &str) -> String {
    format!("{class_name}__identifier_optional")
}

/// The JSON Schema for a single slot. A class-ranged slot takes the shape
/// its [`Holding`] gives it: the range's identifier for a reference, the
/// record for one held inline, an `array` of records for a list, and an
/// `object` keyed by id for a dict, whose range `dict_held` collects with
/// the slot it is keyed by. Any
/// other slot is its value schema (see [`slot_value_schema`]), wrapped in
/// an `array` when multivalued.
fn slot_property(
    slot: &SlotDefinition,
    schema: &SchemaDefinition,
    projection: Projection,
    dict_held: &mut BTreeMap<String, String>,
) -> Value {
    let multivalued = crate::linkml_resolve::effective_cardinality(slot).multivalued;
    let wrap = |base: Value| {
        if multivalued {
            json!({ "type": "array", "items": base })
        } else {
            base
        }
    };
    let Some((range, range_class)) = class_range(slot, schema) else {
        return wrap(slot_value_schema(slot, schema));
    };
    let range_slots = crate::linkml_resolve::resolve_effective_slots(range_class, schema);
    match crate::linkml_resolve::holding(slot, &range_slots) {
        Holding::Reference(id) => wrap(slot_value_schema(id, schema)),
        Holding::Record | Holding::List => wrap(slot_value_schema(slot, schema)),
        Holding::Dict(key) => {
            dict_held.insert(range.clone(), key.clone());
            let entry = json!({ "$ref": format!("#/$defs/{}", id_optional_def(range)) });
            let left_out = projection.left_out(schema, range);
            let bare = crate::linkml_resolve::compact_dict_slot(&range_slots)
                .filter(|open| !left_out.contains_key(*open))
                .and_then(|open| bare_value_schema(&range_slots[open], schema));
            // An entry with a null body is a record carrying only its key,
            // so it stands only where the class requires nothing else
            // (`conformance/probe_json_schema_null.py`).
            let key_only = range_slots.iter().all(|(name, slot)| {
                name == key || left_out.contains_key(name) || !projection.requires(schema, slot)
            });
            let mut branches = vec![entry];
            branches.extend(bare);
            if key_only {
                branches.push(null_schema());
            }
            let value = match branches.len() {
                1 => branches.remove(0),
                _ => json!({ "anyOf": branches }),
            };
            json!({ "type": "object", "additionalProperties": value })
        }
    }
}

/// `property`, or `null`: LinkML reads an optional slot set to `null` as
/// absent, and its own generator lets one be null
/// (`conformance/probe_json_schema_null.py`). `null` joins a `type` or an
/// `anyOf`'s branches, and is a second branch beside any other schema.
fn or_null(property: Value) -> Value {
    match property {
        Value::Object(mut obj) => {
            // An `enum` would still refuse the null its `type` let in.
            if !obj.contains_key("anyOf")
                && !obj.contains_key("enum")
                && let Some(kind @ Value::String(_)) = obj.get_mut("type")
            {
                *kind = json!([kind.take(), "null"]);
                return Value::Object(obj);
            }
            if obj.len() == 1
                && let Some(Value::Array(branches)) = obj.get_mut("anyOf")
            {
                branches.push(null_schema());
                return Value::Object(obj);
            }
            json!({ "anyOf": [Value::Object(obj), null_schema()] })
        }
        // The permissive `true`, the only other schema a slot takes,
        // already allows a null.
        other => other,
    }
}

/// The schema a JSON `null` alone satisfies.
fn null_schema() -> Value {
    json!({ "type": "null" })
}

/// The class a slot's single `range` names, when it names one.
pub(crate) fn class_range<'s>(
    slot: &SlotDefinition,
    schema: &'s SchemaDefinition,
) -> Option<(&'s String, &'s ClassDefinition)> {
    slot.range
        .as_deref()
        .filter(|_| slot.any_of.is_empty())
        .and_then(|range| schema.classes.get_key_value(range))
}

/// The schema of one bare scalar standing for `slot`'s value, as a compact
/// dict entry is read: the slot's own value schema, or the range's
/// identifier for a reference. `None` when the slot holds records inline,
/// since no scalar stands for a record.
fn bare_value_schema(slot: &SlotDefinition, schema: &SchemaDefinition) -> Option<Value> {
    let Some((_, range_class)) = class_range(slot, schema) else {
        return Some(slot_value_schema(slot, schema));
    };
    let range_slots = crate::linkml_resolve::resolve_effective_slots(range_class, schema);
    match crate::linkml_resolve::holding(slot, &range_slots) {
        Holding::Reference(id) => Some(slot_value_schema(id, schema)),
        Holding::Record | Holding::List | Holding::Dict(_) => None,
    }
}

/// The (unwrapped) JSON Schema for a slot's value: an enum's permissible
/// values as a JSON `enum`, a class range as a `$ref` to its `$def`, or a
/// scalar type with any value constraints (`pattern`, numeric bounds) applied.
fn slot_value_schema(slot: &SlotDefinition, schema: &SchemaDefinition) -> Value {
    value_schema(
        slot,
        crate::linkml_resolve::slot_facets(slot, schema),
        schema,
    )
}

/// [`slot_value_schema`] for a slot or a union branch, given the facets its
/// values meet, which a slot and a branch read differently.
fn value_schema(
    slot: &SlotDefinition,
    facets: crate::linkml_resolve::StatedFacets<'_>,
    schema: &SchemaDefinition,
) -> Value {
    // A polymorphic `any_of` range: the value must satisfy at least one branch,
    // which is JSON Schema `anyOf` over each branch's value schema. The
    // slot's own range binds beside it unless it is the default range, and
    // so do its facets, as `gen-json-schema` writes them.
    if !slot.any_of.is_empty() {
        let branches: Vec<Value> = slot
            .any_of
            .iter()
            .map(|branch| {
                value_schema(
                    branch,
                    crate::linkml_resolve::branch_facets(branch, schema),
                    schema,
                )
            })
            .collect();
        // A class there is cited by its identifier's range, as LinkML's
        // validator reads a value beside a union.
        let bound = crate::linkml_resolve::binding_range(slot, schema).map(|range| {
            let mut alone = SlotDefinition::new(&slot.name);
            alone.range = Some(
                schema
                    .classes
                    .get(range)
                    .and_then(|class| crate::linkml_resolve::cited_by_range(class, schema))
                    .unwrap_or_else(|| range.to_string()),
            );
            slot_value_schema(&alone, schema)
        });
        let mut value = match bound {
            Some(Value::Object(mut bound)) => {
                bound.insert("anyOf".to_string(), json!(branches));
                Value::Object(bound)
            }
            _ => json!({ "anyOf": branches }),
        };
        apply_value_constraints(&mut value, facets);
        return value;
    }

    // A slot that reaches a writer still rangeless (an OWL/Turtle property
    // without `rdfs:range`, or a `slot_usage`-introduced slot no default
    // can fill) renders as `string` here — this writer's own fallback, a
    // separate decision from the read-time LinkML default the YAML reader
    // applies.
    let range = slot.range.as_deref().unwrap_or("string");

    // Enum range → the permissible values as a JSON `enum` (BTreeMap key order,
    // so the list is deterministic), beside the type they share, as
    // `gen-json-schema` writes it; a code generator reads an untyped one as
    // any JSON.
    if let Some(enum_def) = schema.enums.get(range) {
        let values: Vec<Value> = enum_def
            .permissible_values
            .keys()
            .map(|k| json!(k))
            .collect();
        return json!({ "type": "string", "enum": values });
    }
    // Class range → a `$ref` to its `$def`.
    if schema.classes.contains_key(range) {
        return json!({ "$ref": format!("#/$defs/{range}") });
    }
    // A custom `types:` entry resolves to its base scalar; a built-in scalar
    // maps directly. The facets, the slot's own or its type's, go on either.
    let mut base = if schema.types.contains_key(range) {
        resolve_type_schema(schema, range)
    } else {
        scalar_json_type(range)
    };
    apply_value_constraints(&mut base, facets);
    base
}

/// Resolve a range naming a schema `types:` entry to the JSON Schema of the
/// primitive it reaches ([`crate::primitives::effective_primitive`]), as
/// the model reads it for every output; its facets come from the slot's
/// [`slot_facets`](crate::linkml_resolve::slot_facets). A chain that
/// reaches no primitive (a `typeof` cycle, or one naming nothing) is a
/// string.
fn resolve_type_schema(schema: &SchemaDefinition, name: &str) -> Value {
    crate::primitives::effective_primitive(schema, name)
        .map_or_else(|| json!({ "type": "string" }), scalar_json_type)
}

/// Add a slot's value constraints to its scalar schema: `pattern` for strings,
/// `minimum`/`maximum` for numbers, each the nearest stated, the slot's own
/// before its type's. A permissive (`true`) base has no object to attach to,
/// so it's left as-is.
fn apply_value_constraints(base: &mut Value, facets: crate::linkml_resolve::StatedFacets<'_>) {
    let Some(obj) = base.as_object_mut() else {
        return;
    };
    if let Some(stated) = facets.pattern {
        obj.insert("pattern".to_string(), json!(stated.value));
    }
    if let Some(min) = facets.minimum {
        obj.insert("minimum".to_string(), json!(min.value));
    }
    if let Some(max) = facets.maximum {
        obj.insert("maximum".to_string(), json!(max.value));
    }
}

/// Map a LinkML built-in scalar range to its JSON Schema type/format. A range
/// that isn't a recognised scalar built-in returns `true` — the "any" schema.
/// Enum and class ranges are handled by [`slot_value_schema`] before this is
/// reached, so here that fallback covers only unrecognised custom types.
fn scalar_json_type(range: &str) -> Value {
    match range {
        "integer" | "int" => json!({ "type": "integer" }),
        "float" | "double" | "decimal" => json!({ "type": "number" }),
        "boolean" | "bool" => json!({ "type": "boolean" }),
        "date" => json!({ "type": "string", "format": "date" }),
        "datetime" => json!({ "type": "string", "format": "date-time" }),
        "time" => json!({ "type": "string", "format": "time" }),
        // `gen-json-schema` gives `uri` its format and `uriorcurie` none,
        // since a CURIE is not a URI (`conformance/probe_identifier_columns.py`).
        "uri" => json!({ "type": "string", "format": "uri" }),
        "string" | "str" | "uriorcurie" | "curie" | "ncname" | "objectidentifier"
        | "nodeidentifier" | "jsonpointer" | "jsonpath" | "sparqlpath" => {
            json!({ "type": "string" })
        }
        // Class / enum / custom-type / unknown — permissive for now.
        _ => Value::Bool(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linkml::{ClassDefinition, SlotDefinition};

    /// A slot-level `is_a` has no JSON Schema form, so the writer reports
    /// the drop as a projection gap instead of making it silently.
    #[test]
    fn a_slot_specialization_is_reported_as_a_projection_gap() {
        let mut schema = SchemaDefinition::new("s");
        schema
            .slots
            .insert("anchors".to_string(), SlotDefinition::new("anchors"));
        let mut citations = SlotDefinition::new("citations");
        citations.is_a = Some("anchors".to_string());
        schema.slots.insert("citations".to_string(), citations);

        let gaps = crate::io::Writer::projection_gaps(&JsonSchemaWriter::new(), &schema);
        assert!(
            gaps.iter()
                .any(|g| g.contains("citations") && g.contains("anchors")),
            "the dropped subset must be a stated gap; got: {gaps:?}"
        );
    }

    /// A `Wine` class with a required string, an optional integer, and a
    /// multivalued string — enough to exercise scalar typing, `required`,
    /// and array-wrapping. Self-contained (no fixture file).
    fn wine_schema() -> SchemaDefinition {
        let mut schema = SchemaDefinition::new("wine");
        let mut wine = ClassDefinition::new("Wine");

        let mut name = SlotDefinition::new("name");
        name.range = Some("string".to_string());
        name.required = Some(true);
        wine.attributes.insert("name".to_string(), name);

        let mut vintage = SlotDefinition::new("vintage");
        vintage.range = Some("integer".to_string());
        wine.attributes.insert("vintage".to_string(), vintage);

        let mut tags = SlotDefinition::new("tags");
        tags.range = Some("string".to_string());
        tags.multivalued = Some(true);
        wine.attributes.insert("tags".to_string(), tags);

        schema.classes.insert("Wine".to_string(), wine);
        schema
    }

    #[test]
    fn scalar_ranges_map_to_expected_json_types() {
        // Numbers, temporals (string + format), and strings each map
        // distinctly; a non-scalar range (class / enum) is permissive.
        assert_eq!(scalar_json_type("integer"), json!({ "type": "integer" }));
        assert_eq!(scalar_json_type("float"), json!({ "type": "number" }));
        assert_eq!(scalar_json_type("double"), json!({ "type": "number" }));
        assert_eq!(scalar_json_type("decimal"), json!({ "type": "number" }));
        assert_eq!(scalar_json_type("boolean"), json!({ "type": "boolean" }));
        assert_eq!(
            scalar_json_type("date"),
            json!({ "type": "string", "format": "date" })
        );
        assert_eq!(
            scalar_json_type("datetime"),
            json!({ "type": "string", "format": "date-time" })
        );
        assert_eq!(
            scalar_json_type("time"),
            json!({ "type": "string", "format": "time" })
        );
        assert_eq!(scalar_json_type("string"), json!({ "type": "string" }));
        assert_eq!(
            scalar_json_type("uri"),
            json!({ "type": "string", "format": "uri" })
        );
        assert_eq!(scalar_json_type("uriorcurie"), json!({ "type": "string" }));
        assert_eq!(scalar_json_type("Wine"), Value::Bool(true));
    }

    #[test]
    fn document_roots_at_the_tree_root_class() {
        // Without a tree_root, the document is $defs-only (no root ref).
        assert!(build_json_schema(&wine_schema()).get("$ref").is_none());

        // With one, the document root refs it — and stays a valid schema.
        let mut schema = wine_schema();
        schema.classes.get_mut("Wine").unwrap().tree_root = true;
        let doc = build_json_schema(&schema);
        assert_eq!(doc["$ref"], "#/$defs/Wine");
        assert!(
            jsonschema::validator_for(&doc).is_ok(),
            "a rooted document is still a valid schema"
        );
    }

    #[test]
    fn class_becomes_a_closed_typed_object() {
        let mut schema = wine_schema();
        let wine_class = schema.classes.get_mut("Wine").unwrap();
        let mut id = SlotDefinition::new("id");
        id.identifier = true;
        wine_class.attributes.insert("id".to_string(), id);
        let mut code = SlotDefinition::new("code");
        code.key = true;
        wine_class.attributes.insert("code".to_string(), code);
        let doc = build_json_schema(&schema);
        let wine = &doc["$defs"]["Wine"];

        assert_eq!(wine["type"], "object");
        assert_eq!(wine["additionalProperties"], serde_json::json!(false));
        assert_eq!(wine["properties"]["name"]["type"], "string");
        assert_eq!(
            without_null(&wine["properties"]["vintage"])["type"],
            "integer"
        );
        // Multivalued → array of the scalar type.
        assert_eq!(without_null(&wine["properties"]["tags"])["type"], "array");
        assert_eq!(wine["properties"]["tags"]["items"]["type"], "string");
        assert_eq!(
            wine["required"],
            serde_json::json!(["code", "id", "name"]),
            "the required slot plus the identifier and key, which LinkML makes required"
        );
    }

    // Oracle 1: the emitted document is a usable JSON Schema — it compiles in
    // an independent validator (`jsonschema`), which rejects a structurally
    // invalid schema. Proves we emit a real schema, not just a JSON shape
    // this codebase expects.
    #[test]
    fn emitted_document_compiles_as_a_valid_json_schema() {
        let doc = build_json_schema(&wine_schema());
        assert!(
            jsonschema::validator_for(&doc).is_ok(),
            "the emitted document must be a valid, compilable JSON Schema"
        );
    }

    /// A schema exercising an enum range, a class range, and value constraints
    /// (`pattern`, numeric bounds) — the Slice 2 surface.
    fn rich_schema() -> SchemaDefinition {
        serde_norway::from_str(
            "\
name: cellar
classes:
  Wine:
    tree_root: true
    attributes:
      name:
        range: string
        required: true
      color:
        range: ColorEnum
      strength:
        range: float
        minimum_value: 0.0
        maximum_value: 1.0
      code:
        range: string
        pattern: '^[A-Z]{3}$'
      region:
        range: Region
      grapes:
        range: Region
        multivalued: true
  Region:
    attributes:
      id:
        range: string
      name:
        range: string
enums:
  ColorEnum:
    permissible_values:
      red:
      white:
      rose:
",
        )
        .expect("parse rich schema")
    }

    #[test]
    fn enum_class_and_constraints_project() {
        let doc = build_json_schema(&rich_schema());
        let wine = &doc["$defs"]["Wine"];

        // Enum range → the permissible values as a JSON `enum` (sorted).
        assert_eq!(
            without_null(&wine["properties"]["color"]),
            json!({ "type": "string", "enum": ["red", "rose", "white"] })
        );
        // Class range → a `$ref` to its `$def`; multivalued → array of `$ref`.
        assert_eq!(
            without_null(&wine["properties"]["region"]),
            json!({ "$ref": "#/$defs/Region" })
        );
        assert_eq!(
            without_null(&wine["properties"]["grapes"]),
            json!({ "type": "array", "items": { "$ref": "#/$defs/Region" } })
        );
        // Value constraints project onto the scalar base.
        assert_eq!(
            without_null(&wine["properties"]["strength"]),
            json!({ "type": "number", "minimum": 0.0, "maximum": 1.0 })
        );
        assert_eq!(
            without_null(&wine["properties"]["code"]),
            json!({ "type": "string", "pattern": "^[A-Z]{3}$" })
        );
    }

    // Oracle: instances exercising an enum value, a nested class ref, a
    // pattern, and a numeric bound validate as expected.
    #[test]
    fn rich_instances_validate_as_expected() {
        let doc = build_json_schema(&rich_schema());
        // Validate against the whole rooted document (Wine is the tree_root, so
        // the root `$ref`s it) — cross-class `$ref`s resolve within `$defs`,
        // which a `Wine`-fragment-in-isolation validator couldn't do.
        let v = jsonschema::validator_for(&doc).expect("the document compiles");

        assert!(
            v.is_valid(&json!({
                "name": "Chateau Morgon", "color": "red", "strength": 0.5,
                "code": "ABC", "region": { "id": "r1", "name": "Beaujolais" },
                "grapes": [{ "id": "g1", "name": "Gamay" }]
            })),
            "a well-formed instance should validate"
        );
        assert!(
            !v.is_valid(&json!({ "name": "x", "color": "teal" })),
            "an out-of-enum value should fail"
        );
        assert!(
            !v.is_valid(&json!({ "name": "x", "code": "abcd" })),
            "a pattern mismatch should fail"
        );
        assert!(
            !v.is_valid(&json!({ "name": "x", "strength": 1.5 })),
            "an out-of-bound number should fail"
        );
        assert!(
            !v.is_valid(&json!({ "name": "x", "region": "not-an-object" })),
            "a scalar where a class ref is declared should fail"
        );
    }

    /// The verdicts `conformance/probe_property_shapes.py` records from
    /// LinkML's validator: a union slot's own facets, and a range other
    /// than the default, bind beside its branches.
    #[test]
    fn a_union_slots_own_range_and_facets_bind_beside_its_branches() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "\
name: u
default_range: string
classes:
  Crate:
    attributes:
      id: {identifier: true}
  Parcel:
    tree_root: true
    attributes:
      capped: {maximum_value: 100, any_of: [{range: integer}, {range: string}]}
      boxed: {range: Crate, any_of: [{range: integer}, {range: string}]}
      narrowed: {range: integer, any_of: [{range: integer}, {range: string}]}
      restated: {range: string, any_of: [{range: integer}, {range: boolean}]}
",
        )
        .expect("parse schema");
        let doc = build_json_schema(&schema);
        let v = jsonschema::validator_for(&doc).expect("document compiles");
        let wrong: Vec<String> = [
            ("capped", json!("abc"), true),
            ("capped", json!(50), true),
            ("capped", json!(500), false),
            ("boxed", json!("c1"), true),
            ("boxed", json!(42), false),
            ("narrowed", json!(4), true),
            ("narrowed", json!("abc"), false),
            ("restated", json!(4), true),
            ("narrowed", Value::Null, true),
        ]
        .into_iter()
        .filter(|(slot, value, valid)| v.is_valid(&json!({ *slot: value })) != *valid)
        .map(|(slot, value, valid)| format!("{slot} = {value}: expected valid={valid}"))
        .collect();
        assert!(
            wrong.is_empty(),
            "the projected schema takes a union value exactly where LinkML's validator does; \
             wrong:\n{}\nproperties: {:#}",
            wrong.join("\n"),
            doc["$defs"]["Parcel"]["properties"]
        );
    }

    /// The verdicts `conformance/probe_custom_types.py` records from
    /// LinkML's validator for a type's bounds.
    #[test]
    fn a_custom_type_s_bounds_bind_unless_a_nearer_one_replaces_them() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "\
name: u
default_range: Small
types:
  Small: {typeof: integer, minimum_value: 1, maximum_value: 10}
  Wider: {typeof: Small, maximum_value: 20}
classes:
  Widget:
    tree_root: true
    attributes:
      small: {range: Small}
      wider: {range: Wider}
      raised: {range: Small, maximum_value: 20}
      either: {any_of: [{range: Small}, {range: date}]}
      nested: {any_of: [{range: Small, any_of: [{range: integer}, {range: string}]}]}
",
        )
        .expect("parse schema");
        let doc = build_json_schema(&schema);
        let v = jsonschema::validator_for(&doc).expect("document compiles");
        let wrong: Vec<String> = [
            ("small", json!(5), true),
            ("small", json!(0), false),
            ("small", json!(11), false),
            ("wider", json!(15), true),
            ("wider", json!(0), false),
            ("raised", json!(15), true),
            ("raised", json!(0), false),
            ("either", json!(5), true),
            ("either", json!(11), false),
            ("either", json!("2024-01-01"), true),
            ("nested", json!(5), true),
            ("nested", json!(0), false),
            ("nested", json!("abc"), true),
        ]
        .into_iter()
        .filter(|(slot, value, valid)| v.is_valid(&json!({ *slot: value })) != *valid)
        .map(|(slot, value, valid)| format!("{slot} = {value}: expected valid={valid}"))
        .collect();
        assert!(
            wrong.is_empty(),
            "the projected schema takes a value under a bounded type exactly where \
             LinkML's validator does; wrong:\n{}\nproperties: {:#}",
            wrong.join("\n"),
            doc["$defs"]["Widget"]["properties"]
        );
    }

    /// An optional property's schema without the `null` it also allows: the
    /// schema of its value, which these assertions are about.
    fn without_null(property: &Value) -> Value {
        let nothing = null_schema();
        let mut property = property.clone();
        if let Some(Value::Array(kinds)) = property.get("type")
            && let [kind, null_kind] = kinds.as_slice()
            && null_kind == "null"
        {
            property["type"] = kind.clone();
        }
        if let Some(Value::Array(branches)) = property.get_mut("anyOf") {
            branches.retain(|b| *b != nothing);
            if let [only] = branches.as_slice() {
                return only.clone();
            }
        }
        property
    }

    #[test]
    fn an_optional_slot_may_be_null_as_linkml_reads_it_and_a_required_one_may_not() {
        // The shapes of `conformance/probe_json_schema_null.py`, spelled as
        // `gen-json-schema` spells them.
        let schema: SchemaDefinition = serde_norway::from_str(
            "\
name: t
default_range: string
enums:
  Status:
    permissible_values:
      open:
      sealed:
classes:
  Parcel:
    tree_root: true
    attributes:
      id: {identifier: true}
      label: {}
      weight: {range: integer}
      status: {range: Status}
      sender: {range: Parcel}
      size: {range: Size, inlined: true}
      holder: {any_of: [{range: Person}, {range: Org}]}
      tags: {multivalued: true}
      stamps: {range: Size, multivalued: true, inlined_as_list: true}
      bins: {range: Bin, multivalued: true, inlined: true}
      lockers: {range: Locker, multivalued: true, inlined: true}
      vaults: {range: Vault, multivalued: true, inlined: true}
      kind: {designates_type: true}
      code: {required: true}
      kinds: {multivalued: true, required: true}
      wrap: {range: Size, inlined: true, required: true}
      blob: {range: Nonesuch}
  Size:
    attributes:
      width: {range: integer}
  Bin:
    attributes:
      id: {identifier: true}
  Locker:
    attributes:
      id: {identifier: true}
      code: {required: true}
  Vault:
    attributes:
      id: {identifier: true}
      code: {required: true}
      owner: {required: true}
  Person:
    attributes:
      id: {identifier: true}
  Org:
    attributes:
      id: {identifier: true}
",
        )
        .expect("schema");
        let doc = build_json_schema(&schema);
        let property = |slot: &str| doc["$defs"]["Parcel"]["properties"][slot].clone();
        // Each spelled as `gen-json-schema` spells it, but for `holder`,
        // which panschema writes as whole records, and `status`, whose
        // enum it writes in place.
        for (slot, want) in [
            ("label", json!({ "type": ["string", "null"] })),
            ("weight", json!({ "type": ["integer", "null"] })),
            ("sender", json!({ "type": ["string", "null"] })),
            (
                "size",
                json!({ "anyOf": [{ "$ref": "#/$defs/Size" }, { "type": "null" }] }),
            ),
            (
                "status",
                json!({ "anyOf": [
                    { "type": "string", "enum": ["open", "sealed"] },
                    { "type": "null" }
                ] }),
            ),
            (
                "holder",
                json!({ "anyOf": [
                    { "$ref": "#/$defs/Person" },
                    { "$ref": "#/$defs/Org" },
                    { "type": "null" }
                ] }),
            ),
            (
                "tags",
                json!({ "type": ["array", "null"], "items": { "type": "string" } }),
            ),
            (
                "stamps",
                json!({ "type": ["array", "null"], "items": { "$ref": "#/$defs/Size" } }),
            ),
            (
                "bins",
                json!({
                    "type": ["object", "null"],
                    "additionalProperties": { "anyOf": [
                        { "$ref": "#/$defs/Bin__identifier_optional" },
                        { "type": "null" }
                    ] }
                }),
            ),
            // A class requiring more than its key takes no null body, only
            // the bare value of its one open slot.
            (
                "lockers",
                json!({
                    "type": ["object", "null"],
                    "additionalProperties": { "anyOf": [
                        { "$ref": "#/$defs/Locker__identifier_optional" },
                        { "type": "string" }
                    ] }
                }),
            ),
            // One requiring two slots has no bare form either, so its entry
            // is the record alone.
            (
                "vaults",
                json!({
                    "type": ["object", "null"],
                    "additionalProperties": { "$ref": "#/$defs/Vault__identifier_optional" }
                }),
            ),
            // `gen-json-schema` adds the class's name as an `enum`, which
            // refuses a null; panschema keeps the designator a string.
            ("kind", json!({ "type": "string" })),
            ("blob", json!(true)),
            ("code", json!({ "type": "string" })),
            (
                "kinds",
                json!({ "type": "array", "items": { "type": "string" } }),
            ),
            ("wrap", json!({ "$ref": "#/$defs/Size" })),
        ] {
            assert_eq!(property(slot), want, "`{slot}`");
        }

        let v = jsonschema::validator_for(&doc).expect("the document compiles");
        let base = json!({ "id": "p1", "code": "c", "kinds": ["k"], "wrap": { "width": 1 } });
        for slot in [
            "label", "weight", "status", "sender", "size", "holder", "tags", "stamps", "bins",
        ] {
            let mut data = base.clone();
            data[slot] = Value::Null;
            assert!(v.is_valid(&data), "`{slot}: null` is an absent slot");
        }
        let mut entry = base.clone();
        entry["bins"] = json!({ "b9": null });
        assert!(
            v.is_valid(&entry),
            "a dict entry with a null body validates"
        );
        for (slot, value) in [("lockers", json!({ "k9": null })), ("kind", Value::Null)] {
            let mut data = base.clone();
            data[slot] = value;
            assert!(
                !v.is_valid(&data),
                "`{slot}` refuses a null: a locker requires its code, and a designator names a class"
            );
        }
        for slot in ["code", "kinds", "wrap"] {
            let mut data = base.clone();
            data[slot] = Value::Null;
            assert!(
                !v.is_valid(&data),
                "`{slot}: null` leaves a required slot out"
            );
        }
    }

    // Oracle 2: instances validate as expected against the class schema —
    // valid data passes; missing-required, wrong-typed, and extra-property
    // data all fail (the last thanks to `additionalProperties: false`).
    #[test]
    fn accepts_valid_and_rejects_invalid_scalar_instances() {
        let doc = build_json_schema(&wine_schema());
        let validator =
            jsonschema::validator_for(&doc["$defs"]["Wine"]).expect("Wine schema should compile");

        assert!(
            validator.is_valid(&serde_json::json!({
                "name": "Chateau Morgon", "vintage": 2017, "tags": ["red", "dry"]
            })),
            "a well-formed instance should validate"
        );
        assert!(
            !validator.is_valid(&serde_json::json!({ "vintage": 2017 })),
            "a missing required property should fail"
        );
        assert!(
            !validator.is_valid(&serde_json::json!({ "name": "x", "vintage": "not-an-int" })),
            "a wrong-typed property should fail"
        );
        assert!(
            !validator.is_valid(&serde_json::json!({ "name": "x", "color": "red" })),
            "an extra property should fail under additionalProperties:false"
        );
    }

    #[test]
    fn inherited_slots_flatten_onto_the_subclass() {
        // Dog is_a Animal; Dog's `$def` must carry Animal's slots directly, so
        // a consumer validates a Dog without chasing `is_a`.
        let mut schema: SchemaDefinition = serde_norway::from_str(
            "\
name: zoo
classes:
  Animal:
    attributes:
      species:
        range: string
        required: true
  Dog:
    is_a: Animal
    attributes:
      breed:
        range: string
",
        )
        .expect("parse schema");
        // The reader backfills class names from their map keys; a raw parse
        // doesn't, and the effective-slot resolver's cycle-guard keys on the
        // class name — so set them, mirroring the load path.
        for (name, class) in schema.classes.iter_mut() {
            class.name = name.clone();
        }
        let dog = &build_json_schema(&schema)["$defs"]["Dog"];
        assert_eq!(dog["properties"]["species"]["type"], "string");
        assert_eq!(without_null(&dog["properties"]["breed"])["type"], "string");
        assert_eq!(dog["required"], json!(["species"]));
    }

    #[test]
    fn a_slot_ranging_over_a_declared_mixin_refs_its_definition() {
        // gen-json-schema emits a definition for a mixin too.
        let mut schema: SchemaDefinition = serde_norway::from_str(
            "\
name: depot
classes:
  Stamped:
    mixin: true
    attributes:
      stamp:
        range: integer
  Parcel:
    attributes:
      seal:
        range: Stamped
",
        )
        .expect("parse schema");
        for (name, class) in schema.classes.iter_mut() {
            class.name = name.clone();
        }
        let defs = &build_json_schema(&schema)["$defs"];
        assert_eq!(
            without_null(&defs["Parcel"]["properties"]["seal"])["$ref"],
            "#/$defs/Stamped"
        );
        assert_eq!(
            without_null(&defs["Stamped"]["properties"]["stamp"])["type"],
            "integer"
        );
    }

    /// `gen-json-schema` gives a reference the target identifier's type,
    /// format included (`conformance/probe_identifier_columns.py`).
    #[test]
    fn a_reference_to_a_uri_identified_class_is_a_uri() {
        let mut schema: SchemaDefinition = serde_norway::from_str(
            "\
name: links
classes:
  Page:
    tree_root: true
    attributes:
      links:
        range: Link
        multivalued: true
  Link:
    attributes:
      url:
        identifier: true
        range: uri
",
        )
        .expect("parse schema");
        for (name, class) in schema.classes.iter_mut() {
            class.name = name.clone();
        }
        let doc = build_json_schema(&schema);
        assert_eq!(
            doc["$defs"]["Page"]["properties"]["links"]["items"],
            json!({ "type": "string", "format": "uri" })
        );
    }

    #[test]
    fn custom_types_resolve_to_base_scalar_and_facets() {
        let mut schema: SchemaDefinition = serde_norway::from_str(
            "\
name: contacts
classes:
  Person:
    tree_root: true
    attributes:
      phone:
        range: PhoneNumber
      visits:
        range: Count
      spelled:
        range: Spelled
      home:
        range: UsPhone
      site:
        range: Homepage
types:
  Homepage:
    typeof: uri
  PhoneNumber:
    typeof: string
    pattern: '^\\+[0-9]+$'
  Count:
    uri: ex:Count
    base: int
  Spelled:
    uri: xsd:integer
    base: str
  UsPhone:
    typeof: PhoneNumber
",
        )
        .expect("parse schema");
        for (name, class) in schema.classes.iter_mut() {
            class.name = name.clone();
        }
        let doc = build_json_schema(&schema);
        let person = &doc["$defs"]["Person"];

        // A `typeof: string` type with a pattern → string + pattern.
        assert_eq!(
            without_null(&person["properties"]["phone"]),
            json!({ "type": "string", "pattern": "^\\+[0-9]+$" })
        );
        assert_eq!(
            without_null(&person["properties"]["visits"]),
            json!({ "type": "integer" }),
            "a root type is the primitive its base names"
        );
        assert_eq!(
            without_null(&person["properties"]["spelled"]),
            json!({ "type": "string" }),
            "the base decides, not an XSD uri naming another primitive"
        );
        assert_eq!(
            without_null(&person["properties"]["site"]),
            json!({ "type": "string", "format": "uri" }),
            "a type derived from `uri` carries its format"
        );
        // A `typeof` chain resolves to the base scalar and inherits the
        // ancestor's pattern.
        assert_eq!(
            without_null(&person["properties"]["home"]),
            json!({ "type": "string", "pattern": "^\\+[0-9]+$" })
        );

        let v = jsonschema::validator_for(&doc).expect("document compiles");
        assert!(
            v.is_valid(&json!({ "phone": "+1234", "visits": 3 })),
            "conforming values validate"
        );
        assert!(
            !v.is_valid(&json!({ "phone": "not-a-number" })),
            "a value violating the custom type's pattern fails"
        );
    }

    #[test]
    fn a_root_type_is_the_json_type_its_base_names_whatever_its_uri() {
        let cases = [
            (Some("int"), "ex:T", json!({ "type": "integer" })),
            (Some("float"), "ex:T", json!({ "type": "number" })),
            (Some("Bool"), "ex:T", json!({ "type": "boolean" })),
            (
                Some("XSDDate"),
                "ex:T",
                json!({ "type": "string", "format": "date" }),
            ),
            (Some("str"), "xsd:integer", json!({ "type": "string" })),
            (None, "xsd:integer", json!({ "type": "string" })),
        ];
        for (base, uri, expected) in cases {
            let mut schema = SchemaDefinition::new("t");
            let mut type_def = crate::linkml::TypeDefinition::new("T");
            type_def.uri = Some(uri.to_string());
            type_def.base = base.map(str::to_string);
            schema.types.insert("T".to_string(), type_def);
            assert_eq!(
                resolve_type_schema(&schema, "T"),
                expected,
                "base {base:?}, uri {uri}"
            );
        }
    }

    #[test]
    fn custom_type_edge_cases_resolve_to_string() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "\
name: t
types:
  Bare: {}
  Loopy:
    typeof: Loopy
  Dangling: {typeof: Missing, pattern: '^x'}
",
        )
        .expect("parse schema");
        // A type with neither `typeof` nor `base` defaults to string.
        assert_eq!(
            resolve_type_schema(&schema, "Bare"),
            json!({ "type": "string" })
        );
        // A `typeof` cycle terminates at string rather than recursing forever.
        assert_eq!(
            resolve_type_schema(&schema, "Loopy"),
            json!({ "type": "string" })
        );
        let mut dangling = SlotDefinition::new("dangling");
        dangling.range = Some("Dangling".to_string());
        assert_eq!(
            slot_value_schema(&dangling, &schema),
            json!({ "type": "string", "pattern": "^x" }),
            "a `typeof` naming no type keeps the type's own pattern"
        );
    }

    #[test]
    fn any_of_range_projects_to_anyof() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "\
name: cellar
classes:
  Wine:
    tree_root: true
    attributes:
      origin:
        any_of:
          - range: Region
          - range: string
  Region:
    attributes:
      id:
        range: string
        required: true
",
        )
        .expect("parse schema");
        let doc = build_json_schema(&schema);
        assert_eq!(
            without_null(&doc["$defs"]["Wine"]["properties"]["origin"]),
            json!({ "anyOf": [ { "$ref": "#/$defs/Region" }, { "type": "string" } ] })
        );

        // Oracle: either branch validates; a value matching neither fails.
        let v = jsonschema::validator_for(&doc).expect("document compiles");
        assert!(
            v.is_valid(&json!({ "origin": { "id": "beaujolais" } })),
            "the class-ref branch should validate"
        );
        assert!(
            v.is_valid(&json!({ "origin": "Beaujolais" })),
            "the string branch should validate"
        );
        assert!(
            !v.is_valid(&json!({ "origin": 42 })),
            "a value matching neither branch should fail"
        );
    }

    /// Each inlining declaration with the authored forms LinkML's validator
    /// (linkml-runtime 1.12.0) accepts for it; it rejects every other form.
    /// `conformance/probe_inlining.py` prints the grid this is read from.
    const LINKML_ACCEPTS: &[(&str, &[&str])] = &[
        ("{range: Item, multivalued: true}", &["list of ids"]),
        (
            "{range: Item, multivalued: true, inlined: true}",
            &[
                "dict keyed by id",
                "one object",
                "one note object",
                "dict keyed by code",
            ],
        ),
        (
            "{range: Item, multivalued: true, inlined_as_list: true}",
            &["list of objects"],
        ),
        (
            "{range: Item, multivalued: true, inlined: false}",
            &["list of ids"],
        ),
        ("{range: Item}", &["one id"]),
        ("{range: Item, inlined: true}", &["one object"]),
        ("{range: Numbered}", &["one integer"]),
        (
            "{range: Note, multivalued: true}",
            &["list of note objects"],
        ),
        (
            "{range: Note, multivalued: true, inlined: false}",
            &["list of note objects"],
        ),
        (
            "{range: Note, multivalued: true, inlined: true}",
            &["list of note objects"],
        ),
        ("{range: Note}", &["one note object"]),
        (
            "{range: Keyed, multivalued: true}",
            &[
                "dict keyed by id",
                "one object",
                "one note object",
                "dict keyed by code",
            ],
        ),
        (
            "{range: Keyed, multivalued: true, inlined: true}",
            &[
                "dict keyed by id",
                "one object",
                "one note object",
                "dict keyed by code",
            ],
        ),
        (
            "{range: Keyed, multivalued: true, inlined: false}",
            &[
                "dict keyed by id",
                "one object",
                "one note object",
                "dict keyed by code",
            ],
        ),
        (
            "{range: Keyed, multivalued: true, inlined_as_list: true}",
            &["list of keyed objects"],
        ),
    ];

    #[test]
    fn instance_data_validates_as_linkml_validates_it_for_every_inlining() {
        let forms = [
            ("list of ids", json!({ "items": ["a", "b"] })),
            (
                "list of objects",
                json!({ "items": [{ "id": "a", "label": "A" }, { "id": "b" }] }),
            ),
            (
                "dict keyed by id",
                json!({ "items": { "a": { "label": "A" }, "b": {} } }),
            ),
            ("one id", json!({ "items": "a" })),
            ("one integer", json!({ "items": 5 })),
            (
                "one object",
                json!({ "items": { "id": "a", "label": "A" } }),
            ),
            (
                "list of note objects",
                json!({ "items": [{ "text": "x" }] }),
            ),
            ("one note object", json!({ "items": { "text": "x" } })),
            (
                "list of keyed objects",
                json!({ "items": [{ "code": "a", "label": "A" }] }),
            ),
            (
                "dict keyed by code",
                json!({ "items": { "a": { "label": "A" } } }),
            ),
        ];
        let mut disagreements = Vec::new();
        for (slot, accepted) in LINKML_ACCEPTS {
            let schema: SchemaDefinition = serde_norway::from_str(&format!(
                "\
name: t
classes:
  Container:
    tree_root: true
    attributes:
      items: {slot}
  Item:
    attributes:
      id: {{identifier: true}}
      label: {{}}
  Note:
    attributes:
      text: {{}}
  Keyed:
    attributes:
      code: {{key: true}}
      label: {{}}
  Numbered:
    attributes:
      n: {{identifier: true, range: integer}}
"
            ))
            .expect("parse schema");
            let doc = build_json_schema(&schema);
            let v = jsonschema::validator_for(&doc)
                .unwrap_or_else(|e| panic!("{slot}: the document compiles: {e}"));
            for (form, data) in &forms {
                let linkml = accepted.contains(form);
                if v.is_valid(data) != linkml {
                    disagreements.push(format!(
                        "{slot} | {form}: LinkML {}, panschema {}",
                        if linkml { "accepts" } else { "rejects" },
                        if linkml { "rejects" } else { "accepts" },
                    ));
                }
            }
        }
        assert!(
            disagreements.is_empty(),
            "panschema's JSON Schema disagrees with LinkML on:\n{}",
            disagreements.join("\n")
        );
    }

    #[test]
    fn a_bare_dict_entry_is_the_scalar_its_one_open_slot_takes() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "\
name: t
classes:
  Library:
    tree_root: true
    attributes:
      shelves: {range: Shelf, multivalued: true}
      bins: {range: Bin, multivalued: true}
  Shelf:
    attributes:
      code: {key: true}
      holds: {range: Book}
  Book:
    attributes:
      isbn: {identifier: true}
  Bin:
    attributes:
      code: {key: true}
      note: {range: Note}
  Note:
    attributes:
      text: {}
",
        )
        .expect("parse schema");
        let v = jsonschema::validator_for(&build_json_schema(&schema)).expect("compiles");
        assert!(
            v.is_valid(&json!({ "shelves": { "s1": "978-0" } })),
            "an open slot that references takes the referenced id"
        );
        assert!(
            !v.is_valid(&json!({ "shelves": { "s1": { "isbn": "978-0" } } })),
            "a bare entry does not embed the referenced record"
        );
        assert!(
            !v.is_valid(&json!({ "bins": { "b1": "loose" } })),
            "no scalar stands for an open slot that holds its record inline"
        );
        assert!(
            v.is_valid(&json!({ "bins": { "b1": { "note": { "text": "loose" } } } })),
            "the full entry still validates"
        );
        assert!(
            v.is_valid(&json!({ "shelves": { "s1": null } })),
            "an entry with a null body is a record carrying only its key"
        );
    }
}
