//! The slots a server fills in: a record's revision and the times it was
//! created and last changed, each declared by the `server_assigned`
//! annotation on the slot.
//!
//! ```yaml
//! revision:
//!   range: integer
//!   annotations:
//!     server_assigned: revision
//! ```

use std::collections::{BTreeMap, BTreeSet};

use crate::linkml::{SchemaDefinition, SlotDefinition};
use crate::linkml_resolve::{
    class_ancestors, declarations_in, effective_cardinality, resolve_effective_slots,
};
use crate::primitives::range_primitive;

/// What the server records at a slot annotated `server_assigned`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServerAssigned {
    /// A number that goes up by one each time the record changes.
    Revision,
    /// When the record was created.
    CreatedAt,
    /// When the record last changed.
    UpdatedAt,
}

impl ServerAssigned {
    /// Every value the annotation takes.
    pub const ALL: [ServerAssigned; 3] = [Self::Revision, Self::CreatedAt, Self::UpdatedAt];

    /// The annotation's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Revision => "revision",
            Self::CreatedAt => "created_at",
            Self::UpdatedAt => "updated_at",
        }
    }

    /// The primitive the slot's range has to be, or derive from.
    fn primitive(self) -> &'static str {
        match self {
            Self::Revision => "integer",
            Self::CreatedAt | Self::UpdatedAt => "datetime",
        }
    }
}

/// A defect in a `server_assigned` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAssignedIssue {
    pub slot: String,
    pub detail: String,
    /// Whether the declaration is the one some class's slot takes. One that
    /// is not says nothing about any record.
    pub governs: bool,
}

impl ServerAssignedIssue {
    pub fn message(&self) -> String {
        format!("`{ANNOTATION}` on slot `{}`: {}", self.slot, self.detail)
    }
}

const ANNOTATION: &str = "server_assigned";

/// The annotation's value read, or what is wrong with it.
fn parse(value: &serde_norway::Value) -> Result<ServerAssigned, String> {
    let given = value.as_str();
    ServerAssigned::ALL
        .into_iter()
        .find(|assigned| given == Some(assigned.as_str()))
        .ok_or_else(|| {
            format!(
                "{} is not `{}`",
                given.map_or_else(|| "its value".to_string(), |given| format!("`{given}`")),
                ServerAssigned::ALL.map(ServerAssigned::as_str).join("`, `")
            )
        })
}

/// Each slot of `class` that has the annotation, with the value LinkML's
/// `induced_slot` gives it there: the nearest declaration's to state one,
/// where an attribute replaces a top-level slot of its name.
fn declared(
    schema: &SchemaDefinition,
    class: &str,
) -> Vec<(String, SlotDefinition, Result<ServerAssigned, String>)> {
    let Some(definition) = schema.classes.get(class) else {
        return Vec::new();
    };
    let ancestors = class_ancestors(schema, class);
    resolve_effective_slots(definition, schema)
        .into_iter()
        .filter_map(|(name, slot)| {
            let value = declarations_in(&ancestors, schema, &name)
                .rev()
                .find_map(|(_, declaration)| declaration.annotations.get(ANNOTATION))
                .map(parse)?;
            Some((name, slot, value))
        })
        .collect()
}

/// The slots of `class` the server fills in, and what it records at each.
/// A slot whose declaration has an unknown value is not among them;
/// [`server_assigned_issues`] reports it.
///
/// ```
/// use panschema_model::linkml::SchemaDefinition;
/// use panschema_model::server_assigned::{ServerAssigned, server_assigned_slots};
///
/// let schema: SchemaDefinition = serde_norway::from_str(
///     "
/// id: https://example.org/depot
/// name: depot
/// classes:
///   Shipment:
///     attributes:
///       name: {range: string}
///       revision: {range: integer, annotations: {server_assigned: revision}}
/// ",
/// )?;
///
/// let slots = server_assigned_slots(&schema, "Shipment");
/// assert_eq!(slots["revision"], ServerAssigned::Revision);
/// assert!(!slots.contains_key("name"));
/// # Ok::<(), serde_norway::Error>(())
/// ```
pub fn server_assigned_slots(
    schema: &SchemaDefinition,
    class: &str,
) -> BTreeMap<String, ServerAssigned> {
    declared(schema, class)
        .into_iter()
        .filter_map(|(slot, _, assigned)| Some((slot, assigned.ok()?)))
        .collect()
}

/// Every defect in the schema's `server_assigned` declarations, each once
/// however many classes share it.
pub fn server_assigned_issues(schema: &SchemaDefinition) -> Vec<ServerAssignedIssue> {
    // Whether each defect, a slot's name and what is wrong, governs a class.
    let mut defects: BTreeMap<(String, String), bool> = BTreeMap::new();
    let mut governed = BTreeSet::new();
    for class in schema.classes.keys() {
        let mut slot_for = BTreeMap::new();
        for (slot, definition, assigned) in declared(schema, class) {
            governed.insert(slot.clone());
            let assigned = match assigned {
                Ok(assigned) => assigned,
                Err(detail) => {
                    defects.insert((slot, detail), true);
                    continue;
                }
            };
            if let Some(misfit) = misfit(schema, class, &definition, assigned) {
                defects.insert((slot.clone(), misfit), true);
            }
            if let Some(first) = slot_for.insert(assigned, slot.clone()) {
                let value = assigned.as_str();
                let detail = format!("`{class}` already holds its `{value}` at `{first}`");
                defects.insert((slot, detail), true);
            }
        }
    }
    let class_slots = schema
        .classes
        .values()
        .flat_map(|class| class.attributes.iter().chain(&class.slot_usage));
    for (slot, definition) in schema.slots.iter().chain(class_slots) {
        let detail = match definition.annotations.get(ANNOTATION).map(parse) {
            Some(Err(detail)) => detail,
            Some(Ok(_)) if !governed.contains(slot) => "no class carries this slot".to_string(),
            _ => continue,
        };
        defects.entry((slot.clone(), detail)).or_insert(false);
    }
    defects
        .into_iter()
        .map(|((slot, detail), governs)| ServerAssignedIssue {
            slot,
            detail,
            governs,
        })
        .collect()
}

/// Why `slot`, as `class` carries it, cannot hold what the server assigns.
fn misfit(
    schema: &SchemaDefinition,
    class: &str,
    slot: &SlotDefinition,
    assigned: ServerAssigned,
) -> Option<String> {
    let (value, wanted) = (assigned.as_str(), assigned.primitive());
    if effective_cardinality(slot).multivalued {
        return Some(format!(
            "it is multivalued on `{class}`, and a record has one `{value}`"
        ));
    }
    if !slot.any_of.is_empty() {
        return Some(format!(
            "it ranges over an `any_of` on `{class}`, and a `{value}` is `{wanted}`"
        ));
    }
    let range = slot
        .range
        .as_deref()
        .or(schema.default_range.as_deref())
        .unwrap_or("string");
    (range_primitive(schema, range) != Some(wanted))
        .then(|| format!("it ranges over `{range}` on `{class}`, and a `{value}` is `{wanted}`"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ServerAssigned::{CreatedAt, Revision, UpdatedAt};

    fn schema(body: &str) -> SchemaDefinition {
        serde_norway::from_str(&format!(
            "id: https://example.org/t\nname: t\ndefault_range: string\n{body}"
        ))
        .expect("schema")
    }

    fn found(schema: &SchemaDefinition) -> Vec<(String, String)> {
        server_assigned_issues(schema)
            .into_iter()
            .map(|issue| (issue.slot, issue.detail))
            .collect()
    }

    #[test]
    fn a_class_has_the_slots_it_and_its_mixins_declare_and_another_class_has_none() {
        let schema = schema(
            "types:\n  Instant: {typeof: datetime}\nclasses:\n  Revisioned:\n    mixin: true\n    \
             attributes:\n      rev: {range: integer, annotations: {server_assigned: revision}}\n      \
             made: {range: Instant, annotations: {server_assigned: created_at}}\n  \
             Crate:\n    mixins: [Revisioned]\n    slots: [touched]\n    attributes:\n      label: {}\n  \
             Note:\n    attributes:\n      text: {}\nslots:\n  \
             touched: {range: datetime, annotations: {server_assigned: updated_at}}\n",
        );

        assert_eq!(
            server_assigned_slots(&schema, "Crate"),
            BTreeMap::from([
                ("rev".to_string(), Revision),
                ("made".to_string(), CreatedAt),
                ("touched".to_string(), UpdatedAt),
            ])
        );
        assert_eq!(server_assigned_slots(&schema, "Note"), BTreeMap::new());
        assert_eq!(found(&schema), []);
    }

    #[test]
    fn an_attribute_replaces_a_top_level_slot_of_its_name_and_a_slot_usage_adds_to_it() {
        let schema = schema(
            "slots:\n  rev: {range: integer, annotations: {server_assigned: revision}}\n  \
             made: {range: datetime}\nclasses:\n  \
             Crate:\n    slots: [rev, made]\n    slot_usage:\n      \
             made: {annotations: {server_assigned: created_at}}\n  \
             Book:\n    slots: [made]\n    attributes:\n      rev: {range: string}\n",
        );

        assert_eq!(
            server_assigned_slots(&schema, "Crate"),
            BTreeMap::from([
                ("rev".to_string(), Revision),
                ("made".to_string(), CreatedAt)
            ])
        );
        assert_eq!(server_assigned_slots(&schema, "Book"), BTreeMap::new());
        assert_eq!(found(&schema), []);
    }

    #[test]
    fn each_declaration_the_server_could_not_honor_is_a_defect_naming_its_slot() {
        for (attributes, slot, names) in [
            (
                "rev: {range: integer, annotations: {server_assigned: version}}",
                "rev",
                vec!["`version`", "`revision`", "`created_at`", "`updated_at`"],
            ),
            (
                "rev: {range: integer, annotations: {server_assigned: {value: {a: b}}}}",
                "rev",
                vec!["`revision`"],
            ),
            (
                "rev: {annotations: {server_assigned: revision}}",
                "rev",
                vec!["`string`", "`integer`", "`Crate`"],
            ),
            (
                "made: {range: date, annotations: {server_assigned: created_at}}",
                "made",
                vec!["`date`", "`datetime`"],
            ),
            (
                "touched: {range: integer, annotations: {server_assigned: updated_at}}",
                "touched",
                vec!["`integer`", "`datetime`"],
            ),
            (
                "rev: {any_of: [{range: integer}, {range: string}], annotations: {server_assigned: revision}}",
                "rev",
                vec!["`any_of`", "`integer`"],
            ),
            (
                "rev: {range: integer, multivalued: true, annotations: {server_assigned: revision}}",
                "rev",
                vec!["multivalued", "`Crate`"],
            ),
            (
                "a: {range: integer, annotations: {server_assigned: revision}}\n      \
                 b: {range: integer, annotations: {server_assigned: revision}}",
                "b",
                vec!["`a`", "`revision`", "`Crate`"],
            ),
        ] {
            let issues = found(&schema(&format!(
                "classes:\n  Crate:\n    attributes:\n      {attributes}\n"
            )));

            let [(at, detail)] = issues.as_slice() else {
                panic!("one defect for `{attributes}`, not {issues:?}");
            };
            assert_eq!(at, slot, "`{attributes}`");
            for name in names {
                assert!(detail.contains(name), "`{detail}` names {name}");
            }
        }
    }

    #[test]
    fn a_defect_several_classes_share_is_reported_once_and_an_unused_slot_is_one() {
        let shared = schema(
            "classes:\n  Base:\n    mixin: true\n    attributes:\n      \
             rev: {range: integer, annotations: {server_assigned: nope}}\n  \
             A: {mixins: [Base]}\n  B: {mixins: [Base]}\n",
        );
        let unused =
            schema("slots:\n  rev: {range: integer, annotations: {server_assigned: revision}}\n");

        assert_eq!(found(&shared).len(), 1, "{:?}", found(&shared));
        assert_eq!(
            found(&unused)
                .iter()
                .map(|(slot, _)| slot.as_str())
                .collect::<Vec<_>>(),
            ["rev"]
        );
    }

    #[test]
    fn an_unknown_value_on_a_slot_no_class_carries_is_a_defect_that_governs_nothing() {
        let schema =
            schema("slots:\n  rev: {range: integer, annotations: {server_assigned: version}}\n");

        let issues = server_assigned_issues(&schema);

        let [issue] = issues.as_slice() else {
            panic!("one defect, not {issues:?}");
        };
        assert_eq!((issue.slot.as_str(), issue.governs), ("rev", false));
        assert!(issue.detail.contains("`version`"), "{}", issue.detail);
    }
}
