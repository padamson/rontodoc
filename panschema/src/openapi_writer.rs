//! OpenAPI writer
//!
//! Projects the LinkML IR to the **`components/schemas`** of an OpenAPI 3.1
//! document. OpenAPI 3.1's schema dialect *is* JSON Schema 2020-12, so this
//! reuses the [`crate::json_schema_writer`]'s per-class object schemas verbatim
//! and only retargets the inter-class `$ref`s from `#/$defs/<Class>` (the
//! JSON-Schema location) to `#/components/schemas/<Class>` (the OpenAPI one),
//! then wraps them in a minimal `openapi`/`info`/`components` envelope.
//!
//! LinkML models the *data model*, not HTTP operations, so a schema alone
//! gives schema components only. [`OpenApiWriter::with_operations`] adds the
//! `paths` of a service over the schema's records (see
//! [`crate::openapi_operations`]).

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use serde_json::{Value, json};

use crate::io::{IoError, IoResult, Writer};
use crate::json_schema_writer::{Projection, build_class_defs, id_optional_def};
use crate::linkml::SchemaDefinition;
use crate::manifest::OperationsConfig;
use crate::openapi_operations::add_operations;
use crate::server_assigned::{server_assigned_issues, server_assigned_slots};

/// Writer for an OpenAPI 3.1 document (`.json`): the schema's classes as
/// `components/schemas`, and the paths of a service over them when it is
/// given [`with_operations`](Self::with_operations).
#[derive(Default)]
pub struct OpenApiWriter {
    operations: Option<OperationsConfig>,
}

impl OpenApiWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Describe a service's operations too, as a manifest's
    /// `[generate.<name>.operations]` configures them.
    ///
    /// ```
    /// use panschema::linkml::SchemaDefinition;
    /// use panschema::manifest::{OperationsConfig, RootOperations};
    /// use panschema::openapi_writer::OpenApiWriter;
    ///
    /// let schema: SchemaDefinition = serde_norway::from_str(
    ///     "
    /// id: https://example.org/depot
    /// name: depot
    /// classes:
    ///   Depot:
    ///     tree_root: true
    ///     attributes:
    ///       shipments: {range: Shipment, multivalued: true, inlined_as_list: true}
    ///   Shipment:
    ///     attributes:
    ///       id: {identifier: true}
    /// ",
    /// )?;
    /// let root = RootOperations { prefix: "/v2".to_string() };
    /// let operations = OperationsConfig {
    ///     roots: [("Depot".to_string(), root)].into(),
    /// };
    ///
    /// let document = OpenApiWriter::new().with_operations(operations).document(&schema)?;
    /// let list = &document["paths"]["/v2/shipments"]["get"];
    /// assert_eq!(list["operationId"], "listShipments");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn with_operations(mut self, operations: OperationsConfig) -> Self {
        self.operations = Some(operations);
        self
    }

    /// The document [`write`](Writer::write) writes. Refused when the
    /// `server_assigned` annotation on a class's slot is defective, or the operations and the
    /// schema do not fit together.
    pub fn document(&self, schema: &SchemaDefinition) -> IoResult<Value> {
        let issues = server_assigned_issues(schema);
        if let Some(issue) = issues.iter().find(|issue| issue.governs) {
            return Err(IoError::Write(issue.message()));
        }
        let mut document = build_openapi(schema);
        if let Some(operations) = &self.operations {
            add_operations(&mut document, schema, operations)
                .map_err(|e| IoError::Write(e.to_string()))?;
        }
        Ok(document)
    }
}

impl Writer for OpenApiWriter {
    fn write(&self, schema: &SchemaDefinition, output: &Path) -> IoResult<()> {
        let doc = self.document(schema)?;
        crate::io::ensure_output_parent(output)?;
        let file = File::create(output).map_err(IoError::Io)?;
        serde_json::to_writer_pretty(BufWriter::new(file), &doc)
            .map_err(|e| IoError::Write(format!("JSON serialization failed: {e}")))?;
        Ok(())
    }

    fn format_id(&self) -> &str {
        "openapi"
    }
}

/// Build the OpenAPI 3.1 document: the JSON-Schema class definitions under
/// `components/schemas`, with their `$ref`s retargeted, in an
/// `openapi`/`info`/`components` envelope. `info.title` is the schema's title
/// (or name); `info.version` its `version` (or `0.0.0` when unset).
pub fn build_openapi(schema: &SchemaDefinition) -> Value {
    let mut schemas = components(schema, Projection::Record);
    mark_server_assigned(&mut schemas, schema);

    let title = schema.title.clone().unwrap_or_else(|| schema.name.clone());
    let version = schema
        .version
        .clone()
        .unwrap_or_else(|| "0.0.0".to_string());

    json!({
        "openapi": "3.1.0",
        "info": { "title": title, "version": version },
        "components": { "schemas": Value::Object(schemas) },
    })
}

/// Each class's object as a component, its `$ref`s to other components.
pub(crate) fn components(
    schema: &SchemaDefinition,
    projection: Projection,
) -> serde_json::Map<String, Value> {
    let mut components = build_class_defs(schema, projection);
    components.values_mut().for_each(retarget_refs);
    components
}

/// Mark each slot the server assigns `readOnly` in every component of its
/// class.
fn mark_server_assigned(schemas: &mut serde_json::Map<String, Value>, schema: &SchemaDefinition) {
    for class in schema.classes.keys() {
        let assigned = server_assigned_slots(schema, class);
        for name in [class.clone(), id_optional_def(class)] {
            for slot in assigned.keys() {
                if let Some(Value::Object(property)) = schemas
                    .get_mut(&name)
                    .and_then(|component| component["properties"].get_mut(slot))
                {
                    property.insert("readOnly".to_string(), json!(true));
                }
            }
        }
    }
}

/// Rewrite every `$ref` pointing at the JSON-Schema `#/$defs/<Class>` location
/// to the OpenAPI `#/components/schemas/<Class>` one, in place and recursively.
fn retarget_refs(value: &mut Value) {
    visit_refs(value, &mut |target| {
        if let Some(rest) = target.strip_prefix("#/$defs/") {
            *target = format!("#/components/schemas/{rest}");
        }
    });
}

/// Call `visit` on the target of every `$ref` in `value`, at any depth.
pub(crate) fn visit_refs(value: &mut Value, visit: &mut impl FnMut(&mut String)) {
    match value {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                match value {
                    Value::String(target) if key == "$ref" => visit(target),
                    _ => visit_refs(value, visit),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| visit_refs(item, visit)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cellar_schema() -> SchemaDefinition {
        let mut schema: SchemaDefinition = serde_norway::from_str(
            "\
name: cellar
title: Wine Cellar
version: 2.1.0
classes:
  Wine:
    attributes:
      name:
        range: string
        required: true
      region:
        range: Region
      origin:
        any_of:
          - range: Region
          - range: string
      made_by:
        range: Winery
      neighbors:
        range: Winery
        multivalued: true
        inlined: true
  Region:
    attributes:
      id:
        range: string
        required: true
  Winery:
    attributes:
      id:
        identifier: true
      name:
        range: string
      founded:
        range: integer
",
        )
        .expect("parse schema");
        for (name, class) in schema.classes.iter_mut() {
            class.name = name.clone();
        }
        schema
    }

    #[test]
    fn envelope_carries_info_and_components() {
        let doc = build_openapi(&cellar_schema());
        assert_eq!(doc["openapi"], "3.1.0");
        assert_eq!(doc["info"]["title"], "Wine Cellar");
        assert_eq!(doc["info"]["version"], "2.1.0");
        // Every class becomes a component schema.
        assert_eq!(doc["components"]["schemas"]["Wine"]["type"], "object");
        assert_eq!(doc["components"]["schemas"]["Region"]["type"], "object");
    }

    #[test]
    fn class_refs_retarget_to_components_schemas() {
        let doc = build_openapi(&cellar_schema());
        // The class-ranged slot refs the OpenAPI components location, not `$defs`.
        assert_eq!(
            doc["components"]["schemas"]["Wine"]["properties"]["region"],
            json!({ "anyOf": [ { "$ref": "#/components/schemas/Region" }, { "type": "null" } ] })
        );
        // A `$ref` nested inside an `anyOf` array is retargeted too (the
        // recursion has to descend into arrays, not just objects).
        assert_eq!(
            doc["components"]["schemas"]["Wine"]["properties"]["origin"],
            json!({ "anyOf": [
                { "$ref": "#/components/schemas/Region" },
                { "type": "string" },
                { "type": "null" }
            ] })
        );
        // No JSON-Schema `#/$defs/` ref survives anywhere in the document.
        assert!(
            !serde_json::to_string(&doc).unwrap().contains("#/$defs/"),
            "all $refs must be retargeted to #/components/schemas/"
        );
    }

    #[test]
    fn a_description_that_reads_like_a_reference_is_left_alone() {
        let mut schema = cellar_schema();
        let text = "#/$defs/Wine is where JSON Schema keeps it";
        schema
            .classes
            .get_mut("Wine")
            .expect("the class")
            .description = Some(text.to_string());

        let doc = build_openapi(&schema);

        assert_eq!(doc["components"]["schemas"]["Wine"]["description"], text);
    }

    #[test]
    fn title_and_version_fall_back_when_unset() {
        let mut schema = SchemaDefinition::new("bare");
        schema
            .classes
            .insert("C".to_string(), crate::linkml::ClassDefinition::new("C"));
        let doc = build_openapi(&schema);
        assert_eq!(doc["info"]["title"], "bare");
        assert_eq!(doc["info"]["version"], "0.0.0");
    }

    // Oracle: each component schema is a usable JSON Schema — validated by
    // rebuilding a JSON-Schema `$defs` bundle from the components (refs read
    // within the same document) and checking a conforming/nonconforming Wine.
    #[test]
    fn component_schemas_validate_instances() {
        let doc = build_openapi(&cellar_schema());
        // Rebuild a self-contained JSON-Schema doc: the OpenAPI `$ref`s already
        // point within `#/components/schemas`, so mirror that container so they
        // resolve, and point the root at Wine.
        let bundle = json!({
            "$ref": "#/components/schemas/Wine",
            "components": doc["components"].clone(),
        });
        let v = jsonschema::validator_for(&bundle).expect("component schemas compile");
        assert!(
            v.is_valid(&json!({ "name": "Morgon", "region": { "id": "beaujolais" } })),
            "a well-formed instance validates"
        );
        assert!(
            !v.is_valid(&json!({ "region": { "id": "x" } })),
            "a missing required property fails"
        );
        assert!(
            !v.is_valid(&json!({ "name": "x", "region": "not-an-object" })),
            "a scalar where a class ref is declared fails"
        );
        assert!(
            v.is_valid(&json!({ "name": "x", "made_by": "foillard" })),
            "a reference to an identified class is its id"
        );
        assert!(
            !v.is_valid(&json!({ "name": "x", "made_by": { "id": "foillard" } })),
            "a reference does not embed the record"
        );
        assert!(
            v.is_valid(
                &json!({ "name": "x", "neighbors": { "lapierre": { "name": "Lapierre" } } })
            ),
            "a dict entry leaves out the id its key carries"
        );
    }
}
