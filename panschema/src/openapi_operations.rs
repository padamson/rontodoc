//! The operations of a service over a schema's records, for the OpenAPI
//! output: the paths of each resource, and the components only they use.
//!
//! A resource is a class whose identified records a `tree_root` holds in a
//! collection. Its URL is the root's prefix and the name of the slot that
//! holds it, so no plural is guessed. The conventions (client-chosen
//! identifiers, `PUT` to create and to update, `If-Match` against the
//! record's revision, problem+json errors) are described in
//! `docs/features/66-operations-in-the-openapi-output.md`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::casing::pascal_case;
use crate::json_schema_writer::{Projection, class_range, id_optional_def};
use crate::linkml::SchemaDefinition;
use crate::linkml_resolve::{
    Holding, InliningHolders, holding, is_inlined, resolve_effective_slots,
};
use crate::manifest::{OperationsConfig, is_url_segment};
use crate::openapi_writer::{components, visit_refs};
use crate::server_assigned::{ServerAssigned, server_assigned_slots};

/// Why a schema and a manifest's `operations` section describe no document.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum OperationsError {
    #[error("`operations.roots` names `{0}`, which is not a `tree_root` class of the schema")]
    NotARoot(String),
    #[error(
        "class `{class}` has the name of a component the operations add to the document; \
         rename the class"
    )]
    ComponentNameTaken { class: String },
    #[error(
        "`{first}` and `{second}` would share the URL `{url}`; give their roots different prefixes"
    )]
    SharedUrl {
        url: String,
        first: String,
        second: String,
    },
    #[error(
        "`{first}` and `{second}` would share the operation id `{id}`; rename a slot or a class"
    )]
    SharedOperationId {
        id: String,
        first: String,
        second: String,
    },
    #[error("`{0}` cannot be part of a URL as it is written")]
    NotAUrlSegment(String),
    #[error("{0}")]
    Prefix(String),
}

/// A class whose records a root holds in one collection, and so can be
/// listed and named by a URL.
struct Resource<'s> {
    root: &'s str,
    /// The root's slot that holds the records.
    collection: String,
    class: &'s str,
    /// The slot whose value names a record in a URL.
    identifier: String,
    /// Whether the server keeps a revision, and so an `ETag`, of a record.
    revisioned: bool,
}

/// Add to `document` the paths of every resource and the components they use.
pub(crate) fn add_operations(
    document: &mut Value,
    schema: &SchemaDefinition,
    config: &OperationsConfig,
) -> Result<(), OperationsError> {
    if let Some(name) = config
        .roots
        .keys()
        .find(|name| !schema.classes.get(*name).is_some_and(|c| c.tree_root))
    {
        return Err(OperationsError::NotARoot(name.clone()));
    }
    config.check_prefixes().map_err(OperationsError::Prefix)?;
    let (resources, _) = collections(schema);

    let mut paths = Map::new();
    let mut held_at: BTreeMap<String, String> = BTreeMap::new();
    let mut named: BTreeMap<String, String> = BTreeMap::new();
    for resource in &resources {
        let identifier = &resource.identifier;
        for segment in [&resource.collection, identifier] {
            if !is_url_segment(segment) {
                return Err(OperationsError::NotAUrlSegment(segment.clone()));
            }
        }
        let prefix = config
            .roots
            .get(resource.root)
            .map_or("", |root| root.prefix.as_str());
        let url = format!("{prefix}/{}", resource.collection);
        let holder = format!("{}.{}", resource.root, resource.collection);
        if let Some(first) = held_at.insert(url.clone(), holder.clone()) {
            return Err(OperationsError::SharedUrl {
                url,
                first,
                second: holder,
            });
        }
        let ids = OperationIds::of(resource, &resources);
        for id in [ids.list.clone(), format!("read{}", ids.record)] {
            if let Some(first) = named.insert(id.clone(), holder.clone()) {
                return Err(OperationsError::SharedOperationId {
                    id,
                    first,
                    second: holder,
                });
            }
        }
        // The record's own property for the slot, so the two read alike.
        let id_schema =
            document["components"]["schemas"][resource.class]["properties"][identifier].clone();
        paths.insert(
            format!("{url}/{{{identifier}}}"),
            item_path(resource, &ids, id_schema),
        );
        paths.insert(url, collection_path(resource, &ids));
    }

    let schemas = document["components"]["schemas"]
        .as_object_mut()
        .expect("the document has component schemas");
    let mut added = request_components(schemas, schema, &resources);
    for resource in &resources {
        added.insert(format!("{}Page", resource.class), page(resource.class));
        if resource.revisioned {
            added.insert(format!("{}Stale", resource.class), stale(resource.class));
        }
    }
    if !resources.is_empty() {
        added.insert("Problem".to_string(), problem());
    }
    if let Some(class) = added.keys().find(|name| schemas.contains_key(*name)) {
        return Err(OperationsError::ComponentNameTaken {
            class: class.clone(),
        });
    }
    schemas.extend(added);
    document["paths"] = Value::Object(paths);
    Ok(())
}

/// One sentence per slot whose records get no paths, naming their class and
/// why, or one for the schema where its roots hold no records at all.
pub fn classes_without_operations(schema: &SchemaDefinition) -> Vec<String> {
    let (resources, mut left_out) = collections(schema);
    if resources.is_empty() && left_out.is_empty() {
        let reason = if schema.classes.values().any(|class| class.tree_root) {
            "no `tree_root` class holds a collection of records"
        } else {
            "no class is a `tree_root`, which holds the records a service serves"
        };
        left_out.push(format!("the schema gets no paths: {reason}"));
    }
    left_out.extend(parts_without_operations(schema, &resources));
    left_out
}

/// A sentence for each slot that holds identified records within a resource,
/// directly or through its other parts.
fn parts_without_operations(schema: &SchemaDefinition, resources: &[Resource<'_>]) -> Vec<String> {
    let mut left_out = Vec::new();
    let mut unvisited: Vec<&str> = resources.iter().map(|r| r.class).collect();
    let mut visited: BTreeSet<&str> = BTreeSet::new();
    while let Some(holder) = unvisited.pop() {
        if !visited.insert(holder) {
            continue;
        }
        for (name, slot) in resolve_effective_slots(&schema.classes[holder], schema) {
            let branches = slot.any_of.iter().map(|branch| &branch.range);
            let ranges = std::iter::once(&slot.range)
                .filter(|_| slot.any_of.is_empty())
                .chain(branches);
            for range in ranges.flatten() {
                let Some((class, definition)) = schema.classes.get_key_value(range) else {
                    continue;
                };
                let slots = resolve_effective_slots(definition, schema);
                if !is_inlined(&slot, &slots) {
                    continue;
                }
                unvisited.push(class);
                if slots.values().any(|slot| slot.identifier) {
                    left_out.push(format!(
                        "the `{class}` records in `{name}` on `{holder}` get no paths: another \
                         record holds them, not a root"
                    ));
                }
            }
        }
    }
    left_out
}

/// The resources the schema's roots hold, and a sentence for each record a
/// root holds that is none.
fn collections(schema: &SchemaDefinition) -> (Vec<Resource<'_>>, Vec<String>) {
    let mut resources: Vec<Resource<'_>> = Vec::new();
    let mut left_out = Vec::new();
    let holders = InliningHolders::new(schema);
    for (root, definition) in schema.classes.iter().filter(|(_, c)| c.tree_root) {
        let mut held: BTreeMap<&str, Vec<Resource<'_>>> = BTreeMap::new();
        for (collection, slot) in resolve_effective_slots(definition, schema) {
            if !slot.any_of.is_empty() {
                if slot
                    .any_of
                    .iter()
                    .filter_map(|branch| branch.range.as_deref())
                    .any(|range| schema.classes.contains_key(range))
                {
                    left_out.push(format!(
                        "`{collection}` on `{root}` ranges over an `any_of` of classes, so its \
                         records get no paths"
                    ));
                }
                continue;
            }
            let Some((class, range)) = class_range(&slot, schema) else {
                continue;
            };
            let slots = resolve_effective_slots(range, schema);
            let holds = holding(&slot, &slots);
            if matches!(holds, Holding::Reference(_)) {
                continue;
            }
            let identifier = slots.iter().find(|(_, slot)| slot.identifier);
            let reason = if holds == Holding::Record {
                "holds one record, not a collection"
            } else if range.is_abstract_or_mixin() {
                "holds records of an abstract class, which has none of its own"
            } else if holders.of(class).contains(class) {
                "holds records of a class that holds itself, so its URLs would have no end"
            } else if let Some((name, _)) = identifier {
                held.entry(class).or_default().push(Resource {
                    root,
                    collection,
                    class,
                    identifier: name.clone(),
                    revisioned: server_assigned_slots(schema, class)
                        .values()
                        .any(|assigned| *assigned == ServerAssigned::Revision),
                });
                continue;
            } else {
                "holds records with no identifier, which no URL can name"
            };
            left_out.push(format!(
                "`{class}` gets no paths: `{collection}` on `{root}` {reason}"
            ));
        }
        for (class, mut holders) in held {
            if let [_] = holders.as_slice() {
                resources.append(&mut holders);
            } else {
                let slots: Vec<_> = holders.iter().map(|r| r.collection.as_str()).collect();
                left_out.push(format!(
                    "`{class}` gets no paths: `{root}` holds its records in more than one \
                     collection (`{}`)",
                    slots.join("`, `")
                ));
            }
        }
    }
    (resources, left_out)
}

/// The `operationId` of each of a resource's operations, unique in the
/// document because generators name functions by them.
struct OperationIds {
    list: String,
    /// What follows `read`, `put` and `delete`.
    record: String,
}

impl OperationIds {
    /// The slot names the listing and the class the rest. The root's name
    /// goes before both where another root's resource would take the same.
    fn of(resource: &Resource<'_>, all: &[Resource<'_>]) -> Self {
        let shared = all.iter().any(|other| {
            other.root != resource.root
                && (identifier_part(other.class) == identifier_part(resource.class)
                    || identifier_part(&other.collection) == identifier_part(&resource.collection))
        });
        let root = if shared {
            identifier_part(resource.root)
        } else {
            String::new()
        };
        OperationIds {
            list: format!("list{root}{}", identifier_part(&resource.collection)),
            record: format!("{root}{}", identifier_part(resource.class)),
        }
    }
}

/// `name` as part of an identifier: its words, each capitalized, without the
/// spaces and punctuation between them.
fn identifier_part(name: &str) -> String {
    pascal_case(&name.replace(|c: char| !c.is_alphanumeric(), "_"))
}

/// The path of the collection itself.
fn collection_path(resource: &Resource<'_>, ids: &OperationIds) -> Value {
    let class = resource.class;
    json!({
        "get": {
            "operationId": ids.list,
            "tags": [class],
            "summary": format!("List each {class}, a page at a time"),
            "parameters": [
                {
                    "name": "cursor",
                    "in": "query",
                    "description": "Where the page starts: the `next_cursor` of the page before",
                    "schema": { "type": "string" }
                },
                {
                    "name": "limit",
                    "in": "query",
                    "description": "The most records to return",
                    "schema": { "type": "integer", "minimum": 1 }
                }
            ],
            "responses": {
                "200": {
                    "description": "A page of records, in the order of their identifiers",
                    "content": content("application/json", &format!("{class}Page"))
                },
                "400": problem_response("A query parameter does not fit its schema")
            }
        }
    })
}

/// The path of one record in the collection.
fn item_path(resource: &Resource<'_>, ids: &OperationIds, id_schema: Value) -> Value {
    let (class, record) = (resource.class, &ids.record);
    let stored = |description: &str| {
        with_etag(
            resource,
            json!({ "description": description, "content": content("application/json", class) }),
        )
    };
    let if_match = |required: bool, description: &str| {
        let value = if resource.revisioned {
            "the record's `ETag`"
        } else {
            "`*`, since the record has no revision"
        };
        let mut parameter = json!({
            "name": "If-Match",
            "in": "header",
            "description": format!("{description}: {value}"),
            "schema": { "type": "string" }
        });
        if required {
            parameter["required"] = json!(true);
        }
        parameter
    };
    let missing = problem_response("There is no such record, or the caller may not see it");

    let mut put_responses = json!({
        "200": stored("The record as updated, or as an identical create had already stored it"),
        "201": stored("The record as created"),
        "400": problem_response("The body is not JSON"),
        "404": missing,
        "409": problem_response("The identifier or a unique key is taken"),
        "422": problem_response("The body does not fit its schema, or the record breaks a rule"),
        "428": problem_response(
            "The record exists and differs, and `If-Match` does not say which is meant"
        )
    });
    let mut delete_responses = json!({
        "204": { "description": "The record is deleted" },
        "404": missing,
        "409": problem_response("Another record still refers to this one"),
        "428": problem_response("`If-Match` does not say which record is meant")
    });
    if resource.revisioned {
        let changed = with_etag(
            resource,
            json!({
                "description": "`If-Match` is stale; the current record is in the body",
                "content": content("application/problem+json", &format!("{class}Stale"))
            }),
        );
        put_responses["412"] = changed.clone();
        delete_responses["412"] = changed;
    }

    json!({
        "parameters": [{
            "name": resource.identifier,
            "in": "path",
            "required": true,
            "schema": id_schema
        }],
        "get": {
            "operationId": format!("read{record}"),
            "tags": [class],
            "summary": format!("Read one {class}"),
            "responses": { "200": stored("The record"), "404": missing }
        },
        "put": {
            "operationId": format!("put{record}"),
            "tags": [class],
            "summary": format!("Create a {class}, or update it with `If-Match`"),
            "description": "The identifier in the body and the one in the URL are the same. \
                            An update leaves out the identified parts the record holds.",
            "parameters": [if_match(false, "Left out to create; to update")],
            "requestBody": {
                "required": true,
                "content": content("application/json", &format!("{class}Input"))
            },
            "responses": put_responses
        },
        "delete": {
            "operationId": format!("delete{record}"),
            "tags": [class],
            "summary": format!("Delete one {class}"),
            "parameters": [if_match(true, "The record to delete")],
            "responses": delete_responses
        }
    })
}

/// `response`, with the record's `ETag` where it has a revision.
fn with_etag(resource: &Resource<'_>, mut response: Value) -> Value {
    if resource.revisioned {
        response["headers"] = json!({
            "ETag": {
                "description": "The record's revision, to send back as `If-Match`",
                "required": true,
                "schema": { "type": "string" }
            }
        });
    }
    response
}

fn problem_response(description: &str) -> Value {
    json!({
        "description": description,
        "content": content("application/problem+json", "Problem")
    })
}

/// A body of `media` type holding the component `name`.
fn content(media: &str, name: &str) -> Value {
    json!({ media: { "schema": { "$ref": component_ref(name) } } })
}

fn component_ref(name: &str) -> String {
    format!("{COMPONENTS}{name}")
}

const COMPONENTS: &str = "#/components/schemas/";

/// One page of a listing.
fn page(class: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "items": { "type": "array", "items": { "$ref": component_ref(class) } },
            "next_cursor": {
                "type": ["string", "null"],
                "description": "The `cursor` of the next page; absent on the last"
            }
        },
        "required": ["items"],
        "additionalProperties": false
    })
}

/// The members RFC 9457 gives a problem; an API may add others.
fn problem() -> Value {
    json!({
        "type": "object",
        "description": "What went wrong, as RFC 9457 describes a problem",
        "properties": {
            "type": { "type": "string", "format": "uri-reference" },
            "title": { "type": "string" },
            "status": { "type": "integer" },
            "detail": { "type": "string" },
            "instance": { "type": "string", "format": "uri-reference" }
        }
    })
}

/// The problem a stale `If-Match` gets, with the record as it is now.
fn stale(class: &str) -> Value {
    let mut stale = problem();
    stale["description"] = json!("The problem, and the record as it is now");
    stale["properties"]["current"] = json!({ "$ref": component_ref(class) });
    stale["required"] = json!(["current"]);
    stale
}

/// The components the requests need beside the records' own: one per
/// resource, and one per part a request holds that differs from the record.
fn request_components(
    records: &Map<String, Value>,
    schema: &SchemaDefinition,
    resources: &[Resource<'_>],
) -> Map<String, Value> {
    let mut requests: BTreeMap<String, (Value, BTreeSet<String>)> =
        components(schema, Projection::Request)
            .into_iter()
            .map(|(name, request)| {
                let held = component_refs(&request);
                (name, (request, held))
            })
            .collect();

    let mut differ: BTreeSet<String> = requests
        .iter()
        .filter(|(name, (request, _))| records.get(*name) != Some(request))
        .map(|(name, _)| name.clone())
        .chain(resources.iter().map(|r| r.class.to_string()))
        .collect();
    // A component that holds one that differs differs too.
    let mut unvisited: Vec<String> = differ.iter().cloned().collect();
    while let Some(part) = unvisited.pop() {
        for (name, (_, held)) in &requests {
            if held.contains(&part) && differ.insert(name.clone()) {
                unvisited.push(name.clone());
            }
        }
    }

    let mut added = Map::new();
    let mut reached: Vec<String> = resources.iter().map(|r| r.class.to_string()).collect();
    while let Some(name) = reached.pop() {
        if !differ.contains(&name) {
            continue;
        }
        let Some((mut request, held)) = requests.remove(&name) else {
            continue;
        };
        reached.extend(held);
        visit_refs(&mut request, &mut |target| {
            if let Some(held) = target
                .strip_prefix(COMPONENTS)
                .filter(|held| differ.contains(*held))
            {
                *target = component_ref(&request_name(held));
            }
        });
        added.insert(request_name(&name), request);
    }
    added
}

/// The name of the request's component beside the record's `name`.
fn request_name(name: &str) -> String {
    match name.strip_suffix(&id_optional_def("")) {
        Some(class) => id_optional_def(&format!("{class}Input")),
        None => format!("{name}Input"),
    }
}

/// The names of the components `value` refers to.
fn component_refs(value: &Value) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    visit_refs(&mut value.clone(), &mut |target| {
        found.extend(target.strip_prefix(COMPONENTS).map(str::to_string));
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::RootOperations;
    use crate::openapi_writer::OpenApiWriter;

    const DEPOT: &str = include_str!("../tests/fixtures/depot_service.yaml");
    const OPENAPI_3_1: &str = include_str!("../tests/fixtures/openapi-3.1-2022-10-07.schema.json");

    fn schema(text: &str) -> SchemaDefinition {
        let mut schema: SchemaDefinition = serde_norway::from_str(text).expect("schema");
        crate::linkml_resolve::materialize_default_range(&mut schema);
        schema
    }

    /// The operations of a service whose `Depot` paths begin with `/v2`.
    fn v2() -> OperationsConfig {
        toml::from_str("[roots.Depot]\nprefix = \"/v2\"\n").expect("operations")
    }

    fn try_document(text: &str, config: OperationsConfig) -> Result<Value, String> {
        OpenApiWriter::new()
            .with_operations(config)
            .document(&schema(text))
            .map_err(|e| e.to_string())
    }

    fn document(text: &str) -> Value {
        try_document(text, OperationsConfig::default()).expect("a document")
    }

    fn depot() -> Value {
        try_document(DEPOT, v2()).expect("a document")
    }

    /// A schema with one root, `R`, holding `items`, and these classes.
    fn holding(root_slots: &str, classes: &str) -> String {
        format!(
            "id: https://example.org/r\nname: r\ndefault_range: string\nclasses:\n  R:\n    \
             tree_root: true\n    attributes:\n{root_slots}{classes}"
        )
    }

    const ITEM: &str = "  Item:\n    attributes:\n      id: {identifier: true}\n";
    const ITEMS: &str = "      items: {range: Item, multivalued: true, inlined_as_list: true}\n";

    fn conforms_to_openapi_3_1(document: &Value) -> Result<(), String> {
        let official: Value = serde_json::from_str(OPENAPI_3_1).expect("the official schema");
        jsonschema::validator_for(&official)
            .expect("the official schema compiles")
            .validate(document)
            .map_err(|e| format!("{e} at {}", e.instance_path()))
    }

    fn refs(value: &Value, found: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                for (key, value) in map {
                    match value {
                        Value::String(target) if key == "$ref" => {
                            found.insert(target.clone());
                        }
                        _ => refs(value, found),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| refs(item, found)),
            _ => {}
        }
    }

    /// A validator of the document's component `name`.
    fn component(document: &Value, name: &str) -> jsonschema::Validator {
        jsonschema::validator_for(&json!({
            "$ref": format!("#/components/schemas/{name}"),
            "components": document["components"],
        }))
        .expect("the component compiles")
    }

    #[test]
    fn the_document_conforms_to_the_openapi_initiatives_own_schema() {
        let document = depot();

        assert_eq!(conforms_to_openapi_3_1(&document), Ok(()));
        let mut undescribed = document.clone();
        undescribed["paths"]["/v2/shipments"]["get"]["responses"]["200"]
            .as_object_mut()
            .expect("a response")
            .remove("description");
        assert!(
            conforms_to_openapi_3_1(&undescribed).is_err(),
            "the validator refuses a response with no description"
        );
    }

    /// OpenAPI's own schema takes any object for a component, so each is
    /// checked against the dialect it is written in.
    #[test]
    fn every_component_is_a_json_schema() {
        let document = depot();
        let schemas = document["components"]["schemas"]
            .as_object()
            .expect("components");

        assert!(schemas.contains_key("ShipmentPage"), "{schemas:?}");
        for (name, schema) in schemas {
            assert!(
                jsonschema::draft202012::meta::is_valid(schema),
                "`{name}`: {schema}"
            );
        }
        assert_eq!(
            schemas["Shipment"]["properties"]["state"],
            json!({ "type": "string", "enum": ["open", "sealed"] })
        );
    }

    #[test]
    fn every_reference_in_the_document_names_something_in_it() {
        let document = depot();
        let mut found = BTreeSet::new();
        refs(&document, &mut found);

        let dangling: Vec<_> = found
            .iter()
            .filter(|r| {
                r.strip_prefix('#')
                    .and_then(|pointer| document.pointer(pointer))
                    .is_none()
            })
            .collect();

        assert!(
            found.contains("#/components/schemas/ShipmentInput"),
            "{found:?}"
        );
        assert_eq!(dangling, Vec::<&String>::new());
    }

    /// (method, operationId, parameters, statuses) of each operation at `path`.
    fn operations(document: &Value, path: &str) -> Vec<(String, String, Vec<String>, Vec<String>)> {
        document["paths"][path]
            .as_object()
            .unwrap_or_else(|| panic!("`{path}` is in {}", document["paths"]))
            .iter()
            .filter(|(key, _)| *key != "parameters")
            .map(|(method, operation)| {
                assert_eq!(operation["tags"].as_array().map(Vec::len), Some(1));
                let shared = document["paths"][path]["parameters"].as_array();
                let own = operation["parameters"].as_array();
                (
                    method.clone(),
                    operation["operationId"]
                        .as_str()
                        .expect("an id")
                        .to_string(),
                    shared
                        .into_iter()
                        .chain(own)
                        .flatten()
                        .map(|p| {
                            let required = p["required"] == json!(true);
                            format!(
                                "{} {}{}",
                                p["in"].as_str().expect("a place"),
                                p["name"].as_str().expect("a name"),
                                if required { "!" } else { "" }
                            )
                        })
                        .collect(),
                    operation["responses"]
                        .as_object()
                        .expect("responses")
                        .keys()
                        .cloned()
                        .collect(),
                )
            })
            .collect()
    }

    fn operation(
        method: &str,
        id: &str,
        parameters: &[&str],
        statuses: &[&str],
    ) -> (String, String, Vec<String>, Vec<String>) {
        let owned = |items: &[&str]| items.iter().map(|i| i.to_string()).collect();
        (method.into(), id.into(), owned(parameters), owned(statuses))
    }

    #[test]
    fn a_resource_is_listed_read_put_and_deleted_and_each_names_its_errors() {
        let document = depot();

        assert_eq!(
            operations(&document, "/v2/shipments"),
            [operation(
                "get",
                "listShipments",
                &["query cursor", "query limit"],
                &["200", "400"]
            )]
        );
        assert_eq!(
            operations(&document, "/v2/shipments/{id}"),
            [
                operation(
                    "delete",
                    "deleteShipment",
                    &["path id!", "header If-Match!"],
                    &["204", "404", "409", "412", "428"]
                ),
                operation("get", "readShipment", &["path id!"], &["200", "404"]),
                operation(
                    "put",
                    "putShipment",
                    &["path id!", "header If-Match"],
                    &["200", "201", "400", "404", "409", "412", "422", "428"]
                ),
            ]
        );
    }

    /// Each response's status, media types and the component of each, and
    /// whether it carries an `ETag`.
    fn bodies(operation: &Value) -> BTreeMap<String, (Vec<(String, String)>, bool)> {
        operation["responses"]
            .as_object()
            .expect("responses")
            .iter()
            .map(|(status, response)| {
                let content = response["content"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(media, body)| {
                        let target = body["schema"]["$ref"].as_str().expect("a component");
                        let name = target.rsplit('/').next().expect("a name");
                        (media.clone(), name.to_string())
                    })
                    .collect();
                let etag = response["headers"].get("ETag").is_some();
                (status.clone(), (content, etag))
            })
            .collect()
    }

    fn body(media: &str, component: &str, etag: bool) -> (Vec<(String, String)>, bool) {
        (vec![(media.to_string(), component.to_string())], etag)
    }

    #[test]
    fn a_response_carries_the_record_and_its_etag_or_a_problem() {
        let document = depot();
        let item = &document["paths"]["/v2/shipments/{id}"];
        let record = || body("application/json", "Shipment", true);
        let problem = || body("application/problem+json", "Problem", false);

        assert_eq!(
            bodies(&item["put"]),
            BTreeMap::from([
                ("200".to_string(), record()),
                ("201".to_string(), record()),
                ("400".to_string(), problem()),
                ("404".to_string(), problem()),
                ("409".to_string(), problem()),
                (
                    "412".to_string(),
                    body("application/problem+json", "ShipmentStale", true)
                ),
                ("422".to_string(), problem()),
                ("428".to_string(), problem()),
            ])
        );
        assert_eq!(
            item["put"]["requestBody"],
            json!({
                "required": true,
                "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/ShipmentInput" }
                } }
            })
        );
        assert_eq!(bodies(&item["get"])["200"], record());
        assert_eq!(bodies(&item["delete"])["204"], (Vec::new(), false));
        assert_eq!(
            bodies(&document["paths"]["/v2/shipments"]["get"])["200"],
            body("application/json", "ShipmentPage", false)
        );
    }

    #[test]
    fn a_page_holds_records_and_a_cursor_that_the_last_page_leaves_out() {
        let page = component(&depot(), "CarrierPage");
        let carrier = json!({ "id": "depot:c1", "name": "Swift" });

        assert!(page.is_valid(&json!({ "items": [carrier], "next_cursor": "c1" })));
        assert!(page.is_valid(&json!({ "items": [] })));
        assert!(!page.is_valid(&json!({ "next_cursor": "c1" })));
        assert!(!page.is_valid(&json!({ "items": [{ "name": "no id" }] })));
    }

    #[test]
    fn a_stale_update_gets_the_problem_and_the_current_record() {
        let stale = component(&depot(), "CarrierStale");
        let carrier = json!({ "id": "depot:c1", "name": "Swift", "revision": 3 });

        assert!(stale.is_valid(&json!({ "status": 412, "title": "Stale", "current": carrier })));
        assert!(!stale.is_valid(&json!({ "status": 412, "title": "Stale" })));
        assert!(!stale.is_valid(&json!({ "status": "412", "current": carrier })));
    }

    #[test]
    fn a_class_with_no_revision_has_no_etag_and_is_never_stale() {
        let made = "      made: {range: datetime, annotations: {server_assigned: created_at}}\n";
        let document = document(&holding(ITEMS, &format!("{ITEM}{made}")));
        let item = &document["paths"]["/items/{id}"];

        for method in ["get", "put", "delete"] {
            for (status, (content, etag)) in bodies(&item[method]) {
                assert!(!etag, "`{method}` {status} has no `ETag`");
                assert_ne!(status, "412", "`{method}`: {content:?}");
            }
        }
        assert_eq!(document["components"]["schemas"].get("ItemStale"), None);
    }

    #[test]
    fn a_server_assigned_slot_is_read_only_in_the_record_and_absent_from_the_request() {
        let document = depot();
        let schemas = &document["components"]["schemas"];
        let read_only = |component: &str| -> Vec<&String> {
            schemas[component]["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("`{component}` has properties"))
                .iter()
                .filter(|(_, property)| property["readOnly"] == json!(true))
                .map(|(slot, _)| slot)
                .collect()
        };

        for class in ["Shipment", "Parcel"] {
            assert_eq!(
                read_only(class),
                ["created_at", "revision", "updated_at"],
                "`{class}`"
            );
            let input = schemas[&format!("{class}Input")]["properties"]
                .as_object()
                .expect("a request component");
            for slot in ["created_at", "revision", "updated_at"] {
                assert!(!input.contains_key(slot), "`{class}Input` has no `{slot}`");
            }
        }

        let request = component(&document, "ShipmentInput");
        let shipment = json!({
            "id": "depot:s1",
            "name": "First",
            "carried_by": "depot:c1",
            "state": "open",
            "parcels": [{ "id": "depot:p1", "product": "depot:x" }],
            "notes": [{ "text": "fragile" }]
        });
        assert!(request.is_valid(&shipment));
        let mut revised = shipment.clone();
        revised["revision"] = json!(2);
        assert!(!request.is_valid(&revised), "a request sets no revision");
        let mut revised_part = shipment.clone();
        revised_part["parcels"][0]["revision"] = json!(2);
        assert!(
            !request.is_valid(&revised_part),
            "nor one of a part it holds"
        );
    }

    #[test]
    fn a_part_the_server_assigns_nothing_to_keeps_its_component_in_a_request() {
        let document = depot();
        let schemas = document["components"]["schemas"]
            .as_object()
            .expect("components");

        assert!(!schemas.contains_key("NoteInput"));
        assert!(
            !schemas.contains_key("DepotInput"),
            "a root is no resource, so no request carries it"
        );
        let mut found = BTreeSet::new();
        refs(&schemas["ShipmentInput"], &mut found);
        assert_eq!(
            found,
            BTreeSet::from(
                ["Note", "ParcelInput"].map(|name| format!("#/components/schemas/{name}"))
            )
        );
    }

    /// An update leaves identified parts out, so no request can require them,
    /// nor the slots the server assigns; everything else a record requires, a
    /// request does.
    #[test]
    fn a_request_requires_what_the_record_does_but_its_identified_parts_and_assigned_slots() {
        let text = holding(
            ITEMS,
            "  Item:\n    attributes:\n      id: {identifier: true}\n      \
             label: {required: true}\n      \
             rev: {range: integer, required: true, annotations: {server_assigned: revision}}\n      \
             parts: {range: Part, multivalued: true, inlined: true, required: true}\n      \
             main: {range: Part, inlined: true, required: true}\n      \
             sizes: {range: Size, multivalued: true, inlined_as_list: true, required: true}\n      \
             made_by: {range: Part, required: true}\n  \
             Part:\n    attributes:\n      id: {identifier: true}\n      \
             rev: {range: integer, annotations: {server_assigned: revision}}\n  \
             Size:\n    attributes:\n      width: {}\n",
        );
        let document = document(&text);
        let schemas = &document["components"]["schemas"];

        assert_eq!(
            schemas["ItemInput"]["required"],
            json!(["id", "label", "made_by", "sizes"])
        );
        assert_eq!(
            schemas["Item"]["required"],
            json!(["id", "label", "made_by", "main", "parts", "rev", "sizes"])
        );
        let request = component(&document, "ItemInput");
        let base = json!({ "id": "i", "label": "l", "made_by": "p", "sizes": [] });
        let with = |slot: &str, value: Value| {
            let mut data = base.clone();
            data[slot] = value;
            request.is_valid(&data)
        };
        assert!(with("parts", Value::Null) && with("main", Value::Null));
        assert!(with("parts", json!({ "p1": {} })), "keyed by the part's id");
        assert!(
            !with("parts", json!({ "p1": { "rev": 1 } })),
            "a part held by key has no assigned slot either"
        );
    }

    #[test]
    fn what_the_document_could_not_say_is_refused_naming_it() {
        let two_roots = holding(ITEMS, ITEM)
            + "  S:\n    tree_root: true\n    attributes:\n      \
               items: {range: Item, multivalued: true, inlined_as_list: true}\n";
        let none = OperationsConfig::default;
        for (text, config, names) in [
            (
                DEPOT.to_string(),
                toml::from_str("[roots.Shipment]\nprefix = \"/v2\"\n").expect("operations"),
                vec!["`Shipment`", "tree_root"],
            ),
            (
                holding(ITEMS, &format!("{ITEM}  ItemInput: {{}}\n")),
                none(),
                vec!["`ItemInput`"],
            ),
            (
                holding(ITEMS, &format!("{ITEM}  ItemPage: {{}}\n")),
                none(),
                vec!["`ItemPage`"],
            ),
            (
                holding(ITEMS, &format!("{ITEM}  Problem: {{}}\n")),
                none(),
                vec!["`Problem`"],
            ),
            (
                two_roots,
                none(),
                vec!["`R.items`", "`S.items`", "`/items`"],
            ),
            (
                holding(&ITEMS.replace("items", "my items"), ITEM),
                none(),
                vec!["`my items`"],
            ),
            (
                holding(ITEMS, &ITEM.replace("id:", "my/id:")),
                none(),
                vec!["`my/id`"],
            ),
        ] {
            let error = try_document(&text, config).expect_err(&format!("refused: {names:?}"));
            for name in names {
                assert!(error.contains(name), "`{error}` names {name}");
            }
        }
    }

    #[test]
    fn a_part_held_by_key_cannot_state_its_assigned_slot_as_a_bare_value() {
        let text = holding(
            ITEMS,
            &format!(
                "{ITEM}      parts: {{range: Part, multivalued: true, inlined: true}}\n      \
                 sizes: {{range: Size, multivalued: true, inlined: true}}\n  \
                 Part:\n    attributes:\n      id: {{identifier: true}}\n      \
                 rev: {{range: integer, annotations: {{server_assigned: revision}}}}\n  \
                 Size:\n    attributes:\n      id: {{identifier: true}}\n      \
                 width: {{range: integer}}\n"
            ),
        );
        let document = document(&text);
        let (record, request) = (
            component(&document, "Item"),
            component(&document, "ItemInput"),
        );
        let bare = json!({ "id": "i", "parts": { "p1": 7 } });

        assert!(record.is_valid(&bare), "a record's part may be compact");
        assert!(!request.is_valid(&bare), "a request sets no revision");
        for parts in [json!({ "p1": {} }), json!({ "p1": null })] {
            assert!(request.is_valid(&json!({ "id": "i", "parts": parts })));
        }
        assert!(
            request.is_valid(&json!({ "id": "i", "sizes": { "s1": 7 } })),
            "a slot the client sets may be compact"
        );
    }

    #[test]
    fn a_request_sets_no_assigned_slot_of_a_part_within_a_part() {
        let text = holding(
            ITEMS,
            &format!(
                "{ITEM}      box: {{range: Box, inlined: true}}\n  \
                 Box:\n    attributes:\n      \
                 parts: {{range: Part, multivalued: true, inlined_as_list: true}}\n  \
                 Part:\n    attributes:\n      label: {{}}\n      \
                 rev: {{range: integer, annotations: {{server_assigned: revision}}}}\n"
            ),
        );
        let request = component(&document(&text), "ItemInput");
        let boxed = |part: Value| json!({ "id": "i", "box": { "parts": [part] } });

        assert!(request.is_valid(&boxed(json!({ "label": "l" }))));
        assert!(!request.is_valid(&boxed(json!({ "label": "l", "rev": 1 }))));
    }

    #[test]
    fn a_required_union_is_optional_in_a_request_where_it_holds_identified_parts() {
        let text = holding(
            ITEMS,
            &format!(
                "{ITEM}      held: {{any_of: [{{range: Size}}, {{range: Part}}], multivalued: true, \
                 inlined_as_list: true, required: true}}\n      \
                 cited: {{any_of: [{{range: Part}}, {{range: string}}], required: true}}\n      \
                 sizes: {{any_of: [{{range: Size}}, {{range: string}}], required: true}}\n{}  \
                 Size:\n    attributes:\n      width: {{}}\n",
                ITEM.replace("Item", "Part")
            ),
        );

        assert_eq!(
            document(&text)["components"]["schemas"]["ItemInput"]["required"],
            json!(["cited", "id", "sizes"])
        );
    }

    #[test]
    fn an_identifier_that_names_another_record_is_that_records_identifier_in_the_url() {
        let text = holding(
            ITEMS,
            "  Item:\n    attributes:\n      user: {identifier: true, range: User}\n  \
             User:\n    attributes:\n      id: {identifier: true, range: integer}\n",
        );

        assert_eq!(
            document(&text)["paths"]["/items/{user}"]["parameters"][0]["schema"],
            json!({ "type": "integer" })
        );
        assert_eq!(
            depot()["paths"]["/v2/shipments/{id}"]["parameters"][0]["schema"],
            json!({ "type": "string" })
        );
    }

    #[test]
    fn two_operations_that_would_share_an_id_are_refused_naming_both() {
        let other = ITEM.replace("Item", "Other");
        let other_items = ITEMS.replace("Item,", "Other,");
        let root_s = "  S:\n    tree_root: true\n    attributes:\n      \
                      things: {range: Item, multivalued: true, inlined_as_list: true}\n";
        for (text, id, holders) in [
            (
                holding(
                    &format!(
                        "{}{}",
                        ITEMS.replace("items", "line_items"),
                        other_items.replace("items", "lineItems")
                    ),
                    &format!("{ITEM}{other}"),
                ),
                "`listLineItems`",
                ["`R.lineItems`", "`R.line_items`"],
            ),
            (
                holding(
                    &format!(
                        "{ITEMS}      more: {{range: RItem, multivalued: true, inlined_as_list: true}}\n"
                    ),
                    &format!("{ITEM}{}{root_s}", ITEM.replace("Item", "RItem")),
                ),
                "`readRItem`",
                ["`R.items`", "`R.more`"],
            ),
        ] {
            let error = try_document(&text, OperationsConfig::default())
                .expect_err(&format!("{id} is refused"));
            for name in [id].iter().chain(&holders) {
                assert!(error.contains(name), "`{error}` names {name}");
            }
        }
    }

    #[test]
    fn an_annotated_slot_no_class_has_does_not_stop_the_document() {
        let slots = |value: &str| {
            format!(
                "{}slots:\n  rev: {{range: integer, annotations: {{server_assigned: {value}}}}}\n",
                holding(ITEMS, ITEM)
            )
        };

        for value in ["revision", "version"] {
            let document = try_document(&slots(value), OperationsConfig::default());
            assert!(document.is_ok(), "`{value}`: {document:?}");
        }
        let used = slots("version").replace("  Item:\n", "  Item:\n    slots: [rev]\n");
        let error = try_document(&used, OperationsConfig::default()).expect_err("refused");
        assert!(error.contains("`rev`"), "{error}");
    }

    /// A class with a clashing name that no request, page or problem uses
    /// takes nothing from the document.
    #[test]
    fn a_class_named_for_a_component_the_document_does_not_add_is_kept() {
        let document = document(&holding(ITEMS, &format!("{ITEM}  ItemStale: {{}}\n")));

        assert_eq!(
            document["components"]["schemas"]["ItemStale"]["type"],
            "object"
        );
    }

    #[test]
    fn a_class_two_roots_hold_gets_an_operation_id_under_each() {
        let text = holding(ITEMS, ITEM)
            + "  S:\n    tree_root: true\n    attributes:\n      \
               things: {range: Item, multivalued: true, inlined_as_list: true}\n";
        let document = document(&text);

        let ids = |path: &str| -> Vec<String> {
            operations(&document, path)
                .into_iter()
                .map(|(_, id, _, _)| id)
                .collect()
        };
        assert_eq!(ids("/items"), ["listRItems"]);
        assert_eq!(ids("/things"), ["listSThings"]);
        assert_eq!(
            ids("/things/{id}"),
            ["deleteSItem", "readSItem", "putSItem"]
        );
    }

    #[test]
    fn two_roots_collections_of_one_name_get_a_listing_id_under_each() {
        let text = holding(ITEMS, &format!("{ITEM}{}", ITEM.replace("Item", "Other")))
            + "  S:\n    tree_root: true\n    attributes:\n      \
               items: {range: Other, multivalued: true, inlined_as_list: true}\n";
        let apart = toml::from_str("[roots.S]\nprefix = \"/s\"\n").expect("operations");
        let document = try_document(&text, apart).expect("a document");

        for (path, id) in [("/items", "listRItems"), ("/s/items", "listSItems")] {
            assert_eq!(document["paths"][path]["get"]["operationId"], id, "{path}");
        }
    }

    #[test]
    fn a_collection_that_gets_no_paths_is_named_with_the_reason() {
        for (root_slots, classes, class, reason) in [
            (
                "      items: {range: Item, multivalued: true}\n",
                "  Item:\n    attributes:\n      code: {key: true}\n",
                "Item",
                "identifier",
            ),
            (
                ITEMS,
                "  Item:\n    attributes:\n      a: {}\n",
                "Item",
                "identifier",
            ),
            (
                "      item: {range: Item, inlined: true}\n",
                ITEM,
                "Item",
                "one record",
            ),
            (
                &format!("{ITEMS}{}", ITEMS.replace("items", "others")),
                ITEM,
                "Item",
                "`others`",
            ),
            (
                ITEMS,
                "  Item:\n    abstract: true\n    attributes:\n      id: {identifier: true}\n",
                "Item",
                "abstract",
            ),
            (
                ITEMS,
                &format!("{ITEM}      inner: {{range: Item, multivalued: true, inlined: true}}\n"),
                "Item",
                "itself",
            ),
            (
                "      items: {any_of: [{range: Item}, {range: Other}], multivalued: true, inlined_as_list: true}\n",
                &format!("{ITEM}{}", ITEM.replace("Item", "Other")),
                "items",
                "any_of",
            ),
        ] {
            let text = holding(root_slots, classes);
            let notes = classes_without_operations(&schema(&text));

            let [note] = notes.as_slice() else {
                panic!("one note for {text}, not {notes:?}");
            };
            assert!(
                note.contains(&format!("`{class}`")),
                "`{note}` names `{class}`"
            );
            assert!(note.contains(reason), "`{note}` says why: {reason}");
            assert_eq!(document(&text)["paths"], json!({}), "{text}");
        }
    }

    #[test]
    fn a_reference_a_scalar_and_a_resource_are_no_collection_left_out() {
        let text = holding(
            &format!("{ITEMS}      name: {{}}\n      best: {{range: Item}}\n"),
            ITEM,
        );

        assert_eq!(
            classes_without_operations(&schema(&text)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn an_operation_id_is_an_identifier_whatever_the_names_it_is_made_of() {
        let text = holding(
            &ITEMS
                .replace("items", "a.b~c-d")
                .replace("Item,", "named thing,"),
            &ITEM.replace("Item", "named thing"),
        ) + "  other root:\n    tree_root: true\n    attributes:\n      \
               more: {range: named thing, multivalued: true, inlined_as_list: true}\n";
        let document = document(&text);
        let ids: Vec<String> = ["/a.b~c-d", "/a.b~c-d/{id}", "/more"]
            .into_iter()
            .flat_map(|path| operations(&document, path))
            .map(|(_, id, _, _)| id)
            .collect();

        assert_eq!(
            ids,
            [
                "listRABCD",
                "deleteRNamedThing",
                "readRNamedThing",
                "putRNamedThing",
                "listOtherRootMore"
            ]
        );
    }

    #[test]
    fn classes_whose_names_differ_only_in_punctuation_cannot_share_an_operation_id() {
        let text = holding(
            &format!(
                "{}{}",
                ITEMS.replace("Item,", "named thing,"),
                ITEMS
                    .replace("items", "more")
                    .replace("Item,", "NamedThing,")
            ),
            &format!(
                "{}{}",
                ITEM.replace("Item", "named thing"),
                ITEM.replace("Item", "NamedThing")
            ),
        );

        let error = try_document(&text, OperationsConfig::default()).expect_err("refused");
        for name in ["`readNamedThing`", "`R.items`", "`R.more`"] {
            assert!(error.contains(name), "`{error}` names {name}");
        }
    }

    #[test]
    fn a_prefix_no_url_could_begin_with_is_refused_however_the_config_was_built() {
        for prefix in ["v2", "/v2/", "/my api"] {
            let root = RootOperations {
                prefix: prefix.to_string(),
            };
            let config = OperationsConfig {
                roots: BTreeMap::from([("Depot".to_string(), root)]),
            };

            let error = try_document(DEPOT, config).expect_err(prefix);
            for name in [format!("`{prefix}`"), "`Depot`".to_string()] {
                assert!(error.contains(&name), "`{error}` names {name}");
            }
        }
    }

    #[test]
    fn identified_parts_a_resource_holds_are_named_as_having_no_paths() {
        let part = |name: &str, slots: &str| format!("{}{slots}", ITEM.replace("Item", name));
        let text = holding(
            ITEMS,
            &format!(
                "{ITEM}      box: {{range: Box}}\n      made_by: {{range: Cited}}\n      \
                 either: {{any_of: [{{range: Choice}}, {{range: string}}], inlined: true}}\n  \
                 Box:\n    attributes:\n      \
                 parts: {{range: Part, multivalued: true, inlined_as_list: true}}\n{}{}{}{}",
                part("Part", "      inner: {range: Inner, inlined: true}\n"),
                part("Inner", "      again: {range: Part, inlined: true}\n"),
                part("Cited", ""),
                part("Choice", ""),
            ),
        );
        let notes = classes_without_operations(&schema(&text));

        for (class, slot, holder) in [
            ("Part", "parts", "Box"),
            ("Inner", "inner", "Part"),
            ("Part", "again", "Inner"),
            ("Choice", "either", "Item"),
        ] {
            let named = [class, slot, holder].map(|name| format!("`{name}`"));
            assert_eq!(
                notes
                    .iter()
                    .filter(|note| named.iter().all(|name| note.contains(name)))
                    .count(),
                1,
                "one note names {named:?}: {notes:?}"
            );
        }
        assert_eq!(notes.len(), 4, "{notes:?}");
    }

    #[test]
    fn a_schema_whose_roots_hold_nothing_is_named_as_having_no_paths() {
        let rootless = holding(ITEMS, ITEM).replace("    tree_root: true\n", "");
        for (text, reason) in [
            (rootless, "no class is a `tree_root`"),
            (
                holding("      name: {}\n", ITEM),
                "no `tree_root` class holds",
            ),
        ] {
            let notes = classes_without_operations(&schema(&text));

            assert_eq!(document(&text)["paths"], json!({}));
            let [note] = notes.as_slice() else {
                panic!("one note for {text}, not {notes:?}");
            };
            assert!(note.contains(reason), "`{note}` says why: {reason}");
        }
    }
}
