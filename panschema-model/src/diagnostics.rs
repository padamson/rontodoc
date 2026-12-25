//! Diagnostics against two classes of silent drop: a construct panschema
//! doesn't model at all, and a construct it models but a specific writer
//! doesn't project.
//!
//! **Parse → IR.** `serde` silently ignores unknown YAML keys, so a
//! producer can write a real constraint (a boolean class expression, a
//! not-yet-modeled metaslot) and ship a schema where it is quietly
//! dropped. [`ClassDefinition`] and [`TypeDefinition`] capture such keys
//! in their `unmodeled` catch-alls; [`unmodeled_class_constructs`] and
//! [`unmodeled_type_constructs`] warn on them.
//!
//! The guard warns by **default**: the ignore-list starts empty, so every
//! unmodeled key is reported until a specific one is identified as safe to
//! silence. That direction is deliberate — an allowlist could only catch
//! drops we already anticipated, leaving the exact blind spot the guard
//! exists to close.
//!
//! **IR → writer.** A construct can be fully IR-modeled (so the guard
//! above never sees it) while a *specific* writer still doesn't project
//! it — e.g. `rules` and `unique_keys` render in HTML but aren't emitted
//! to RDF or Rust. [`classes_with_unprojected_constructs`] warns on that,
//! parameterized by the target format so the message names what was
//! actually requested.
//!
//! [`ClassDefinition`]: crate::linkml::ClassDefinition
//! [`TypeDefinition`]: crate::linkml::TypeDefinition

use std::collections::{BTreeMap, BTreeSet};

use crate::findings::{Finding, finding, kind};
use crate::linkml::{SchemaDefinition, SlotDefinition};

/// Class-level LinkML keys panschema parses but deliberately does NOT
/// warn about — a **denylist that starts empty**.
///
/// Every unmodeled key warns until a specific key is identified as one
/// whose non-rendering is correct-by-definition (LinkML's equivalent of a
/// code comment) and added here *with its reason*. Starting empty is the
/// honest default: panschema surfaces every construct it doesn't handle,
/// and we silence individual keys only on evidence, never speculatively.
/// Never add a semantic/constraint construct here — model it, or let it
/// warn. See `docs/linkml-coverage.md`.
const IGNORED_CLASS_KEYS: &[&str] = &[];

/// Which kind of definition an unmodeled key was written on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Definition {
    Class,
    Type,
}

impl std::fmt::Display for Definition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Class => "class",
            Self::Type => "type",
        })
    }
}

/// One unmodeled key found on a definition: the key and the definition
/// carrying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmodeledConstruct {
    /// The kind of definition the construct was written on.
    pub on: Definition,
    /// The definition's name.
    pub name: String,
    /// The LinkML key that is parsed but not modeled (and not ignored).
    pub construct: String,
}

impl UnmodeledConstruct {
    /// A user-facing warning line.
    pub fn message(&self) -> String {
        format!(
            "`{}` on {} `{}` is parsed but not modeled; it will not render or emit",
            self.construct, self.on, self.name
        )
    }
}

/// Report every class key that panschema parsed but did not model,
/// except the known-harmless ones, in a deterministic order (by class
/// name, then by key).
pub fn unmodeled_class_constructs(schema: &SchemaDefinition) -> Vec<UnmodeledConstruct> {
    scan(schema, IGNORED_CLASS_KEYS)
}

/// Report every type key that panschema parsed but did not model, by type
/// name, then by key. No type key is ignored.
pub fn unmodeled_type_constructs(schema: &SchemaDefinition) -> Vec<UnmodeledConstruct> {
    unmodeled_keys(
        Definition::Type,
        schema.types.iter().map(|(name, t)| (name, &t.unmodeled)),
        &[],
    )
}

/// Whether `generate` should fail rather than merely warn: true only
/// when strict mode is on and the schema has at least one blocking
/// finding. The caller sums the counts it already computes for its own
/// message, so adding a finding kind never widens this signature.
pub fn should_fail_strict(strict: bool, blocking_findings: usize) -> bool {
    strict && blocking_findings > 0
}

/// Which side of a rule carries an impossible constant — the sides fail
/// differently, so the message says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuleSide {
    Precondition,
    Postcondition,
}

/// A rule's `equals_string` constant that is not a permissible value of
/// its slot's enum: at a precondition the rule can never fire, at a
/// postcondition no record can ever satisfy it — either way a defect
/// that otherwise dies silently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpossibleRuleValue {
    pub class: String,
    /// The rule's title, or its 1-based position (`#2`) when untitled.
    pub rule: String,
    pub slot: String,
    pub value: String,
    pub enum_name: String,
    pub side: RuleSide,
    /// The constant sits in an `any_of` alternative: a dead branch, not
    /// a dead rule — a sibling alternative may still satisfy the side.
    pub alternative: bool,
}

impl ImpossibleRuleValue {
    pub fn message(&self) -> String {
        let (where_, consequence) = match (self.side, self.alternative) {
            (RuleSide::Precondition, false) => ("precondition", "the rule can never fire"),
            (RuleSide::Precondition, true) => (
                "precondition alternative",
                "this alternative can never hold, though a sibling may still fire the rule",
            ),
            (RuleSide::Postcondition, false) => ("postcondition", "no record can satisfy the rule"),
            (RuleSide::Postcondition, true) => (
                "postcondition alternative",
                "this alternative can never hold, though a sibling may still satisfy the rule",
            ),
        };
        format!(
            "class `{}` rule `{}`: {where_} tests `{}` for `{}`, which is not a \
             permissible value of enum `{}` — {consequence}",
            self.class, self.rule, self.slot, self.value, self.enum_name
        )
    }
}

/// Rule constants checked against their slots' enum value spaces, on
/// the resolved view (each class's effective slots), so `slot_usage`
/// ranges count. The walk and its conservatism live in
/// [`crate::rules::enum_equals_constants`], and membership is
/// [`crate::rules::permitted_value_key`] — the same matching `validate`
/// enforces — so what this refuses is exactly what conforming data
/// could never hold. One finding per distinct defect, however many
/// `any_of` branches repeat it.
pub fn impossible_rule_values(schema: &SchemaDefinition) -> Vec<ImpossibleRuleValue> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (class_name, class) in &schema.classes {
        if class.rules.is_empty() {
            continue;
        }
        let resolved =
            crate::linkml_resolve::resolve_effective_slots_with_provenance(class, schema);
        for (index, rule) in class.rules.iter().enumerate() {
            let rule_name = crate::rules::rule_label(rule, index);
            for (side, conditions) in [
                (RuleSide::Precondition, rule.preconditions.as_ref()),
                (RuleSide::Postcondition, rule.postconditions.as_ref()),
            ] {
                let Some(conditions) = conditions else {
                    continue;
                };
                for constant in crate::rules::enum_equals_constants(conditions, &resolved, schema) {
                    if schema
                        .enums
                        .get(&constant.enum_name)
                        .and_then(|e| crate::rules::permitted_value_key(e, &constant.value))
                        .is_some()
                    {
                        continue;
                    }
                    // Keyed by rule position, not label: same-titled
                    // rules are distinct defects.
                    if seen.insert((
                        class_name.clone(),
                        index,
                        constant.slot.clone(),
                        constant.value.clone(),
                        side,
                    )) {
                        out.push(ImpossibleRuleValue {
                            class: class_name.clone(),
                            rule: rule_name.clone(),
                            slot: constant.slot,
                            value: constant.value,
                            enum_name: constant.enum_name,
                            side,
                            alternative: constant.alternative,
                        });
                    }
                }
            }
        }
    }
    out
}

/// A slot name defined at more than one site whose definitions would mint
/// one RDF property IRI — distinct slots in LinkML, one property in OWL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollidingSlot {
    pub name: String,
    /// Where each colliding definition lives, sorted: `` class `X` `` or
    /// `` top-level `slots:` ``.
    pub sites: Vec<String>,
}

impl CollidingSlot {
    pub fn message(&self) -> String {
        format!(
            "slot `{}` is defined at {} sites ({}); RDF output mints one property \
             IRI for all of them, so only one definition survives a read-back and \
             the emitted OWL asserts a single property about every declaring class \
             — rename them, share one top-level slot, or give each an explicit \
             `slot_uri`",
            self.name,
            self.sites.len(),
            self.sites.join(", ")
        )
    }
}

/// Slot names whose definitions collide at one RDF property IRI.
///
/// A *definition site* is a top-level `slots:` entry or a class's
/// `attributes:` entry. A class listing a top-level slot via `slots:` is a
/// *use*, not a definition — sharing one slot is the supported way to say
/// two classes carry the same property. Identity is the property IRI the
/// RDF writers mint ([`crate::linkml_resolve::slot_iri_string`]), so two
/// spellings LinkML's casing evens out (`has owner`, `has_owner`) collide,
/// and each site then names the spelling it defines.
pub fn colliding_slot_definitions(schema: &SchemaDefinition) -> Vec<CollidingSlot> {
    // property IRI -> (name, site) per definition
    let mut sites: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut record = |slot: &crate::linkml::SlotDefinition, name: &str, site: String| {
        let iri = crate::linkml_resolve::slot_iri_string(name, slot, schema);
        sites.entry(iri).or_default().push((name.to_string(), site));
    };
    for (name, slot) in &schema.slots {
        record(slot, name, "top-level `slots:`".to_string());
    }
    for (class_name, class) in &schema.classes {
        for (name, slot) in &class.attributes {
            record(slot, name, format!("class `{class_name}`"));
        }
    }
    sites
        .into_values()
        .filter(|defs| defs.len() > 1)
        .map(|defs| {
            let name = defs[0].0.clone();
            let one_spelling = defs.iter().all(|(n, _)| *n == name);
            let mut sites: Vec<String> = defs
                .into_iter()
                .map(|(n, site)| {
                    if one_spelling {
                        site
                    } else {
                        format!("{site} (as `{n}`)")
                    }
                })
                .collect();
            sites.sort();
            CollidingSlot { name, sites }
        })
        .collect()
}

/// Distinct classes, enums, and types that mint one RDF IRI, most often
/// names LinkML's casing evens out (a class `status` and an enum `Status`
/// are both `Status`). Classes and enums are each `owl:Class` in RDF, so
/// the output declares one class for them; a type is an `rdfs:Datatype`,
/// which OWL 2 DL lets no class share and gives one definition, so the
/// output declares no datatype there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollidingElementIri {
    /// The IRI they share.
    pub iri: String,
    /// Each element, sorted by kind and then name.
    pub elements: Vec<(crate::linkml_resolve::ElementKind, String)>,
}

impl CollidingElementIri {
    /// Whether a custom type mints the IRI, so the OWL declares no datatype
    /// there; else classes and enums share it, and the OWL declares one
    /// class for them.
    pub fn involves_type(&self) -> bool {
        self.elements
            .iter()
            .any(|(kind, _)| *kind == crate::linkml_resolve::ElementKind::Type)
    }

    pub fn message(&self) -> String {
        let elements = self
            .elements
            .iter()
            .map(|(kind, name)| format!("{kind} `{name}`"))
            .collect::<Vec<_>>()
            .join(" and ");
        if self.involves_type() {
            return format!(
                "{elements} mint one IRI <{}>, which OWL lets name one datatype and no \
                 class, so the OWL output declares no datatype there and ranges a slot on \
                 the type at its XSD datatype — give one of them an IRI of its own: a \
                 class a `class_uri`, an enum an `enum_uri`, a type a new name, or a type \
                 whose `uri` is outside XSD another `uri`",
                self.iri
            );
        }
        format!(
            "{elements} mint one IRI <{}>, so RDF output declares one class for them and \
             only one survives a read-back — rename one, or give it an explicit \
             `class_uri` or `enum_uri`",
            self.iri
        )
    }
}

/// Classes, enums, and custom types whose IRIs coincide
/// ([`crate::linkml_resolve::element_iris`]). A slot sharing a class's IRI
/// is not reported: OWL 2 lets one IRI name a class and a property.
pub fn colliding_element_iris(schema: &SchemaDefinition) -> Vec<CollidingElementIri> {
    crate::linkml_resolve::element_iris(schema)
        .into_iter()
        .filter(|(_, elements)| elements.len() > 1)
        .map(|(iri, elements)| CollidingElementIri {
            iri,
            elements: elements
                .into_iter()
                .map(|(kind, name)| (kind, name.to_string()))
                .collect(),
        })
        .collect()
}

/// A class whose slot is both `identifier` and `key`: one declaration in
/// the class's chain sets one, another sets the other. `slot_usage` refines
/// rather than replaces, so the slot carries both, and the LinkML metamodel
/// forbids that. The load refuses such a schema, as LinkML's `SchemaLoader`
/// does whenever the class's own `slot_usage` completes the pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifierKeyConflict {
    pub class: String,
    pub slot: String,
    /// Where `identifier: true` is declared, in chain order.
    pub identifier_at: Vec<String>,
    /// Where `key: true` is declared, in chain order.
    pub key_at: Vec<String>,
}

impl IdentifierKeyConflict {
    pub fn message(&self) -> String {
        format!(
            "{}, and a slot cannot be both — declare neither on a shared slot and set \
             exactly one per class, through `slot_usage` or an abstract parent or \
             mixin",
            self.declared(),
        )
    }

    /// The report for a released version, which cannot take the fix: it
    /// renders as it shipped.
    pub fn released_message(&self) -> String {
        format!(
            "{}, which a load now refuses; this released version renders as it shipped",
            self.declared(),
        )
    }

    fn declared(&self) -> String {
        format!(
            "slot `{}` in class `{}` is declared `identifier` ({}) and `key` ({})",
            self.slot,
            self.class,
            self.identifier_at.join(", "),
            self.key_at.join(", "),
        )
    }
}

/// Every class at which a slot first becomes both `identifier` and `key`
/// ([`crate::linkml_resolve::linkml_slot_declarations`]).
/// A class inheriting the conflict unchanged from its `is_a` parent or a
/// mixin is not reported again: the fix belongs there.
pub fn identifier_key_conflicts(schema: &SchemaDefinition) -> Vec<IdentifierKeyConflict> {
    // Only a slot name that some declaration marks `identifier` and some
    // marks `key` can conflict, so the chain walks run for those alone.
    let declarations = schema.slots.iter().chain(
        schema
            .classes
            .values()
            .flat_map(|c| c.attributes.iter().chain(&c.slot_usage)),
    );
    let (mut identifiers, mut keys) = (BTreeSet::new(), BTreeSet::new());
    for (name, def) in declarations {
        if def.identifier {
            identifiers.insert(name.as_str());
        }
        if def.key {
            keys.insert(name.as_str());
        }
    }

    let mut out = Vec::new();
    for slot in identifiers.intersection(&keys) {
        let conflicts: BTreeMap<&str, (Vec<String>, Vec<String>)> = schema
            .classes
            .keys()
            .filter_map(|class| {
                let sites = crate::linkml_resolve::linkml_slot_declarations(schema, class, slot);
                let flagged = |flag: fn(&SlotDefinition) -> bool| -> Vec<String> {
                    sites
                        .iter()
                        .filter(|(_, def)| flag(def))
                        .map(|(site, _)| site.clone())
                        .collect()
                };
                let (identifier_at, key_at) = (flagged(|d| d.identifier), flagged(|d| d.key));
                (!identifier_at.is_empty() && !key_at.is_empty())
                    .then_some((class.as_str(), (identifier_at, key_at)))
            })
            .collect();
        for (class_name, (identifier_at, key_at)) in &conflicts {
            let class = &schema.classes[*class_name];
            let inherited = class
                .is_a
                .iter()
                .chain(&class.mixins)
                .any(|ancestor| conflicts.contains_key(ancestor.as_str()));
            if !inherited {
                out.push(IdentifierKeyConflict {
                    class: class_name.to_string(),
                    slot: slot.to_string(),
                    identifier_at: identifier_at.clone(),
                    key_at: key_at.clone(),
                });
            }
        }
    }
    out
}

/// An annotation whose authored body carried nested `annotations` or
/// `extensions`. panschema keeps the annotation's value and does not
/// model the nesting, so the drop is reported rather than silent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmodeledAnnotationNesting {
    /// Where the annotation sits: `` schema `X` ``, `` class `X` ``,
    /// `` slot `X` ``, `` enum `X` ``, or `` type `X` ``.
    pub site: String,
    pub tag: String,
}

impl UnmodeledAnnotationNesting {
    pub fn message(&self) -> String {
        format!(
            "annotation `{}` ({}) carries nested annotations or extensions, which \
             panschema does not model; the annotation's value is kept, the nesting \
             is dropped",
            self.tag, self.site
        )
    }
}

/// Walk every annotation-bearing site in the schema — the schema
/// itself, classes, class attributes, class `slot_usage` entries,
/// top-level slots, enums, and types — handing each visitor the
/// annotations plus a site formatter it calls only when it has a
/// finding, so the common no-findings walk allocates nothing.
fn each_annotation_site<F>(schema: &SchemaDefinition, mut visit: F)
where
    F: FnMut(&crate::linkml::Annotations, &dyn Fn() -> String),
{
    visit(&schema.annotations, &|| format!("schema `{}`", schema.name));
    for (name, class) in &schema.classes {
        visit(&class.annotations, &|| format!("class `{name}`"));
        for (attr_name, attr) in &class.attributes {
            visit(&attr.annotations, &|| {
                format!("slot `{attr_name}` (class `{name}`)")
            });
        }
        for (slot_name, usage) in &class.slot_usage {
            visit(&usage.annotations, &|| {
                format!("slot `{slot_name}` (slot_usage in class `{name}`)")
            });
        }
    }
    for (name, slot) in &schema.slots {
        visit(&slot.annotations, &|| format!("slot `{name}`"));
    }
    for (name, enum_def) in &schema.enums {
        visit(&enum_def.annotations, &|| format!("enum `{name}`"));
    }
    for (name, type_def) in &schema.types {
        visit(&type_def.annotations, &|| format!("type `{name}`"));
    }
}

/// Every annotation whose body carried nesting panschema dropped at
/// load, across every annotation-bearing site, in site order.
pub fn unmodeled_annotation_nesting(schema: &SchemaDefinition) -> Vec<UnmodeledAnnotationNesting> {
    let mut out = Vec::new();
    each_annotation_site(schema, |annotations, site| {
        let mut tags = annotations.tags_with_unmodeled_nesting().peekable();
        if tags.peek().is_none() {
            return;
        }
        let site = site();
        out.extend(tags.map(|tag| UnmodeledAnnotationNesting {
            site: site.clone(),
            tag: tag.to_string(),
        }));
    });
    out
}

/// A `panschema:`-namespace annotation carrying a non-string value.
/// The tool reads its own tags as strings (bare scalars included, read
/// lexically), so a structured or null value under one is ignored —
/// reported here so the fallback (a raw name for a label, an inferred
/// property type, a missing individual assertion) is never silent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaquePanschemaAnnotation {
    /// Where the annotation sits, phrased as in
    /// [`UnmodeledAnnotationNesting::site`].
    pub site: String,
    pub tag: String,
}

impl OpaquePanschemaAnnotation {
    pub fn message(&self) -> String {
        format!(
            "annotation `{}` ({}) is in the `panschema:` namespace but does not \
             carry a string value, so panschema ignores it and falls back as if \
             it were absent",
            self.tag, self.site
        )
    }
}

/// Every `panschema:*` annotation whose value is not a string, across
/// every annotation-bearing site, in site order.
pub fn opaque_panschema_annotations(schema: &SchemaDefinition) -> Vec<OpaquePanschemaAnnotation> {
    let mut out = Vec::new();
    each_annotation_site(schema, |annotations, site| {
        let mut opaque = annotations
            .into_iter()
            .filter(|(tag, _)| tag.starts_with("panschema:"))
            .filter(|(tag, _)| annotations.get_str(tag).is_none())
            .peekable();
        if opaque.peek().is_none() {
            return;
        }
        let site = site();
        out.extend(opaque.map(|(tag, _)| OpaquePanschemaAnnotation {
            site: site.clone(),
            tag: tag.clone(),
        }));
    });
    out
}

/// A type whose `base` names no type LinkML knows, or a root type (no
/// `typeof`) that states none. LinkML's validator reads its values as
/// strings, whatever its `uri`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeWithoutBase {
    pub name: String,
    /// The `base` it declares, which LinkML does not know.
    pub base: Option<String>,
}

impl TypeWithoutBase {
    pub fn message(&self) -> String {
        match &self.base {
            Some(base) => format!(
                "type `{}` declares `base: {base}`, a type LinkML does not know; LinkML \
                 reads its values as strings",
                self.name
            ),
            None => format!(
                "type `{}` declares neither `typeof` nor `base`; LinkML reads its values as \
                 strings, and its schema loader refuses the type",
                self.name
            ),
        }
    }
}

/// Every type stating a `base` LinkML does not know, and every root type
/// stating none, by name. A type named as one of LinkML's own is LinkML's,
/// and never reported.
pub fn types_without_base(schema: &SchemaDefinition) -> Vec<TypeWithoutBase> {
    schema
        .types
        .iter()
        .filter(|(name, t)| {
            crate::primitives::canonical_primitive(name).is_none()
                && match t.base.as_deref() {
                    Some(base) => crate::primitives::base_primitive(base).is_none(),
                    None => t.typeof_.is_none(),
                }
        })
        .map(|(name, t)| TypeWithoutBase {
            name: name.clone(),
            base: t.base.clone(),
        })
        .collect()
}

/// A slot left untyped after load: it states no `range:`, carries no
/// `any_of` union, is not voided by `maximum_cardinality: 0`, and no
/// `default_range` applied to it when its schema file loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntypedSlot {
    pub name: String,
    /// Where the slot is defined: `` class `X` `` or `` top-level `slots:` ``.
    pub site: String,
}

impl UntypedSlot {
    pub fn message(&self) -> String {
        format!(
            "slot `{}` ({}) resolves with no `range`, and no `default_range` applied to it \
             at load — the outputs disagree on what that means: JSON Schema types it as \
             `string` while RDF, SHACL, Postgres, HTML, and `verify` leave it \
             unconstrained; declare a range (`range:` or `slot_usage` in YAML, `rdfs:range` \
             in OWL/Turtle)",
            self.name, self.site
        )
    }
}

/// Slots left untyped after load-time `default_range` materialization,
/// read from the **resolved** view — each class's effective slots, with
/// `is_a`/mixin inheritance and `slot_usage` overrides applied — so a
/// top-level slot every consumer ranges via `slot_usage` is not reported,
/// and a slot a class introduces *only* through `slot_usage` (which no
/// default can fill) is. A top-level slot no class uses is checked raw:
/// the RDF, HTML, and graph writers project it anyway.
///
/// "Rangeless" is [`crate::linkml_resolve::default_range_would_fill`] —
/// the same predicate the loader fills by — so a slot is reported
/// precisely when no default could have typed it, including a slot from
/// an imported file that declares no `default_range` of its own, whatever
/// the root schema declares.
pub fn untyped_slots(schema: &SchemaDefinition) -> Vec<UntypedSlot> {
    let untyped = crate::linkml_resolve::default_range_would_fill;
    let mut used: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for (class_name, class) in &schema.classes {
        for (name, slot) in crate::linkml_resolve::resolve_effective_slots(class, schema) {
            if untyped(&slot) {
                out.push(UntypedSlot {
                    name: name.clone(),
                    site: format!("class `{class_name}`"),
                });
            }
            used.insert(name);
        }
    }
    for (name, slot) in &schema.slots {
        if !used.contains(name) && untyped(slot) {
            out.push(UntypedSlot {
                name: name.clone(),
                site: "top-level `slots:`".to_string(),
            });
        }
    }
    out
}

/// A declared URI nothing in the schema expands: a `class_uri`, `slot_uri`,
/// permissible-value `meaning`, `subclass_of`, mapping, or `see_also` whose
/// CURIE prefix the schema does not declare, or a bare name with no
/// `default_prefix` to expand it. Every RDF projection emits such a value
/// verbatim, as an IRI that is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnexpandableUri {
    /// The element the value is declared on, e.g. `class \`Widget\``.
    pub element: String,
    /// The field that declares it.
    pub field: &'static str,
    pub value: String,
}

impl UnexpandableUri {
    pub fn message(&self) -> String {
        format!(
            "{} declares {} `{}`, which no declared prefix expands; RDF outputs \
             emit it verbatim, as an IRI that is not one",
            self.element, self.field, self.value
        )
    }
}

/// Every declared URI in the schema that [`crate::linkml_resolve::expand_curie`]
/// cannot expand, in schema order.
pub fn unexpandable_declared_uris(schema: &SchemaDefinition) -> Vec<UnexpandableUri> {
    let mut out = Vec::new();
    let mut check = |element: &str, field: &'static str, value: &str| {
        if crate::linkml_resolve::expand_curie(schema, value).is_none() {
            out.push(UnexpandableUri {
                element: element.to_string(),
                field,
                value: value.to_string(),
            });
        }
    };
    let mappings = |m: &mut dyn FnMut(&str, &'static str, &str),
                    element: &str,
                    exact: &[String],
                    close: &[String],
                    related: &[String],
                    narrow: &[String],
                    broad: &[String]| {
        for (field, values) in [
            ("exact_mappings", exact),
            ("close_mappings", close),
            ("related_mappings", related),
            ("narrow_mappings", narrow),
            ("broad_mappings", broad),
        ] {
            for value in values {
                m(element, field, value);
            }
        }
    };
    let slot_uris =
        |m: &mut dyn FnMut(&str, &'static str, &str), element: &str, slot: &SlotDefinition| {
            if let Some(uri) = slot.slot_uri.as_deref() {
                m(element, "slot_uri", uri);
            }
            if let Some(uri) = slot.definition_uri.as_deref() {
                m(element, "definition_uri", uri);
            }
            for value in &slot.see_also {
                m(element, "see_also", value);
            }
            mappings(
                m,
                element,
                &slot.exact_mappings,
                &slot.close_mappings,
                &slot.related_mappings,
                &slot.narrow_mappings,
                &slot.broad_mappings,
            );
        };
    for (name, class) in &schema.classes {
        let element = format!("class `{name}`");
        if let Some(uri) = class.class_uri.as_deref() {
            check(&element, "class_uri", uri);
        }
        if let Some(parent) = class.subclass_of.as_deref() {
            check(&element, "subclass_of", parent);
        }
        for value in &class.see_also {
            check(&element, "see_also", value);
        }
        mappings(
            &mut check,
            &element,
            &class.exact_mappings,
            &class.close_mappings,
            &class.related_mappings,
            &class.narrow_mappings,
            &class.broad_mappings,
        );
        for (slot_name, slot) in &class.attributes {
            slot_uris(
                &mut check,
                &format!("attribute `{slot_name}` of class `{name}`"),
                slot,
            );
        }
    }
    for (name, slot) in &schema.slots {
        slot_uris(&mut check, &format!("slot `{name}`"), slot);
    }
    for (name, enum_def) in &schema.enums {
        let element = format!("enum `{name}`");
        if let Some(uri) = enum_def.enum_uri.as_deref() {
            check(&element, "enum_uri", uri);
        }
        for value in &enum_def.see_also {
            check(&element, "see_also", value);
        }
        for (key, pv) in &enum_def.permissible_values {
            if let Some(meaning) = pv.meaning.as_deref() {
                check(&format!("enum `{name}` value `{key}`"), "meaning", meaning);
            }
        }
    }
    for (name, type_def) in &schema.types {
        let element = format!("type `{name}`");
        if let Some(uri) = type_def.uri.as_deref()
            && crate::primitives::expand_type_uri(schema, uri).is_none()
        {
            check(&element, "uri", uri);
        }
        for value in &type_def.see_also {
            check(&element, "see_also", value);
        }
        mappings(
            &mut check,
            &element,
            &type_def.exact_mappings,
            &type_def.close_mappings,
            &type_def.related_mappings,
            &type_def.narrow_mappings,
            &type_def.broad_mappings,
        );
    }
    out
}

/// A defect or deviation a schema's load reports: its kind, which names
/// the case and stays the same across releases, and the sentence a person
/// reads. The schema file it came from is the loader's to add
/// ([`crate::import_resolve::LoadWarning`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaWarning {
    pub kind: &'static str,
    pub message: String,
}

impl SchemaWarning {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        SchemaWarning {
            kind,
            message: message.into(),
        }
    }
}

/// Whether `--strict` refuses a schema that raises a load warning of
/// `kind`: the kinds [`strict_blocking`] counts.
pub fn refused_under_strict(kind: &str) -> bool {
    StrictBlocking::default().count_of(kind).is_some()
}

/// The format-independent schema diagnostics the shared load path
/// ([`crate::import_resolve::load_schema`]) returns on the loaded schema
/// for the command layer to print — unmodeled class constructs, `unique_keys`
/// naming a slot the class lacks, dangling references, and the rest below —
/// each a [`SchemaWarning`]: its kind, and its message, ready to print.
/// Format-specific diagnostics
/// (writer projection gaps, Postgres/SHACL skips) and `--strict` enforcement
/// stay at the `generate` call site.
pub fn schema_load_diagnostics(schema: &SchemaDefinition) -> Vec<SchemaWarning> {
    fn each<T>(
        out: &mut Vec<SchemaWarning>,
        kind: &'static str,
        found: Vec<T>,
        message: impl Fn(T) -> String,
    ) {
        out.extend(
            found
                .into_iter()
                .map(|f| SchemaWarning::new(kind, message(f))),
        );
    }
    let mut out = Vec::new();
    each(
        &mut out,
        kind::SCHEMA_UNMODELED_CONSTRUCT,
        unmodeled_class_constructs(schema)
            .into_iter()
            .chain(unmodeled_type_constructs(schema))
            .collect(),
        |u| u.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_UNIQUE_KEY_NAMES_NO_SLOT,
        unresolved_unique_key_slots(schema),
        |u| u.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_DANGLING_REFERENCE,
        dangling_references(schema),
        |d| d.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_UNEXPANDABLE_URI,
        unexpandable_declared_uris(schema),
        |u| u.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_SPECIALIZATION_WITHOUT_PARENT,
        unchecked_specializations(schema),
        |u| u.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_PROPERTY_IRI_COLLISION,
        colliding_slot_definitions(schema),
        |c| c.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_CLASS_IRI_COLLISION,
        colliding_element_iris(schema),
        |c| c.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_UNTYPED_SLOT,
        untyped_slots(schema),
        |u| u.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_TYPE_WITHOUT_BASE,
        types_without_base(schema),
        |t| t.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_UNMODELED_ANNOTATION_NESTING,
        unmodeled_annotation_nesting(schema),
        |u| u.message(),
    );
    each(
        &mut out,
        kind::SCHEMA_UNKNOWN_PANSCHEMA_ANNOTATION,
        opaque_panschema_annotations(schema),
        |o| o.message(),
    );
    for family in SLOT_SEMANTICS_FAMILIES {
        each(
            &mut out,
            family.invalid_declaration_kind,
            (family.issues)(schema),
            |message| message,
        );
    }
    each(
        &mut out,
        kind::SCHEMA_IMPOSSIBLE_RULE_VALUE,
        impossible_rule_values(schema),
        |i| i.message(),
    );
    // The metamodel recommends at most one `tree_root` per schema. Several
    // are supported here — each dataset is read against the root it conforms
    // to — but the deviation from that "should" is stated, because upstream
    // LinkML tooling may warn on the schema or pick one root arbitrarily.
    let roots: Vec<&String> = schema
        .classes
        .iter()
        .filter(|(_, c)| c.tree_root)
        .map(|(name, _)| name)
        .collect();
    if roots.len() > 1 {
        out.push(SchemaWarning::new(
            kind::SCHEMA_MULTIPLE_TREE_ROOTS,
            format!(
                "schema declares {} `tree_root` classes ({}); the LinkML metamodel \
             recommends at most one — panschema reads each dataset against the \
             root it conforms to, but other LinkML tooling may not",
                roots.len(),
                roots
                    .iter()
                    .map(|r| format!("`{r}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    out
}

/// LinkML's standard built-in scalar types. A slot `range` naming one of
/// these resolves without a class/enum/`types:` definition, so it is not a
/// dangling reference. The full standard set is listed so a valid primitive
/// never trips the [`dangling_references`] warning; a schema's own custom
/// primitives live in `types:` and resolve there.
const LINKML_BUILTIN_TYPES: &[&str] = &[
    "string",
    "integer",
    "boolean",
    "float",
    "double",
    "decimal",
    "time",
    "date",
    "datetime",
    "date_or_datetime",
    "uriorcurie",
    "curie",
    "uri",
    "ncname",
    "objectidentifier",
    "nodeidentifier",
    "jsonpointer",
    "jsonpath",
    "sparqlpath",
];

/// A reference that fails to resolve after loading: a slot `range`, a class
/// `is_a` parent or `mixin`, or a slot `inverse` naming nothing the schema
/// defines. Each writer degrades a dangling reference differently and
/// silently (the graph drops the edge, the RDF/SHACL writers mint an IRI
/// from the bare name, Postgres falls back to `text`); this surfaces it once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanglingRef {
    /// The slot or class carrying the reference, pre-formatted (e.g.
    /// ``slot `ships_to` ``).
    pub referrer: String,
    /// Which reference it is: `default_range`, `range`, `is_a`, `mixin`,
    /// `inverse`, or `specializes` (a slot-level `is_a`).
    pub kind: &'static str,
    /// The unresolved name.
    pub name: String,
}

impl DanglingRef {
    /// A user-facing warning line naming the referrer, the reference kind, and
    /// the missing name.
    pub fn message(&self) -> String {
        let (verb, expected) = match self.kind {
            "range" => ("has range", "class, enum, type, or built-in type"),
            "default_range" => ("has default_range", "class, enum, type, or built-in type"),
            "is_a" => ("has parent", "class"),
            "mixin" => ("mixes in", "class"),
            "inverse" => ("has inverse", "slot"),
            "specializes" => ("specializes", "slot"),
            _ => ("references", "definition"),
        };
        format!(
            "{} {verb} `{}`, which names no {expected} the schema defines",
            self.referrer, self.name
        )
    }
}

/// Report every reference that doesn't resolve against the loaded schema —
/// the schema's `default_range`, a slot `range` (each must be a class, enum,
/// `types:` entry, or built-in), a class `is_a`/`mixin` (must be a class), or
/// a slot `inverse` (must be a known slot). Deterministic order: the schema
/// reference, then class references by class name, then slot references
/// (top-level slots, then inline attributes).
pub fn dangling_references(schema: &SchemaDefinition) -> Vec<DanglingRef> {
    let mut out = Vec::new();

    let resolves_as_type = |name: &str| {
        schema.classes.contains_key(name)
            || schema.enums.contains_key(name)
            || schema.types.contains_key(name)
            || LINKML_BUILTIN_TYPES.contains(&name)
    };

    // A typo'd `default_range` otherwise fails silently: it types nothing,
    // and a schema whose slots all declare ranges shows no symptom at all.
    if let Some(default) = schema.default_range.as_deref()
        && !resolves_as_type(default)
    {
        out.push(DanglingRef {
            referrer: "schema".to_string(),
            kind: "default_range",
            name: default.to_string(),
        });
    }

    // Every slot name the schema defines — top-level plus inline attributes —
    // so an `inverse` can resolve against either.
    let mut all_slot_names: std::collections::BTreeSet<&str> =
        schema.slots.keys().map(String::as_str).collect();
    for class in schema.classes.values() {
        all_slot_names.extend(class.attributes.keys().map(String::as_str));
    }

    // Class-level references.
    for (class_name, class) in &schema.classes {
        if let Some(parent) = &class.is_a
            && !schema.classes.contains_key(parent)
        {
            out.push(DanglingRef {
                referrer: format!("class `{class_name}`"),
                kind: "is_a",
                name: parent.clone(),
            });
        }
        for mixin in &class.mixins {
            if !schema.classes.contains_key(mixin) {
                out.push(DanglingRef {
                    referrer: format!("class `{class_name}`"),
                    kind: "mixin",
                    name: mixin.clone(),
                });
            }
        }
    }

    // Slot-level references (top-level slots, then inline attributes).
    let mut slots: Vec<(&str, &_)> = schema.slots.iter().map(|(n, s)| (n.as_str(), s)).collect();
    for class in schema.classes.values() {
        slots.extend(class.attributes.iter().map(|(n, s)| (n.as_str(), s)));
    }
    for (slot_name, slot) in slots {
        if let Some(range) = &slot.range
            && !resolves_as_type(range)
        {
            out.push(DanglingRef {
                referrer: format!("slot `{slot_name}`"),
                kind: "range",
                name: range.clone(),
            });
        }
        if let Some(parent) = &slot.is_a
            && !all_slot_names.contains(parent.as_str())
        {
            out.push(DanglingRef {
                referrer: format!("slot `{slot_name}`"),
                kind: "specializes",
                name: parent.clone(),
            });
        }
        if let Some(inverse) = &slot.inverse
            && !all_slot_names.contains(inverse.as_str())
        {
            out.push(DanglingRef {
                referrer: format!("slot `{slot_name}`"),
                kind: "inverse",
                name: inverse.clone(),
            });
        }
    }

    // `slot_usage` overrides can introduce references of their own — an
    // `is_a` declared there resolves against the same slot namespace, and a
    // typo'd parent would otherwise evaporate with the whole subset claim.
    for (class_name, class) in &schema.classes {
        for (slot_name, override_def) in &class.slot_usage {
            if let Some(parent) = &override_def.is_a
                && !all_slot_names.contains(parent.as_str())
            {
                out.push(DanglingRef {
                    referrer: format!("slot `{slot_name}` (class `{class_name}`)"),
                    kind: "specializes",
                    name: parent.clone(),
                });
            }
        }
    }

    out
}

/// A typed instance reference (an A-box object assertion) whose target
/// identifier names no instance in the data — the A-box analog of a dangling
/// schema reference. Surfaced so an authoring loop (e.g. an LLM agent building
/// an instance graph) gets a concrete "fix this" signal instead of a silently
/// dropped edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DanglingInstanceRef {
    /// The referring instance's id.
    pub referrer: String,
    /// The property whose value is the missing reference.
    pub property: String,
    /// The unresolved target identifier.
    pub target: String,
}

impl DanglingInstanceRef {
    /// The problem clause naming the property and missing target, without the
    /// referrer — for a caller that labels the record its own way.
    pub fn detail(&self) -> String {
        format!(
            "property `{}` references `{}`, which names no instance in the data",
            self.property, self.target
        )
    }

    /// A standalone warning line naming the referring record, the property,
    /// and the missing target id.
    pub fn message(&self) -> String {
        format!("instance `{}` {}", self.referrer, self.detail())
    }
}

/// Every typed reference in `set` whose target isn't the id of some instance in
/// `set`. Deterministic: sorted by referrer id, then property, then target.
pub fn dangling_instance_references(
    set: &crate::instances::InstanceSet,
) -> Vec<DanglingInstanceRef> {
    use std::collections::HashSet;
    let ids: HashSet<&str> = set.instances.iter().map(|i| i.id.as_str()).collect();
    let mut out = Vec::new();
    for inst in set.checked_records() {
        for r in &inst.references {
            // A reference that points outside this dataset names no record
            // here by design; reporting it as dangling would make every
            // cross-graph edge an error.
            if r.external {
                continue;
            }
            if !ids.contains(r.target.as_str()) {
                out.push(DanglingInstanceRef {
                    referrer: inst.id.clone(),
                    property: r.property.clone(),
                    target: r.target.clone(),
                });
            }
        }
    }
    out.sort_by(|a, b| {
        (&a.referrer, &a.property, &a.target).cmp(&(&b.referrer, &b.property, &b.target))
    });
    out
}

/// An external reference that resolves to no record of the sibling
/// datasets it is declared to resolve against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedSiblingReference {
    /// The referring record's id.
    pub referrer: String,
    /// The slot carrying the reference.
    pub property: String,
    /// The reference as authored (CURIE or absolute IRI).
    pub target: String,
    /// The IRI the reference denotes after prefix expansion — what a
    /// sibling record would have to mint for the reference to resolve.
    pub expanded: String,
}

impl UnresolvedSiblingReference {
    pub fn message(&self) -> String {
        format!(
            "instance `{}`: property `{}` references `{}`, which no resolve-against \
             dataset mints (expected a record whose IRI is {})",
            self.referrer, self.property, self.target, self.expanded
        )
    }
}

finding!(
    UnresolvedSiblingReference,
    kind::REFERENCE_UNRESOLVED,
    referrer
);

/// The IRIs `sets` mint under `schema`'s rules — the sibling side of a
/// `resolve_against` check. Uses the same minting the RDF emission uses,
/// so a `key`-scoped record's IRI (minted beneath its dataset root) is
/// what a reference must match, never a fabricated `namespace + bare id`.
pub fn minted_instance_iris(
    schema: &crate::linkml::SchemaDefinition,
    sets: &[crate::instances::InstanceSet],
) -> std::collections::BTreeSet<String> {
    sets.iter()
        .flat_map(|set| &set.instances)
        .filter_map(|inst| crate::instances::instance_iri_string(schema, inst))
        .collect()
}

/// A reference landing in no namespace any resolve-against sibling owns
/// — outside the check's jurisdiction by design, surfaced for the opt-in
/// coverage gate so a typo'd namespace cannot pass as an outside
/// vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncoveredSiblingReference {
    /// The referring record's id.
    pub referrer: String,
    /// The slot carrying the reference.
    pub property: String,
    /// The reference as authored (CURIE or absolute IRI).
    pub target: String,
}

impl UncoveredSiblingReference {
    pub fn message(&self) -> String {
        format!(
            "instance `{}`: `{}` references `{}`, which lands in no namespace covered by \
             resolve_against",
            self.referrer, self.property, self.target
        )
    }
}

finding!(
    UncoveredSiblingReference,
    kind::REFERENCE_UNCOVERED,
    referrer
);

/// What a `resolve_against` pass found in one dataset: how many external
/// references target a sibling-owned namespace at all, which of those no
/// sibling record mints, and which references fall outside every owned
/// namespace — one classification pass, so the jurisdiction rule cannot
/// drift between the resolution check and the coverage gate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SiblingResolution {
    /// External references whose expanded IRI falls in a sibling-owned
    /// namespace — the ones the check claims jurisdiction over.
    pub checked: usize,
    /// The checked references no sibling-minted IRI matches.
    pub unresolved: Vec<UnresolvedSiblingReference>,
    /// References landing in no owned namespace. Unchecked by design;
    /// the coverage gate reports them when opted in.
    pub uncovered: Vec<UncoveredSiblingReference>,
}

/// Resolve `set`'s external references against sibling datasets.
///
/// Targets expand against the *referring* schema through the same
/// derivation the RDF emission uses ([`crate::linkml_resolve::resolve_reference_iri`]),
/// so the check and the emitted graphs agree on what each reference
/// denotes. Only references landing in a sibling-owned namespace are
/// required to resolve: a dataset can also reference vocabularies outside
/// the manifest by design, and those stay in the cross-graph summary's
/// "not checked here" rather than becoming false failures. In-dataset
/// references are not touched here; the dangling check owns those.
pub fn resolve_sibling_references(
    schema: &crate::linkml::SchemaDefinition,
    set: &crate::instances::InstanceSet,
    owned_namespaces: &[String],
    sibling_iris: &std::collections::BTreeSet<String>,
) -> SiblingResolution {
    let mut resolution = SiblingResolution::default();
    for r in &set.external_references {
        let expanded = crate::linkml_resolve::resolve_reference_iri(schema, &r.target);
        if !owned_namespaces
            .iter()
            .any(|ns| expanded.starts_with(ns.as_str()))
        {
            resolution.uncovered.push(UncoveredSiblingReference {
                referrer: r.referrer.clone(),
                property: r.property.clone(),
                target: r.target.clone(),
            });
            continue;
        }
        resolution.checked += 1;
        if !sibling_iris.contains(&expanded) {
            resolution.unresolved.push(UnresolvedSiblingReference {
                referrer: r.referrer.clone(),
                property: r.property.clone(),
                target: r.target.clone(),
                expanded,
            });
        }
    }
    resolution
}

/// A stated absence claim a sibling record contradicts: the referring
/// record claims no single record joins its listed anchors, but one does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnverifiedAbsence {
    /// The claiming record's id.
    pub referrer: String,
    /// The anchors as authored on the claiming record.
    pub anchors: Vec<String>,
    /// The authored `via` narrowing, when the claim carried one.
    pub via: Option<String>,
    /// The slots and values the claim narrowed by, as authored; the
    /// joining record carries every one.
    pub values: Vec<(String, String)>,
    /// The sibling record that references every listed anchor.
    pub joined_by: String,
}

impl UnverifiedAbsence {
    pub fn message(&self) -> String {
        let mut joiner = match &self.via {
            Some(via) => format!("`{via}` record"),
            None => "record".to_string(),
        };
        if !self.values.is_empty() {
            let values: Vec<String> = self
                .values
                .iter()
                .map(|(slot, value)| format!("`{slot}: {value}`"))
                .collect();
            joiner.push_str(&format!(" with {}", values.join(" and ")));
        }
        let claim = match self.anchors.as_slice() {
            [one] => format!(
                "no {joiner} references `{one}`, but sibling record `{}` references it",
                self.joined_by
            ),
            _ => format!(
                "no {joiner} joins `{}`, but sibling record `{}` references all of them",
                self.anchors.join("`, `"),
                self.joined_by
            ),
        };
        format!(
            "instance `{}`: claims {claim} — the stated absence does not hold",
            self.referrer
        )
    }
}

finding!(
    UnverifiedAbsence,
    kind::ABSENCE_CLAIM_CONTRADICTED,
    referrer
);

/// A stated absence claim the check could not evaluate, and why — an
/// uncheckable claim is never counted as holding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncheckableAbsence {
    /// The claiming record's id.
    pub referrer: String,
    /// Why the claim could not be evaluated.
    pub reason: String,
}

impl UncheckableAbsence {
    pub fn message(&self) -> String {
        format!(
            "instance `{}`: stated absence cannot be verified — {}",
            self.referrer, self.reason
        )
    }
}

finding!(
    UncheckableAbsence,
    kind::ABSENCE_CLAIM_UNCHECKABLE,
    referrer
);

/// A narrowed absence claim naming a slot its connecting class does not
/// carry: no record could carry the value, so the claim would hold
/// vacuously.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncarriedNarrowingSlot {
    /// The claiming record's id.
    pub referrer: String,
    pub slot: String,
    /// The connecting class, as the sibling names it.
    pub class: String,
    /// The `resolve_against` entry the class was read in.
    pub sibling: String,
}

impl UncarriedNarrowingSlot {
    pub fn message(&self) -> String {
        format!(
            "instance `{}`: narrows its stated absence by `{}`, which is not a slot of `{}` in \
             `{}`, so no record could carry the value",
            self.referrer, self.slot, self.class, self.sibling
        )
    }
}

finding!(
    UncarriedNarrowingSlot,
    kind::ABSENCE_CLAIM_SLOT_NOT_CARRIED,
    referrer
);

/// What an absence-verification pass found over one referring dataset.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AbsenceVerification {
    /// Claims the check could evaluate: distinct anchors all minted by
    /// some sibling dataset, and a `via` (when stated) naming a class
    /// some sibling declares.
    pub claims: usize,
    /// Evaluated claims that do not hold: one a sibling record
    /// contradicts, or one narrowed by a slot its class does not carry.
    pub contradicted_claims: usize,
    /// Claims that could not be evaluated, each with its reason.
    pub uncheckable: Vec<UncheckableAbsence>,
    /// Every contradiction found, one per joining record.
    pub unverified: Vec<UnverifiedAbsence>,
    /// Every narrowing slot a connecting class does not carry.
    pub uncarried: Vec<UncarriedNarrowingSlot>,
}

impl AbsenceVerification {
    /// Every claim the check read: the ones it evaluated and the ones it
    /// could not.
    pub fn read(&self) -> usize {
        self.claims + self.uncheckable.len()
    }
}

/// How an `asserts_absence` declaration narrows its claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbsenceVia {
    /// No narrowing: no record of any kind may join the anchors.
    Unnarrowed,
    /// Narrowed to joining records of the class the named slot's value
    /// designates on each claiming record, or of an `is_a` descendant,
    /// and, with `narrowed_by`, to those carrying every value the
    /// claiming record lists.
    Slot {
        slot: String,
        narrowed_by: Option<ValueNarrowing>,
    },
    /// The declaration is defective (a non-string `via_slot`, a
    /// malformed `narrowed_by`, or `narrowed_by` without `via_slot`), so
    /// the narrowing is unreadable: the claims it governs are
    /// uncheckable — never evaluated wide of what the author wrote.
    Malformed,
}

/// Where a claiming record lists the values a joining record must carry:
/// each entry at `values_slot` names a slot of the connecting class at
/// `slot_slot` and a value at `value_slot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueNarrowing {
    pub values_slot: String,
    pub slot_slot: String,
    pub value_slot: String,
}

/// The fields a `narrowed_by` mapping takes.
pub const VALUE_NARROWING_FIELDS: [&str; 3] = ["values_slot", "slot_slot", "value_slot"];

/// One slot's declarations across scopes: the top-level `slots:`
/// declaration binds every class carrying the slot; a class's own
/// declaration (attribute, or `slot_usage` — which overrides the
/// attribute, as `slot_usage` does for every slot property) binds that
/// class's records and those of classes inheriting it, and wins over the
/// schema-wide one. `by_class` therefore holds an entry for every class a
/// declaration governs, inherited ones included, not only the classes
/// that declare. `expand_against` is the exception: a class's declaration
/// binds that class alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scoped<T> {
    pub schema_wide: Option<T>,
    pub by_class: std::collections::BTreeMap<String, T>,
}

// Hand-written rather than derived: derive would demand `T: Default`,
// a bound the always-constructible empty scope does not need.
impl<T> Default for Scoped<T> {
    fn default() -> Self {
        Scoped {
            schema_wide: None,
            by_class: std::collections::BTreeMap::new(),
        }
    }
}

/// Schema-declared slot semantics, keyed by the declaring slot — the
/// shape both `asserts_absence` and `expand_against` bindings share.
/// Built by a single parse per family, so what is enforced and what is
/// reported can never drift apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedBindings<T> {
    pub by_slot: std::collections::BTreeMap<String, Scoped<T>>,
}

impl<T> Default for ScopedBindings<T> {
    fn default() -> Self {
        ScopedBindings {
            by_slot: std::collections::BTreeMap::new(),
        }
    }
}

impl<T> ScopedBindings<T> {
    pub fn is_empty(&self) -> bool {
        self.by_slot.is_empty()
    }

    /// How many slots declare — the enablement note's count.
    pub fn len(&self) -> usize {
        self.by_slot.len()
    }

    /// The declaration governing `slot` for a record of `types`: the
    /// declaration bound to the record's class (its own, or one it
    /// inherits) wins over the schema-wide one;
    /// `None` when no declaration applies to this record at all.
    pub fn governing(&self, types: &[String], slot: &str) -> Option<&T> {
        let declarations = self.by_slot.get(slot)?;
        types
            .iter()
            .find_map(|t| declarations.by_class.get(t))
            .or(declarations.schema_wide.as_ref())
    }

    fn insert_schema_wide(&mut self, slot: &str, value: T) {
        self.by_slot
            .entry(slot.to_string())
            .or_default()
            .schema_wide = Some(value);
    }

    fn insert_class(&mut self, class: &str, slot: &str, value: T) {
        self.by_slot
            .entry(slot.to_string())
            .or_default()
            .by_class
            .insert(class.to_string(), value);
    }
}

/// Every `asserts_absence` declaration in the schema.
pub type AbsenceBindings = ScopedBindings<AbsenceVia>;

/// One slot's absence declarations across scopes — the name this type
/// carried before the scoping generalized; kept so a consumer naming
/// it keeps compiling.
pub type SlotAbsenceDeclarations = Scoped<AbsenceVia>;

impl AbsenceBindings {
    /// A single schema-wide binding — the shape a caller that already
    /// knows its one slot (and every direct test) exercises.
    pub fn schema_wide(slot: &str, via: Option<&str>) -> Self {
        let mut bindings = AbsenceBindings::default();
        bindings.insert_schema_wide(
            slot,
            match via {
                Some(v) => AbsenceVia::Slot {
                    slot: v.to_string(),
                    narrowed_by: None,
                },
                None => AbsenceVia::Unnarrowed,
            },
        );
        bindings
    }
}

/// A defect in an `asserts_absence` declaration. The declaration still
/// binds — the defect is reported (and `--strict` refuses it), never
/// silently repaired into a narrower or wider check than the author
/// wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsenceDeclarationIssue {
    pub slot: String,
    pub detail: String,
}

impl AbsenceDeclarationIssue {
    pub fn message(&self) -> String {
        format!("`asserts_absence` on slot `{}`: {}", self.slot, self.detail)
    }
}

/// Every slot name any class's resolved view carries — the test a
/// declared slot and its `via` target must pass to ever match a record.
fn carried_slot_names(schema: &SchemaDefinition) -> std::collections::BTreeSet<String> {
    let mut carried = std::collections::BTreeSet::new();
    for class in schema.classes.values() {
        carried.extend(
            crate::linkml_resolve::resolve_effective_slots(class, schema)
                .keys()
                .cloned(),
        );
    }
    carried
}

/// The one parse of an `asserts_absence` annotation value: null is a
/// bare assertion, a mapping takes `via_slot` (a string) and
/// `narrowed_by` (which needs `via_slot`) and nothing else, and anything
/// else reads as [`AbsenceVia::Malformed`] beside an issue naming the
/// defect.
fn parse_absence_declaration(
    slot: &str,
    value: &serde_norway::Value,
    issues: &mut Vec<AbsenceDeclarationIssue>,
) -> AbsenceVia {
    let mut issue = |detail: String| {
        issues.push(AbsenceDeclarationIssue {
            slot: slot.to_string(),
            detail,
        })
    };
    let m = match value {
        serde_norway::Value::Null => return AbsenceVia::Unnarrowed,
        serde_norway::Value::Mapping(m) => m,
        _ => {
            issue(
                "the value must be a mapping under `value:` (optional `via_slot` and \
                 `narrowed_by`), or null for a bare assertion; the claims are uncheckable \
                 until it is"
                    .to_string(),
            );
            return AbsenceVia::Malformed;
        }
    };
    let mut via: Option<Option<String>> = None;
    let mut narrowing: Option<Option<ValueNarrowing>> = None;
    for (key, field) in m {
        match key.as_str() {
            Some("via_slot") => {
                via = Some(field.as_str().map(str::to_string));
                if field.as_str().is_none() {
                    issue(
                        "`via_slot` must be a string naming a slot; the claims are \
                         uncheckable until it is"
                            .to_string(),
                    );
                }
            }
            Some("narrowed_by") => narrowing = Some(parse_value_narrowing(field, &mut issue)),
            _ => issue(format!(
                "unrecognized field `{}` — the declaration takes only `via_slot` and \
                 `narrowed_by`",
                key.as_str().unwrap_or("<non-string key>")
            )),
        }
    }
    match (via, narrowing) {
        (None, None) => AbsenceVia::Unnarrowed,
        (None, Some(_)) => {
            issue(
                "`narrowed_by` needs `via_slot`, since the slots it names are slots of the \
                 connecting class; the claims are uncheckable until it has one"
                    .to_string(),
            );
            AbsenceVia::Malformed
        }
        (Some(Some(slot)), None) => AbsenceVia::Slot {
            slot,
            narrowed_by: None,
        },
        (Some(Some(slot)), Some(Some(narrowing))) => AbsenceVia::Slot {
            slot,
            narrowed_by: Some(narrowing),
        },
        (Some(None), _) | (Some(_), Some(None)) => AbsenceVia::Malformed,
    }
}

/// The parse of a `narrowed_by` mapping: string `values_slot`,
/// `slot_slot`, and `value_slot`, and nothing else. `None` beside an
/// issue for each defect.
fn parse_value_narrowing(
    value: &serde_norway::Value,
    issue: &mut impl FnMut(String),
) -> Option<ValueNarrowing> {
    let serde_norway::Value::Mapping(m) = value else {
        issue(
            "`narrowed_by` must be a mapping with `values_slot`, `slot_slot`, and \
             `value_slot`; the claims are uncheckable until it is"
                .to_string(),
        );
        return None;
    };
    for key in m.keys().filter(|k| {
        !k.as_str()
            .is_some_and(|k| VALUE_NARROWING_FIELDS.contains(&k))
    }) {
        issue(format!(
            "unrecognized field `{}` in `narrowed_by`, which takes only `values_slot`, \
             `slot_slot`, and `value_slot`",
            key.as_str().unwrap_or("<non-string key>")
        ));
    }
    let mut field = |name: &str| match m.get(name).map(|v| v.as_str()) {
        Some(Some(named)) => Some(named.to_string()),
        Some(None) => {
            issue(format!(
                "`narrowed_by`'s `{name}` must be a string naming a slot; the claims are \
                 uncheckable until it is"
            ));
            None
        }
        None => {
            issue(format!(
                "`narrowed_by` needs `{name}`; the claims are uncheckable until it has it"
            ));
            None
        }
    };
    let (values_slot, slot_slot, value_slot) = (
        field("values_slot"),
        field("slot_slot"),
        field("value_slot"),
    );
    Some(ValueNarrowing {
        values_slot: values_slot?,
        slot_slot: slot_slot?,
        value_slot: value_slot?,
    })
}

/// Every `asserts_absence` declaration and every defect in one, from a
/// single walk: top-level `slots:` bind schema-wide; a class's
/// `attributes:` bind that class and the classes inheriting it; its
/// `slot_usage:` overrides both for them. Consumed whole by the check and split by the two
/// wrappers below.
pub fn absence_declarations(
    schema: &SchemaDefinition,
) -> (AbsenceBindings, Vec<AbsenceDeclarationIssue>) {
    let mut issues = Vec::new();
    let mut declared_vias: Vec<(String, AbsenceVia)> = Vec::new();
    let bindings = scoped_declarations(schema, "asserts_absence", |name, value| {
        let via = parse_absence_declaration(name, value, &mut issues);
        declared_vias.push((name.to_string(), via.clone()));
        via
    });
    if bindings.is_empty() {
        return (bindings, issues);
    }

    let resolved = resolved_classes(schema);
    let carried: std::collections::BTreeSet<&String> =
        resolved.values().flat_map(|slots| slots.keys()).collect();
    for slot in bindings.by_slot.keys() {
        if !carried.contains(slot) {
            issues.push(AbsenceDeclarationIssue {
                slot: slot.clone(),
                detail: "no class carries this slot, so no record can state its claim".to_string(),
            });
        }
    }
    for (slot, via) in &declared_vias {
        if let AbsenceVia::Slot { slot: target, .. } = via
            && !carried.contains(target)
        {
            issues.push(AbsenceDeclarationIssue {
                slot: slot.clone(),
                detail: format!(
                    "`via_slot` names `{target}`, which no class carries; the narrowed \
                     claims will be reported uncheckable"
                ),
            });
        }
    }
    issues.extend(value_narrowing_defects(schema, &resolved, &bindings));
    (bindings, issues)
}

/// Every class's effective slots, by class name.
fn resolved_classes(
    schema: &SchemaDefinition,
) -> BTreeMap<&str, BTreeMap<String, crate::linkml::SlotDefinition>> {
    schema
        .classes
        .iter()
        .map(|(name, class)| {
            (
                name.as_str(),
                crate::linkml_resolve::resolve_effective_slots(class, schema),
            )
        })
        .collect()
}

/// A defect for each named field that no record of `range` (or of a
/// class it can be, through `is_a` or `mixins`) carries.
fn uncarried_entry_fields(
    schema: &SchemaDefinition,
    resolved: &BTreeMap<&str, BTreeMap<String, crate::linkml::SlotDefinition>>,
    range: &str,
    fields: &[(&str, &String)],
) -> Vec<String> {
    let entry_classes = instantiable_under(schema, range);
    fields
        .iter()
        .filter(|(_, named)| {
            !entry_classes
                .iter()
                .any(|class| resolved[class].contains_key(*named))
        })
        .map(|(field, named)| {
            format!("`{field}` names `{named}`, which its entry class `{range}` does not carry")
        })
        .collect()
}

/// Defects in each `narrowed_by`, judged per class that can have records
/// and carries a declaring slot: the class must carry `values_slot`, its
/// range must be a class, and that class's records must carry
/// `slot_slot` and `value_slot`. Reported once per slot and defect.
fn value_narrowing_defects(
    schema: &SchemaDefinition,
    resolved: &BTreeMap<&str, BTreeMap<String, crate::linkml::SlotDefinition>>,
    bindings: &AbsenceBindings,
) -> Vec<AbsenceDeclarationIssue> {
    let mut defects: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    for (class_name, class) in &schema.classes {
        if class.r#abstract || class.mixin {
            continue;
        }
        let slots = &resolved[class_name.as_str()];
        for slot in slots.keys() {
            let Some(AbsenceVia::Slot {
                narrowed_by: Some(narrowing),
                ..
            }) = bindings.governing(std::slice::from_ref(class_name), slot)
            else {
                continue;
            };
            let values_slot = &narrowing.values_slot;
            let details = match slots.get(values_slot).map(|def| def.range.as_deref()) {
                None => vec![format!(
                    "`values_slot` names `{values_slot}`, which `{class_name}` does not carry"
                )],
                Some(Some(range)) if schema.classes.contains_key(range) => uncarried_entry_fields(
                    schema,
                    resolved,
                    range,
                    &[
                        ("slot_slot", &narrowing.slot_slot),
                        ("value_slot", &narrowing.value_slot),
                    ],
                ),
                Some(Some(range)) => vec![format!(
                    "`values_slot` `{values_slot}` ranges over `{range}`, which is not a class, \
                     so its entries are not records"
                )],
                Some(None) => vec![format!(
                    "`values_slot` `{values_slot}` has no class range, so its entries are not \
                     records"
                )],
            };
            defects.extend(details.into_iter().map(|detail| (slot.clone(), detail)));
        }
    }
    defects
        .into_iter()
        .map(|(slot, detail)| AbsenceDeclarationIssue { slot, detail })
        .collect()
}

/// The declarations alone — the checker's half of
/// [`absence_declarations`].
pub fn absence_bindings(schema: &SchemaDefinition) -> AbsenceBindings {
    absence_declarations(schema).0
}

/// The defects alone — the load diagnostics' half of
/// [`absence_declarations`].
pub fn absence_declaration_issues(schema: &SchemaDefinition) -> Vec<AbsenceDeclarationIssue> {
    absence_declarations(schema).1
}

/// A `records_version_of` declaration: the annotated slot holds the
/// package version a record was written against, and `sibling_slot`
/// names the slot on the same record whose value says which sibling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionPin {
    Of {
        sibling_slot: String,
    },
    /// A defective declaration still binds: its pins are reported
    /// uncheckable, never as agreeing.
    Malformed,
}

pub type VersionBindings = ScopedBindings<VersionPin>;

/// A defect in a `records_version_of` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionDeclarationIssue {
    pub slot: String,
    pub detail: String,
}

impl VersionDeclarationIssue {
    pub fn message(&self) -> String {
        format!(
            "`records_version_of` on slot `{}`: {}; its pins are uncheckable until it is fixed",
            self.slot, self.detail
        )
    }
}

/// The one parse of a `records_version_of` annotation value: a mapping
/// with a string `sibling_slot` (not the slot itself) and nothing else.
fn parse_version_declaration(
    slot: &str,
    value: &serde_norway::Value,
    issues: &mut Vec<VersionDeclarationIssue>,
) -> VersionPin {
    let mut issue = |detail: String| {
        issues.push(VersionDeclarationIssue {
            slot: slot.to_string(),
            detail,
        })
    };
    let serde_norway::Value::Mapping(m) = value else {
        issue(
            "the value must be a mapping under `value:` with `sibling_slot` naming the slot \
             that says which sibling"
                .to_string(),
        );
        return VersionPin::Malformed;
    };
    for key in m.keys().filter(|k| k.as_str() != Some("sibling_slot")) {
        issue(format!(
            "unrecognized field `{}` — the declaration takes only `sibling_slot`",
            key.as_str().unwrap_or("<non-string key>")
        ));
    }
    match m.get("sibling_slot").map(|v| v.as_str()) {
        None => {
            issue("the declaration needs `sibling_slot`".to_string());
            VersionPin::Malformed
        }
        Some(None) => {
            issue("`sibling_slot` must be a string naming a slot on the same record".to_string());
            VersionPin::Malformed
        }
        Some(Some(named)) if named == slot => {
            issue(
                "`sibling_slot` names the slot itself — a version cannot name its own sibling"
                    .to_string(),
            );
            VersionPin::Malformed
        }
        Some(Some(named)) => VersionPin::Of {
            sibling_slot: named.to_string(),
        },
    }
}

/// The one walk every schema-declared slot semantic shares: top-level
/// `slots:` bind schema-wide, and each class is bound by the declaration
/// LinkML's `induced_slot` would carry for it, the last of
/// [`crate::linkml_resolve::declarations_in`] to state `annotation`. That
/// makes a class's own `slot_usage` win over everything, any ancestor's
/// `slot_usage` win over an attribute, and an attribute that redeclares the
/// slot without the annotation drop what ancestors' attributes stated. `parse`
/// sees every site carrying `annotation` once and decides what it binds.
fn scoped_declarations<T: Clone>(
    schema: &SchemaDefinition,
    annotation: &str,
    mut parse: impl FnMut(&str, &serde_norway::Value) -> T,
) -> ScopedBindings<T> {
    let mut bindings = ScopedBindings::default();
    for (name, slot) in &schema.slots {
        if let Some(value) = slot.annotations.get(annotation) {
            bindings.insert_schema_wide(name, parse(name, value));
        }
    }
    // Each class's own declaration per slot, `slot_usage` over attribute.
    let mut declared: BTreeMap<&str, BTreeMap<&str, T>> = BTreeMap::new();
    for (class_name, class) in &schema.classes {
        for (name, slot) in class.attributes.iter().chain(class.slot_usage.iter()) {
            if let Some(value) = slot.annotations.get(annotation) {
                declared
                    .entry(name)
                    .or_default()
                    .insert(class_name, parse(name, value));
            }
        }
    }
    if declared.is_empty() {
        return bindings;
    }
    let ancestors: Vec<_> = schema
        .classes
        .keys()
        .map(|class_name| {
            (
                class_name,
                crate::linkml_resolve::class_ancestors(schema, class_name),
            )
        })
        .collect();
    for (slot, by_class) in &declared {
        for (class_name, chain) in &ancestors {
            let governing = crate::linkml_resolve::declarations_in(chain, schema, slot)
                .rev()
                .find(|(_, def)| def.annotations.get(annotation).is_some())
                .and_then(|(site, _)| by_class.get(site.class()?));
            if let Some(value) = governing {
                bindings.insert_class(class_name, slot, value.clone());
            }
        }
    }
    bindings
}

/// Every `records_version_of` declaration and every defect in one, from
/// the shared walk. Defects are reported once per slot, however many
/// scopes restate them.
pub fn version_declarations(
    schema: &SchemaDefinition,
) -> (VersionBindings, Vec<VersionDeclarationIssue>) {
    let mut issues = Vec::new();
    let bindings = scoped_declarations(schema, "records_version_of", |name, value| {
        parse_version_declaration(name, value, &mut issues)
    });
    if bindings.is_empty() {
        return (bindings, issues);
    }
    let carried = carried_slot_names(schema);
    let mut post: std::collections::BTreeSet<(String, String)> = std::collections::BTreeSet::new();
    for (slot, scoped) in &bindings.by_slot {
        if !carried.contains(slot) {
            post.insert((
                slot.clone(),
                "no class carries this slot, so no record can state a pin".to_string(),
            ));
        }
        for pin in scoped.schema_wide.iter().chain(scoped.by_class.values()) {
            if let VersionPin::Of { sibling_slot } = pin
                && !carried.contains(sibling_slot)
            {
                post.insert((
                    slot.clone(),
                    format!("`sibling_slot` names `{sibling_slot}`, which no class carries"),
                ));
            }
        }
    }
    issues.extend(
        post.into_iter()
            .map(|(slot, detail)| VersionDeclarationIssue { slot, detail }),
    );
    (bindings, issues)
}

/// One schema-declared slot-semantics family: what it is called, the
/// annotation that declares it, its load-time defects as messages, and
/// how many slots declare it. Load diagnostics, the strict gate, and the
/// check's enablement notes all read this table, so adding a family is
/// one row.
pub struct SlotSemanticsFamily {
    pub noun: &'static str,
    pub annotation: &'static str,
    pub issues: fn(&SchemaDefinition) -> Vec<String>,
    /// The kind of the load warning each of `issues` is reported as.
    pub invalid_declaration_kind: &'static str,
    /// How the family's claims are checked against sibling graphs —
    /// `None` for a family the manifest's `resolve_against` does not gate.
    pub sibling_check: Option<SiblingCheck>,
}

/// What a family checked against `resolve_against` siblings states: how
/// many slots declare it, what its check makes of a dataset with no
/// sibling loaded, and the kind it reports for claims left unchecked.
pub struct SiblingCheck {
    /// Slots declaring the family.
    pub declared: fn(&SchemaDefinition) -> usize,
    /// The family's check of a dataset with no sibling loaded.
    pub without_siblings: fn(&SchemaDefinition, &crate::instances::InstanceSet) -> WithoutSiblings,
    /// The kind of the finding that reports stated claims left unchecked.
    pub unchecked_kind: &'static str,
}

pub const SLOT_SEMANTICS_FAMILIES: &[SlotSemanticsFamily] = &[
    SlotSemanticsFamily {
        noun: "absence-claim",
        annotation: "asserts_absence",
        issues: |schema| {
            absence_declaration_issues(schema)
                .iter()
                .map(|i| i.message())
                .collect()
        },
        invalid_declaration_kind: kind::ABSENCE_CLAIM_INVALID_DECLARATION,
        sibling_check: Some(SiblingCheck {
            declared: |schema| absence_bindings(schema).len(),
            without_siblings: |schema, set| {
                WithoutSiblings::unchecked(
                    unverified_absences(
                        schema,
                        set,
                        &absence_bindings(schema),
                        &SiblingRecords::index(&[]),
                    )
                    .read(),
                )
            },
            unchecked_kind: kind::ABSENCE_CLAIM_UNCHECKED,
        }),
    },
    SlotSemanticsFamily {
        noun: "anchor-expansion",
        annotation: "expand_against",
        issues: |schema| {
            expansion_declaration_issues(schema)
                .iter()
                .map(|i| i.message())
                .collect()
        },
        invalid_declaration_kind: kind::ANCHOR_EXPANSION_INVALID_DECLARATION,
        sibling_check: None,
    },
    SlotSemanticsFamily {
        noun: "version-pin",
        annotation: "records_version_of",
        issues: |schema| {
            version_declaration_issues(schema)
                .iter()
                .map(|i| i.message())
                .collect()
        },
        invalid_declaration_kind: kind::VERSION_PIN_INVALID_DECLARATION,
        sibling_check: Some(SiblingCheck {
            declared: |schema| version_bindings(schema).len(),
            without_siblings: |schema, set| {
                WithoutSiblings::unchecked(version_pins(set, &version_bindings(schema), &[]).read())
            },
            unchecked_kind: kind::VERSION_PIN_UNCHECKED,
        }),
    },
    SlotSemanticsFamily {
        noun: "value-claim",
        annotation: "asserts_value",
        issues: |schema| {
            value_claim_declaration_issues(schema)
                .iter()
                .map(|i| i.message())
                .collect()
        },
        invalid_declaration_kind: kind::VALUE_CLAIM_INVALID_DECLARATION,
        sibling_check: Some(SiblingCheck {
            declared: |schema| value_claim_bindings(schema).len(),
            without_siblings: |schema, set| {
                WithoutSiblings::entry_claims(value_claims(
                    schema,
                    set,
                    &value_claim_bindings(schema),
                    &SiblingRecords::index(&[]),
                ))
            },
            unchecked_kind: kind::VALUE_CLAIM_UNCHECKED,
        }),
    },
    SlotSemanticsFamily {
        noun: "empty-claim",
        annotation: "asserts_empty",
        issues: |schema| {
            empty_claim_declaration_issues(schema)
                .iter()
                .map(|i| i.message())
                .collect()
        },
        invalid_declaration_kind: kind::EMPTY_CLAIM_INVALID_DECLARATION,
        sibling_check: Some(SiblingCheck {
            declared: |schema| empty_claim_bindings(schema).len(),
            without_siblings: |schema, set| {
                WithoutSiblings::entry_claims(empty_claims(
                    schema,
                    set,
                    &empty_claim_bindings(schema),
                    &SiblingRecords::index(&[]),
                ))
            },
            unchecked_kind: kind::EMPTY_CLAIM_UNCHECKED,
        }),
    },
    SlotSemanticsFamily {
        noun: "count-bound",
        annotation: "bounds_count_of",
        issues: |schema| {
            count_bound_declaration_issues(schema)
                .iter()
                .map(|i| i.message())
                .collect()
        },
        invalid_declaration_kind: kind::COUNT_BOUND_INVALID_DECLARATION,
        sibling_check: None,
    },
    SlotSemanticsFamily {
        noun: "server-assigned",
        annotation: "server_assigned",
        issues: |schema| {
            crate::server_assigned::server_assigned_issues(schema)
                .iter()
                .map(|i| i.message())
                .collect()
        },
        invalid_declaration_kind: kind::SERVER_ASSIGNED_INVALID_DECLARATION,
        sibling_check: None,
    },
];

/// A claim a dataset alone fails, whichever family states it: the
/// finding's kind, place, and sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimFailure {
    pub kind: &'static str,
    pub place: Option<String>,
    pub message: String,
}

impl ClaimFailure {
    fn of(finding: &impl Finding) -> Self {
        ClaimFailure {
            kind: finding.kind(),
            place: finding.place().map(str::to_string),
            message: finding.message(),
        }
    }
}

impl Finding for ClaimFailure {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn place(&self) -> Option<&str> {
        self.place.as_deref()
    }
    fn message(&self) -> String {
        self.message.clone()
    }
}

/// What one family's check makes of a dataset with no sibling loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithoutSiblings {
    /// The claims the dataset alone fails: a record outside the claim's
    /// `among` values.
    pub failures: Vec<ClaimFailure>,
    /// The claims the check could not decide.
    pub unchecked: usize,
}

impl WithoutSiblings {
    /// A family whose every claim needs a sibling graph.
    fn unchecked(unchecked: usize) -> Self {
        WithoutSiblings {
            failures: Vec::new(),
            unchecked,
        }
    }

    /// An entry claim family, whose `among` part needs no sibling: a claim
    /// failing it fails, and the rest are undecided.
    fn entry_claims<F: Finding, U>(checked: EntryClaimVerification<F, U>) -> Self {
        WithoutSiblings {
            failures: checked.failures.iter().map(ClaimFailure::of).collect(),
            unchecked: checked.uncheckable.len(),
        }
    }
}

/// Claims of one family a dataset states that a check reading no sibling
/// graph leaves unchecked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncheckedClaims {
    /// The annotation declaring the family.
    pub annotation: &'static str,
    pub count: usize,
    /// The family's kind for claims left unchecked.
    pub kind: &'static str,
}

impl UncheckedClaims {
    pub fn message(&self) -> String {
        format!("{} `{}` claim(s) not checked", self.count, self.annotation)
    }
}

impl Finding for UncheckedClaims {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn place(&self) -> Option<&str> {
        None
    }
    fn message(&self) -> String {
        UncheckedClaims::message(self)
    }
}

/// The claims `set` states, as a check that loads no sibling graph finds
/// them: the ones the dataset alone fails, and each family's count of the
/// rest, which it could not decide.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaimsWithoutSiblings {
    pub failures: Vec<ClaimFailure>,
    pub unchecked: Vec<UncheckedClaims>,
}

/// Check the claims `set` states with no sibling loaded, as per-file
/// `verify` does and a manifest entry naming no `resolve_against` sibling.
pub fn claims_without_siblings(
    schema: &SchemaDefinition,
    set: &crate::instances::InstanceSet,
) -> ClaimsWithoutSiblings {
    let mut out = ClaimsWithoutSiblings::default();
    for family in SLOT_SEMANTICS_FAMILIES {
        let Some(check) = &family.sibling_check else {
            continue;
        };
        let found = (check.without_siblings)(schema, set);
        out.failures.extend(found.failures);
        if found.unchecked > 0 {
            out.unchecked.push(UncheckedClaims {
                annotation: family.annotation,
                count: found.unchecked,
                kind: check.unchecked_kind,
            });
        }
    }
    out
}

/// The declarations alone — the checker's half of [`version_declarations`].
pub fn version_bindings(schema: &SchemaDefinition) -> VersionBindings {
    version_declarations(schema).0
}

/// The defects alone — the load diagnostics' half of [`version_declarations`].
pub fn version_declaration_issues(schema: &SchemaDefinition) -> Vec<VersionDeclarationIssue> {
    version_declarations(schema).1
}

/// What a `resolve_against` sibling resolved to, as a pin can name it:
/// by its `[schemas]` entry key, the name its publish manifest declares,
/// or a dataset name that manifest lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiblingVersion {
    pub entry: String,
    pub published: String,
    /// The sibling schema's `id` IRI, when it declares one.
    pub schema_id: Option<String>,
    pub datasets: Vec<String>,
    pub version: String,
}

impl SiblingVersion {
    /// Whether `value` is one of this sibling's names other than its
    /// entry key: the published name, the schema IRI, or a dataset.
    fn has_alias(&self, value: &str) -> bool {
        value == self.published
            || self.schema_id.as_deref() == Some(value)
            || self.datasets.iter().any(|d| d == value)
    }

    /// The one sibling `value` names: an exact entry key wins outright;
    /// otherwise the published name, the schema IRI, or a listed
    /// dataset, provided exactly one sibling answers to it. None, or several, is an error
    /// naming the reason.
    pub fn resolve<'a>(
        siblings: &'a [SiblingVersion],
        value: &str,
    ) -> Result<&'a SiblingVersion, String> {
        if let Some(exact) = siblings.iter().find(|s| s.entry == value) {
            return Ok(exact);
        }
        let by_alias: Vec<&SiblingVersion> =
            siblings.iter().filter(|s| s.has_alias(value)).collect();
        match by_alias.as_slice() {
            [one] => Ok(one),
            [] => Err(format!(
                "`{value}` names no resolve_against sibling (by entry, published name, schema IRI, or dataset)"
            )),
            many => Err(format!(
                "`{value}` names {} resolve_against siblings ({}); name one by its entry key",
                many.len(),
                many.iter()
                    .map(|s| format!("`{}`", s.entry))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// Whether two version strings name the same release: both parse as
/// semver (a leading `v` allowed), and compare equal by precedence, so
/// build metadata does not separate them but a pre-release does. An
/// unparsable side is an error naming it.
fn same_release(declared: &str, actual: &str) -> Result<bool, String> {
    let parse = |v: &str| semver::Version::parse(v.trim_start_matches('v'));
    let d = parse(declared).map_err(|_| format!("`{declared}` is not a semver version"))?;
    let a = parse(actual)
        .map_err(|_| format!("the sibling's own version `{actual}` is not a semver version"))?;
    Ok(d.cmp_precedence(&a) == std::cmp::Ordering::Equal)
}

/// A record's declared version disagrees with the sibling it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionMismatch {
    pub record: String,
    pub slot: String,
    pub declared: String,
    pub sibling: String,
    pub actual: String,
}

impl VersionMismatch {
    pub fn message(&self) -> String {
        format!(
            "record `{}`: `{}` records version {} of `{}`, which is at {}",
            self.record, self.slot, self.declared, self.sibling, self.actual
        )
    }
}

finding!(VersionMismatch, kind::VERSION_PIN_MISMATCHED, record);

/// A pin that could not be evaluated, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncheckableVersion {
    pub record: String,
    pub slot: String,
    pub detail: String,
}

impl UncheckableVersion {
    pub fn message(&self) -> String {
        format!(
            "record `{}`: the `{}` version pin could not be checked: {}",
            self.record, self.slot, self.detail
        )
    }
}

finding!(UncheckableVersion, kind::VERSION_PIN_UNCHECKABLE, record);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionVerification {
    /// Pins that could be evaluated; `mismatched` counts among them.
    pub pins: usize,
    pub mismatched: Vec<VersionMismatch>,
    pub uncheckable: Vec<UncheckableVersion>,
}

impl VersionVerification {
    /// Every claim the check read: the ones it evaluated and the ones it
    /// could not.
    pub fn read(&self) -> usize {
        self.pins + self.uncheckable.len()
    }
}

/// A record's single string value at `slot`: `None` when it carries
/// none, and an error naming the slot when it carries several or a value
/// that is not a string, with a hint to quote one that YAML read as a
/// number or a boolean.
fn single_string_at<'a>(
    inst: &'a crate::instances::Instance,
    slot: &str,
) -> Result<Option<&'a str>, String> {
    use crate::instances::{InstanceValue, ScalarValue};
    let Some(sv) = inst.slot_values.iter().find(|sv| sv.slot == slot) else {
        return Ok(None);
    };
    match sv.values.as_slice() {
        [] => Ok(None),
        [InstanceValue::Scalar(ScalarValue::String(v))] => Ok(Some(v.as_str())),
        [InstanceValue::Scalar(ScalarValue::Integer(_) | ScalarValue::Float(_))] => Err(format!(
            "`{slot}` is a number, not a string — quote it in the data"
        )),
        [InstanceValue::Scalar(ScalarValue::Boolean(_))] => Err(format!(
            "`{slot}` is a boolean, not a string — quote it in the data"
        )),
        [InstanceValue::Unexpected(shape)] => Err(format!("`{slot}` is {shape}, not a string")),
        [_] => Err(format!("`{slot}` is not a string")),
        _ => Err(format!("`{slot}` has several values where one is expected")),
    }
}

/// Every version pin a dataset's records state, evaluated against the
/// siblings' resolved versions. A record carrying no value at the pinned
/// slot states no pin. A pin that cannot be evaluated — no single string
/// version, no single string at `sibling_slot`, a name matching no
/// sibling or several, an unparsable version, a defective declaration —
/// is reported uncheckable, never as agreeing.
pub fn version_pins(
    set: &crate::instances::InstanceSet,
    declarations: &VersionBindings,
    siblings: &[SiblingVersion],
) -> VersionVerification {
    fn evaluate(
        inst: &crate::instances::Instance,
        slot: &str,
        declared: &str,
        pin: &VersionPin,
        siblings: &[SiblingVersion],
    ) -> Result<Option<VersionMismatch>, String> {
        let VersionPin::Of { sibling_slot } = pin else {
            return Err(
                "the declaration is defective (see the schema's load warnings)".to_string(),
            );
        };
        let named = single_string_at(inst, sibling_slot)?.ok_or_else(|| {
            format!("the record has no `{sibling_slot}` value naming the sibling")
        })?;
        let sibling = SiblingVersion::resolve(siblings, named)?;
        Ok(
            (!same_release(declared, &sibling.version)?).then(|| VersionMismatch {
                record: inst.id.clone(),
                slot: slot.to_string(),
                declared: declared.to_string(),
                sibling: sibling.entry.clone(),
                actual: sibling.version.clone(),
            }),
        )
    }

    let mut out = VersionVerification::default();
    for inst in set.checked_records() {
        for slot_name in declarations.by_slot.keys() {
            let Some(pin) = declarations.governing(&inst.types, slot_name) else {
                continue;
            };
            let outcome = match single_string_at(inst, slot_name) {
                Ok(None) => continue,
                Ok(Some(declared)) => evaluate(inst, slot_name, declared, pin, siblings),
                Err(detail) => Err(detail),
            };
            match outcome {
                Err(detail) => out.uncheckable.push(UncheckableVersion {
                    record: inst.id.clone(),
                    slot: slot_name.clone(),
                    detail,
                }),
                Ok(mismatch) => {
                    out.pins += 1;
                    out.mismatched.extend(mismatch);
                }
            }
        }
    }
    out
}

/// An `asserts_value` declaration: each entry at the annotated slot is a
/// record claiming that the sibling record named at `record_slot`
/// carries the value at `value_slot` at the slot `slot_slot` names, and,
/// when `among` is stated, that the claimed record is among the
/// containing record's values there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueClaim {
    Of {
        record_slot: String,
        slot_slot: String,
        value_slot: String,
        among: Option<String>,
    },
    /// A defective declaration still binds: its claims are reported
    /// uncheckable, never as holding.
    Malformed,
}

pub type ValueClaimBindings = ScopedBindings<ValueClaim>;

/// A defect in an `asserts_value` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueClaimDeclarationIssue {
    pub slot: String,
    pub detail: String,
}

impl ValueClaimDeclarationIssue {
    pub fn message(&self) -> String {
        format!("`asserts_value` on slot `{}`: {}", self.slot, self.detail)
    }
}

/// The fields an `asserts_value` declaration takes.
pub const VALUE_CLAIM_FIELDS: [&str; 4] = ["record_slot", "slot_slot", "value_slot", "among"];

/// `names` as an English list of code spans: "`a` and `b`", or "`a`,
/// `b`, and `c`".
fn spelled_list(names: &[&str]) -> String {
    let spans: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match spans.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [init @ .., last] => format!("{}, and {last}", init.join(", ")),
    }
}

/// The one parse of an entry-claim annotation value (`asserts_value`,
/// `asserts_empty`): a mapping with a string for each of `fields`, every
/// one required but `among`, and nothing else. The strings come back in
/// the order of `fields`, or `None` when a defect leaves the declaration
/// unreadable.
fn parse_entry_claim_fields(
    value: &serde_norway::Value,
    fields: &[&str],
    issue: &mut impl FnMut(String),
) -> Option<Vec<Option<String>>> {
    let required: Vec<&str> = fields.iter().copied().filter(|f| *f != "among").collect();
    let serde_norway::Value::Mapping(m) = value else {
        issue(format!(
            "the value must be a mapping under `value:` with {} (and optionally `among`); its \
             claims are uncheckable until it is",
            spelled_list(&required)
        ));
        return None;
    };
    for key in m
        .keys()
        .filter(|k| !k.as_str().is_some_and(|k| fields.contains(&k)))
    {
        issue(format!(
            "unrecognized field `{}` — the declaration takes only {}",
            key.as_str().unwrap_or("<non-string key>"),
            spelled_list(fields)
        ));
    }
    let mut readable = true;
    let mut values = Vec::new();
    for name in fields {
        values.push(match m.get(*name).map(|v| v.as_str()) {
            None => {
                if required.contains(name) {
                    issue(format!(
                        "the declaration needs `{name}`; its claims are uncheckable until it \
                         has it"
                    ));
                    readable = false;
                }
                None
            }
            Some(None) => {
                issue(format!(
                    "`{name}` must be a string naming a slot; its claims are uncheckable until \
                     it is"
                ));
                readable = false;
                None
            }
            Some(Some(named)) => Some(named.to_string()),
        });
    }
    readable.then_some(values)
}

/// The one parse of an `asserts_value` annotation value.
fn parse_value_claim_declaration(
    slot: &str,
    value: &serde_norway::Value,
    issues: &mut Vec<ValueClaimDeclarationIssue>,
) -> ValueClaim {
    let mut issue = |detail: String| {
        issues.push(ValueClaimDeclarationIssue {
            slot: slot.to_string(),
            detail,
        })
    };
    match parse_entry_claim_fields(value, &VALUE_CLAIM_FIELDS, &mut issue).as_deref() {
        Some([Some(record_slot), Some(slot_slot), Some(value_slot), among]) => ValueClaim::Of {
            record_slot: record_slot.clone(),
            slot_slot: slot_slot.clone(),
            value_slot: value_slot.clone(),
            among: among.clone(),
        },
        _ => ValueClaim::Malformed,
    }
}

/// `among` and every slot in `resolved` that specializes it through
/// `is_a` — the slots whose values count as a container's `among`.
/// Empty when the class carries none of them.
fn among_family(
    schema: &SchemaDefinition,
    resolved: &BTreeMap<String, crate::linkml::SlotDefinition>,
    among: &str,
) -> std::collections::BTreeSet<String> {
    let specializes = |def: &crate::linkml::SlotDefinition| {
        let mut parent = def.is_a.as_deref();
        // Revisiting a slot means a malformed `is_a` cycle.
        let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        while let Some(p) = parent
            && seen.insert(p)
        {
            if p == among {
                return true;
            }
            parent = resolved
                .get(p)
                .or_else(|| schema.slots.get(p))
                .and_then(|d| d.is_a.as_deref());
        }
        false
    };
    resolved
        .iter()
        .filter(|(name, def)| name.as_str() == among || specializes(def))
        .map(|(name, _)| name.clone())
        .collect()
}

/// The classes a record at a `range`-ranged slot can be: every class at
/// or under `range` (through `is_a` or `mixins`) that is neither
/// abstract nor a mixin, or `range` itself when there is none.
fn instantiable_under<'a>(schema: &'a SchemaDefinition, range: &'a str) -> Vec<&'a str> {
    let under: Vec<&str> = schema
        .classes
        .iter()
        .filter(|(_, class)| !class.r#abstract && !class.mixin)
        .map(|(name, _)| name.as_str())
        .filter(|name| {
            crate::linkml_resolve::class_ancestors(schema, name)
                .iter()
                .any(|(ancestor, _)| *ancestor == range)
        })
        .collect();
    if under.is_empty() { vec![range] } else { under }
}

/// The parse alone: every `asserts_value` declaration from the shared
/// walk, beside the defects in how each is written.
fn parsed_value_claims(
    schema: &SchemaDefinition,
) -> (ValueClaimBindings, Vec<ValueClaimDeclarationIssue>) {
    let mut issues = Vec::new();
    let bindings = scoped_declarations(schema, "asserts_value", |name, value| {
        parse_value_claim_declaration(name, value, &mut issues)
    });
    (bindings, issues)
}

/// Every `asserts_value` declaration and every defect in one. Defects
/// are reported once per slot, however many scopes restate them. A
/// declaration is judged against the classes that can have records: an
/// abstract or mixin class is judged through the classes under it.
pub fn value_claim_declarations(
    schema: &SchemaDefinition,
) -> (ValueClaimBindings, Vec<ValueClaimDeclarationIssue>) {
    let (bindings, mut issues) = parsed_value_claims(schema);
    issues.extend(
        entry_claim_defects(schema, &bindings)
            .into_iter()
            .map(|(slot, detail)| ValueClaimDeclarationIssue { slot, detail }),
    );
    (bindings, issues)
}

/// The defects of entry-claim declarations that only the schema's
/// classes reveal, each once per slot: a slot no class carries, an entry
/// range that is not a class whose records carry the named fields, and an
/// `among` the carrying class does not carry.
fn entry_claim_defects<C: EntryClaim>(
    schema: &SchemaDefinition,
    bindings: &ScopedBindings<C>,
) -> std::collections::BTreeSet<(String, String)> {
    let mut post: std::collections::BTreeSet<(String, String)> = std::collections::BTreeSet::new();
    if bindings.is_empty() {
        return post;
    }
    let resolved = resolved_classes(schema);
    let mut defect = |slot: &str, detail: String| post.insert((slot.to_string(), detail));
    for slot in bindings
        .by_slot
        .keys()
        .filter(|slot| !resolved.values().any(|slots| slots.contains_key(*slot)))
    {
        defect(
            slot,
            "no class carries this slot, so no record can state a claim".to_string(),
        );
    }
    // Judged per carrying class, from its resolved view: the slot's range
    // must be a class whose records carry the named slots, and the
    // carrying class must carry `among` or a slot specializing it.
    for (class_name, class) in &schema.classes {
        if class.r#abstract || class.mixin {
            continue;
        }
        let slots = &resolved[class_name.as_str()];
        for (slot, def) in slots {
            let Some(claim) = bindings.governing(std::slice::from_ref(class_name), slot) else {
                continue;
            };
            let Some((_, _, among)) = claim.shape() else {
                continue;
            };
            match def.range.as_deref() {
                Some(range) if schema.classes.contains_key(range) => {
                    for detail in
                        uncarried_entry_fields(schema, &resolved, range, &claim.entry_fields())
                    {
                        defect(slot, detail);
                    }
                }
                Some(range) => {
                    defect(
                        slot,
                        format!(
                            "it ranges over `{range}`, which is not a class, so its entries \
                             are not records"
                        ),
                    );
                }
                None => {
                    defect(
                        slot,
                        "it has no class range, so its entries are not records".to_string(),
                    );
                }
            }
            if let Some(among) = among
                && among_family(schema, slots, among).is_empty()
            {
                defect(
                    slot,
                    format!("`among` names `{among}`, which `{class_name}` does not carry"),
                );
            }
        }
    }
    post
}

/// The declarations alone — the checker's half of
/// [`value_claim_declarations`], without its defect analysis.
pub fn value_claim_bindings(schema: &SchemaDefinition) -> ValueClaimBindings {
    parsed_value_claims(schema).0
}

/// The defects alone — the load diagnostics' half of [`value_claim_declarations`].
pub fn value_claim_declaration_issues(
    schema: &SchemaDefinition,
) -> Vec<ValueClaimDeclarationIssue> {
    value_claim_declarations(schema).1
}

/// An `asserts_empty` declaration: each entry at the annotated slot
/// names a record (at `record_slot`) and one of its slots (at
/// `slot_slot`), and claims the record carries no value there. With
/// `among`, the record must also be among the containing record's values
/// at that slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmptyClaim {
    Of {
        record_slot: String,
        slot_slot: String,
        among: Option<String>,
    },
    /// A defective declaration still binds: its claims are reported
    /// uncheckable, never as holding.
    Malformed,
}

pub type EmptyClaimBindings = ScopedBindings<EmptyClaim>;

/// A defect in an `asserts_empty` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyClaimDeclarationIssue {
    pub slot: String,
    pub detail: String,
}

impl EmptyClaimDeclarationIssue {
    pub fn message(&self) -> String {
        format!("`asserts_empty` on slot `{}`: {}", self.slot, self.detail)
    }
}

/// The fields an `asserts_empty` declaration takes.
pub const EMPTY_CLAIM_FIELDS: [&str; 3] = ["record_slot", "slot_slot", "among"];

/// The parse alone: every `asserts_empty` declaration from the shared
/// walk, beside the defects in how each is written.
fn parsed_empty_claims(
    schema: &SchemaDefinition,
) -> (EmptyClaimBindings, Vec<EmptyClaimDeclarationIssue>) {
    let mut issues = Vec::new();
    let bindings = scoped_declarations(schema, "asserts_empty", |slot, value| {
        let mut issue = |detail: String| {
            issues.push(EmptyClaimDeclarationIssue {
                slot: slot.to_string(),
                detail,
            })
        };
        match parse_entry_claim_fields(value, &EMPTY_CLAIM_FIELDS, &mut issue).as_deref() {
            Some([Some(record_slot), Some(slot_slot), among]) => EmptyClaim::Of {
                record_slot: record_slot.clone(),
                slot_slot: slot_slot.clone(),
                among: among.clone(),
            },
            _ => EmptyClaim::Malformed,
        }
    });
    (bindings, issues)
}

/// Every `asserts_empty` declaration and every defect in one, judged as
/// [`value_claim_declarations`] judges its own.
pub fn empty_claim_declarations(
    schema: &SchemaDefinition,
) -> (EmptyClaimBindings, Vec<EmptyClaimDeclarationIssue>) {
    let (bindings, mut issues) = parsed_empty_claims(schema);
    let mut defects = entry_claim_defects(schema, &bindings);
    let values = value_claim_bindings(schema);
    for class in schema.classes.keys().map(std::slice::from_ref) {
        for slot in bindings.by_slot.keys().filter(|slot| {
            bindings.governing(class, slot).is_some() && values.governing(class, slot).is_some()
        }) {
            defects.insert((
                slot.clone(),
                "it also carries `asserts_value`, and an entry cannot claim both a value and no \
                 value"
                    .to_string(),
            ));
        }
    }
    issues.extend(
        defects
            .into_iter()
            .map(|(slot, detail)| EmptyClaimDeclarationIssue { slot, detail }),
    );
    (bindings, issues)
}

/// The declarations alone — the checker's half of
/// [`empty_claim_declarations`], without its defect analysis.
pub fn empty_claim_bindings(schema: &SchemaDefinition) -> EmptyClaimBindings {
    parsed_empty_claims(schema).0
}

/// The defects alone — the load diagnostics' half of [`empty_claim_declarations`].
pub fn empty_claim_declaration_issues(
    schema: &SchemaDefinition,
) -> Vec<EmptyClaimDeclarationIssue> {
    empty_claim_declarations(schema).1
}

/// A `bounds_count_of` declaration: a record's integer value at the
/// annotated slot is the most distinct values `counted_slot` (with the
/// slots specializing it) may hold on any record at or beneath it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CountBound {
    Of {
        counted_slot: String,
    },
    /// A defective declaration still binds, and bounds nothing.
    Malformed,
}

pub type CountBoundBindings = ScopedBindings<CountBound>;

/// A defect in a `bounds_count_of` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountBoundDeclarationIssue {
    pub slot: String,
    pub detail: String,
}

impl CountBoundDeclarationIssue {
    pub fn message(&self) -> String {
        format!("`bounds_count_of` on slot `{}`: {}", self.slot, self.detail)
    }
}

/// The one parse of a `bounds_count_of` annotation value: a mapping with
/// a string `counted_slot` (not the slot itself) and nothing else.
fn parse_count_bound_declaration(
    slot: &str,
    value: &serde_norway::Value,
    issues: &mut Vec<CountBoundDeclarationIssue>,
) -> CountBound {
    let mut issue = |detail: String| {
        issues.push(CountBoundDeclarationIssue {
            slot: slot.to_string(),
            detail,
        })
    };
    let serde_norway::Value::Mapping(m) = value else {
        issue(
            "the value must be a mapping under `value:` with `counted_slot` naming the slot \
             whose values it counts"
                .to_string(),
        );
        return CountBound::Malformed;
    };
    for key in m.keys().filter(|k| k.as_str() != Some("counted_slot")) {
        issue(format!(
            "unrecognized field `{}` — the declaration takes only `counted_slot`",
            key.as_str().unwrap_or("<non-string key>")
        ));
    }
    match m.get("counted_slot").map(|v| v.as_str()) {
        None => {
            issue("the declaration needs `counted_slot`".to_string());
            CountBound::Malformed
        }
        Some(None) => {
            issue("`counted_slot` must be a string naming a slot".to_string());
            CountBound::Malformed
        }
        Some(Some(named)) if named == slot => {
            issue("`counted_slot` names the slot itself".to_string());
            CountBound::Malformed
        }
        Some(Some(named)) => CountBound::Of {
            counted_slot: named.to_string(),
        },
    }
}

/// The parse alone: every `bounds_count_of` declaration from the shared
/// walk, beside the defects in how each is written.
fn parsed_count_bounds(
    schema: &SchemaDefinition,
) -> (CountBoundBindings, Vec<CountBoundDeclarationIssue>) {
    let mut issues = Vec::new();
    let bindings = scoped_declarations(schema, "bounds_count_of", |name, value| {
        parse_count_bound_declaration(name, value, &mut issues)
    });
    (bindings, issues)
}

/// Every `bounds_count_of` declaration and every defect in one. Defects
/// are reported once per slot, however many scopes restate them, and each
/// class is judged only by the declaration that governs it.
pub fn count_bound_declarations(
    schema: &SchemaDefinition,
) -> (CountBoundBindings, Vec<CountBoundDeclarationIssue>) {
    let (bindings, parsed) = parsed_count_bounds(schema);
    if bindings.is_empty() {
        return (bindings, parsed);
    }
    let resolved: BTreeMap<&String, BTreeMap<String, SlotDefinition>> = schema
        .classes
        .iter()
        .map(|(name, class)| {
            (
                name,
                crate::linkml_resolve::resolve_effective_slots(class, schema),
            )
        })
        .collect();
    let carried = |slot: &str| resolved.values().any(|slots| slots.contains_key(slot));
    let mut post: BTreeSet<(String, String)> =
        parsed.into_iter().map(|i| (i.slot, i.detail)).collect();
    let mut defect = |slot: &str, detail: String| {
        post.insert((slot.to_string(), detail));
    };
    for (slot, scoped) in &bindings.by_slot {
        if !carried(slot) {
            defect(
                slot,
                "no class carries this slot, so no record can state a bound".to_string(),
            );
        }
        for bound in scoped.schema_wide.iter().chain(scoped.by_class.values()) {
            if let CountBound::Of { counted_slot } = bound
                && !carried(counted_slot)
            {
                defect(
                    slot,
                    format!("`counted_slot` names `{counted_slot}`, which no class carries"),
                );
            }
        }
    }
    for (class_name, slots) in &resolved {
        let class = &schema.classes[*class_name];
        for (slot, def) in slots {
            if bindings
                .governing(std::slice::from_ref(class_name), slot)
                .is_none()
            {
                continue;
            }
            if crate::linkml_resolve::effective_cardinality(def).multivalued {
                defect(
                    slot,
                    format!("it is multivalued on `{class_name}`, so it holds no single bound"),
                );
            }
            let range = def.range.as_deref().or(schema.default_range.as_deref());
            match range {
                Some(r) if crate::primitives::effective_primitive(schema, r) == Some("integer") => {
                }
                Some(r) => defect(
                    slot,
                    format!("it ranges over `{r}` on `{class_name}`, which is not an integer"),
                ),
                None => defect(
                    slot,
                    format!("it has no range on `{class_name}`, so it holds no integer"),
                ),
            };
            if class.tree_root && !slots.values().any(|d| d.identifier) {
                defect(
                    slot,
                    format!(
                        "`{class_name}` carries it as a `tree_root` with no identifier, a \
                         container that is no record, so a value there bounds nothing"
                    ),
                );
            }
        }
    }
    let issues = post
        .into_iter()
        .map(|(slot, detail)| CountBoundDeclarationIssue { slot, detail })
        .collect();
    (bindings, issues)
}

/// The declarations alone — the checker's half of [`count_bound_declarations`],
/// without its defect analysis.
pub fn count_bound_bindings(schema: &SchemaDefinition) -> CountBoundBindings {
    parsed_count_bounds(schema).0
}

/// The defects alone — the load diagnostics' half of [`count_bound_declarations`].
pub fn count_bound_declaration_issues(
    schema: &SchemaDefinition,
) -> Vec<CountBoundDeclarationIssue> {
    count_bound_declarations(schema).1
}

/// A record holding more distinct values at `counted_slot` (with the
/// slots specializing it) than the nearest bound above it allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountBoundExceeded {
    pub record: String,
    pub class: String,
    pub bounding_slot: String,
    pub counted_slot: String,
    pub count: usize,
    pub bound: i64,
    /// The record whose `bounding_slot` value is the bound.
    pub bound_by: String,
}

impl CountBoundExceeded {
    /// The problem clause, without the record — for a caller that labels
    /// the record its own way.
    pub fn detail(&self) -> String {
        format!(
            "slot `{}` (class `{}`) holds {} distinct value(s), more than the {} that `{}` on \
             `{}` allows",
            self.counted_slot,
            self.class,
            self.count,
            self.bound,
            self.bounding_slot,
            self.bound_by
        )
    }

    pub fn message(&self) -> String {
        format!("record `{}`: {}", self.record, self.detail())
    }
}

finding!(CountBoundExceeded, kind::COUNT_BOUND_EXCEEDED, record);

/// Every record in `set` over the bound its nearest bounding record sets.
/// A record's bound is its own value at a bounding slot, else the value
/// of the nearest record holding it through containment.
pub fn count_bounds_exceeded(
    schema: &SchemaDefinition,
    set: &crate::instances::InstanceSet,
    bindings: &CountBoundBindings,
) -> Vec<CountBoundExceeded> {
    use crate::instances::{Instance, InstanceValue, ScalarValue};
    if bindings.is_empty() {
        return Vec::new();
    }
    // An integral float is the integer it spells, as `kind_matches` reads it.
    let normalized = |value: &InstanceValue| match value {
        InstanceValue::Scalar(ScalarValue::Float(f)) if f.fract() == 0.0 => {
            InstanceValue::Scalar(ScalarValue::Integer(*f as i64))
        }
        other => other.clone(),
    };
    let mut by_id: BTreeMap<&str, &Instance> = BTreeMap::new();
    let mut holder: BTreeMap<&str, &str> = BTreeMap::new();
    // A record holding another outranks a container that is no record:
    // that container's collections hold every entry by role, a bare id
    // included, so it claims a record only when no record holds it.
    for record in set.instances.iter().chain(&set.vessel) {
        by_id.entry(record.id.as_str()).or_insert(record);
        for value in record.slot_values.iter().flat_map(|sv| &sv.values) {
            if let InstanceValue::Reference {
                target, held: true, ..
            } = value
            {
                holder.entry(target.as_str()).or_insert(record.id.as_str());
            }
        }
    }
    // Each class's effective slots, resolved once.
    let mut resolved: BTreeMap<&str, BTreeMap<String, crate::linkml::SlotDefinition>> =
        BTreeMap::new();
    let mut families: BTreeMap<(&str, &str), BTreeSet<String>> = BTreeMap::new();
    let records = set.checked_records().count();
    let mut out = Vec::new();
    for record in set.checked_records() {
        let Some(class_name) = record.types.first() else {
            continue;
        };
        let Some(class) = schema.classes.get(class_name) else {
            continue;
        };
        // The record itself, then each record holding it, outward. A holder
        // is built after what it holds, so the walk ends; the cap keeps it
        // finite should that ever change.
        let chain: Vec<&Instance> = std::iter::successors(Some(record), |r| {
            holder
                .get(r.id.as_str())
                .and_then(|id| by_id.get(id).copied())
        })
        .take(records)
        .collect();
        for bounding_slot in bindings.by_slot.keys() {
            let mut setters = chain.iter().filter_map(|r| {
                r.values_at(bounding_slot).next()?;
                Some((*r, bindings.governing(&r.types, bounding_slot)?))
            });
            let Some((setter, CountBound::Of { counted_slot })) = setters.next() else {
                continue;
            };
            let bound = match setter
                .values_at(bounding_slot)
                .map(normalized)
                .collect::<Vec<_>>()
                .as_slice()
            {
                [InstanceValue::Scalar(ScalarValue::Integer(n))] => *n,
                _ => continue,
            };
            // A bound outside its slot's value range is conformance's
            // finding, and like a bound that is no integer, bounds nothing.
            let Some(setter_class) = setter.types.first() else {
                continue;
            };
            let setter_slots = resolved.entry(setter_class.as_str()).or_insert_with(|| {
                schema
                    .classes
                    .get(setter_class)
                    .map(|class| crate::linkml_resolve::resolve_effective_slots(class, schema))
                    .unwrap_or_default()
            });
            if let Some(def) = setter_slots.get(bounding_slot)
                && let (minimum, maximum) = crate::linkml_resolve::slot_facets(def, schema).bounds()
                && crate::validate::outside_value_range(minimum, maximum, bound as f64)
                    != (None, None)
            {
                continue;
            }
            let family = families
                .entry((class_name.as_str(), counted_slot.as_str()))
                .or_insert_with(|| {
                    let slots = resolved.entry(class_name.as_str()).or_insert_with(|| {
                        crate::linkml_resolve::resolve_effective_slots(class, schema)
                    });
                    among_family(schema, slots, counted_slot)
                });
            if family.is_empty() {
                continue;
            }
            let mut distinct: Vec<InstanceValue> = Vec::new();
            for value in family.iter().flat_map(|slot| record.values_at(slot)) {
                let value = normalized(value);
                if !matches!(value, InstanceValue::Unexpected(_)) && !distinct.contains(&value) {
                    distinct.push(value);
                }
            }
            if distinct.len() as i64 > bound {
                out.push(CountBoundExceeded {
                    record: record.id.clone(),
                    class: class_name.clone(),
                    bounding_slot: bounding_slot.clone(),
                    counted_slot: counted_slot.clone(),
                    count: distinct.len(),
                    bound,
                    bound_by: setter.id.clone(),
                });
            }
        }
    }
    out
}

/// One `resolve_against` sibling as the cross-graph checks read it: the
/// entry key that names it in findings, its schema, and every dataset it
/// declares.
#[derive(Debug, Clone, Copy)]
pub struct SiblingGraph<'a> {
    pub entry: &'a str,
    pub schema: &'a SchemaDefinition,
    pub sets: &'a [crate::instances::InstanceSet],
}

/// How an evaluated value claim fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueClaimFailureKind {
    /// The record carries other values at the slot, as authored there.
    Differs {
        sibling: String,
        actual: Vec<String>,
    },
    /// The record's class carries the slot, but the record sets no value.
    Unset { sibling: String },
    /// The record's class does not carry the slot at all.
    SlotNotCarried { sibling: String, class: String },
    /// The record is not among the containing record's `among` values.
    NotAmong { container: String, among: String },
}

/// A value claim the graph contradicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedValueClaim {
    /// The claiming entry, named by its place in the data.
    pub entry: String,
    /// The IRI of the record the entry makes its claim about.
    pub record: String,
    pub slot: String,
    pub value: String,
    pub kind: ValueClaimFailureKind,
}

impl FailedValueClaim {
    pub fn message(&self) -> String {
        let claim = format!(
            "claims {} carries `{}` at `{}`",
            self.record, self.value, self.slot
        );
        let detail = match &self.kind {
            ValueClaimFailureKind::Differs { sibling, actual } => {
                format!(
                    "{claim}, but in `{sibling}` it carries `{}`",
                    actual.join("`, `")
                )
            }
            ValueClaimFailureKind::Unset { sibling } => {
                format!("{claim}, but in `{sibling}` it carries no value there")
            }
            ValueClaimFailureKind::SlotNotCarried { sibling, class } => format!(
                "{claim}, but `{}` is not a slot of its class `{class}` in `{sibling}`",
                self.slot
            ),
            ValueClaimFailureKind::NotAmong { container, among } => {
                format!("{} is not among `{container}`'s `{among}`", self.record)
            }
        };
        format!("value claim `{}`: {detail}", self.entry)
    }
}

impl Finding for FailedValueClaim {
    fn kind(&self) -> &'static str {
        match self.kind {
            ValueClaimFailureKind::Differs { .. } => kind::VALUE_CLAIM_DIFFERS,
            ValueClaimFailureKind::Unset { .. } => kind::VALUE_CLAIM_UNSET,
            ValueClaimFailureKind::SlotNotCarried { .. } => kind::VALUE_CLAIM_SLOT_NOT_CARRIED,
            ValueClaimFailureKind::NotAmong { .. } => kind::VALUE_CLAIM_NOT_AMONG,
        }
    }
    fn place(&self) -> Option<&str> {
        Some(&self.entry)
    }
    fn message(&self) -> String {
        FailedValueClaim::message(self)
    }
}

/// A value claim that could not be evaluated, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncheckableValueClaim {
    pub entry: String,
    pub detail: String,
}

impl UncheckableValueClaim {
    pub fn message(&self) -> String {
        format!(
            "value claim `{}` could not be checked: {}",
            self.entry, self.detail
        )
    }
}

finding!(UncheckableValueClaim, kind::VALUE_CLAIM_UNCHECKABLE, entry);

/// What a check of entry claims (value claims or empty claims) found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryClaimVerification<F, U> {
    /// Claims that could be evaluated; `failed_claims` counts among them.
    pub claims: usize,
    pub failed_claims: usize,
    /// Every failure found, an entry failing for more than one reason
    /// once per reason.
    pub failures: Vec<F>,
    pub uncheckable: Vec<U>,
}

impl<F, U> Default for EntryClaimVerification<F, U> {
    fn default() -> Self {
        EntryClaimVerification {
            claims: 0,
            failed_claims: 0,
            failures: Vec::new(),
            uncheckable: Vec::new(),
        }
    }
}

impl<F, U> EntryClaimVerification<F, U> {
    /// Every claim the check read: the ones it evaluated and the ones it
    /// could not.
    pub fn read(&self) -> usize {
        self.claims + self.uncheckable.len()
    }

    /// Fold another dataset's verification into this one.
    pub fn absorb(&mut self, other: Self) {
        self.claims += other.claims;
        self.failed_claims += other.failed_claims;
        self.failures.extend(other.failures);
        self.uncheckable.extend(other.uncheckable);
    }
}

pub type ValueClaimVerification = EntryClaimVerification<FailedValueClaim, UncheckableValueClaim>;

/// How an evaluated empty claim fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmptyClaimFailureKind {
    /// The record carries values at the slot, as authored there.
    HasValue {
        sibling: String,
        actual: Vec<String>,
    },
    /// The record's class does not carry the slot at all.
    SlotNotCarried { sibling: String, class: String },
    /// The record is not among the containing record's `among` values.
    NotAmong { container: String, among: String },
}

/// An empty claim the graph contradicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedEmptyClaim {
    /// The claiming entry, named by its place in the data.
    pub entry: String,
    /// The IRI of the record the entry makes its claim about.
    pub record: String,
    pub slot: String,
    pub kind: EmptyClaimFailureKind,
}

impl FailedEmptyClaim {
    pub fn message(&self) -> String {
        let claim = format!("claims {} carries no value at `{}`", self.record, self.slot);
        let detail = match &self.kind {
            EmptyClaimFailureKind::HasValue { sibling, actual } => {
                format!(
                    "{claim}, but in `{sibling}` it carries `{}`",
                    actual.join("`, `")
                )
            }
            EmptyClaimFailureKind::SlotNotCarried { sibling, class } => format!(
                "{claim}, but `{}` is not a slot of its class `{class}` in `{sibling}`",
                self.slot
            ),
            EmptyClaimFailureKind::NotAmong { container, among } => {
                format!("{} is not among `{container}`'s `{among}`", self.record)
            }
        };
        format!("empty claim `{}`: {detail}", self.entry)
    }
}

impl Finding for FailedEmptyClaim {
    fn kind(&self) -> &'static str {
        match self.kind {
            EmptyClaimFailureKind::HasValue { .. } => kind::EMPTY_CLAIM_HAS_VALUE,
            EmptyClaimFailureKind::SlotNotCarried { .. } => kind::EMPTY_CLAIM_SLOT_NOT_CARRIED,
            EmptyClaimFailureKind::NotAmong { .. } => kind::EMPTY_CLAIM_NOT_AMONG,
        }
    }
    fn place(&self) -> Option<&str> {
        Some(&self.entry)
    }
    fn message(&self) -> String {
        FailedEmptyClaim::message(self)
    }
}

/// An empty claim that could not be evaluated, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncheckableEmptyClaim {
    pub entry: String,
    pub detail: String,
}

impl UncheckableEmptyClaim {
    pub fn message(&self) -> String {
        format!(
            "empty claim `{}` could not be checked: {}",
            self.entry, self.detail
        )
    }
}

finding!(UncheckableEmptyClaim, kind::EMPTY_CLAIM_UNCHECKABLE, entry);

pub type EmptyClaimVerification = EntryClaimVerification<FailedEmptyClaim, UncheckableEmptyClaim>;

/// One sibling's records as the value-claim check looks them up.
struct IndexedSibling<'a> {
    graph: SiblingGraph<'a>,
    /// Each dataset's records' minted IRIs, by id.
    by_set: Vec<BTreeMap<&'a str, String>>,
    /// The ids that mint one IRI across the sibling's datasets.
    by_id: BTreeMap<&'a str, String>,
    /// Records by minted IRI, each with the dataset that holds it.
    by_iri: BTreeMap<String, Vec<(usize, &'a crate::instances::Instance)>>,
    /// The effective slots of every class a record is of.
    slots: BTreeMap<&'a str, BTreeMap<String, crate::linkml::SlotDefinition>>,
}

impl IndexedSibling<'_> {
    /// The IRI a reference `target` denotes when a record of dataset
    /// `set` states it: that dataset's record of the id, else the one
    /// record of the id among the sibling's datasets, else the target's
    /// expansion against the sibling schema. Two datasets scoped apart
    /// can each hold a record of one id, so the stating dataset is asked
    /// first and an id it does not hold resolves only when unambiguous.
    fn reference_iri(&self, set: usize, target: &str) -> String {
        self.by_set[set].get(target).cloned().unwrap_or_else(|| {
            crate::instances::reference_target_iri(&self.by_id, self.graph.schema, target)
        })
    }
}

/// The `resolve_against` siblings indexed for [`value_claims`]: built
/// once per check and read for every referring dataset.
pub struct SiblingRecords<'a> {
    siblings: Vec<IndexedSibling<'a>>,
}

impl<'a> SiblingRecords<'a> {
    pub fn index(siblings: &[SiblingGraph<'a>]) -> Self {
        let siblings = siblings
            .iter()
            .map(|graph| {
                let by_set: Vec<BTreeMap<&str, String>> = graph
                    .sets
                    .iter()
                    .map(|set| {
                        crate::instances::instance_iris_by_id(
                            graph.schema,
                            std::slice::from_ref(set),
                        )
                    })
                    .collect();
                let mut minted: BTreeMap<&str, Option<&String>> = BTreeMap::new();
                for (id, iri) in by_set.iter().flatten() {
                    minted
                        .entry(id)
                        .and_modify(|one| *one = one.filter(|seen| *seen == iri))
                        .or_insert(Some(iri));
                }
                let by_id = minted
                    .into_iter()
                    .filter_map(|(id, iri)| Some((id, iri?.clone())))
                    .collect();
                let mut by_iri: BTreeMap<String, Vec<(usize, &crate::instances::Instance)>> =
                    BTreeMap::new();
                let mut slots = BTreeMap::new();
                for (n, set) in graph.sets.iter().enumerate() {
                    for inst in &set.instances {
                        for (name, class) in inst
                            .types
                            .iter()
                            .filter_map(|t| graph.schema.classes.get_key_value(t))
                        {
                            slots.entry(name.as_str()).or_insert_with(|| {
                                crate::linkml_resolve::resolve_effective_slots(class, graph.schema)
                            });
                        }
                        let Some(iri) = by_set[n].get(inst.id.as_str()) else {
                            continue;
                        };
                        by_iri.entry(iri.clone()).or_default().push((n, inst));
                    }
                }
                IndexedSibling {
                    graph: *graph,
                    by_set,
                    by_id,
                    by_iri,
                    slots,
                }
            })
            .collect();
        SiblingRecords { siblings }
    }
}

/// A claimed value as the sibling slot's range reads it.
#[derive(Debug, Clone, PartialEq)]
enum ClaimedValue {
    Text(String),
    /// A permissible value, by its key in the named enum.
    Member {
        enumeration: String,
        key: String,
    },
    Integer(i64),
    Number(f64),
    Boolean(bool),
    Iri(String),
}

/// The IRI a claimed `prefix:local` or absolute `value` denotes: its
/// expansion against the claiming schema, or the value itself when
/// neither schema declares its prefix (a scheme such as `mailto:`).
/// Unreadable when only the sibling declares the prefix, or when
/// `verbatim` is off and this schema does not.
fn claimed_iri(
    schema: &SchemaDefinition,
    sibling: &SchemaDefinition,
    value: &str,
    verbatim: bool,
) -> Result<String, String> {
    if let Some(iri) = crate::linkml_resolve::expand_curie(schema, value) {
        return Ok(iri);
    }
    let prefix = value.split_once(':').map_or(value, |(prefix, _)| prefix);
    if verbatim && !sibling.prefixes.contains_key(prefix) {
        return Ok(value.to_string());
    }
    Err(format!(
        "`{value}` uses the prefix `{prefix}`, which this schema does not declare"
    ))
}

/// Read `value` the way `slot`'s range in the sibling reads it, for a
/// record of the sibling's dataset `set`.
fn read_claimed(
    schema: &SchemaDefinition,
    index: &IndexedSibling,
    set: usize,
    slot: &str,
    def: &crate::linkml::SlotDefinition,
    value: &str,
) -> Result<ClaimedValue, String> {
    if !def.any_of.is_empty() {
        return Err(format!(
            "`{slot}` has alternative ranges (`any_of`), so which one reads `{value}` \
             cannot be decided"
        ));
    }
    let sibling = index.graph.schema;
    let Some(range) = def.range.as_deref() else {
        return Ok(ClaimedValue::Text(value.to_string()));
    };
    if let Some(enum_def) = sibling.enums.get(range) {
        return crate::rules::permitted_value_key(enum_def, value)
            .map(|key| ClaimedValue::Member {
                enumeration: range.to_string(),
                key: key.to_string(),
            })
            .ok_or_else(|| format!("`{value}` is not a permissible value of `{range}`"));
    }
    if sibling.classes.contains_key(range) {
        return if value.contains(':') {
            claimed_iri(schema, sibling, value, false)
        } else {
            Ok(index.reference_iri(set, value))
        }
        .map(ClaimedValue::Iri);
    }
    use crate::instances::ScalarValue;
    match crate::primitives::effective_primitive(sibling, range) {
        Some(kind @ ("integer" | "float" | "double" | "decimal" | "boolean")) => {
            match crate::primitives::parse_lexical(kind, value) {
                Some(ScalarValue::Integer(n)) => Ok(ClaimedValue::Integer(n)),
                Some(ScalarValue::Float(n)) => Ok(ClaimedValue::Number(n)),
                Some(ScalarValue::Boolean(b)) => Ok(ClaimedValue::Boolean(b)),
                _ => Err(match kind {
                    "integer" => format!("`{value}` is not an integer"),
                    "boolean" => format!("`{value}` is not a boolean"),
                    _ => format!("`{value}` is not a number"),
                }),
            }
        }
        Some("uri" | "uriorcurie" | "curie") if value.contains(':') => {
            claimed_iri(schema, sibling, value, true).map(ClaimedValue::Iri)
        }
        _ => Ok(ClaimedValue::Text(value.to_string())),
    }
}

fn carries(
    index: &IndexedSibling,
    set: usize,
    claimed: &ClaimedValue,
    stored: &crate::instances::InstanceValue,
) -> bool {
    use crate::instances::{InstanceValue, ScalarValue};
    match (claimed, stored) {
        (ClaimedValue::Iri(iri), InstanceValue::Reference { target, .. }) => {
            index.reference_iri(set, target) == *iri
        }
        (ClaimedValue::Iri(iri), InstanceValue::Scalar(ScalarValue::String(s))) => {
            crate::linkml_resolve::expand_curie_or_verbatim(index.graph.schema, s) == *iri
        }
        (ClaimedValue::Integer(n), InstanceValue::Scalar(ScalarValue::Integer(i))) => i == n,
        (ClaimedValue::Number(n), InstanceValue::Scalar(ScalarValue::Integer(i))) => {
            *i as f64 == *n
        }
        (ClaimedValue::Number(n), InstanceValue::Scalar(ScalarValue::Float(f))) => f == n,
        (ClaimedValue::Boolean(b), InstanceValue::Scalar(ScalarValue::Boolean(s))) => b == s,
        (ClaimedValue::Member { enumeration, key }, InstanceValue::Scalar(s)) => {
            index.graph.schema.enums.get(enumeration).and_then(|e| {
                crate::rules::permitted_value_key(e, &crate::instances::scalar_to_display(s))
            }) == Some(key.as_str())
        }
        (ClaimedValue::Text(t), InstanceValue::Scalar(s)) => {
            crate::instances::scalar_to_display(s) == *t
        }
        _ => false,
    }
}

/// The one value at `slot` an entry carries.
fn single<'a>(
    inst: &'a crate::instances::Instance,
    slot: &'a str,
) -> Result<&'a crate::instances::InstanceValue, String> {
    let mut found = inst.values_at(slot);
    match (found.next(), found.next()) {
        (None, _) => Err(format!("the entry carries no `{slot}`")),
        (Some(one), None) => Ok(one),
        _ => Err(format!(
            "the entry carries several `{slot}` values where one is expected"
        )),
    }
}

/// The one string at `slot` an entry carries.
fn single_string<'a>(inst: &'a crate::instances::Instance, slot: &str) -> Result<&'a str, String> {
    single_string_at(inst, slot)?.ok_or_else(|| format!("the entry carries no `{slot}`"))
}

/// A family of claims in which each entry names one record and one of its
/// slots and states something of the record's values there: value claims
/// and empty claims. The shared check resolves the record, the slot, and
/// `among`; the family says what the entry states and judges it.
trait EntryClaim {
    /// What an entry states beyond its record and slot.
    type Stated: Clone;
    type Failure: Clone + PartialEq;
    /// The entry's record and slot fields and `among`, or `None` for a
    /// defective declaration.
    fn shape(&self) -> Option<(&str, &str, Option<&str>)>;
    /// The declaration's fields naming slots each entry's class must
    /// carry, with the slots they name; empty for a defective one.
    fn entry_fields(&self) -> Vec<(&'static str, &String)>;
    /// Read what the entry states.
    fn stated(&self, entry: &crate::instances::Instance) -> Result<Self::Stated, String>;
    /// Judge one sibling record's values at the slot: `Ok(None)` when they
    /// agree with what the entry states.
    fn judge(
        stated: &Self::Stated,
        schema: &SchemaDefinition,
        at: &SiblingSlot,
        sibling: String,
    ) -> Result<Option<Self::Failure>, String>;
    fn slot_not_carried(sibling: String, class: String) -> Self::Failure;
    fn not_among(container: String, among: String) -> Self::Failure;
}

/// A sibling record's slot as an entry claim judges it: the sibling and
/// dataset holding the record, the slot and its definition on the
/// record's class, and the values the record carries there.
struct SiblingSlot<'s> {
    index: &'s IndexedSibling<'s>,
    set: usize,
    slot: &'s str,
    def: &'s crate::linkml::SlotDefinition,
    stored: Vec<&'s crate::instances::InstanceValue>,
}

impl SiblingSlot<'_> {
    /// The stored values as the data authored them.
    fn actual(&self) -> Vec<String> {
        self.stored
            .iter()
            .map(|s| crate::instances::value_display(s))
            .collect()
    }
}

/// One entry's claim, evaluated: the record and slot it names, what it
/// states of them, and every way the siblings contradict it.
struct JudgedEntry<S, F> {
    record: String,
    slot: String,
    stated: S,
    failures: Vec<F>,
}

/// Each entry claim a dataset states, by its entry: judged, or the reason
/// it could not be.
type EntryVerdicts<C> = Vec<(
    String,
    Result<JudgedEntry<<C as EntryClaim>::Stated, <C as EntryClaim>::Failure>, String>,
)>;

/// Every entry claim of family `C` a dataset's records state, each named
/// by its entry and evaluated against the sibling graphs, or with the
/// reason it could not be. A claim holds when each sibling record minting
/// the named IRI agrees at the named slot and, when the declaration states
/// `among`, the record is among the containing record's values there or at
/// a slot specializing it. One that fails outright fails even when another
/// part of it cannot be evaluated.
fn entry_claims<C: EntryClaim>(
    schema: &SchemaDefinition,
    set: &crate::instances::InstanceSet,
    declarations: &ScopedBindings<C>,
    siblings: &SiblingRecords,
) -> EntryVerdicts<C> {
    use crate::instances::{Instance, InstanceValue, ScalarValue};
    use std::collections::BTreeSet;

    if declarations.by_slot.is_empty() {
        return Vec::new();
    }
    let records: BTreeMap<&str, &Instance> = set
        .instances
        .iter()
        .map(|inst| (inst.id.as_str(), inst))
        .collect();

    // `among`, when declared, as the slot's name and the container's
    // values there (`None` when the container's class does not carry it).
    type AmongSet<'s> = (&'s str, Option<BTreeSet<String>>);
    let evaluate = |container: &Instance,
                    entry: &Instance,
                    claim: &C,
                    among: Option<&AmongSet>|
     -> Result<JudgedEntry<C::Stated, C::Failure>, String> {
        let Some((record_slot, slot_slot, _)) = claim.shape() else {
            return Err(
                "the declaration is defective (see the schema's load warnings)".to_string(),
            );
        };
        let record = match single(entry, record_slot)? {
            InstanceValue::Reference { target, .. } => target.as_str(),
            InstanceValue::Scalar(ScalarValue::String(s)) => s.as_str(),
            InstanceValue::Unexpected(shape) => {
                return Err(format!(
                    "`{record_slot}` is {shape}, not a reference or IRI"
                ));
            }
            _ => return Err(format!("`{record_slot}` is not a reference or IRI")),
        };
        let record = crate::linkml_resolve::resolve_reference_iri(schema, record);
        let slot = single_string(entry, slot_slot)?;
        let stated = claim.stated(entry)?;
        let mut failures: Vec<C::Failure> = Vec::new();
        // The first part that could not be evaluated; it decides the
        // outcome only when no part fails outright.
        let mut unknown: Option<String> = None;
        let mut fail = |failure: C::Failure| {
            if !failures.contains(&failure) {
                failures.push(failure);
            }
        };
        if let Some((among, iris)) = among {
            match iris {
                None => {
                    unknown.get_or_insert_with(|| {
                        format!(
                            "`{}`'s class does not carry `{among}`, so whether the record is \
                             among it cannot be decided",
                            container.id
                        )
                    });
                }
                Some(iris) if !iris.contains(&record) => {
                    fail(C::not_among(container.id.clone(), among.to_string()));
                }
                Some(_) => {}
            }
        }
        let matches: Vec<(&IndexedSibling, usize, &Instance)> = siblings
            .siblings
            .iter()
            .flat_map(|index| {
                index
                    .by_iri
                    .get(&record)
                    .into_iter()
                    .flatten()
                    .map(move |(set, inst)| (index, *set, *inst))
            })
            .collect();
        if matches.is_empty() {
            unknown.get_or_insert_with(|| format!("{record} resolves to no sibling record"));
        }
        for (index, set, inst) in matches {
            let sibling = index.graph.entry.to_string();
            // The loader keeps the first definition of a duplicated id and
            // drops the rest, so the record read here may lack values
            // another definition states.
            if index.graph.sets[set].duplicate_ids.contains(&inst.id) {
                unknown.get_or_insert_with(|| {
                    format!(
                        "`{}` is defined more than once in `{sibling}`, and only its first \
                         definition is read",
                        inst.id
                    )
                });
                continue;
            }
            let Some((class_name, resolved)) = inst
                .types
                .iter()
                .find_map(|t| index.slots.get_key_value(t.as_str()))
            else {
                unknown.get_or_insert_with(|| {
                    format!("{record}'s class is not one `{sibling}` declares")
                });
                continue;
            };
            let Some(def) = resolved.get(slot) else {
                fail(C::slot_not_carried(sibling, class_name.to_string()));
                continue;
            };
            let at = SiblingSlot {
                index,
                set,
                slot,
                def,
                stored: inst.values_at(slot).collect(),
            };
            match C::judge(&stated, schema, &at, sibling) {
                Ok(Some(failure)) => fail(failure),
                Ok(None) => {}
                Err(detail) => {
                    unknown.get_or_insert(detail);
                }
            }
        }
        if let Some(detail) = unknown
            && failures.is_empty()
        {
            return Err(detail);
        }
        Ok(JudgedEntry {
            record,
            slot: slot.to_string(),
            stated,
            failures,
        })
    };

    let mut out = Vec::new();
    // The slots that count as `among` for a class, resolved once per
    // class and `among` however many containers share them.
    let mut families: BTreeMap<(&str, &str), BTreeSet<String>> = BTreeMap::new();
    for container in set.checked_records() {
        for slot_name in declarations.by_slot.keys() {
            let Some(claim) = declarations.governing(&container.types, slot_name) else {
                continue;
            };
            let mut entries = container.values_at(slot_name).enumerate().peekable();
            if entries.peek().is_none() {
                continue;
            }
            let among: Option<AmongSet> = match claim.shape() {
                Some((_, _, Some(among))) => {
                    let mut family: BTreeSet<String> = BTreeSet::new();
                    for (name, class) in container
                        .types
                        .iter()
                        .filter_map(|t| schema.classes.get_key_value(t))
                    {
                        let slots = families.entry((name, among)).or_insert_with(|| {
                            among_family(
                                schema,
                                &crate::linkml_resolve::resolve_effective_slots(class, schema),
                                among,
                            )
                        });
                        family.extend(slots.iter().cloned());
                    }
                    let values = (!family.is_empty()).then(|| {
                        family
                            .iter()
                            .flat_map(|slot| container.values_at(slot))
                            .filter_map(|v| match v {
                                InstanceValue::Reference { target, .. } => Some(target.as_str()),
                                InstanceValue::Scalar(ScalarValue::String(s)) => Some(s.as_str()),
                                _ => None,
                            })
                            .map(|t| crate::linkml_resolve::resolve_reference_iri(schema, t))
                            .collect()
                    });
                    Some((among, values))
                }
                _ => None,
            };
            for (position, value) in entries {
                out.push(match value {
                    InstanceValue::Reference { target, .. } => (
                        target.clone(),
                        match records.get(target.as_str()) {
                            Some(entry) => evaluate(container, entry, claim, among.as_ref()),
                            None => Err("the entry names no record of this dataset".to_string()),
                        },
                    ),
                    _ => (
                        format!("{}.{slot_name}[{position}]", container.id),
                        Err("the entry is not a record".to_string()),
                    ),
                });
            }
        }
    }
    out
}

/// Count each judged entry as one claim, failed when any of its failures
/// stand, and build each finding with the family's constructors.
fn tally<C: EntryClaim, F, U>(
    judged: EntryVerdicts<C>,
    failed: impl Fn(&str, &JudgedEntry<C::Stated, C::Failure>, C::Failure) -> F,
    uncheckable: impl Fn(String, String) -> U,
) -> EntryClaimVerification<F, U> {
    let mut out = EntryClaimVerification::default();
    for (entry, verdict) in judged {
        match verdict {
            Ok(mut judged) => {
                out.claims += 1;
                if !judged.failures.is_empty() {
                    out.failed_claims += 1;
                }
                for failure in std::mem::take(&mut judged.failures) {
                    out.failures.push(failed(&entry, &judged, failure));
                }
            }
            Err(detail) => out.uncheckable.push(uncheckable(entry, detail)),
        }
    }
    out
}

impl EntryClaim for ValueClaim {
    type Stated = String;
    type Failure = ValueClaimFailureKind;

    fn shape(&self) -> Option<(&str, &str, Option<&str>)> {
        match self {
            ValueClaim::Of {
                record_slot,
                slot_slot,
                among,
                ..
            } => Some((record_slot, slot_slot, among.as_deref())),
            ValueClaim::Malformed => None,
        }
    }

    fn entry_fields(&self) -> Vec<(&'static str, &String)> {
        match self {
            ValueClaim::Of {
                record_slot,
                slot_slot,
                value_slot,
                ..
            } => vec![
                ("record_slot", record_slot),
                ("slot_slot", slot_slot),
                ("value_slot", value_slot),
            ],
            ValueClaim::Malformed => Vec::new(),
        }
    }

    fn stated(&self, entry: &crate::instances::Instance) -> Result<String, String> {
        match self {
            ValueClaim::Of { value_slot, .. } => single_string(entry, value_slot).map(String::from),
            ValueClaim::Malformed => Err("the declaration is defective".to_string()),
        }
    }

    fn judge(
        value: &String,
        schema: &SchemaDefinition,
        at: &SiblingSlot,
        sibling: String,
    ) -> Result<Option<ValueClaimFailureKind>, String> {
        let claimed = read_claimed(schema, at.index, at.set, at.slot, at.def, value)?;
        Ok(if at.stored.is_empty() {
            Some(ValueClaimFailureKind::Unset { sibling })
        } else if !at
            .stored
            .iter()
            .any(|s| carries(at.index, at.set, &claimed, s))
        {
            Some(ValueClaimFailureKind::Differs {
                sibling,
                actual: at.actual(),
            })
        } else {
            None
        })
    }

    fn slot_not_carried(sibling: String, class: String) -> ValueClaimFailureKind {
        ValueClaimFailureKind::SlotNotCarried { sibling, class }
    }

    fn not_among(container: String, among: String) -> ValueClaimFailureKind {
        ValueClaimFailureKind::NotAmong { container, among }
    }
}

/// Every value claim a dataset's records state, evaluated against the
/// sibling graphs. A claim holds when each sibling record minting the
/// claimed IRI carries the value at the named slot (read by that slot's
/// range) and, when the declaration states `among`, the record is among
/// the containing record's values there or at a slot specializing it. A
/// claim that cannot be evaluated — no single record, slot, or value, a
/// value written as a number, a record no sibling mints, a value the
/// range cannot read, a prefix this schema does not declare, a union
/// range, a container that carries neither `among` nor a slot
/// specializing it, a defective declaration — is reported uncheckable,
/// never as holding; one that fails outright fails even when another
/// part of it cannot be evaluated.
pub fn value_claims(
    schema: &SchemaDefinition,
    set: &crate::instances::InstanceSet,
    declarations: &ValueClaimBindings,
    siblings: &SiblingRecords,
) -> ValueClaimVerification {
    tally::<ValueClaim, _, _>(
        entry_claims(schema, set, declarations, siblings),
        |entry, judged, kind| FailedValueClaim {
            entry: entry.to_string(),
            record: judged.record.clone(),
            slot: judged.slot.clone(),
            value: judged.stated.clone(),
            kind,
        },
        |entry, detail| UncheckableValueClaim { entry, detail },
    )
}

impl EntryClaim for EmptyClaim {
    type Stated = ();
    type Failure = EmptyClaimFailureKind;

    fn shape(&self) -> Option<(&str, &str, Option<&str>)> {
        match self {
            EmptyClaim::Of {
                record_slot,
                slot_slot,
                among,
            } => Some((record_slot, slot_slot, among.as_deref())),
            EmptyClaim::Malformed => None,
        }
    }

    fn entry_fields(&self) -> Vec<(&'static str, &String)> {
        match self {
            EmptyClaim::Of {
                record_slot,
                slot_slot,
                ..
            } => vec![("record_slot", record_slot), ("slot_slot", slot_slot)],
            EmptyClaim::Malformed => Vec::new(),
        }
    }

    fn stated(&self, _entry: &crate::instances::Instance) -> Result<(), String> {
        Ok(())
    }

    fn judge(
        _: &(),
        _schema: &SchemaDefinition,
        at: &SiblingSlot,
        sibling: String,
    ) -> Result<Option<EmptyClaimFailureKind>, String> {
        if let Some(crate::instances::InstanceValue::Unexpected(shape)) = at
            .stored
            .iter()
            .find(|v| matches!(v, crate::instances::InstanceValue::Unexpected(_)))
        {
            return Err(format!(
                "`{}` holds {shape} in `{sibling}`, which is neither a value nor empty",
                at.slot
            ));
        }
        Ok(
            (!at.stored.is_empty()).then(|| EmptyClaimFailureKind::HasValue {
                sibling,
                actual: at.actual(),
            }),
        )
    }

    fn slot_not_carried(sibling: String, class: String) -> EmptyClaimFailureKind {
        EmptyClaimFailureKind::SlotNotCarried { sibling, class }
    }

    fn not_among(container: String, among: String) -> EmptyClaimFailureKind {
        EmptyClaimFailureKind::NotAmong { container, among }
    }
}

/// Every empty claim a dataset's records state, evaluated against the
/// sibling graphs. A claim holds when each sibling record minting the
/// named IRI carries no value at the named slot and, when the declaration
/// states `among`, the record is among the containing record's values
/// there or at a slot specializing it. A claim that cannot be evaluated is
/// reported uncheckable, never as holding.
pub fn empty_claims(
    schema: &SchemaDefinition,
    set: &crate::instances::InstanceSet,
    declarations: &EmptyClaimBindings,
    siblings: &SiblingRecords,
) -> EmptyClaimVerification {
    tally::<EmptyClaim, _, _>(
        entry_claims(schema, set, declarations, siblings),
        |entry, judged, kind| FailedEmptyClaim {
            entry: entry.to_string(),
            record: judged.record.clone(),
            slot: judged.slot.clone(),
            kind,
        },
        |entry, detail| UncheckableEmptyClaim { entry, detail },
    )
}

/// Every `expand_against` declaration in the schema: the annotated
/// slot's scheme-less values expand against the named base slot's
/// value on the same record.
pub type ExpansionBindings = ScopedBindings<String>;

/// A defect in an `expand_against` declaration. Unlike an absence
/// defect, the safe reading here is *no expansion* — values stay as
/// authored — so a defective declaration does not bind, and the issue
/// says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpansionDeclarationIssue {
    pub slot: String,
    pub detail: String,
}

impl ExpansionDeclarationIssue {
    pub fn message(&self) -> String {
        format!(
            "`expand_against` on slot `{}`: {}; values are read as authored",
            self.slot, self.detail
        )
    }
}

/// Every `expand_against` declaration and every defect in one, from a
/// single walk with the same scoping as [`absence_declarations`]. A
/// defective scope never binds — no expansion is the safe reading — and
/// only the defective scope is dropped, so one class's bad declaration
/// cannot disable another's.
///
/// A class-ranged slot may declare expansion exactly when no local
/// record of its range class can exist for a bare value to collide
/// with: every site ranging the class is itself declared external.
/// While any site is not — a `tree_root` collection, or another slot
/// without the annotation — the declaration is refused naming that
/// site. Ranges are judged from the resolved per-class view (a
/// `slot_usage` restates only what it overrides, and `any_of` replaces
/// a scalar `range:` under LinkML's induced semantics, so a read of the
/// raw definition would get both wrong).
pub fn expansion_declarations(
    schema: &SchemaDefinition,
) -> (ExpansionBindings, Vec<ExpansionDeclarationIssue>) {
    let mut bindings = ExpansionBindings::default();
    let mut issues = Vec::new();

    let mut read = |site_class: Option<&str>, name: &str, slot: &crate::linkml::SlotDefinition| {
        let value = slot.annotations.get("expand_against")?;
        let Some(base) = value.as_str() else {
            issues.push(ExpansionDeclarationIssue {
                slot: name.to_string(),
                detail: "the value must be a string naming a slot on the same record".to_string(),
            });
            return None;
        };
        if base == name {
            issues.push(ExpansionDeclarationIssue {
                slot: name.to_string(),
                detail: "the declaration names the slot itself — a value cannot be its own base"
                    .to_string(),
            });
            return None;
        }
        Some((
            site_class.map(String::from),
            name.to_string(),
            base.to_string(),
        ))
    };

    let mut declared: Vec<(Option<String>, String, String)> = Vec::new();
    for (name, slot) in &schema.slots {
        declared.extend(read(None, name, slot));
    }
    for (class_name, class) in &schema.classes {
        for (name, slot) in class.attributes.iter().chain(class.slot_usage.iter()) {
            declared.extend(read(Some(class_name), name, slot));
        }
    }
    if declared.is_empty() {
        // The common schema declares nothing; skip the whole-schema
        // resolution pass entirely.
        return (bindings, issues);
    }

    // One resolution pass: which slots any class carries, and which
    // classes each (class, slot) site ranges — read from the same
    // effective view the loader applies to values.
    let mut carried_pairs: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut site_class_ranges: std::collections::BTreeMap<(String, String), Vec<String>> =
        std::collections::BTreeMap::new();
    let mut carried_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (class_name, class) in &schema.classes {
        for (slot_name, rs) in
            crate::linkml_resolve::resolve_effective_slots_with_provenance(class, schema)
        {
            carried_names.insert(slot_name.clone());
            let class_ranges: Vec<String> = rs
                .effective_ranges()
                .iter()
                .filter(|r| schema.classes.contains_key(*r))
                .cloned()
                .collect();
            if !class_ranges.is_empty() {
                site_class_ranges.insert((class_name.clone(), slot_name.clone()), class_ranges);
            }
            carried_pairs.insert((class_name.clone(), slot_name));
        }
    }
    let carried: std::collections::BTreeSet<&str> =
        carried_names.iter().map(String::as_str).collect();

    // The `is_a`/mixin family of a class: a record of a descendant is an
    // instance of the class, and a site ranging an ancestor can
    // materialize one through a type designator — either way a local
    // record of the class can exist at such a site.
    let mut ancestors: std::collections::BTreeMap<&String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for name in schema.classes.keys() {
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut stack: Vec<&String> = vec![name];
        while let Some(current) = stack.pop() {
            if let Some(class) = schema.classes.get(current) {
                for parent in class.is_a.iter().chain(class.mixins.iter()) {
                    if seen.insert(parent.clone()) {
                        stack.push(parent);
                    }
                }
            }
        }
        ancestors.insert(name, seen);
    }
    let family_of = |r: &str| -> std::collections::BTreeSet<String> {
        let mut family: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        family.insert(r.to_string());
        if let Some(up) = ancestors.get(&r.to_string()) {
            family.extend(up.iter().cloned());
        }
        for (name, up) in &ancestors {
            if up.contains(r) {
                family.insert((*name).clone());
            }
        }
        family
    };

    // Which classes' records can contain a record of each class: every
    // class-ranged site makes the ranged family's members containable
    // by the site's class. The loader walks the authored containment
    // chain, so the static question for a base is whether some class on
    // a containment path to the governed class carries it as a scalar.
    let mut containers_of: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for ((site_class, _), ranges) in &site_class_ranges {
        for r in ranges {
            for member in family_of(r) {
                containers_of
                    .entry(member)
                    .or_default()
                    .insert(site_class.clone());
            }
        }
    }
    let reach_of = |class: &str| -> std::collections::BTreeSet<String> {
        let mut reach: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut stack = vec![class.to_string()];
        while let Some(current) = stack.pop() {
            if reach.insert(current.clone())
                && let Some(ups) = containers_of.get(&current)
            {
                stack.extend(ups.iter().cloned());
            }
        }
        reach
    };

    // Stage one: defects a declaration owns outright — an uncarried slot
    // or base (reported in that order), or a range class whose family
    // holds a `tree_root` (its records are document roots, no ranging
    // site needed) — refuse before any site vouches for anything.
    struct Candidate {
        scope: Option<String>,
        slot: String,
        base: String,
        target_family: std::collections::BTreeSet<String>,
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    for (scope, slot, base) in &declared {
        let slot_ok = match scope {
            Some(class) => carried_pairs.contains(&(class.clone(), slot.clone())),
            None => carried.contains(slot.as_str()),
        };
        if !slot_ok {
            issues.push(ExpansionDeclarationIssue {
                slot: slot.clone(),
                detail: match scope {
                    Some(class) => format!(
                        "class `{class}` does not carry this slot, so the declaration can \
                         never govern a record"
                    ),
                    None => "no class carries this slot, so the declaration can never govern \
                             a record"
                        .to_string(),
                },
            });
            continue;
        }
        if declared.iter().any(|(_, s, _)| s == base) {
            issues.push(ExpansionDeclarationIssue {
                slot: slot.clone(),
                detail: format!(
                    "`{base}` itself declares `expand_against` — a base is read as \
                     authored, so expansions cannot chain through it"
                ),
            });
            continue;
        }
        // The base must be resolvable at load: carried as a scalar by
        // the governed class or by some class whose records can contain
        // one, since those are exactly the mappings the containment walk
        // consults. A class-ranged carrier holds references, not a
        // namespace string, so it cannot satisfy this.
        let governed_classes: Vec<&String> = match scope {
            Some(class) => vec![class],
            None => carried_pairs
                .iter()
                .filter(|(_, s)| s == slot)
                .map(|(c, _)| c)
                .collect(),
        };
        let mut reachable_carrier = false;
        let mut scalar_reachable = false;
        for class in &governed_classes {
            for within in reach_of(class) {
                if carried_pairs.contains(&(within.clone(), base.clone())) {
                    reachable_carrier = true;
                    if !site_class_ranges.contains_key(&(within.clone(), base.clone())) {
                        scalar_reachable = true;
                    }
                }
            }
        }
        if !scalar_reachable {
            issues.push(ExpansionDeclarationIssue {
                slot: slot.clone(),
                detail: if reachable_carrier {
                    format!(
                        "`{base}` resolves class-ranged everywhere a record could supply \
                         it — its values are references, not a namespace string"
                    )
                } else {
                    format!(
                        "`{base}` is not a slot of the governed class nor of any class \
                         whose records can contain one, so no containment walk can \
                         supply it"
                    )
                },
            });
            continue;
        }
        let range_classes: Vec<&String> = match scope {
            Some(class) => site_class_ranges
                .get(&(class.clone(), slot.clone()))
                .into_iter()
                .flatten()
                .collect(),
            None => site_class_ranges
                .iter()
                .filter(|((_, s), _)| s == slot)
                .flat_map(|(_, ranges)| ranges)
                .collect(),
        };
        let mut target_family: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        for r in &range_classes {
            target_family.extend(family_of(r));
        }
        if let Some(root) = target_family
            .iter()
            .find(|c| schema.classes.get(*c).is_some_and(|class| class.tree_root))
        {
            issues.push(ExpansionDeclarationIssue {
                slot: slot.clone(),
                detail: format!(
                    "the slot's range class family includes `{root}`, a `tree_root` — its \
                     records are document roots, so a bare value stays ambiguous with a \
                     local reference"
                ),
            });
            continue;
        }
        candidates.push(Candidate {
            scope: scope.clone(),
            slot: slot.clone(),
            base: base.clone(),
            target_family,
        });
    }

    // Stage two: only a declaration that itself binds vouches for its
    // site, so refusals iterate to a fixpoint — a candidate blocked
    // through one range class stops vouching for the rest, and the
    // candidates that leaned on it are refused in turn.
    loop {
        let refused = candidates
            .iter()
            .enumerate()
            .find_map(|(index, candidate)| {
                let blocker = site_class_ranges.iter().find(|((c2, s2), ranges)| {
                    ranges.iter().any(|r| candidate.target_family.contains(r))
                        && !candidates.iter().any(|other| {
                            other.slot == *s2
                                && match &other.scope {
                                    None => true,
                                    Some(scope_class) => scope_class == c2,
                                }
                        })
                });
                blocker.map(|((c2, s2), _)| (index, c2.clone(), s2.clone()))
            });
        let Some((index, block_class, block_slot)) = refused else {
            break;
        };
        let candidate = candidates.remove(index);
        issues.push(ExpansionDeclarationIssue {
            slot: candidate.slot,
            detail: format!(
                "the slot's range class can still be locally declared through \
                 `{block_slot}` (class `{block_class}`), whose values are not declared \
                 external — annotate every slot ranging the class (and its `is_a` family) \
                 with `expand_against`, or bare values stay ambiguous with in-dataset \
                 references"
            ),
        });
    }

    for candidate in candidates {
        match &candidate.scope {
            Some(class) => bindings.insert_class(class, &candidate.slot, candidate.base),
            None => bindings.insert_schema_wide(&candidate.slot, candidate.base),
        }
    }
    (bindings, issues)
}

/// Every schema finding `--strict` refuses, counted in one place — the
/// list both the generate gate and the validate gate consume, so the
/// two verbs can never drift on what blocks a strict run.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct StrictBlocking {
    pub unmodeled: usize,
    pub dangling: usize,
    /// Slot definitions sharing a property IRI, and classes or enums sharing a class IRI.
    pub colliding: usize,
    pub untyped: usize,
    /// Types stating a base LinkML does not know, and root types stating none.
    pub baseless: usize,
    pub impossible: usize,
    /// Defective schema-declared slot-semantics declarations, every family.
    pub slot_semantics: usize,
}

impl StrictBlocking {
    /// The count a load warning of `kind` adds to, for a kind `--strict`
    /// refuses; `None` for every other kind.
    fn count_of(&mut self, kind: &str) -> Option<&mut usize> {
        Some(match kind {
            kind::SCHEMA_UNMODELED_CONSTRUCT => &mut self.unmodeled,
            kind::SCHEMA_DANGLING_REFERENCE => &mut self.dangling,
            kind::SCHEMA_PROPERTY_IRI_COLLISION | kind::SCHEMA_CLASS_IRI_COLLISION => {
                &mut self.colliding
            }
            kind::SCHEMA_UNTYPED_SLOT => &mut self.untyped,
            kind::SCHEMA_TYPE_WITHOUT_BASE => &mut self.baseless,
            kind::SCHEMA_IMPOSSIBLE_RULE_VALUE => &mut self.impossible,
            _ if SLOT_SEMANTICS_FAMILIES
                .iter()
                .any(|family| family.invalid_declaration_kind == kind) =>
            {
                &mut self.slot_semantics
            }
            _ => return None,
        })
    }

    pub fn total(&self) -> usize {
        self.unmodeled
            + self.dangling
            + self.colliding
            + self.untyped
            + self.baseless
            + self.impossible
            + self.slot_semantics
    }
}

/// Count every strict-blocking schema finding: each load warning whose
/// kind `--strict` refuses.
pub fn strict_blocking(schema: &SchemaDefinition) -> StrictBlocking {
    let mut blocking = StrictBlocking::default();
    for warning in schema_load_diagnostics(schema) {
        if let Some(count) = blocking.count_of(warning.kind) {
            *count += 1;
        }
    }
    blocking
}

/// The declarations alone — the loader's half of
/// [`expansion_declarations`].
pub fn expansion_bindings(schema: &SchemaDefinition) -> ExpansionBindings {
    expansion_declarations(schema).0
}

/// The defects alone — the load diagnostics' half of
/// [`expansion_declarations`].
pub fn expansion_declaration_issues(schema: &SchemaDefinition) -> Vec<ExpansionDeclarationIssue> {
    expansion_declarations(schema).1
}

/// Each sibling class's effective slots, keyed by the sibling's position
/// and the class name.
type NarrowingSlots = BTreeMap<(usize, String), BTreeMap<String, crate::linkml::SlotDefinition>>;

/// `slot` as `class` carries it in the sibling at `position`, or `None`
/// when the class does not carry it or the sibling declares no such class.
fn narrowing_slot(
    cache: &mut NarrowingSlots,
    position: usize,
    schema: &SchemaDefinition,
    class: &str,
    slot: &str,
) -> Option<crate::linkml::SlotDefinition> {
    cache
        .entry((position, class.to_string()))
        .or_insert_with(|| {
            schema
                .classes
                .get(class)
                .map(|c| crate::linkml_resolve::resolve_effective_slots(c, schema))
                .unwrap_or_default()
        })
        .get(slot)
        .cloned()
}

/// The slot and value each entry at a narrowing's `values_slot` lists,
/// as authored; an entry that is not a record of the claiming dataset, or
/// carries no single string at either field, is the reason the claim
/// cannot be read.
fn narrowing_values(
    records: &BTreeMap<&str, &crate::instances::Instance>,
    claiming: &crate::instances::Instance,
    narrowing: &ValueNarrowing,
) -> Result<Vec<(String, String)>, String> {
    use crate::instances::InstanceValue;
    let values_slot = &narrowing.values_slot;
    claiming
        .values_at(values_slot)
        .enumerate()
        .map(|(position, value)| {
            let entry = match value {
                InstanceValue::Reference { target, .. } => records.get(target.as_str()).copied(),
                _ => None,
            }
            .ok_or_else(|| format!("entry {position} at `{values_slot}` is not a record"))?;
            let field = |slot: &str| {
                single_string_at(entry, slot)
                    .map_err(|detail| format!("entry {position} at `{values_slot}`: {detail}"))?
                    .map(str::to_string)
                    .ok_or_else(|| {
                        format!("entry {position} at `{values_slot}` carries no `{slot}`")
                    })
            };
            Ok((field(&narrowing.slot_slot)?, field(&narrowing.value_slot)?))
        })
        .collect()
}

/// Verify each record's stated absence claim against sibling datasets.
///
/// A record listing anchors under a declared slot (reference targets or
/// IRI-valued scalars alike) claims no single sibling record references
/// them all — for one anchor, that no record references it at all. A
/// "reference" here is an authored citation edge; a sibling citing an
/// anchor's IRI in a plain scalar is not counted, and neither is
/// containment — the container's collection slots and any edge that
/// materialized its target (an inlined child) hold records rather than
/// cite them, while restating an already-declared record inline is a
/// citation. The `via` slot's value — expanded against the referring
/// schema exactly like the anchors — narrows the claim to joining
/// records of that class or an `is_a` descendant of it. Anchors and joins resolve through the
/// sibling's own minting (its whole dataset list at once, so a join in
/// one file reaches records declared in another). A claim that cannot
/// be evaluated — a null or malformed anchor, anchors collapsing to
/// fewer distinct IRIs than authored, an anchor no sibling mints,
/// several `via` values, a malformed `via`, a `via` naming no sibling
/// class — is reported as uncheckable, never as holding: evaluating
/// what remains would silently strengthen the claim.
pub fn unverified_absences(
    schema: &crate::linkml::SchemaDefinition,
    set: &crate::instances::InstanceSet,
    declarations: &AbsenceBindings,
    siblings: &SiblingRecords,
) -> AbsenceVerification {
    use crate::instances::{InstanceValue, ValueShape};
    use std::collections::BTreeSet;

    struct SiblingRecord<'a> {
        record: &'a crate::instances::Instance,
        /// The sibling dataset holding the record, by position.
        set: usize,
        referenced: BTreeSet<String>,
    }
    struct SiblingIndex<'a> {
        records: Vec<SiblingRecord<'a>>,
        schema: &'a SchemaDefinition,
        class_names: Vec<&'a String>,
    }

    let mut minted_union: BTreeSet<String> = BTreeSet::new();
    let graphs: Vec<SiblingGraph> = siblings.siblings.iter().map(|s| s.graph).collect();
    let indexes: Vec<SiblingIndex> = graphs
        .iter()
        .map(|sibling| {
            let (sibling_schema, sibling_sets) = (sibling.schema, sibling.sets);
            let by_id = crate::instances::instance_iris_by_id(sibling_schema, sibling_sets);
            minted_union.extend(by_id.values().cloned());
            let mut records = Vec::new();
            for (set, sibling_set) in sibling_sets.iter().enumerate() {
                for record in &sibling_set.instances {
                    let referenced = record
                        .slot_values
                        .iter()
                        .flat_map(|sv| &sv.values)
                        .filter_map(|v| match v {
                            InstanceValue::Reference {
                                target,
                                held: false,
                                ..
                            } => Some(target),
                            _ => None,
                        })
                        .map(|t| crate::instances::reference_target_iri(&by_id, sibling_schema, t))
                        .collect();
                    records.push(SiblingRecord {
                        record,
                        set,
                        referenced,
                    });
                }
            }
            SiblingIndex {
                records,
                schema: sibling_schema,
                class_names: sibling_schema.classes.keys().collect(),
            }
        })
        .collect();

    let mut claiming_records: Option<BTreeMap<&str, &crate::instances::Instance>> = None;
    let mut claiming_slots: BTreeMap<&str, BTreeMap<String, crate::linkml::SlotDefinition>> =
        BTreeMap::new();

    // The connecting class family's effective slots, resolved once per
    // sibling and class however many claims a narrowing judges them for;
    // a class of the family may have no record in the sibling's index.
    let mut class_slots: NarrowingSlots = BTreeMap::new();

    let mut out = AbsenceVerification::default();
    // The record's governing declaration decides the narrowing; a
    // record whose classes no declaration touches states no claim. The
    // carried set is schema-wide and loop-invariant.
    let carried = carried_slot_names(schema);
    for inst in set.checked_records() {
        for slot_name in declarations.by_slot.keys() {
            let Some(governing) = declarations.governing(&inst.types, slot_name) else {
                continue;
            };
            let anchors: Result<Vec<String>, ValueShape> = inst
                .values_at(slot_name)
                .map(|v| match v {
                    InstanceValue::Reference { target, .. } => Ok(target.clone()),
                    InstanceValue::Scalar(s) => Ok(crate::instances::scalar_to_display(s)),
                    InstanceValue::Unexpected(shape) => Err(*shape),
                })
                .collect();
            let anchors = match anchors {
                Ok(anchors) => anchors,
                Err(shape) => {
                    out.uncheckable.push(UncheckableAbsence {
                        referrer: inst.id.clone(),
                        reason: match shape {
                            ValueShape::NotAList => {
                                format!("`{slot_name}` holds one value, not a list of anchors")
                            }
                            shape => {
                                format!("an anchor value is {shape}, not a reference or IRI")
                            }
                        },
                    });
                    continue;
                }
            };
            if anchors.is_empty() {
                continue;
            }
            // A narrowing that cannot be read (malformed) or can never hold
            // a record's value (uncarried slot) would silently evaluate the
            // claim wide — a strictly stronger check than declared.
            // Uncheckable instead.
            let (via_slot, narrowing): (Option<&str>, Option<&ValueNarrowing>) = match governing {
                AbsenceVia::Unnarrowed => (None, None),
                AbsenceVia::Malformed => {
                    out.uncheckable.push(UncheckableAbsence {
                        referrer: inst.id.clone(),
                        reason: "the declaration is defective (see the schema's load \
                             warnings), so the narrowing cannot be evaluated"
                            .to_string(),
                    });
                    continue;
                }
                AbsenceVia::Slot {
                    narrowed_by: Some(narrowing),
                    ..
                } if !inst.types.iter().any(|class| {
                    claiming_slots
                        .entry(class.as_str())
                        .or_insert_with(|| {
                            schema
                                .classes
                                .get(class)
                                .map(|c| crate::linkml_resolve::resolve_effective_slots(c, schema))
                                .unwrap_or_default()
                        })
                        .contains_key(&narrowing.values_slot)
                }) =>
                {
                    out.uncheckable.push(UncheckableAbsence {
                        referrer: inst.id.clone(),
                        reason: format!(
                            "the declared `values_slot` `{}` is not a slot of the record's class, \
                             so the narrowing cannot be read",
                            narrowing.values_slot
                        ),
                    });
                    continue;
                }
                AbsenceVia::Slot { slot: via, .. } if !carried.contains(via) => {
                    out.uncheckable.push(UncheckableAbsence {
                        referrer: inst.id.clone(),
                        reason: format!(
                            "the declared `via_slot` `{via}` is not a slot of any class, so \
                         the narrowing cannot be evaluated"
                        ),
                    });
                    continue;
                }
                AbsenceVia::Slot {
                    slot: via,
                    narrowed_by,
                } => (Some(via.as_str()), narrowed_by.as_ref()),
            };
            let anchor_iris: BTreeSet<String> = anchors
                .iter()
                .map(|t| crate::linkml_resolve::resolve_reference_iri(schema, t))
                .collect();
            if anchor_iris.len() < anchors.len() {
                out.uncheckable.push(UncheckableAbsence {
                    referrer: inst.id.clone(),
                    reason: "its anchors collapse to fewer distinct IRIs than authored — list \
                         each anchor once"
                        .to_string(),
                });
                continue;
            }
            if let Some(missing) = anchor_iris.iter().find(|iri| !minted_union.contains(*iri)) {
                out.uncheckable.push(UncheckableAbsence {
                    referrer: inst.id.clone(),
                    reason: format!("anchor {missing} resolves to no sibling record"),
                });
                continue;
            }
            let via_values: Vec<&InstanceValue> = via_slot
                .map(|slot| inst.values_at(slot).collect())
                .unwrap_or_default();
            if via_values.len() > 1 {
                out.uncheckable.push(UncheckableAbsence {
                    referrer: inst.id.clone(),
                    reason: "a claim narrows by exactly one `via` value, and this record \
                         carries several"
                        .to_string(),
                });
                continue;
            }
            let via_authored: Option<String> = match via_values.first() {
                Some(InstanceValue::Unexpected(kind)) => {
                    out.uncheckable.push(UncheckableAbsence {
                        referrer: inst.id.clone(),
                        reason: format!("its `via` value is {kind}, not a class reference"),
                    });
                    continue;
                }
                Some(InstanceValue::Scalar(s)) => Some(crate::instances::scalar_to_display(s)),
                Some(InstanceValue::Reference { target, .. }) => Some(target.clone()),
                None => None,
            };
            // The `via` value narrows by the same matching a type designator
            // uses — a sibling's class name first, its IRI or CURIE second,
            // the spelling expanded against the claiming schema exactly like
            // the anchors beside it — and like a designation it must name
            // one thing: an IRI shared by several sibling classes narrows to
            // nothing checkable. Resolved once per sibling and reused below.
            let via_matches: Vec<crate::linkml_resolve::ClassMatch> = match &via_authored {
                Some(via) => indexes
                    .iter()
                    .map(|index| {
                        crate::linkml_resolve::class_named_by_expanded(
                            schema,
                            index.schema,
                            &index.class_names,
                            via,
                        )
                    })
                    .collect(),
                None => Vec::new(),
            };
            if let Some(via) = &via_authored {
                let any_named = via_matches
                    .iter()
                    .any(|m| matches!(m, crate::linkml_resolve::ClassMatch::One(_)));
                let ambiguous = via_matches
                    .iter()
                    .any(|m| matches!(m, crate::linkml_resolve::ClassMatch::Several));
                if ambiguous {
                    out.uncheckable.push(UncheckableAbsence {
                        referrer: inst.id.clone(),
                        reason: format!(
                            "`{via}` names more than one class of a sibling — a narrowing must \
                         name one"
                        ),
                    });
                    continue;
                }
                if !any_named {
                    out.uncheckable.push(UncheckableAbsence {
                        referrer: inst.id.clone(),
                        reason: format!("`{via}` names no class any sibling declares"),
                    });
                    continue;
                }
            }

            let values = match narrowing.map(|n| {
                let records = claiming_records.get_or_insert_with(|| {
                    set.instances
                        .iter()
                        .map(|inst| (inst.id.as_str(), inst))
                        .collect()
                });
                narrowing_values(records, inst, n)
            }) {
                None => Vec::new(),
                Some(Ok(values)) => values,
                Some(Err(reason)) => {
                    out.uncheckable.push(UncheckableAbsence {
                        referrer: inst.id.clone(),
                        reason,
                    });
                    continue;
                }
            };
            // The connecting class each sibling names, when the claim names
            // one: a sibling where it names nothing is skipped.
            let allowed: Vec<Option<&str>> = via_matches
                .iter()
                .map(|m| match m {
                    crate::linkml_resolve::ClassMatch::One(name) => Some(*name),
                    _ => None,
                })
                .collect();
            if !values.is_empty() && via_authored.is_none() {
                out.uncheckable.push(UncheckableAbsence {
                    referrer: inst.id.clone(),
                    reason: format!(
                        "it lists values to narrow by but names no connecting class at `{}`",
                        via_slot.unwrap_or_default()
                    ),
                });
                continue;
            }
            let readers = &siblings.siblings;
            // Each listed slot is judged on the connecting class and the
            // classes under it in every sibling that names it: a slot none
            // of them carries fails the claim outright, and a value the
            // carrying slot's range cannot read leaves it uncheckable.
            let mut uncarried: Vec<UncarriedNarrowingSlot> = Vec::new();
            let mut unreadable: Option<String> = None;
            if !values.is_empty() {
                for (position, index) in indexes.iter().enumerate() {
                    let Some(connecting) = allowed.get(position).copied().flatten() else {
                        continue;
                    };
                    // The classes whose records can join: the connecting
                    // class and its `is_a` descendants, as the join admits them.
                    let family: Vec<&str> = index
                        .schema
                        .classes
                        .keys()
                        .map(String::as_str)
                        .filter(|class| {
                            crate::linkml_resolve::class_satisfies(index.schema, class, connecting)
                        })
                        .collect();
                    for (slot, value) in &values {
                        let defs: Vec<crate::linkml::SlotDefinition> = family
                            .iter()
                            .filter_map(|class| {
                                narrowing_slot(
                                    &mut class_slots,
                                    position,
                                    index.schema,
                                    class,
                                    slot,
                                )
                            })
                            .collect();
                        if defs.is_empty() {
                            uncarried.push(UncarriedNarrowingSlot {
                                referrer: inst.id.clone(),
                                slot: slot.clone(),
                                class: connecting.to_string(),
                                sibling: graphs[position].entry.to_string(),
                            });
                            continue;
                        }
                        if readers[position].by_set.is_empty() {
                            continue;
                        }
                        // Unreadable only when no carrying class reads it: a
                        // record of a class that does may still contradict.
                        let reads: Vec<Result<ClaimedValue, String>> = defs
                            .iter()
                            .map(|def| {
                                read_claimed(schema, &readers[position], 0, slot, def, value)
                            })
                            .collect();
                        if !reads.iter().any(Result::is_ok)
                            && let Some(Err(reason)) = reads.into_iter().next()
                        {
                            unreadable.get_or_insert(reason);
                        }
                    }
                }
            }
            if !uncarried.is_empty() {
                out.claims += 1;
                out.contradicted_claims += 1;
                out.uncarried.extend(uncarried);
                continue;
            }
            if let Some(reason) = unreadable {
                out.uncheckable.push(UncheckableAbsence {
                    referrer: inst.id.clone(),
                    reason,
                });
                continue;
            }

            // A joining record's value read by its own class's range: a
            // subclass may narrow the range the connecting class declares,
            // and a value it cannot read leaves the claim uncheckable
            // unless another record contradicts it outright.
            let mut joins: Vec<UnverifiedAbsence> = Vec::new();
            let mut join_unreadable: Option<String> = None;
            for (position, index) in indexes.iter().enumerate() {
                if via_authored.is_some() && allowed.get(position).copied().flatten().is_none() {
                    continue;
                }
                for record in &index.records {
                    if let Some(connecting) = allowed.get(position).copied().flatten()
                        && !record.record.types.iter().any(|t| {
                            crate::linkml_resolve::class_satisfies(index.schema, t, connecting)
                        })
                    {
                        continue;
                    }
                    if !anchor_iris.is_subset(&record.referenced) {
                        continue;
                    }
                    // Every value is judged before the record is: one it
                    // plainly does not carry rules it out, whatever order the
                    // values are listed in, and only then does a value it
                    // cannot read leave the claim uncheckable.
                    let carried: Vec<Result<bool, String>> = values
                        .iter()
                        .map(|(slot, value)| {
                            let reader = &readers[position];
                            let Some(def) = record
                                .record
                                .types
                                .iter()
                                .find_map(|class| reader.slots.get(class.as_str())?.get(slot))
                            else {
                                return Ok(false);
                            };
                            let claimed =
                                read_claimed(schema, reader, record.set, slot, def, value)?;
                            Ok(record
                                .record
                                .values_at(slot)
                                .any(|stored| carries(reader, record.set, &claimed, stored)))
                        })
                        .collect();
                    if carried.contains(&Ok(false)) {
                        continue;
                    }
                    if let Some(Err(reason)) = carried.into_iter().find(Result::is_err) {
                        join_unreadable.get_or_insert(reason);
                        continue;
                    }
                    joins.push(UnverifiedAbsence {
                        referrer: inst.id.clone(),
                        anchors: anchors.clone(),
                        via: via_authored.clone(),
                        values: values.clone(),
                        joined_by: record.record.id.clone(),
                    });
                }
            }
            if !joins.is_empty() {
                out.claims += 1;
                out.contradicted_claims += 1;
                out.unverified.extend(joins);
            } else if let Some(reason) = join_unreadable {
                out.uncheckable.push(UncheckableAbsence {
                    referrer: inst.id.clone(),
                    reason,
                });
            } else {
                out.claims += 1;
            }
        }
    }
    out
}

/// One IRI that more than one dataset mints, and who minted it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IriCollision {
    /// The IRI two or more datasets both produce.
    pub iri: String,
    /// Each dataset that mints it, paired with the id it used. Sorted by
    /// dataset, then id; one entry per (dataset, id) pair.
    pub occurrences: Vec<(String, String)>,
}

impl IriCollision {
    /// A warning line naming the IRI and every dataset that mints it.
    pub fn message(&self) -> String {
        let where_ = self
            .occurrences
            .iter()
            .map(|(dataset, id)| format!("`{id}` in {dataset}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} is minted by more than one dataset: {where_}", self.iri)
    }
}

finding!(IriCollision, kind::DATASET_IRI_COLLISION, iri);

/// Every IRI that two or more of `datasets` both mint — the records that
/// silently become one individual when the datasets are loaded together.
///
/// Keyed on the minted IRI rather than the id, so a bare id and its CURIE
/// form are recognised as the same individual. Repetition *within* one
/// dataset is not a collision here; identifier uniqueness owns that, and
/// reporting it twice would make one problem look like two.
///
/// Overlap is not automatically wrong — a teaching preview that is a strict
/// subset of a worked example shares records on purpose — so this states what
/// overlaps and leaves the policy to the author.
pub fn cross_dataset_iri_collisions(
    schema: &crate::linkml::SchemaDefinition,
    datasets: &[(&str, &crate::instances::InstanceSet)],
) -> Vec<IriCollision> {
    use std::collections::BTreeMap;
    // IRI -> (dataset, id) pairs, deduplicated and ordered by the map.
    let mut minted: BTreeMap<String, std::collections::BTreeSet<(String, String)>> =
        BTreeMap::new();
    for (label, set) in datasets {
        for inst in &set.instances {
            let Some(iri) = crate::instances::instance_iri_string(schema, inst) else {
                continue;
            };
            minted
                .entry(iri)
                .or_default()
                .insert(((*label).to_string(), inst.id.clone()));
        }
    }
    minted
        .into_iter()
        .filter_map(|(iri, occurrences)| {
            let datasets_involved: std::collections::BTreeSet<&String> =
                occurrences.iter().map(|(dataset, _)| dataset).collect();
            (datasets_involved.len() > 1).then(|| IriCollision {
                iri,
                occurrences: occurrences.into_iter().collect(),
            })
        })
        .collect()
}

/// One entity that two or more datasets each define locally, so scoping has
/// split it into distinct individuals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnintendedSplit {
    /// The id each dataset used.
    pub id: String,
    /// The class they all instantiate.
    pub class: String,
    /// The datasets defining it, sorted.
    pub datasets: Vec<String>,
}

impl UnintendedSplit {
    /// A warning line naming the record and every dataset defining it.
    pub fn message(&self) -> String {
        format!(
            "`{}` (class `{}`) is defined identically by {}, which scope apart — \
             so they are now distinct individuals. If they denote one entity, \
             move it to a shared dataset and reference it by CURIE.",
            self.id,
            self.class,
            self.datasets.join(", ")
        )
    }
}

finding!(UnintendedSplit, kind::DATASET_UNINTENDED_SPLIT, id);

/// Records that scoping has split: the same id, of the same class, defined in
/// datasets that mint it to different IRIs.
///
/// This is the inverse of [`cross_dataset_iri_collisions`] and the hazard
/// scoping introduces — after scoping there is no collision left for that
/// check to find, so a shared entity left in two scoped datasets becomes two
/// individuals silently, each dataset internally valid.
///
/// **Records whose content differs are not reported.** Two estates'
/// `api-gateway` are different services that share a generic name, and
/// warning about them would fire on every separation scoping got right.
/// Requiring the records to be indistinguishable is what makes a report worth
/// believing; the cost is silence when one entity is described with differing
/// detail.
pub fn cross_dataset_unintended_splits(
    schema: &crate::linkml::SchemaDefinition,
    datasets: &[(&str, &crate::instances::InstanceSet)],
) -> Vec<UnintendedSplit> {
    use std::collections::BTreeMap;
    // (id, class) -> dataset -> (minted IRI, comparable content)
    type Seen = BTreeMap<String, (String, (String, Vec<crate::instances::SlotValue>))>;
    let mut by_record: BTreeMap<(String, String), Seen> = BTreeMap::new();

    for (label, set) in datasets {
        for inst in &set.instances {
            let Some(class) = inst.types.first() else {
                continue;
            };
            // A record with no identity is the same individual as no other,
            // so it can neither join nor split.
            let Some(iri) = crate::instances::instance_iri_string(schema, inst) else {
                continue;
            };
            // The authored assignments, not the display literals: a slot
            // serving as the record's label never reaches `literals`, so
            // comparing those would call every same-named record identical.
            let mut assignments = inst.slot_values.clone();
            assignments.sort_by(|a, b| a.slot.cmp(&b.slot));
            let content = (inst.label.clone(), assignments);
            by_record
                .entry((inst.id.clone(), class.clone()))
                .or_default()
                .insert((*label).to_string(), (iri, content));
        }
    }

    by_record
        .into_iter()
        .filter_map(|((id, class), seen)| {
            if seen.len() < 2 {
                return None;
            }
            let mut values = seen.values();
            let (first_iri, first_content) = values.next()?;
            // Same IRI means they already merged — the collision check owns
            // that, and reporting it here too would double-report one problem.
            if values.clone().all(|(iri, _)| iri == first_iri) {
                return None;
            }
            if !values.all(|(_, content)| content == first_content) {
                return None;
            }
            Some(UnintendedSplit {
                id,
                class,
                datasets: seen.into_keys().collect(),
            })
        })
        .collect()
}

/// The detection mechanism, parameterized by the ignore-list so tests can
/// exercise it with fabricated keys decoupled from the real list. Warns
/// by default: an unmodeled key is reported unless it is in `ignored`.
fn scan(schema: &SchemaDefinition, ignored: &[&str]) -> Vec<UnmodeledConstruct> {
    unmodeled_keys(
        Definition::Class,
        schema.classes.iter().map(|(name, c)| (name, &c.unmodeled)),
        ignored,
    )
}

/// Every key in each definition's `unmodeled` map but those `ignored`. The
/// definitions and each map are BTreeMaps, so the report is name-sorted.
fn unmodeled_keys<'a>(
    on: Definition,
    definitions: impl Iterator<Item = (&'a String, &'a BTreeMap<String, serde_norway::Value>)>,
    ignored: &[&str],
) -> Vec<UnmodeledConstruct> {
    definitions
        .flat_map(|(name, unmodeled)| {
            unmodeled
                .keys()
                .filter(|key| !ignored.contains(&key.as_str()))
                .map(|key| UnmodeledConstruct {
                    on,
                    name: name.clone(),
                    construct: key.clone(),
                })
        })
        .collect()
}

/// One class-level construct that's IR-modeled — so
/// [`unmodeled_class_constructs`] never sees it — but that the target
/// format's writer doesn't project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnprojectedConstruct {
    /// The class carrying the construct.
    pub class: String,
    /// The construct name (`"rules"` or `"unique_keys"` today).
    pub construct: &'static str,
}

impl UnprojectedConstruct {
    /// A user-facing warning line naming the format that was actually
    /// requested — not a hardcoded one, so `--format rust` doesn't claim
    /// an RDF-specific gap it has nothing to do with. For `rules` the
    /// line also names the projection that does carry the constraint:
    /// OWL has no native construct for conditional rules, so the `shacl`
    /// output is the constraint-bearing RDF projection by design — and an
    /// RDF consumer wanting one graph can union it with the ontology.
    pub fn message(&self, format: &str) -> String {
        let mut message = format!(
            "class `{}` declares `{}`, which panschema does not emit to the `{}` format",
            self.class, self.construct, format
        );
        if self.construct == "rules" {
            message.push_str(" — the `shacl` format carries them as shapes");
        }
        message
    }
}

/// Report every class-level construct that's IR-modeled but that `format`
/// doesn't project — a second, narrower class of silent drop than
/// [`unmodeled_class_constructs`]: `rules` and `unique_keys` are IR-modeled,
/// so they never reach the `unmodeled` catch-all, but not every writer
/// projects them (HTML and Postgres project both; SHACL projects `rules`
/// only; the rest project neither). Empty for the formats that project the
/// construct; call for every target format.
pub fn classes_with_unprojected_constructs(
    schema: &SchemaDefinition,
    format: &str,
) -> Vec<UnprojectedConstruct> {
    // HTML renders both constructs; Postgres projects both (`unique_keys`
    // as UNIQUE, `rules` as conditional CHECK) — so neither format has an
    // unprojected-construct gap here. Partial cases (an unresolvable
    // unique-key slot, a rule that can't become a CHECK) are surfaced by
    // their own per-construct diagnostics, not this blanket one.
    if format.eq_ignore_ascii_case("html") || format.eq_ignore_ascii_case("postgres") {
        return Vec::new();
    }
    // SHACL projects `rules` (as conditional shapes) but not `unique_keys`
    // yet (SHACL Core has no cross-instance uniqueness) — so for shacl only
    // `unique_keys` is still an unprojected gap.
    let rules_projected = format.eq_ignore_ascii_case("shacl");
    let mut found = Vec::new();
    for (class_name, class) in &schema.classes {
        if !class.rules.is_empty() && !rules_projected {
            found.push(UnprojectedConstruct {
                class: class_name.clone(),
                construct: "rules",
            });
        }
        if !class.unique_keys.is_empty() {
            found.push(UnprojectedConstruct {
                class: class_name.clone(),
                construct: "unique_keys",
            });
        }
    }
    found
}

/// A class using a specializing slot without its parent: the subset the
/// schema states (`child is_a parent`) cannot be checked on that class's
/// records, because there is no parent slot there to contain the values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncheckedSpecialization {
    /// The class whose records escape the check.
    pub class: String,
    /// The specializing slot the class uses.
    pub child: String,
    /// The parent slot the class does not use.
    pub parent: String,
}

impl UncheckedSpecialization {
    /// A user-facing warning line.
    pub fn message(&self) -> String {
        format!(
            "class `{}` uses slot `{}`, which specializes `{}`, without the parent slot — \
             the subset is not validated for its records",
            self.class, self.child, self.parent
        )
    }
}

/// Report every class whose effective slots include a specializing slot
/// but not its parent — there, `validate` has nothing to check the subset
/// against, while the RDF output still asserts `rdfs:subPropertyOf`, so
/// the skip must be visible rather than silent. A parent that resolves
/// nowhere at all is the dangling-reference diagnostic's report, not a
/// second one here.
pub fn unchecked_specializations(schema: &SchemaDefinition) -> Vec<UncheckedSpecialization> {
    let mut all_slot_names: std::collections::BTreeSet<&str> =
        schema.slots.keys().map(String::as_str).collect();
    for class in schema.classes.values() {
        all_slot_names.extend(class.attributes.keys().map(String::as_str));
    }

    let mut found = Vec::new();
    for (class_name, class) in &schema.classes {
        let effective = crate::linkml_resolve::resolve_effective_slots(class, schema);
        for (child_name, def) in &effective {
            if let Some(parent) = &def.is_a
                && !effective.contains_key(parent)
                && all_slot_names.contains(parent.as_str())
            {
                found.push(UncheckedSpecialization {
                    class: class_name.clone(),
                    child: child_name.clone(),
                    parent: parent.clone(),
                });
            }
        }
    }
    found
}

/// Every specializing slot in the schema — top-level `slots:` and class
/// attributes — as `(child, parent)` pairs, deduplicated and sorted. A
/// writer whose output format has no sub-property form reports the drop
/// through this instead of making it silently; the SHACL writer does so
/// today.
pub fn slot_specializations(schema: &SchemaDefinition) -> Vec<(String, String)> {
    let mut pairs: std::collections::BTreeSet<(String, String)> = std::collections::BTreeSet::new();
    for (name, slot) in &schema.slots {
        if let Some(parent) = &slot.is_a {
            pairs.insert((name.clone(), parent.clone()));
        }
    }
    for class in schema.classes.values() {
        for (name, slot) in &class.attributes {
            if let Some(parent) = &slot.is_a {
                pairs.insert((name.clone(), parent.clone()));
            }
        }
    }
    pairs.into_iter().collect()
}

/// Gap messages for slot specializations a format cannot express — one
/// line per [`slot_specializations`] pair, phrased for the named format.
/// The SHACL writer words its own version (naming the missing SHACL Core
/// constraint); every other writer without a sub-property form uses this.
pub fn slot_specialization_gaps(schema: &SchemaDefinition, format: &str) -> Vec<String> {
    slot_specializations(schema)
        .into_iter()
        .map(|(child, parent)| {
            format!(
                "slot `{child}` specializes `{parent}`, which the {format} output cannot \
                 express — the subset relation is not carried"
            )
        })
        .collect()
}

/// A `unique_keys` slot that doesn't resolve to any slot on its class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedKeySlot {
    /// The class carrying the `unique_keys` entry.
    pub class: String,
    /// The `unique_keys` entry (map key) naming the constraint.
    pub key: String,
    /// The referenced slot name that isn't in the class's effective set.
    pub slot: String,
}

impl UnresolvedKeySlot {
    /// A user-facing warning line.
    pub fn message(&self) -> String {
        format!(
            "unique key `{}` on class `{}` references slot `{}`, which the class does not have",
            self.key, self.class, self.slot
        )
    }
}

/// Report every `unique_keys` slot that names a slot the class doesn't
/// actually have, checked against its *effective* slot set (inherited +
/// mixin + inline + `slot_usage`), in deterministic order.
///
/// A structural check reported with the other load diagnostics.
pub fn unresolved_unique_key_slots(schema: &SchemaDefinition) -> Vec<UnresolvedKeySlot> {
    let mut found = Vec::new();
    for (class_name, class) in &schema.classes {
        if class.unique_keys.is_empty() {
            continue;
        }
        let effective = crate::linkml_resolve::resolve_effective_slots(class, schema);
        for (key_name, key) in &class.unique_keys {
            for slot in &key.unique_key_slots {
                if !effective.contains_key(slot) {
                    found.push(UnresolvedKeySlot {
                        class: class_name.clone(),
                        key: key_name.clone(),
                        slot: slot.clone(),
                    });
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_lint_shares_validates_membership_and_reports_each_defect_once() {
        use crate::linkml::{
            ClassDefinition, ClassRule, EnumDefinition, PermissibleValue, RuleConditions,
            SchemaDefinition, SlotCondition, SlotDefinition,
        };
        let mut schema = SchemaDefinition::new("s");
        // An OWL-loaded shape: map key `approved`, display text `Approved`.
        let mut kinds = EnumDefinition::new("Verdict");
        let mut pv = PermissibleValue::new("Approved");
        pv.text = "Approved".to_string();
        kinds.permissible_values.insert("approved".to_string(), pv);
        schema.enums.insert("Verdict".to_string(), kinds);
        // A dynamic enum whose value forms are not modeled: empty space.
        schema
            .enums
            .insert("Country".to_string(), EnumDefinition::new("Country"));
        let mut verdict = SlotDefinition::new("verdict");
        verdict.range = Some("Verdict".to_string());
        schema.slots.insert("verdict".to_string(), verdict);
        let mut country = SlotDefinition::new("country");
        country.range = Some("Country".to_string());
        schema.slots.insert("country".to_string(), country);
        let equals = |slot: &str, v: &str| RuleConditions {
            any_of: Vec::new(),
            slot_conditions: std::collections::BTreeMap::from([(
                slot.to_string(),
                SlotCondition {
                    equals_string: Some(v.to_string()),
                    ..Default::default()
                },
            )]),
        };
        let mut cls = ClassDefinition::new("Answer");
        cls.slots = vec!["verdict".into(), "country".into()];
        cls.rules = vec![
            // Matches by text, as `validate` would accept it: no finding.
            ClassRule {
                title: None,
                description: None,
                preconditions: Some(equals("verdict", "Approved")),
                postconditions: None,
            },
            // An empty value space has nothing to check against: no finding.
            ClassRule {
                title: None,
                description: None,
                preconditions: Some(equals("country", "US")),
                postconditions: None,
            },
            // One typo repeated across alternatives: one finding.
            ClassRule {
                title: None,
                description: None,
                preconditions: Some(RuleConditions {
                    any_of: vec![equals("verdict", "aproved"), equals("verdict", "aproved")],
                    slot_conditions: std::collections::BTreeMap::new(),
                }),
                postconditions: None,
            },
        ];
        schema.classes.insert("Answer".to_string(), cls);

        let findings = impossible_rule_values(&schema);
        assert_eq!(
            findings.len(),
            1,
            "text-matched and unmodeled-space constants pass; the one typo reports \
             once; got: {:?}",
            findings.iter().map(|f| f.message()).collect::<Vec<_>>()
        );
        assert!(findings[0].message().contains("aproved"));
        assert_eq!(
            schema_load_diagnostics(&schema),
            [SchemaWarning::new(
                kind::SCHEMA_IMPOSSIBLE_RULE_VALUE,
                findings[0].message()
            )],
            "the load reports it as an impossible rule value"
        );
    }

    #[test]
    fn a_dead_alternative_is_not_reported_as_the_whole_rule_dead() {
        use crate::linkml::{
            ClassDefinition, ClassRule, EnumDefinition, PermissibleValue, RuleConditions,
            SchemaDefinition, SlotCondition, SlotDefinition,
        };
        let mut schema = SchemaDefinition::new("s");
        let mut kinds = EnumDefinition::new("Verdict");
        for v in ["approved", "rejected"] {
            kinds
                .permissible_values
                .insert(v.to_string(), PermissibleValue::new(v));
        }
        schema.enums.insert("Verdict".to_string(), kinds);
        let mut verdict = SlotDefinition::new("verdict");
        verdict.range = Some("Verdict".to_string());
        schema.slots.insert("verdict".to_string(), verdict);
        let equals = |v: &str| RuleConditions {
            any_of: Vec::new(),
            slot_conditions: std::collections::BTreeMap::from([(
                "verdict".to_string(),
                SlotCondition {
                    equals_string: Some(v.to_string()),
                    ..Default::default()
                },
            )]),
        };
        let mut cls = ClassDefinition::new("Answer");
        cls.slots = vec!["verdict".into()];
        cls.rules = vec![ClassRule {
            title: Some("escalate".to_string()),
            description: None,
            // One good branch, one typo: the rule still fires.
            preconditions: Some(RuleConditions {
                any_of: vec![equals("approved"), equals("rejcted")],
                slot_conditions: std::collections::BTreeMap::new(),
            }),
            postconditions: None,
        }];
        schema.classes.insert("Answer".to_string(), cls);

        let findings = impossible_rule_values(&schema);
        assert_eq!(findings.len(), 1, "the dead branch is still a defect");
        let msg = findings[0].message();
        assert!(
            msg.contains("alternative")
                && msg.contains("never hold")
                && !msg.contains("never fire"),
            "a dead alternative is named as a dead alternative, not as the whole \
             rule being dead — a sibling branch still fires it; got: {msg}"
        );
    }

    #[test]
    fn same_titled_rules_report_their_defects_separately() {
        use crate::linkml::{
            ClassDefinition, ClassRule, EnumDefinition, PermissibleValue, RuleConditions,
            SchemaDefinition, SlotCondition, SlotDefinition,
        };
        let mut schema = SchemaDefinition::new("s");
        let mut kinds = EnumDefinition::new("Verdict");
        kinds
            .permissible_values
            .insert("approved".to_string(), PermissibleValue::new("approved"));
        schema.enums.insert("Verdict".to_string(), kinds);
        let mut verdict = SlotDefinition::new("verdict");
        verdict.range = Some("Verdict".to_string());
        schema.slots.insert("verdict".to_string(), verdict);
        let bad_rule = ClassRule {
            title: Some("verdict_gate".to_string()),
            description: None,
            preconditions: Some(RuleConditions {
                any_of: Vec::new(),
                slot_conditions: std::collections::BTreeMap::from([(
                    "verdict".to_string(),
                    SlotCondition {
                        equals_string: Some("aproved".to_string()),
                        ..Default::default()
                    },
                )]),
            }),
            postconditions: None,
        };
        let mut cls = ClassDefinition::new("Answer");
        cls.slots = vec!["verdict".into()];
        cls.rules = vec![bad_rule.clone(), bad_rule];
        schema.classes.insert("Answer".to_string(), cls);

        assert_eq!(
            impossible_rule_values(&schema).len(),
            2,
            "two copy-pasted rules sharing a title are two defects, not one"
        );
    }

    #[test]
    fn a_slot_usage_narrowed_union_is_still_linted() {
        use crate::linkml::{
            ClassDefinition, EnumDefinition, PermissibleValue, RuleConditions, SchemaDefinition,
            SlotCondition, SlotDefinition,
        };
        // The top-level slot is a union; the class narrows it to the one
        // enum through `slot_usage`. The induced view knows that, so the
        // class's rule constants are checked.
        let mut schema = SchemaDefinition::new("s");
        let mut kinds = EnumDefinition::new("Verdict");
        kinds
            .permissible_values
            .insert("approved".to_string(), PermissibleValue::new("approved"));
        schema.enums.insert("Verdict".to_string(), kinds);
        let mut verdict = SlotDefinition::new("verdict");
        let mut enum_branch = SlotDefinition::new("verdict");
        enum_branch.range = Some("Verdict".to_string());
        let mut string_branch = SlotDefinition::new("verdict");
        string_branch.range = Some("string".to_string());
        verdict.any_of = vec![enum_branch, string_branch];
        schema.slots.insert("verdict".to_string(), verdict);
        let mut cls = ClassDefinition::new("Answer");
        cls.slots = vec!["verdict".into()];
        let mut narrowed = SlotDefinition::new("verdict");
        narrowed.range = Some("Verdict".to_string());
        cls.slot_usage.insert("verdict".to_string(), narrowed);
        cls.rules = vec![crate::linkml::ClassRule {
            title: None,
            description: None,
            preconditions: Some(RuleConditions {
                any_of: Vec::new(),
                slot_conditions: std::collections::BTreeMap::from([(
                    "verdict".to_string(),
                    SlotCondition {
                        equals_string: Some("aproved".to_string()),
                        ..Default::default()
                    },
                )]),
            }),
            postconditions: None,
        }];
        schema.classes.insert("Answer".to_string(), cls);

        assert_eq!(
            impossible_rule_values(&schema).len(),
            1,
            "the class-narrowed slot is single-enum in the induced view, so its \
             typo'd constant is caught"
        );
    }

    #[test]
    fn a_rule_constant_outside_its_enums_value_space_is_reported() {
        use crate::linkml::{
            ClassDefinition, ClassRule, EnumDefinition, PermissibleValue, RuleConditions,
            SchemaDefinition, SlotCondition, SlotDefinition,
        };
        let mut schema = SchemaDefinition::new("s");
        let mut kinds = EnumDefinition::new("AnswerKind");
        kinds.permissible_values.insert(
            "closed-world-negative".to_string(),
            PermissibleValue::new("closed-world-negative"),
        );
        schema.enums.insert("AnswerKind".to_string(), kinds);
        let mut answer_kind = SlotDefinition::new("answer_kind");
        answer_kind.range = Some("AnswerKind".to_string());
        schema.slots.insert("answer_kind".to_string(), answer_kind);
        let mut status = SlotDefinition::new("status");
        status.range = Some("string".to_string());
        schema.slots.insert("status".to_string(), status);
        let equals = |slot: &str, v: &str| {
            Some(RuleConditions {
                any_of: Vec::new(),
                slot_conditions: std::collections::BTreeMap::from([(
                    slot.to_string(),
                    SlotCondition {
                        equals_string: Some(v.to_string()),
                        ..Default::default()
                    },
                )]),
            })
        };
        let mut cls = ClassDefinition::new("Answer");
        cls.slots = vec!["answer_kind".into(), "status".into()];
        cls.rules = vec![
            // Typo'd precondition constant: the rule can never fire.
            ClassRule {
                title: Some("negatives_state_absence".to_string()),
                description: None,
                preconditions: equals("answer_kind", "closed-word-negative"),
                postconditions: None,
            },
            // Valid constant: no finding.
            ClassRule {
                title: None,
                description: None,
                preconditions: equals("answer_kind", "closed-world-negative"),
                postconditions: None,
            },
            // Impossible postcondition: no record can satisfy the rule.
            ClassRule {
                title: None,
                description: None,
                preconditions: None,
                postconditions: equals("answer_kind", "open-world"),
            },
            // Non-enum slot: constants are unconstrained, no finding.
            ClassRule {
                title: None,
                description: None,
                preconditions: equals("status", "anything"),
                postconditions: None,
            },
        ];
        schema.classes.insert("Answer".to_string(), cls);

        let findings = impossible_rule_values(&schema);
        assert_eq!(
            findings.len(),
            2,
            "exactly the two out-of-space constants are reported; got: {:?}",
            findings.iter().map(|f| f.message()).collect::<Vec<_>>()
        );
        let first = findings[0].message();
        assert!(
            first.contains("negatives_state_absence")
                && first.contains("closed-word-negative")
                && first.contains("AnswerKind")
                && first.contains("never fire"),
            "a dead precondition names the rule, the constant, the enum, and the \
             consequence; got: {first}"
        );
        let second = findings[1].message();
        assert!(
            second.contains("open-world") && second.contains("satisf"),
            "an impossible postcondition states its own consequence; got: {second}"
        );

        assert!(
            should_fail_strict(true, findings.len()),
            "--strict refuses a schema whose rule can never fire"
        );
        assert!(
            !should_fail_strict(true, 0),
            "no findings, no strict failure"
        );
    }

    /// Two classes declaring same-named `attributes:` are distinct slots in
    /// LinkML but mint one property IRI in RDF — only one survives a
    /// read-back, and the emitted OWL asserts one property about both
    /// classes. The diagnostic names every definition site so an author can
    /// pick a rename, a shared top-level slot, or distinct `slot_uri`s.
    #[test]
    fn same_named_attributes_on_two_classes_are_reported() {
        let schema = parse(
            "name: s\nclasses:\n  Recipe:\n    attributes:\n      id:\n        range: string\n  Image:\n    attributes:\n      id:\n        range: string\n",
        );
        let collisions = super::colliding_slot_definitions(&schema);
        assert_eq!(
            collisions.len(),
            1,
            "one colliding name; got {collisions:?}"
        );
        let c = &collisions[0];
        assert_eq!(c.name, "id");
        assert_eq!(c.sites, vec!["class `Image`", "class `Recipe`"]);
        assert!(
            c.message().contains("one property IRI"),
            "the message should state the RDF consequence; got: {}",
            c.message()
        );
        let load = schema_load_diagnostics(&schema);
        assert!(
            load.contains(&SchemaWarning::new(
                kind::SCHEMA_PROPERTY_IRI_COLLISION,
                c.message()
            )),
            "the load reports it as a property-IRI collision; got: {load:?}"
        );
    }

    /// A top-level slot listed by several classes via `slots:` is one slot —
    /// the sharing is the point, and it must not be reported.
    #[test]
    fn a_shared_top_level_slot_is_not_a_collision() {
        let schema = parse(
            "name: s\nslots:\n  id:\n    range: string\nclasses:\n  Recipe:\n    slots: [id]\n  Image:\n    slots: [id]\n",
        );
        assert_eq!(super::colliding_slot_definitions(&schema), vec![]);
    }

    /// A class-local attribute shadowing a same-named top-level slot is two
    /// definitions at one IRI, and is reported.
    #[test]
    fn an_attribute_shadowing_a_top_level_slot_is_a_collision() {
        let schema = parse(
            "name: s\nslots:\n  id:\n    range: string\nclasses:\n  Recipe:\n    slots: [id]\n  Image:\n    attributes:\n      id:\n        range: string\n",
        );
        let collisions = super::colliding_slot_definitions(&schema);
        assert_eq!(collisions.len(), 1);
        assert_eq!(
            collisions[0].sites,
            vec!["class `Image`", "top-level `slots:`"]
        );
    }

    /// Names that differ only where LinkML's slot casing evens them out
    /// (`has owner`, `has_owner`) mint one IRI, and are reported.
    #[test]
    fn names_that_case_to_one_iri_collide() {
        let schema = parse(
            "name: s
slots:
  has owner:
    range: string
classes:
  Image:
    attributes:
      has_owner:
        range: string
",
        );
        let collisions = super::colliding_slot_definitions(&schema);
        assert_eq!(collisions.len(), 1, "{collisions:?}");
        assert_eq!(
            collisions[0].sites,
            vec![
                "class `Image` (as `has_owner`)",
                "top-level `slots:` (as `has owner`)"
            ],
            "each site names the spelling it defines"
        );
    }

    #[test]
    fn classes_and_enums_whose_names_case_to_one_iri_collide() {
        let schema = parse(
            "name: s
prefixes:
  ex: https://example.org/s/
default_prefix: ex
classes:
  status: {}
  person_record: {}
  PersonRecord: {}
enums:
  Status: {}
",
        );
        assert_eq!(
            super::colliding_element_iris(&schema),
            vec![
                CollidingElementIri {
                    iri: "https://example.org/s/PersonRecord".to_string(),
                    elements: vec![
                        (ElementKind::Class, "PersonRecord".to_string()),
                        (ElementKind::Class, "person_record".to_string()),
                    ],
                },
                CollidingElementIri {
                    iri: "https://example.org/s/Status".to_string(),
                    elements: vec![
                        (ElementKind::Class, "status".to_string()),
                        (ElementKind::Enum, "Status".to_string())
                    ],
                },
            ]
        );
    }

    /// OWL 2 DL lets an IRI name a datatype or a class, never both, and one
    /// datatype has one definition; a type named as one of LinkML's own is
    /// LinkML's, and mints nothing here.
    #[test]
    fn a_type_minting_a_class_s_or_another_type_s_iri_collides() {
        let schema = parse(
            "name: s
prefixes:
  ex: https://example.org/s/
default_prefix: ex
types:
  Punned: {typeof: double, uri: ex:Ratio}
  Code: {typeof: string, uri: ex:Code}
  Coded: {typeof: integer, uri: ex:Code}
  Tally: {typeof: integer, uri: xsd:nonNegativeInteger}
  string: {uri: xsd:string, base: str}
classes:
  Ratio: {}
  String: {}
",
        );
        let found = super::colliding_element_iris(&schema);
        assert_eq!(
            found,
            vec![
                CollidingElementIri {
                    iri: "https://example.org/s/Code".to_string(),
                    elements: vec![
                        (ElementKind::Type, "Code".to_string()),
                        (ElementKind::Type, "Coded".to_string())
                    ],
                },
                CollidingElementIri {
                    iri: "https://example.org/s/Ratio".to_string(),
                    elements: vec![
                        (ElementKind::Class, "Ratio".to_string()),
                        (ElementKind::Type, "Punned".to_string())
                    ],
                },
            ]
        );
        for collision in &found {
            assert!(
                collision.involves_type(),
                "{} involves a type",
                collision.iri
            );
            assert!(
                collision
                    .message()
                    .contains(&format!("<{}>", collision.iri)),
                "the message names the shared IRI; got: {}",
                collision.message()
            );
        }
        assert!(
            found[1]
                .message()
                .starts_with("class `Ratio` and type `Punned` mint one IRI"),
            "the message names each element by kind; got: {}",
            found[1].message()
        );
        assert!(
            found[1].message().ends_with(
                "give one of them an IRI of its own: a class a `class_uri`, an enum an \
                 `enum_uri`, a type a new name, or a type whose `uri` is outside XSD \
                 another `uri`"
            ),
            "the advice never has a type trade its XSD `uri` for its literals' sake; got: {}",
            found[1].message()
        );
        let class_and_enum = super::colliding_element_iris(&parse(
            "name: s\nprefixes:\n  ex: https://example.org/s/\ndefault_prefix: ex\n\
             classes:\n  status: {}\nenums:\n  Status: {}\n",
        ));
        assert!(
            !class_and_enum[0].involves_type(),
            "a class and an enum sharing an IRI involve no type"
        );
    }

    #[test]
    fn an_element_iri_collision_is_a_load_warning_strict_refuses() {
        let schema = parse(
            "name: s\nprefixes:\n  ex: https://example.org/s/\ndefault_prefix: ex\n\
             classes:\n  status: {}\nenums:\n  Status: {}\n",
        );
        assert_eq!(super::strict_blocking(&schema).colliding, 1);
        let load = super::schema_load_diagnostics(&schema);
        assert!(
            load.iter()
                .any(|m| m.kind == kind::SCHEMA_CLASS_IRI_COLLISION
                    && m.message.contains("<https://example.org/s/Status>")),
            "a class-IRI collision names the shared IRI; got: {load:?}"
        );
    }

    /// A slot named like a class's IRI local name (`PersonRecord` on class
    /// `person_record`) mints the class's IRI, which OWL 2 allows.
    #[test]
    fn a_slot_sharing_a_class_iri_is_not_an_element_collision() {
        let schema = parse(
            "name: s
prefixes:
  ex: https://example.org/s/
default_prefix: ex
classes:
  person_record:
    attributes:
      PersonRecord: {}
",
        );
        assert_eq!(super::colliding_element_iris(&schema), vec![]);
    }

    /// Identity is the expanded IRI, so a `slot_uri` written as a CURIE and
    /// one written as the absolute IRI it expands to are one property.
    #[test]
    fn a_slot_uri_curie_and_its_expansion_collide() {
        let schema = parse(
            "name: s\nprefixes:\n  ex: https://example.org/\nclasses:\n  Recipe:\n    attributes:\n      id:\n        slot_uri: ex:id\n  Image:\n    attributes:\n      id:\n        slot_uri: https://example.org/id\n",
        );
        let collisions = super::colliding_slot_definitions(&schema);
        assert_eq!(collisions.len(), 1, "{collisions:?}");
        assert_eq!(collisions[0].sites, vec!["class `Image`", "class `Recipe`"]);
    }

    /// Distinct explicit `slot_uri`s mint distinct IRIs, so same-named
    /// definitions with their own URIs do not collide.
    #[test]
    fn distinct_slot_uris_do_not_collide() {
        let schema = parse(
            "name: s\nprefixes:\n  ex: https://example.org/\nclasses:\n  Recipe:\n    attributes:\n      id:\n        slot_uri: ex:recipeId\n        range: string\n  Image:\n    attributes:\n      id:\n        range: string\n",
        );
        assert_eq!(super::colliding_slot_definitions(&schema), vec![]);
    }

    /// A schema sharing one `id` slot across its classes; `body` holds the
    /// `slots:` and `classes:` sections.
    fn parse_shared(body: &str) -> SchemaDefinition {
        parse(&format!(
            "id: https://example.org/t\nname: t\ndefault_range: string\n{body}"
        ))
    }

    fn scoped_id_conflict(identifier_at: &str, key_at: &str) -> IdentifierKeyConflict {
        IdentifierKeyConflict {
            class: "Scoped".into(),
            slot: "id".into(),
            identifier_at: vec![identifier_at.into()],
            key_at: vec![key_at.into()],
        }
    }

    /// The scoping split spelled the way LinkML's loader accepts it: the
    /// shared `id` carries neither flag and each class sets exactly one.
    /// `conformance/probe_key_scoping.py` loads all three.
    const NEUTRAL_SPELLINGS: [(&str, &str); 3] = [
        (
            "per class",
            "slots:\n  id: {required: true}\nclasses:\n  \
             Shared:\n    slots: [id]\n    slot_usage:\n      id: {identifier: true}\n  \
             Scoped:\n    slots: [id]\n    slot_usage:\n      id: {key: true}\n",
        ),
        (
            "abstract parent",
            "slots:\n  id: {required: true}\nclasses:\n  \
             Entity:\n    abstract: true\n    slots: [id]\n    slot_usage:\n      id: {identifier: true}\n  \
             ScopedRecord:\n    abstract: true\n    slots: [id]\n    slot_usage:\n      id: {key: true}\n  \
             Shared:\n    is_a: Entity\n  Scoped:\n    is_a: ScopedRecord\n",
        ),
        (
            "mixin",
            "slots:\n  id: {required: true}\nclasses:\n  \
             Identified:\n    mixin: true\n    slots: [id]\n    slot_usage:\n      id: {identifier: true}\n  \
             Keyed:\n    mixin: true\n    slots: [id]\n    slot_usage:\n      id: {key: true}\n  \
             Shared:\n    mixins: [Identified]\n  Scoped:\n    mixins: [Keyed]\n",
        ),
    ];

    #[test]
    fn a_key_narrowing_a_shared_identifier_conflicts_naming_both_sites() {
        let schema = parse_shared(
            "slots:\n  id: {identifier: true}\nclasses:\n  \
             Shared:\n    slots: [id]\n  \
             Scoped:\n    slots: [id]\n    slot_usage:\n      id: {key: true}\n",
        );
        assert_eq!(
            identifier_key_conflicts(&schema),
            vec![scoped_id_conflict(
                "top-level `slots:`",
                "slot_usage in class `Scoped`",
            )]
        );
    }

    /// A subclass inheriting the conflict is fixed by fixing its parent,
    /// so only the class where the second flag arrives is reported.
    #[test]
    fn a_child_narrowing_its_parents_identifier_conflicts_at_the_child_only() {
        let schema = parse_shared(
            "slots:\n  id: {required: true}\nclasses:\n  \
             Entity:\n    abstract: true\n    slots: [id]\n    slot_usage:\n      id: {identifier: true}\n  \
             Scoped:\n    is_a: Entity\n    slot_usage:\n      id: {key: true}\n  \
             Narrower:\n    is_a: Scoped\n",
        );
        assert_eq!(
            identifier_key_conflicts(&schema),
            vec![scoped_id_conflict(
                "slot_usage in class `Entity`",
                "slot_usage in class `Scoped`",
            )]
        );
    }

    /// LinkML's `SchemaView` folds in the mixin's `key` beside the `is_a`
    /// parent's `identifier`.
    #[test]
    fn a_mixin_key_beside_an_inherited_identifier_conflicts() {
        let schema = parse_shared(
            "slots:\n  id: {required: true}\nclasses:\n  \
             Entity:\n    abstract: true\n    slots: [id]\n    slot_usage:\n      id: {identifier: true}\n  \
             Keyed:\n    mixin: true\n    slots: [id]\n    slot_usage:\n      id: {key: true}\n  \
             Scoped:\n    is_a: Entity\n    mixins: [Keyed]\n",
        );
        assert_eq!(
            identifier_key_conflicts(&schema),
            vec![scoped_id_conflict(
                "slot_usage in class `Entity`",
                "slot_usage in class `Keyed`",
            )]
        );
    }

    #[test]
    fn a_slot_declaring_both_flags_at_once_conflicts() {
        let schema = parse_shared(
            "slots:\n  id: {identifier: true, key: true}\nclasses:\n  \
             Scoped:\n    slots: [id]\n",
        );
        assert_eq!(
            identifier_key_conflicts(&schema),
            vec![scoped_id_conflict(
                "top-level `slots:`",
                "top-level `slots:`",
            )]
        );
    }

    /// A mixin carrying the conflict is fixed in the mixin, so the classes
    /// mixing it in are not reported again.
    #[test]
    fn a_conflicting_mixin_is_reported_once_not_per_class_mixing_it_in() {
        let schema = parse_shared(
            "slots:\n  id: {identifier: true}\nclasses:\n  \
             Keyed:\n    mixin: true\n    slots: [id]\n    slot_usage:\n      id: {key: true}\n  \
             A:\n    mixins: [Keyed]\n  B:\n    mixins: [Keyed]\n",
        );
        let classes: Vec<String> = identifier_key_conflicts(&schema)
            .into_iter()
            .map(|c| c.class)
            .collect();
        assert_eq!(classes, vec!["Keyed".to_string()]);
    }

    /// LinkML and panschema both take an attribute redeclaring the slot as
    /// a fresh base, so the parent's top-level `identifier` does not reach it.
    #[test]
    fn an_attribute_redeclaring_the_slot_drops_the_inherited_identifier() {
        let schema = parse_shared(
            "slots:\n  id: {identifier: true}\nclasses:\n  \
             Entity:\n    slots: [id]\n  \
             Scoped:\n    is_a: Entity\n    attributes:\n      id: {key: true}\n",
        );
        assert_eq!(identifier_key_conflicts(&schema), vec![]);
    }

    /// The attribute replaces only the top-level base: LinkML still applies
    /// every ancestor's `slot_usage` over it.
    #[test]
    fn an_ancestors_slot_usage_identifier_reaches_a_redeclaring_attribute() {
        let schema = parse_shared(
            "slots:\n  id: {required: true}\nclasses:\n  \
             Entity:\n    slots: [id]\n    slot_usage:\n      id: {identifier: true}\n  \
             Scoped:\n    is_a: Entity\n    attributes:\n      id: {key: true}\n",
        );
        assert_eq!(
            identifier_key_conflicts(&schema),
            vec![scoped_id_conflict(
                "slot_usage in class `Entity`",
                "attribute in class `Scoped`",
            )]
        );
    }

    #[test]
    fn one_flag_per_class_on_a_neutral_slot_is_no_conflict() {
        for (spelling, body) in NEUTRAL_SPELLINGS {
            let schema = parse_shared(body);
            assert_eq!(
                identifier_key_conflicts(&schema),
                vec![],
                "the {spelling} spelling"
            );
        }
    }

    #[test]
    fn the_neutral_spellings_keep_one_class_global_and_scope_the_other() {
        for (spelling, body) in NEUTRAL_SPELLINGS {
            let schema = parse_shared(body);
            let flags = |class: &str| {
                let slots =
                    crate::linkml_resolve::resolve_effective_slots(&schema.classes[class], &schema);
                let (_, id) = crate::linkml_resolve::record_id_slot(&slots)
                    .unwrap_or_else(|| panic!("{class} has an id slot ({spelling})"));
                (id.identifier, id.key)
            };
            assert_eq!(flags("Shared"), (true, false), "Shared, {spelling}");
            assert_eq!(flags("Scoped"), (false, true), "Scoped, {spelling}");
        }
    }

    use super::*;
    use crate::linkml_resolve::ElementKind;

    fn parse(yaml: &str) -> SchemaDefinition {
        serde_norway::from_str(yaml).expect("parse schema")
    }

    // Fabricated key — never a real LinkML key — so these mechanism
    // tests stay valid regardless of which real keys are modeled or added
    // to the ignore-list over time.
    const UNKNOWN_KEY: &str = "panschema_test_unmodeled_key";

    #[test]
    fn warns_on_any_unmodeled_key_by_default() {
        // The guard's whole point: an unmodeled key we never enumerated is
        // reported anyway (empty ignore-list ⇒ warn).
        let schema = parse(&format!("name: s\nclasses:\n  C:\n    {UNKNOWN_KEY}: []\n"));
        assert_eq!(
            scan(&schema, &[]),
            vec![UnmodeledConstruct {
                on: Definition::Class,
                name: "C".to_string(),
                construct: UNKNOWN_KEY.to_string(),
            }]
        );
    }

    #[test]
    fn silences_a_key_on_the_ignore_list() {
        let schema = parse(&format!("name: s\nclasses:\n  C:\n    {UNKNOWN_KEY}: []\n"));
        assert!(scan(&schema, &[UNKNOWN_KEY]).is_empty());
    }

    #[test]
    fn public_fn_reports_unmodeled_keys_through_the_real_ignore_list() {
        // Pins the public entry point (real, empty ignore-list) to
        // actually scan and report — not return nothing.
        let schema = parse(&format!("name: s\nclasses:\n  C:\n    {UNKNOWN_KEY}: []\n"));
        let found = unmodeled_class_constructs(&schema);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].construct, UNKNOWN_KEY);
        assert_eq!(found[0].name, "C");
    }

    #[test]
    fn a_type_s_unmodeled_key_is_reported_and_its_bounds_and_mappings_are_not() {
        let schema = parse(
            "name: s\ntypes:\n  Small:\n    typeof: integer\n    minimum_value: 1\n    \
             maximum_value: 10\n    exact_mappings: [schema:Integer]\n    \
             close_mappings: [schema:Number]\n    related_mappings: [schema:Quantity]\n    \
             narrow_mappings: [schema:Count]\n    broad_mappings: [schema:Value]\n    repr: int\n",
        );
        assert_eq!(
            unmodeled_type_constructs(&schema),
            vec![UnmodeledConstruct {
                on: Definition::Type,
                name: "Small".to_string(),
                construct: "repr".to_string(),
            }]
        );
        let msgs = schema_load_diagnostics(&schema);
        assert_eq!(
            msgs.iter()
                .filter(|m| m.kind == kind::SCHEMA_UNMODELED_CONSTRUCT)
                .map(|m| m.message.as_str())
                .collect::<Vec<_>>(),
            ["`repr` on type `Small` is parsed but not modeled; it will not render or emit"]
        );
    }

    #[test]
    fn a_type_with_no_base_linkml_knows_is_reported() {
        let schema = parse(
            "name: s\nprefixes:\n  ex: https://example.org/s/\ntypes:\n  \
             Uriless: {uri: 'xsd:integer'}\n  Odd: {uri: 'ex:Odd', base: Nonsense}\n  \
             Counted: {uri: 'ex:Counted', base: int}\n  Derived: {typeof: Uriless}\n  \
             DerivedOdd: {typeof: integer, base: Nonsense}\n  \
             Flag: {uri: 'ex:Flag', base: bool}\n  Ident: {uri: 'ex:Ident', base: Identifier}\n  \
             string: {uri: 'xsd:string'}\n",
        );
        let found = types_without_base(&schema);
        assert_eq!(
            found,
            [
                TypeWithoutBase {
                    name: "DerivedOdd".to_string(),
                    base: Some("Nonsense".to_string()),
                },
                TypeWithoutBase {
                    name: "Odd".to_string(),
                    base: Some("Nonsense".to_string()),
                },
                TypeWithoutBase {
                    name: "Uriless".to_string(),
                    base: None,
                },
            ],
            "a type stating a base LinkML does not know, and a root type stating none; \
             never one of LinkML's own type names"
        );
        assert!(
            found[1].message().contains("`base: Nonsense`")
                && found[2].message().contains("neither `typeof` nor `base`"),
            "each message says what the type declares: {:?}",
            found
                .iter()
                .map(TypeWithoutBase::message)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            schema_load_diagnostics(&schema)
                .iter()
                .filter(|m| m.kind == kind::SCHEMA_TYPE_WITHOUT_BASE)
                .count(),
            3,
            "each is a load warning"
        );
        assert_eq!(
            strict_blocking(&schema).baseless,
            3,
            "--strict refuses each"
        );
    }

    #[test]
    fn a_mixin_flag_is_modeled_and_draws_no_warning() {
        let schema = parse("name: s\nclasses:\n  Stamped:\n    mixin: true\n");
        assert_eq!(unmodeled_class_constructs(&schema), vec![]);
    }

    #[test]
    fn schema_load_diagnostics_reports_unmodeled_and_unresolved_unique_keys() {
        // The shared load path collects the format-independent schema
        // diagnostics — an unmodeled construct and a `unique_key` naming a slot
        // the class lacks — so `serve` and `publish` surface them just like
        // `generate`, instead of only `generate` warning.
        let schema = parse(&format!(
            "name: s\nclasses:\n  C:\n    {UNKNOWN_KEY}: []\n  Keyed:\n    unique_keys:\n      k:\n        unique_key_slots: [missing]\n"
        ));
        let msgs = schema_load_diagnostics(&schema);
        assert!(
            msgs.iter()
                .any(|m| m.kind == kind::SCHEMA_UNMODELED_CONSTRUCT
                    && m.message.contains(UNKNOWN_KEY)),
            "expected an unmodeled-construct message; got: {msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| m.kind == kind::SCHEMA_UNIQUE_KEY_NAMES_NO_SLOT
                    && m.message.contains("missing")),
            "expected an unresolved unique-key-slot message; got: {msgs:?}"
        );
    }

    #[test]
    fn a_slot_usage_is_a_naming_no_slot_is_dangling() {
        // The subset claim a `slot_usage` override states dies silently if
        // its parent is a typo — the override merge just carries the bad
        // name, the validator's gate never matches it, and nothing else
        // looks. The dangling pass is where it must surface.
        let schema = parse(
            "name: s\nslots:\n  citations: {}\nclasses:\n  C:\n    slots: [citations]\n    \
             slot_usage:\n      citations:\n        is_a: anchros\n",
        );
        let msgs: Vec<String> = dangling_references(&schema)
            .iter()
            .map(|d| d.message())
            .collect();
        assert!(
            msgs.iter()
                .any(|m| m.contains("citations") && m.contains("anchros") && m.contains("`C`")),
            "the typo'd slot_usage parent must be flagged with its class; got: {msgs:?}"
        );
    }

    #[test]
    fn a_class_using_the_child_without_the_parent_is_flagged() {
        // The subset can only be checked where both slots are usable; a
        // class carrying just the child gets a warning naming all three,
        // and a class carrying both stays silent.
        let schema = parse(
            "name: s\nslots:\n  anchors: {}\n  citations:\n    is_a: anchors\n\
             classes:\n  Partial:\n    slots: [citations]\n  Full:\n    slots: [anchors, citations]\n",
        );
        let found = unchecked_specializations(&schema);
        assert_eq!(
            found.len(),
            1,
            "only the class missing the parent is flagged; got: {found:?}"
        );
        assert_eq!(found[0].class, "Partial");
        assert_eq!(found[0].child, "citations");
        assert_eq!(found[0].parent, "anchors");
        assert_eq!(
            found[0].message(),
            "class `Partial` uses slot `citations`, which specializes `anchors`, without \
             the parent slot — the subset is not validated for its records"
        );
        let load = schema_load_diagnostics(&schema);
        assert!(
            load.contains(&SchemaWarning::new(
                kind::SCHEMA_SPECIALIZATION_WITHOUT_PARENT,
                found[0].message()
            )),
            "the load reports it as a specialization without its parent; got: {load:?}"
        );
    }

    #[test]
    fn a_dangling_parent_is_not_double_reported_as_unchecked() {
        // A typo'd parent resolves nowhere: that is the dangling-reference
        // report's finding, and the unchecked-specialization pass stays
        // quiet rather than stacking a second warning on the same typo.
        let schema = parse(
            "name: s\nslots:\n  citations:\n    is_a: no_such\nclasses:\n  C:\n    slots: [citations]\n",
        );
        assert!(unchecked_specializations(&schema).is_empty());
    }

    #[test]
    fn a_slot_is_a_naming_no_slot_is_dangling() {
        // A slot-level `is_a` that names no slot states a subset relation
        // against nothing — no subPropertyOf is emitted and no containment
        // is checked, so the typo must be reported, not swallowed.
        let schema = parse("name: s\nslots:\n  child:\n    is_a: no_such_slot\n");
        let msgs: Vec<String> = dangling_references(&schema)
            .iter()
            .map(|d| d.message())
            .collect();
        assert!(
            msgs.iter().any(|m| m
                == "slot `child` specializes `no_such_slot`, which names no slot the schema defines"),
            "the unresolvable slot is_a must be flagged with its own phrasing; got: {msgs:?}"
        );
    }

    #[test]
    fn an_unresolvable_default_range_is_flagged_at_its_source() {
        // A typo'd `default_range` would otherwise fail silently — it types
        // nothing, and a schema with no rangeless slot shows no symptom at
        // all. One warning names the schema-level root cause.
        let schema = parse("name: s\ndefault_range: strng\nclasses:\n  Order: {}\n");
        let msgs: Vec<String> = dangling_references(&schema)
            .iter()
            .map(|d| d.message())
            .collect();
        assert!(
            msgs.iter()
                .any(|m| m.contains("default_range") && m.contains("strng")),
            "the unresolvable default must be flagged; got: {msgs:?}"
        );
    }

    #[test]
    fn dangling_references_flags_a_range_naming_a_missing_class() {
        // A slot range that names no class, enum, type, or built-in primitive
        // is a dangling reference — one clear warning, instead of each writer
        // silently degrading (graph drops the edge, RDF/SHACL fabricate an IRI).
        let schema = parse(
            "name: s\nclasses:\n  Order:\n    slots: [ships_to]\nslots:\n  ships_to:\n    range: Warehouse\n",
        );
        let msgs: Vec<String> = dangling_references(&schema)
            .iter()
            .map(|d| d.message())
            .collect();
        assert!(
            msgs.iter()
                .any(|m| m.contains("ships_to") && m.contains("Warehouse")),
            "expected a dangling-range warning naming `ships_to` -> `Warehouse`; got: {msgs:?}"
        );
    }

    #[test]
    fn dangling_references_accepts_builtin_primitive_ranges() {
        // A valid LinkML primitive range must NOT be flagged — the whole point
        // is to catch typo'd class names, not every non-class range.
        let schema = parse(
            "name: s\nclasses:\n  Order:\n    slots: [code]\nslots:\n  code:\n    range: string\n",
        );
        assert!(
            dangling_references(&schema).is_empty(),
            "a built-in primitive range must not be reported as dangling"
        );
    }

    #[test]
    fn dangling_references_flags_every_reference_kind_with_its_own_message() {
        // Each of the four reference kinds is reported, and each message names
        // its kind — a range, an is_a parent, a mixin, and an inverse that all
        // resolve to nothing.
        let schema = parse(
            "name: s\nclasses:\n  Bad:\n    is_a: MissingParent\n    mixins: [MissingMixin]\nslots:\n  r:\n    range: NoSuchClass\n  inv:\n    inverse: no_such_slot\n",
        );
        let refs = dangling_references(&schema);
        let found: std::collections::BTreeSet<(&str, &str)> =
            refs.iter().map(|d| (d.kind, d.name.as_str())).collect();
        assert_eq!(
            found,
            std::collections::BTreeSet::from([
                ("range", "NoSuchClass"),
                ("is_a", "MissingParent"),
                ("mixin", "MissingMixin"),
                ("inverse", "no_such_slot"),
            ])
        );
        // Each message names its kind by the verb readers see and the name
        // they can search for.
        for reference in &refs {
            let verb = match reference.kind {
                "range" => "has range",
                "is_a" => "has parent",
                "mixin" => "mixes in",
                "inverse" => "has inverse",
                other => panic!("unexpected kind {other}"),
            };
            let message = reference.message();
            assert!(
                message.contains(verb) && message.contains(&reference.name),
                "the {} message should read `{verb}` and name `{}`; got: {message}",
                reference.kind,
                reference.name
            );
        }
    }

    #[test]
    fn dangling_references_accepts_all_resolving_reference_kinds() {
        // Every reference resolves — is_a/mixin to a class, a range to a class,
        // an enum, a `types:` entry, and a built-in, and an inverse to a known
        // slot — so nothing is flagged. Pins each resolution branch.
        let schema = parse(
            "name: s\nenums:\n  Color: {}\ntypes:\n  MyStr: {}\nclasses:\n  Base: {}\n  Sub:\n    is_a: Base\n    mixins: [Base]\nslots:\n  to_class:\n    range: Base\n  to_enum:\n    range: Color\n  to_type:\n    range: MyStr\n  to_builtin:\n    range: string\n  fwd:\n    inverse: bwd\n  bwd: {}\n",
        );
        assert!(
            dangling_references(&schema).is_empty(),
            "all references resolve, so none should be flagged; got: {:?}",
            dangling_references(&schema)
        );
    }

    #[test]
    fn message_names_the_construct_and_class() {
        let msg = UnmodeledConstruct {
            on: Definition::Class,
            name: "Deployment".to_string(),
            construct: "rules".to_string(),
        }
        .message();
        assert!(
            msg.contains("rules") && msg.contains("Deployment"),
            "message must name the construct and class; got: {msg}"
        );
    }

    #[test]
    fn strict_fails_only_when_strict_and_findings_present() {
        // Not strict ⇒ never fail, whatever is present.
        assert!(!should_fail_strict(false, 2));
        // Strict + nothing blocking ⇒ ok.
        assert!(!should_fail_strict(true, 0));
        // Strict + any blocking finding ⇒ fail.
        assert!(should_fail_strict(true, 1), "strict + one finding ⇒ fail");
    }

    /// An annotation whose body carried nested annotations is reported
    /// at load with its site and tag, through the same diagnostics feed
    /// the other silent-drop warnings use; a class attribute's site
    /// names both the slot and its class, and a `slot_usage` entry's
    /// names the slot and the class narrowing it.
    #[test]
    fn nested_annotation_machinery_is_reported_at_load_with_its_site() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nslots:\n  s1:\n    annotations:\n      \
             note:\n        value: hello\n        annotations:\n          provenance: curated\n\
             classes:\n  C:\n    attributes:\n      a1:\n        annotations:\n          \
             marked:\n            value: x\n            extensions:\n              e: 1\n    \
             slot_usage:\n      s1:\n        annotations:\n          narrowed:\n            \
             value: y\n            annotations:\n              p: c\n",
        );
        let findings = unmodeled_annotation_nesting(&schema);
        assert_eq!(
            findings
                .iter()
                .map(|f| (f.site.as_str(), f.tag.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("slot `a1` (class `C`)", "marked"),
                ("slot `s1` (slot_usage in class `C`)", "narrowed"),
                ("slot `s1`", "note"),
            ],
            "each nested-annotation site is reported once, slot_usage included"
        );
        let messages = schema_load_diagnostics(&schema);
        assert!(
            messages
                .iter()
                .any(|m| m.kind == kind::SCHEMA_UNMODELED_ANNOTATION_NESTING
                    && m.message.contains("`note`")
                    && m.message.contains("slot `s1`")
                    && m.message.contains("dropped")),
            "the load diagnostics carry the warning; got: {messages:?}"
        );
    }

    /// A `panschema:*` tag carrying a non-string value is reported at
    /// load: the tool ignores it and falls back, and the fallback — a
    /// raw name for a label, a vanished individual assertion — must
    /// never be silent.
    #[test]
    fn an_opaque_panschema_tag_is_reported_at_load() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  C:\n    annotations:\n      \
             panschema:label:\n        value:\n          en: Human\n      \
             other:tool:\n        value:\n          a: b\n",
        );
        let findings = opaque_panschema_annotations(&schema);
        assert_eq!(
            findings
                .iter()
                .map(|f| (f.site.as_str(), f.tag.as_str()))
                .collect::<Vec<_>>(),
            vec![("class `C`", "panschema:label")],
            "only the tool's own namespace is policed; other tools' structured values are theirs"
        );
        let messages = schema_load_diagnostics(&schema);
        assert!(
            messages
                .iter()
                .any(|m| m.kind == kind::SCHEMA_UNKNOWN_PANSCHEMA_ANNOTATION
                    && m.message.contains("`panschema:label`")
                    && m.message.contains("ignores")),
            "the load diagnostics carry the warning; got: {messages:?}"
        );
    }

    /// A slot with no `range:` that no `default_range` covered means each
    /// output makes its own choice about what untyped means; the diagnostic
    /// names the slot and its site so the author decides instead.
    #[test]
    fn a_rangeless_slot_with_no_default_range_is_reported_with_its_site() {
        let schema = parse(
            "name: s\nslots:\n  note: {}\nclasses:\n  Event:\n    attributes:\n      label: {}\n",
        );
        let found = super::untyped_slots(&schema);
        assert_eq!(
            found,
            vec![
                UntypedSlot {
                    name: "label".to_string(),
                    site: "class `Event`".to_string(),
                },
                UntypedSlot {
                    name: "note".to_string(),
                    site: "top-level `slots:`".to_string(),
                },
            ],
            "both definition sites are named"
        );
        assert!(
            found[0]
                .message()
                .contains("JSON Schema types it as `string`"),
            "the message states how the outputs disagree; got: {}",
            found[0].message()
        );
        assert!(
            schema_load_diagnostics(&schema)
                .iter()
                .any(|m| m.kind == kind::SCHEMA_UNTYPED_SLOT && m.message.contains("slot `note`")),
            "the shared load path surfaces it for every command"
        );
    }

    /// The reporting condition is the loader's own fill predicate:
    /// a slot the materialization would fill is clean once load runs, and a
    /// slot it deliberately skips is not "untyped".
    #[test]
    fn untyped_slot_reporting_mirrors_default_range_materialization() {
        let mut schema = parse(
            "name: s\ndefault_range: string\nslots:\n  note: {}\nclasses:\n  Event:\n    attributes:\n      label: {}\n",
        );
        crate::linkml_resolve::materialize_default_range(&mut schema);
        assert_eq!(
            super::untyped_slots(&schema),
            vec![],
            "a declared default_range covers every rangeless slot at load"
        );

        let schema = parse(
            "name: s\nslots:\n  typed: {range: string}\n  union:\n    any_of:\n      - range: string\n      - range: integer\n  voided: {maximum_cardinality: 0}\n",
        );
        assert_eq!(
            super::untyped_slots(&schema),
            vec![],
            "an explicit range, a range-carrying any_of, and a voided slot are all typed enough"
        );
    }

    /// A top-level slot every consumer ranges through `slot_usage` is fully
    /// typed in every output, so reporting it (and failing `--strict` on
    /// it) would punish an ordinary LinkML pattern.
    #[test]
    fn a_slot_ranged_by_every_use_via_slot_usage_is_not_untyped() {
        let schema = parse(
            "name: s\nslots:\n  note: {}\nclasses:\n  Event:\n    name: Event\n    slots: [note]\n    slot_usage:\n      note: {range: string}\n",
        );
        assert_eq!(
            super::untyped_slots(&schema),
            vec![],
            "the resolved view carries the slot_usage range"
        );
    }

    /// A slot a class introduces only through `slot_usage` never passes
    /// through `default_range` materialization, so it is exactly the
    /// ambiguity this diagnostic exists to surface.
    #[test]
    fn a_slot_introduced_only_via_slot_usage_is_reported() {
        let schema = parse(
            "name: s\nclasses:\n  Event:\n    name: Event\n    slot_usage:\n      label: {required: true}\n",
        );
        assert_eq!(
            super::untyped_slots(&schema),
            vec![UntypedSlot {
                name: "label".to_string(),
                site: "class `Event`".to_string(),
            }],
        );
    }

    /// An `any_of` whose branches carry only facets constrains values it
    /// never types — as untyped as a bare rangeless slot, and reported the
    /// same. The loader agrees: a declared `default_range` fills it.
    #[test]
    fn a_facet_only_any_of_is_untyped_and_a_default_fills_it() {
        let schema = parse(
            "name: s\nslots:\n  u:\n    any_of:\n      - pattern: '^a'\n      - pattern: '^b'\n",
        );
        assert_eq!(
            super::untyped_slots(&schema),
            vec![UntypedSlot {
                name: "u".to_string(),
                site: "top-level `slots:`".to_string(),
            }],
        );

        let mut schema = parse(
            "name: s\ndefault_range: string\nslots:\n  u:\n    any_of:\n      - pattern: '^a'\n      - pattern: '^b'\n",
        );
        crate::linkml_resolve::materialize_default_range(&mut schema);
        assert_eq!(
            schema.slots.get("u").and_then(|s| s.range.as_deref()),
            Some("string"),
            "the default types the slot; the branches keep constraining values"
        );
        assert_eq!(super::untyped_slots(&schema), vec![]);
    }

    #[test]
    fn classes_with_unprojected_constructs_covers_rules_and_unique_keys() {
        let schema = parse(
            "name: s\nclasses:\n  Deployment:\n    rules:\n      - description: d\n  Offering:\n    unique_keys:\n      k:\n        unique_key_slots: [x]\n  Bare:\n    description: neither\n",
        );
        let mut found = classes_with_unprojected_constructs(&schema, "ttl");
        found.sort_by(|a, b| (a.class.as_str(), a.construct).cmp(&(b.class.as_str(), b.construct)));
        assert_eq!(
            found,
            vec![
                UnprojectedConstruct {
                    class: "Deployment".to_string(),
                    construct: "rules",
                },
                UnprojectedConstruct {
                    class: "Offering".to_string(),
                    construct: "unique_keys",
                },
            ]
        );
        assert_eq!(
            found[0].message("ttl"),
            "class `Deployment` declares `rules`, which panschema does not emit to the `ttl` \
             format — the `shacl` format carries them as shapes",
            "the rules warning names the projection that carries the constraint"
        );
        assert_eq!(
            found[1].message("ttl"),
            "class `Offering` declares `unique_keys`, which panschema does not emit to the \
             `ttl` format",
            "the shapes pointer belongs to `rules` alone"
        );
    }

    #[test]
    fn postgres_projects_both_rules_and_unique_keys_so_neither_is_flagged() {
        // The Postgres writer emits both `unique_keys` (UNIQUE) and `rules`
        // (conditional CHECK), so it must not warn that either won't appear.
        // The partial cases — an unresolvable unique-key slot, a rule that
        // can't become a CHECK — are surfaced by their own per-construct
        // diagnostics, not this blanket one.
        let schema = parse(
            "name: s\nclasses:\n  Deployment:\n    rules:\n      - description: d\n  Offering:\n    unique_keys:\n      k:\n        unique_key_slots: [x]\n",
        );
        assert!(
            classes_with_unprojected_constructs(&schema, "postgres").is_empty(),
            "postgres projects both constructs; got: {:?}",
            classes_with_unprojected_constructs(&schema, "postgres")
        );
    }

    #[test]
    fn shacl_projects_rules_so_only_unique_keys_is_flagged() {
        // The SHACL writer emits `rules` as conditional shapes, so it must
        // not warn they won't appear — but it has no `unique_keys`
        // projection yet (SHACL Core has no cross-instance uniqueness), so
        // that one still warns.
        let schema = parse(
            "name: s\nclasses:\n  Deployment:\n    rules:\n      - description: d\n  Offering:\n    unique_keys:\n      k:\n        unique_key_slots: [x]\n",
        );
        let found = classes_with_unprojected_constructs(&schema, "shacl");
        assert_eq!(
            found,
            vec![UnprojectedConstruct {
                class: "Offering".to_string(),
                construct: "unique_keys",
            }],
            "shacl must flag unique_keys but not rules; got: {found:?}"
        );
    }

    #[test]
    fn classes_with_unprojected_constructs_empty_for_html() {
        // HTML is the one writer that fully projects both constructs
        // today — case-insensitively, matching the CLI's format matching.
        let schema =
            parse("name: s\nclasses:\n  Deployment:\n    rules:\n      - description: d\n");
        assert!(classes_with_unprojected_constructs(&schema, "html").is_empty());
        assert!(classes_with_unprojected_constructs(&schema, "HTML").is_empty());
    }

    #[test]
    fn classes_with_unprojected_constructs_empty_when_neither_present() {
        let schema = parse("name: s\nclasses:\n  Bare:\n    description: x\n");
        assert!(classes_with_unprojected_constructs(&schema, "rust").is_empty());
    }

    #[test]
    fn unprojected_construct_message_names_the_requested_format() {
        // An earlier version of this message hardcoded "RDF/OWL" even for
        // `--format rust`. The format argument must flow through into the
        // message verbatim.
        let msg = UnprojectedConstruct {
            class: "Deployment".to_string(),
            construct: "rules",
        }
        .message("rust");
        assert!(
            msg.contains("rust") && msg.contains("Deployment") && msg.contains("rules"),
            "message must name the requested format, class, and construct; got: {msg}"
        );
        assert!(
            !msg.contains("RDF/OWL"),
            "message must not hardcode a format the caller didn't request; got: {msg}"
        );
    }

    // The resolver keys cycle-detection on `ClassDefinition.name`, which the
    // YAML reader backfills from the map key before any diagnostic runs;
    // these tests build classes with names already set to match that
    // precondition (the raw `parse` helper skips backfill).
    use crate::linkml::{ClassDefinition, SlotDefinition, UniqueKey};

    fn class_with_attr(name: &str, attr: &str) -> ClassDefinition {
        let mut c = ClassDefinition::new(name);
        c.attributes
            .insert(attr.to_string(), SlotDefinition::new(attr));
        c
    }

    #[test]
    fn unresolved_unique_key_slots_flags_a_slot_the_class_lacks() {
        // `offered_by` is a real attribute; `ghost` is not — only the
        // latter is flagged, and it names the class, key, and slot.
        let mut schema = SchemaDefinition::new("s");
        let mut offering = class_with_attr("Offering", "offered_by");
        offering.unique_keys.insert(
            "k".to_string(),
            UniqueKey {
                unique_key_slots: vec!["offered_by".to_string(), "ghost".to_string()],
                description: None,
            },
        );
        schema.classes.insert("Offering".to_string(), offering);
        assert_eq!(
            unresolved_unique_key_slots(&schema),
            vec![UnresolvedKeySlot {
                class: "Offering".to_string(),
                key: "k".to_string(),
                slot: "ghost".to_string(),
            }]
        );
    }

    #[test]
    fn unresolved_unique_key_slots_resolves_inherited_slots() {
        // A key slot defined on an `is_a` parent is in the effective set,
        // so it does not warn.
        let mut schema = SchemaDefinition::new("s");
        schema
            .classes
            .insert("Base".to_string(), class_with_attr("Base", "name"));
        let mut sub = ClassDefinition::new("Sub");
        sub.is_a = Some("Base".to_string());
        sub.unique_keys.insert(
            "k".to_string(),
            UniqueKey {
                unique_key_slots: vec!["name".to_string()],
                description: None,
            },
        );
        schema.classes.insert("Sub".to_string(), sub);
        assert!(
            unresolved_unique_key_slots(&schema).is_empty(),
            "an inherited slot must resolve"
        );
    }

    #[test]
    fn unresolved_unique_key_slots_message_names_class_key_slot() {
        let msg = UnresolvedKeySlot {
            class: "Offering".to_string(),
            key: "k".to_string(),
            slot: "ghost".to_string(),
        }
        .message();
        assert!(
            msg.contains("Offering") && msg.contains("`k`") && msg.contains("ghost"),
            "message must name class, key, and slot; got: {msg}"
        );
    }

    #[test]
    fn silent_on_modeled_keys() {
        // Modeled keys map to named fields and never reach the `unmodeled`
        // catch-all, so they never warn — independent of the (currently
        // empty) ignore-list.
        let schema = parse(
            "name: s\nclasses:\n  C:\n    description: d\n    abstract: true\n    mixins: [M]\n",
        );
        assert!(
            unmodeled_class_constructs(&schema).is_empty(),
            "modeled keys must not warn"
        );
    }

    fn instance(id: &str, refs: &[(&str, &str)]) -> crate::instances::Instance {
        crate::instances::Instance {
            id: id.to_string(),
            iri: None,
            uri_unresolved: false,
            label: id.to_string(),
            description: None,
            types: Vec::new(),
            literals: Vec::new(),
            references: refs
                .iter()
                .map(|(property, target)| crate::instances::Reference {
                    external: false,
                    property: property.to_string(),
                    target: target.to_string(),
                })
                .collect(),
            slot_values: Vec::new(),
            scope: None,
            anonymous: false,
        }
    }

    #[test]
    fn dangling_instance_reference_is_reported_with_referrer_property_and_target() {
        // `wineB` listed before `wineA` so the reported order pins the sort.
        let set = crate::instances::InstanceSet {
            instances: vec![
                instance("wineB", &[("produced_by", "ghostTwo")]),
                instance("wineA", &[("produced_by", "ghostOne")]),
                instance("realWinery", &[]),
            ],
            ..Default::default()
        };
        let danglers = dangling_instance_references(&set);
        assert_eq!(danglers.len(), 2, "two references resolve to no instance");
        // Deterministic: sorted by referrer id, then property, then target.
        assert_eq!(danglers[0].referrer, "wineA");
        assert_eq!(danglers[1].referrer, "wineB");

        assert_eq!(danglers[0].property, "produced_by");
        assert_eq!(danglers[0].target, "ghostOne");
        let msg = danglers[0].message();
        assert!(
            msg.contains("wineA") && msg.contains("produced_by") && msg.contains("ghostOne"),
            "message must name referrer, property, and missing target; got: {msg}"
        );
    }

    fn collision_schema() -> SchemaDefinition {
        let mut schema = SchemaDefinition::new("cellar");
        schema.id = Some("https://example.org/cellar".to_string());
        schema.default_prefix = Some("cellar".to_string());
        schema.prefixes.insert(
            "cellar".to_string(),
            "https://example.org/cellar/".to_string(),
        );
        schema
    }

    fn dataset(ids: &[&str]) -> crate::instances::InstanceSet {
        crate::instances::InstanceSet {
            instances: ids.iter().map(|id| instance(id, &[])).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_schema_with_several_tree_roots_warns_once_naming_them() {
        // The metamodel: "each schema should have at most one tree root."
        // Two roots are deliberate here (a scoped root plus a reference
        // root), but the deviation from that "should" gets said out loud,
        // since upstream LinkML tooling may not honor per-dataset selection.
        let mut schema = collision_schema();
        for name in ["Enterprise", "ProviderCatalog"] {
            let mut class = crate::linkml::ClassDefinition::new(name);
            class.tree_root = true;
            schema.classes.insert(name.to_string(), class);
        }
        let warnings = schema_load_diagnostics(&schema);
        let root_warnings: Vec<&SchemaWarning> = warnings
            .iter()
            .filter(|w| w.kind == kind::SCHEMA_MULTIPLE_TREE_ROOTS)
            .collect();
        assert_eq!(root_warnings.len(), 1, "one warning, not one per root");
        let msg = &root_warnings[0].message;
        assert!(
            msg.contains("Enterprise")
                && msg.contains("ProviderCatalog")
                && msg.contains("at most one"),
            "it names the roots and the metamodel's recommendation; got: {msg}"
        );
    }

    #[test]
    fn a_single_tree_root_draws_no_root_warning() {
        let mut schema = collision_schema();
        let mut class = crate::linkml::ClassDefinition::new("Catalog");
        class.tree_root = true;
        schema.classes.insert("Catalog".to_string(), class);
        assert!(
            !schema_load_diagnostics(&schema)
                .iter()
                .any(|w| w.kind == kind::SCHEMA_MULTIPLE_TREE_ROOTS),
            "one root is the recommended shape; nothing to say"
        );
    }

    #[test]
    fn an_id_used_by_two_datasets_is_reported_with_both_dataset_names() {
        // The silent merge this makes visible: loaded together, these two
        // `api-gateway` records are one individual.
        let schema = collision_schema();
        let acme = dataset(&["api-gateway", "billing"]);
        let contoso = dataset(&["api-gateway", "search"]);
        let collisions = cross_dataset_iri_collisions(
            &schema,
            &[("acme.yaml", &acme), ("contoso.yaml", &contoso)],
        );
        assert_eq!(
            collisions.len(),
            1,
            "only the shared id collides; got: {collisions:?}"
        );
        let c = &collisions[0];
        assert_eq!(c.iri, "https://example.org/cellar/api-gateway");
        assert_eq!(
            c.occurrences,
            vec![
                ("acme.yaml".to_string(), "api-gateway".to_string()),
                ("contoso.yaml".to_string(), "api-gateway".to_string()),
            ],
            "each dataset that mints the IRI is named, with the id it used"
        );
        let msg = c.message();
        assert!(
            msg.contains("api-gateway")
                && msg.contains("acme.yaml")
                && msg.contains("contoso.yaml"),
            "the message names the id and every file; got: {msg}"
        );
    }

    #[test]
    fn an_id_repeated_inside_one_dataset_is_not_a_cross_dataset_collision() {
        // That is the identifier-uniqueness check's job; reporting it here too
        // would double-report one problem as two.
        let schema = collision_schema();
        let one = dataset(&["api-gateway", "api-gateway"]);
        assert!(
            cross_dataset_iri_collisions(&schema, &[("one.yaml", &one)]).is_empty(),
            "a single dataset can collide with nothing"
        );
    }

    /// A dataset holding one record the data gives no identifier, at
    /// `stamps[0]`.
    fn anonymous_dataset() -> crate::instances::InstanceSet {
        crate::instances::InstanceSet {
            instances: vec![crate::instances::Instance {
                anonymous: true,
                ..instance("stamps[0]", &[])
            }],
            ..Default::default()
        }
    }

    #[test]
    fn anonymous_records_at_one_place_in_two_datasets_do_not_collide() {
        let schema = collision_schema();
        let (one, other) = (anonymous_dataset(), anonymous_dataset());
        let collisions =
            cross_dataset_iri_collisions(&schema, &[("one.yaml", &one), ("other.yaml", &other)]);
        assert!(
            collisions.is_empty(),
            "a place names a record in one dataset only; got: {collisions:?}"
        );
    }

    #[test]
    fn an_anonymous_record_mints_no_iri_for_a_sibling_reference_to_match() {
        let schema = collision_schema();
        assert_eq!(
            minted_instance_iris(&schema, &[anonymous_dataset()]),
            std::collections::BTreeSet::new()
        );
    }

    #[test]
    fn two_spellings_that_mint_one_iri_collide_even_though_the_ids_differ() {
        // Keying on the minted IRI rather than the id is the point: a bare id
        // and its CURIE form are the same individual.
        let schema = collision_schema();
        let bare = dataset(&["gamay"]);
        let curie = dataset(&["cellar:gamay"]);
        let collisions =
            cross_dataset_iri_collisions(&schema, &[("bare.yaml", &bare), ("curie.yaml", &curie)]);
        assert_eq!(
            collisions.len(),
            1,
            "different ids minting one IRI still merge; got: {collisions:?}"
        );
        assert_eq!(
            collisions[0].occurrences,
            vec![
                ("bare.yaml".to_string(), "gamay".to_string()),
                ("curie.yaml".to_string(), "cellar:gamay".to_string()),
            ],
            "and the report shows which spelling each dataset used"
        );
    }

    /// A schema whose root bears an identifier, so its datasets scope apart —
    /// the precondition for an unintended split.
    fn scoped_schema() -> SchemaDefinition {
        let mut schema = collision_schema();
        schema.default_range = Some("string".to_string());
        let mut id = crate::linkml::SlotDefinition::new("id");
        id.identifier = true;

        let mut root = crate::linkml::ClassDefinition::new("Enterprise");
        root.tree_root = true;
        root.attributes.insert("id".to_string(), id);
        let mut providers = crate::linkml::SlotDefinition::new("providers");
        providers.range = Some("Provider".to_string());
        providers.multivalued = Some(true);
        root.attributes.insert("providers".to_string(), providers);
        schema.classes.insert("Enterprise".to_string(), root);

        // Contained records bear a `key` — unique within their container —
        // which is what makes them scope apart per dataset; the root's
        // `identifier` stays global, since the root IS the scope.
        let mut key = crate::linkml::SlotDefinition::new("id");
        key.key = true;
        let mut provider = crate::linkml::ClassDefinition::new("Provider");
        provider.attributes.insert("id".to_string(), key);
        provider.attributes.insert(
            "name".to_string(),
            crate::linkml::SlotDefinition::new("name"),
        );
        schema.classes.insert("Provider".to_string(), provider);
        schema
    }

    fn sibling_graph<'a>(
        schema: &'a SchemaDefinition,
        set: &'a crate::instances::InstanceSet,
    ) -> SiblingGraph<'a> {
        SiblingGraph {
            entry: "sibling",
            schema,
            sets: std::slice::from_ref(set),
        }
    }

    fn scoped_set(schema: &SchemaDefinition, yaml: &str) -> crate::instances::InstanceSet {
        let data: serde_norway::Value = serde_norway::from_str(yaml).unwrap();
        crate::instances::InstanceSet::from_linkml_data(schema, &data)
    }

    #[test]
    fn one_entity_defined_in_two_scoped_datasets_is_reported_as_a_possible_split() {
        // The hazard scoping introduces: `aws` is one company, but each estate
        // defined it locally, so the two no longer merge and nothing collides.
        let schema = scoped_schema();
        let acme = scoped_set(
            &schema,
            "id: acme\nproviders:\n  - {id: aws, name: Amazon Web Services}\n",
        );
        let contoso = scoped_set(
            &schema,
            "id: contoso\nproviders:\n  - {id: aws, name: Amazon Web Services}\n",
        );
        let splits = cross_dataset_unintended_splits(
            &schema,
            &[("acme.yaml", &acme), ("contoso.yaml", &contoso)],
        );
        assert_eq!(splits.len(), 1, "one entity, one report; got: {splits:?}");
        assert_eq!(splits[0].id, "aws");
        assert_eq!(splits[0].class, "Provider");
        assert_eq!(
            splits[0].datasets,
            vec!["acme.yaml".to_string(), "contoso.yaml".to_string()]
        );
        let msg = splits[0].message();
        assert!(
            msg.contains("aws") && msg.contains("acme.yaml") && msg.contains("contoso.yaml"),
            "the message names the id and both datasets; got: {msg}"
        );
    }

    /// A benchmark-shaped schema whose `anchors` reference records of
    /// another dataset by IRI — the referring side of `resolve_against`.
    fn benchmark_schema() -> SchemaDefinition {
        let mut schema = SchemaDefinition::new("bench");
        schema.id = Some("https://example.org/bench".to_string());
        schema.default_prefix = Some("bench".to_string());
        schema.prefixes.insert(
            "bench".to_string(),
            "https://example.org/bench/".to_string(),
        );
        schema.prefixes.insert(
            "cellar".to_string(),
            "https://example.org/cellar/".to_string(),
        );
        schema.default_range = Some("string".to_string());
        let mut id = crate::linkml::SlotDefinition::new("id");
        id.identifier = true;
        let mut root = crate::linkml::ClassDefinition::new("Bench");
        root.tree_root = true;
        root.attributes.insert("id".to_string(), id.clone());
        let mut anchors = crate::linkml::SlotDefinition::new("anchors");
        anchors.range = Some("DomainRecord".to_string());
        anchors.multivalued = Some(true);
        root.attributes.insert("anchors".to_string(), anchors);
        schema.classes.insert("Bench".to_string(), root);
        let mut record = crate::linkml::ClassDefinition::new("DomainRecord");
        record.attributes.insert("id".to_string(), id);
        schema.classes.insert("DomainRecord".to_string(), record);
        schema
    }

    /// The sibling namespace every resolution test scopes by — what
    /// `instance_namespace(scoped_schema())` derives.
    const CELLAR_NS: &str = "https://example.org/cellar/";

    #[test]
    fn a_reference_matching_a_sibling_minted_iri_resolves() {
        let sibling_schema = scoped_schema();
        let estate = scoped_set(
            &sibling_schema,
            "id: acme\nproviders:\n  - {id: aws, name: Amazon Web Services}\n",
        );
        let minted = minted_instance_iris(&sibling_schema, std::slice::from_ref(&estate));
        let scoped_aws = minted
            .iter()
            .find(|iri| iri.contains("aws"))
            .expect("the provider mints an IRI")
            .clone();
        assert!(
            scoped_aws.contains("acme"),
            "the key-scoped record mints beneath its root; got: {scoped_aws}"
        );
        let owned = [CELLAR_NS.to_string()];

        let schema = benchmark_schema();
        let resolved = scoped_set(&schema, &format!("id: b1\nanchors:\n  - {scoped_aws}\n"));
        let r = resolve_sibling_references(&schema, &resolved, &owned, &minted);
        assert_eq!(r.checked, 1);
        assert_eq!(r.unresolved, vec![], "the minted IRI resolves");

        let naive = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - https://example.org/cellar/aws\n",
        );
        let missed = resolve_sibling_references(&schema, &naive, &owned, &minted).unresolved;
        assert_eq!(
            missed.len(),
            1,
            "the namespace+bare-id guess does not resolve a scoped record; got: {missed:?}"
        );
        assert_eq!(missed[0].referrer, "b1");
        assert_eq!(missed[0].property, "anchors");
        assert!(
            missed[0].message().contains("anchors")
                && missed[0]
                    .message()
                    .contains("https://example.org/cellar/aws"),
            "the message names the slot and the reference; got: {}",
            missed[0].message()
        );
    }

    #[test]
    fn a_curie_reference_expands_against_the_referring_schema() {
        // The reference is authored as a CURIE against the *referring*
        // schema's declared prefix — the same expansion the RDF emission
        // performs — and resolves when the sibling mints that IRI.
        let sibling_schema = scoped_schema();
        let estate = scoped_set(&sibling_schema, "id: acme\nproviders: []\n");
        let minted = minted_instance_iris(&sibling_schema, std::slice::from_ref(&estate));
        assert!(
            minted.contains("https://example.org/cellar/acme"),
            "the identifier-bearing root mints globally; got: {minted:?}"
        );

        let schema = benchmark_schema();
        let set = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:acme\n");
        let owned = [CELLAR_NS.to_string()];
        let r = resolve_sibling_references(&schema, &set, &owned, &minted);
        assert_eq!(r.checked, 1);
        assert_eq!(
            r.unresolved,
            vec![],
            "the CURIE denotes the sibling's minted IRI"
        );
    }

    #[test]
    fn a_reference_outside_every_owned_namespace_is_not_checked() {
        // A dataset can cite vocabularies outside the manifest by design;
        // only references landing in a sibling-owned namespace are
        // required to resolve, so one schema.org IRI cannot fail the run.
        let sibling_schema = scoped_schema();
        let estate = scoped_set(&sibling_schema, "id: acme\nproviders: []\n");
        let minted = minted_instance_iris(&sibling_schema, std::slice::from_ref(&estate));
        let owned = [CELLAR_NS.to_string()];

        let schema = benchmark_schema();
        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - https://schema.org/Thing\n  - cellar:acme\n",
        );
        let r = resolve_sibling_references(&schema, &set, &owned, &minted);
        assert_eq!(
            r.checked, 1,
            "only the cellar-namespace reference is in jurisdiction"
        );
        assert_eq!(r.unresolved, vec![], "and it resolves");
        assert_eq!(
            r.uncovered.len(),
            1,
            "the out-of-jurisdiction reference is classified in the same pass"
        );
        assert_eq!(r.uncovered[0].target, "https://schema.org/Thing");
        assert!(
            r.uncovered[0].message().contains("no namespace covered"),
            "got: {}",
            r.uncovered[0].message()
        );
    }

    #[test]
    fn a_fully_qualified_self_reference_is_not_the_siblings_problem() {
        // A record referencing its own dataset by full IRI is classified
        // external, but it lands in the referring schema's namespace, not
        // a sibling's — demanding the sibling mint it would fail valid
        // data.
        let sibling_schema = scoped_schema();
        let estate = scoped_set(&sibling_schema, "id: acme\nproviders: []\n");
        let minted = minted_instance_iris(&sibling_schema, std::slice::from_ref(&estate));
        let owned = [CELLAR_NS.to_string()];

        let schema = benchmark_schema();
        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - https://example.org/bench/b1\n",
        );
        let r = resolve_sibling_references(&schema, &set, &owned, &minted);
        assert_eq!(r.checked, 0, "a self-namespace reference is out of scope");
        assert_eq!(r.unresolved, vec![]);
    }

    /// A sibling whose datasets can join records: `Link` records connect
    /// two `Item`s, and the identifier-bearing root holds everything.
    fn linked_sibling_schema() -> SchemaDefinition {
        let mut schema = collision_schema();
        schema.default_range = Some("string".to_string());
        let mut id = crate::linkml::SlotDefinition::new("id");
        id.identifier = true;

        let mut root = crate::linkml::ClassDefinition::new("Root");
        root.tree_root = true;
        root.attributes.insert("id".to_string(), id.clone());
        for (name, range) in [("items", "Item"), ("links", "Link")] {
            let mut slot = crate::linkml::SlotDefinition::new(name);
            slot.range = Some(range.to_string());
            slot.multivalued = Some(true);
            root.attributes.insert(name.to_string(), slot);
        }
        schema.classes.insert("Root".to_string(), root);

        let mut item = crate::linkml::ClassDefinition::new("Item");
        item.attributes.insert("id".to_string(), id.clone());
        schema.classes.insert("Item".to_string(), item);

        let mut link = crate::linkml::ClassDefinition::new("Link");
        link.attributes.insert("id".to_string(), id);
        for end in ["a", "b"] {
            let mut slot = crate::linkml::SlotDefinition::new(end);
            slot.range = Some("Item".to_string());
            link.attributes.insert(end.to_string(), slot);
        }
        schema.classes.insert("Link".to_string(), link);
        schema
    }

    #[test]
    fn a_class_scoped_declaration_governs_its_subclasses_records() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    attributes:\n      \
             lone:\n        range: uri\n        annotations:\n          asserts_absence:\n            \
             value: null\n  SubBench:\n    is_a: Bench\n",
        );
        assert_eq!(
            absence_bindings(&schema).governing(&["SubBench".to_string()], "lone"),
            Some(&AbsenceVia::Unnarrowed),
            "a SubBench is a Bench, and carries Bench's declared slot"
        );
    }

    #[test]
    fn the_nearest_declaring_ancestor_governs_a_subclass() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    attributes:\n      \
             lone:\n        range: uri\n        annotations:\n          asserts_absence:\n            \
             value: null\n  SubBench:\n    is_a: Bench\n    slot_usage:\n      lone:\n        \
             annotations:\n          asserts_absence:\n            value:\n              \
             via_slot: kind\n  LeafBench:\n    is_a: SubBench\n",
        );
        let bindings = absence_bindings(&schema);
        let narrowed = via_slot("kind");
        assert_eq!(
            bindings.governing(&["SubBench".to_string()], "lone"),
            Some(&narrowed),
            "a class's own declaration wins over the one it would inherit"
        );
        assert_eq!(
            bindings.governing(&["LeafBench".to_string()], "lone"),
            Some(&narrowed),
            "LeafBench takes SubBench's declaration, the nearer of its two ancestors'"
        );
    }

    /// LinkML applies every ancestor's `slot_usage` over the base attribute,
    /// whichever ancestor declares that attribute.
    #[test]
    fn an_ancestors_slot_usage_declaration_applies_over_a_mixins_attribute() {
        let classes = |mixin_annotations: &str| {
            parse(&format!(
                "id: https://example.org/t\nname: t\nslots:\n  lone: {{range: uri}}\nclasses:\n  \
                 Entity:\n    slots: [lone]\n    slot_usage:\n      lone:\n        \
                 annotations:\n          asserts_absence:\n            value:\n              \
                 via_slot: from_parent\n  \
                 Named:\n    attributes:\n      lone:\n        range: uri\n{mixin_annotations}  \
                 Thing:\n    is_a: Entity\n    mixins: [Named]\n"
            ))
        };
        let cases = [
            ("the mixin's attribute carries no declaration", ""),
            (
                "the mixin's attribute carries its own",
                "        annotations:\n          asserts_absence:\n            value:\n              \
                 via_slot: from_mixin\n",
            ),
        ];
        for (case, mixin_annotations) in cases {
            let bindings = absence_bindings(&classes(mixin_annotations));
            assert_eq!(
                bindings.governing(&["Thing".to_string()], "lone"),
                Some(&via_slot("from_parent")),
                "{case}"
            );
        }
    }

    /// LinkML lists a class's mixins before its `is_a` parent, so `Mix`
    /// governs `Child` ahead of `Grand` (`conformance/probe_mixin_merge.py`).
    #[test]
    fn a_mixins_declaration_wins_over_its_is_a_lineages() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Grand:\n    attributes:\n      \
             lone:\n        range: uri\n        annotations:\n          asserts_absence:\n            \
             value:\n              via_slot: from_lineage\n  Parent:\n    is_a: Grand\n  \
             Mix:\n    mixin: true\n    \
             attributes:\n      lone:\n        range: uri\n        annotations:\n          \
             asserts_absence:\n            value:\n              via_slot: from_mixin\n  \
             Child:\n    is_a: Parent\n    mixins: [Mix]\n  MixedOnly:\n    mixins: [Mix]\n",
        );
        let bindings = absence_bindings(&schema);
        assert_eq!(
            bindings.governing(&["Child".to_string()], "lone"),
            Some(&via_slot("from_mixin")),
            "Child's mixin is consulted before its is_a lineage"
        );
        assert_eq!(
            bindings.governing(&["MixedOnly".to_string()], "lone"),
            Some(&via_slot("from_mixin")),
            "a mixin's declaration governs a class that inherits only through it"
        );
    }

    #[test]
    fn a_class_scoped_version_pin_governs_its_subclasses_records() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    attributes:\n      \
             pinned:\n        range: string\n        annotations:\n          records_version_of:\n            \
             value:\n              sibling_slot: target\n      target:\n        range: uri\n  \
             SubBench:\n    is_a: Bench\n",
        );
        let (bindings, _) = version_declarations(&schema);
        assert_eq!(
            bindings.governing(&["SubBench".to_string()], "pinned"),
            Some(&VersionPin::Of {
                sibling_slot: "target".to_string()
            }),
            "a SubBench's pin is read as a Bench's"
        );
    }

    #[test]
    fn a_redeclared_attribute_inherits_no_declaration() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    attributes:\n      \
             lone:\n        range: uri\n        annotations:\n          asserts_absence:\n            \
             value: null\n  Plain:\n    is_a: Bench\n    attributes:\n      lone:\n        \
             range: uri\n  BelowPlain:\n    is_a: Plain\n",
        );
        let bindings = absence_bindings(&schema);
        for class in ["Plain", "BelowPlain"] {
            assert_eq!(
                bindings.governing(&[class.to_string()], "lone"),
                None,
                "Plain's attribute is a fresh `lone` without the annotation, so {class} \
                 states no claim"
            );
        }
    }

    /// A schema states which slots carry absence claims by annotating
    /// them: a top-level declaration binds schema-wide, a class
    /// attribute's binds that class, and both surface in the bindings.
    #[test]
    fn absence_bindings_read_every_annotated_slot() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nslots:\n  unconnected:\n    range: uri\n    \
             annotations:\n      asserts_absence:\n        value:\n          via_slot: \
             connecting_class\n  connecting_class:\n    range: uri\nclasses:\n  Bench:\n    \
             slots: [unconnected, connecting_class]\n    attributes:\n      lone:\n        \
             range: uri\n        multivalued: true\n        annotations:\n          \
             asserts_absence:\n            value: null\n",
        );
        let (bindings, issues) = absence_declarations(&schema);
        assert_eq!(
            bindings.by_slot.keys().collect::<Vec<_>>(),
            vec!["lone", "unconnected"],
            "each annotated slot is one entry, in slot order"
        );
        assert_eq!(
            bindings.governing(&["Bench".to_string()], "unconnected"),
            Some(&via_slot("connecting_class")),
            "the top-level declaration governs every carrying class"
        );
        assert_eq!(
            bindings.governing(&["Bench".to_string()], "lone"),
            Some(&AbsenceVia::Unnarrowed),
            "the attribute declaration governs its class"
        );
        assert_eq!(
            bindings.governing(&["Other".to_string()], "lone"),
            None,
            "a class-scoped declaration does not govern an unrelated class"
        );
        assert!(issues.is_empty(), "well-formed declarations raise no issue");
        assert!(
            !bindings.is_empty(),
            "a schema with declarations reports them present"
        );
        assert_eq!(
            bindings.len(),
            2,
            "the enablement note counts declaring slots"
        );
        assert!(
            absence_bindings(&SchemaDefinition::new("bare")).is_empty(),
            "a schema without declarations reports none"
        );
    }

    #[test]
    fn version_declaration_defects_are_load_warnings() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nslots:\n  pinned:\n    range: string\n    \
             annotations:\n      records_version_of:\n        value:\n          sibling_slot: ghost\n          \
             extra: 1\n  selfish:\n    range: string\n    annotations:\n      records_version_of:\n        \
             value:\n          sibling_slot: selfish\n  bare:\n    range: string\n    annotations:\n      \
             records_version_of:\n        value: null\n  orphan:\n    range: string\n    annotations:\n      \
             records_version_of:\n        value:\n          sibling_slot: pinned\nclasses:\n  Bench:\n    \
             slots: [pinned, selfish, bare]\n",
        );
        let issues = version_declaration_issues(&schema);
        let details: Vec<String> = issues.iter().map(|i| i.message()).collect();
        let has = |needle: &str| details.iter().any(|d| d.contains(needle));
        assert!(
            has("unrecognized field `extra`"),
            "unknown field is named: {details:?}"
        );
        assert!(
            has("names `ghost`, which no class carries"),
            "unknown sibling_slot is named: {details:?}"
        );
        assert!(
            has("names the slot itself"),
            "self-naming is refused: {details:?}"
        );
        assert!(
            has("must be a mapping"),
            "a null value is a defect: {details:?}"
        );
        assert!(
            has("`orphan`") && has("no class carries this slot"),
            "an uncarried slot is named: {details:?}"
        );
        let bindings = version_bindings(&schema);
        assert!(
            matches!(
                bindings.governing(&["Bench".to_string()], "bare"),
                Some(VersionPin::Malformed)
            ),
            "a defective declaration still binds, as uncheckable"
        );
        assert!(version_bindings(&SchemaDefinition::new("bare")).is_empty());
    }

    #[test]
    fn version_pins_bind_the_sibling_three_ways_and_report_what_they_cannot_check() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nprefixes:\n  t: https://example.org/t/\ndefault_prefix: t\n\
             slots:\n  id: {identifier: true}\n  target: {range: string}\n  pinned:\n    range: string\n    \
             annotations:\n      records_version_of:\n        value:\n          sibling_slot: target\n\
             classes:\n  Bench:\n    tree_root: true\n    slots: [id, target, pinned]\n",
        );
        // `archive` comes first and calls itself `catalog` in its publish
        // manifest; the entry keyed `catalog` must still win by exact key.
        let siblings = vec![
            SiblingVersion {
                entry: "archive".to_string(),
                published: "catalog".to_string(),
                schema_id: None,
                datasets: vec!["shared".to_string()],
                version: "0.9.0".to_string(),
            },
            SiblingVersion {
                entry: "catalog".to_string(),
                published: "wine".to_string(),
                schema_id: Some("https://example.org/catalog".to_string()),
                datasets: vec!["worked-example".to_string(), "shared".to_string()],
                version: "1.1.0".to_string(),
            },
        ];
        let check = |data: &str| {
            let value: serde_norway::Value = serde_norway::from_str(data).expect("yaml");
            let set = crate::instances::InstanceSet::from_linkml_data(&schema, &value);
            version_pins(&set, &version_bindings(&schema), &siblings)
        };
        for name in [
            "catalog",
            "wine",
            "https://example.org/catalog",
            "worked-example",
        ] {
            let agree = check(&format!("id: b\ntarget: {name}\npinned: 1.1.0\n"));
            assert_eq!(
                (agree.pins, agree.mismatched.len(), agree.uncheckable.len()),
                (1, 0, 0),
                "{name} binds and agrees"
            );
        }
        let stale = check("id: b\ntarget: catalog\npinned: 1.0.0\n");
        assert_eq!(stale.pins, 1);
        assert_eq!(
            stale.mismatched[0].message(),
            "record `b`: `pinned` records version 1.0.0 of `catalog`, which is at 1.1.0"
        );
        assert_eq!(
            check("target: catalog\npinned: 1.0.0\n")
                .mismatched
                .iter()
                .map(|m| m.record.as_str())
                .collect::<Vec<_>>(),
            vec![crate::instances::DATASET],
            "a container with no identifier states its pin too"
        );
        let unnamed = check("id: b\npinned: 1.1.0\n");
        assert!(
            unnamed.uncheckable[0]
                .message()
                .contains("no `target` value"),
            "{:?}",
            unnamed.uncheckable
        );
        let stranger = check("id: b\ntarget: elsewhere\npinned: 1.1.0\n");
        assert!(
            stranger.uncheckable[0]
                .message()
                .contains("names no resolve_against sibling"),
            "{:?}",
            stranger.uncheckable
        );
        let unpinned = check("id: b\ntarget: catalog\n");
        assert_eq!(
            unpinned,
            VersionVerification::default(),
            "no value at the pinned slot states no pin"
        );

        let tagged = check("id: b\ntarget: catalog\npinned: v1.1.0\n");
        assert_eq!(
            (tagged.pins, tagged.mismatched.len()),
            (1, 0),
            "a tag spelling names the same release"
        );
        let build = check("id: b\ntarget: catalog\npinned: 1.1.0+sha.abc\n");
        assert_eq!(
            (build.pins, build.mismatched.len()),
            (1, 0),
            "build metadata does not change the release"
        );
        let float = check("id: b\ntarget: catalog\npinned: 1.0\n");
        assert!(
            float.uncheckable[0].message().contains("is a number")
                && float.uncheckable[0].message().contains("quote it"),
            "a bare YAML number gets the quoting hint: {:?}",
            float.uncheckable
        );
        // A slot present with no values states no pin — as absent as a
        // missing slot, not "several values".
        let empty_value: serde_norway::Value =
            serde_norway::from_str("id: b\ntarget: catalog\n").expect("yaml");
        let mut set = crate::instances::InstanceSet::from_linkml_data(&schema, &empty_value);
        set.instances[0]
            .slot_values
            .push(crate::instances::SlotValue {
                slot: "pinned".to_string(),
                values: Vec::new(),
            });
        assert_eq!(
            version_pins(&set, &version_bindings(&schema), &siblings),
            VersionVerification::default(),
            "an empty value list at the pinned slot states no pin"
        );
        let prerelease = check("id: b\ntarget: catalog\npinned: 1.1.0-rc.1\n");
        assert_eq!(
            (prerelease.pins, prerelease.mismatched.len()),
            (1, 1),
            "a pre-release is a different release from the final"
        );
        let garbage = check("id: b\ntarget: catalog\npinned: latest\n");
        assert!(
            garbage.uncheckable[0]
                .message()
                .contains("not a semver version"),
            "{:?}",
            garbage.uncheckable
        );
        let boolean = check("id: b\ntarget: catalog\npinned: true\n");
        assert!(
            boolean.uncheckable[0].message().contains("not a string"),
            "{:?}",
            boolean.uncheckable
        );
        assert!(
            !boolean.uncheckable[0].message().contains("is a number"),
            "a boolean is not called a number"
        );
        let ambiguous = check("id: b\ntarget: shared\npinned: 1.1.0\n");
        assert!(
            ambiguous.uncheckable[0]
                .message()
                .contains("names 2 resolve_against siblings"),
            "a name matching two siblings is uncheckable, not first-match: {:?}",
            ambiguous.uncheckable
        );
    }

    #[test]
    fn claims_without_siblings_fail_outside_among_and_count_the_rest() {
        let schema = parse(
            "id: https://example.org/b\nname: b\nclasses:\n  Bench:\n    tree_root: true\n    \
             slots: [id, target, target_version, questions, probes]\n  Question:\n    slots: [id, \
             unconnected, unreferenced, scoped, expected_values, empty_slots]\n    slot_usage:\n      scoped:\n        \
             annotations:\n          asserts_absence:\n            value: null\n  Probe:\n    \
             slots: [id, scoped]\n  ExpectedValue:\n    slots: [record, slot, value]\n  \
             EmptySlot:\n    slots: [record, slot]\n\
             slots:\n  id: {identifier: true}\n  target: {range: string}\n  target_version:\n    \
             range: string\n    annotations:\n      records_version_of:\n        value:\n          \
             sibling_slot: target\n  questions: {range: Question, multivalued: true, \
             inlined_as_list: true}\n  probes: {range: Probe, multivalued: true, inlined_as_list: \
             true}\n  scoped: {range: uriorcurie, multivalued: true}\n  unconnected:\n    range: \
             uriorcurie\n    multivalued: true\n    annotations:\n      asserts_absence:\n        \
             value: null\n  unreferenced:\n    range: uriorcurie\n    multivalued: true\n    \
             annotations:\n      asserts_absence:\n        value: null\n  record: {range: \
             uriorcurie}\n  slot: {range: string}\n  value: {range: string}\n  expected_values:\n    \
             range: ExpectedValue\n    multivalued: true\n    inlined_as_list: true\n    \
             annotations:\n      asserts_value:\n        value:\n          record_slot: record\n          \
             slot_slot: slot\n          value_slot: value\n          among: unconnected\n  empty_slots:\n    range: EmptySlot\n    \
             multivalued: true\n    inlined_as_list: true\n    annotations:\n      asserts_empty:\n        \
             value:\n          record_slot: record\n          slot_slot: slot\n          among: unconnected\n",
        );
        let data: serde_norway::Value = serde_norway::from_str(
            "id: b1\ntarget: cat\ntarget_version: [1.0.0, 2.0.0]\nprobes:\n  - {id: p1, scoped: \
             ['ex:d']}\nquestions:\n  - id: q1\n    unconnected: ['ex:a', 'ex:b']\n    \
             unreferenced: ['ex:c']\n    scoped: ['ex:c']\n    empty_slots: [{record: 'ex:a', slot: s}]\n    \
             expected_values:\n      - {record: \
             'ex:a', slot: s, value: v}\n      - {record: 'ex:b', slot: s, value: w}\n  - id: q2\n    \
             expected_values:\n      - {record: 'ex:a', slot: s, value: v}\n      - orphan\n  \
             - id: q3\n    empty_slots:\n      - {record: 'ex:a', slot: s}\n  - id: q5\n",
        )
        .expect("yaml");
        let set = crate::instances::InstanceSet::from_linkml_data(&schema, &data);
        let found = claims_without_siblings(&schema, &set);
        assert_eq!(
            found
                .failures
                .iter()
                .map(|f| (f.kind(), f.place()))
                .collect::<Vec<_>>(),
            vec![
                ("value-claim/not-among", Some("q2.expected_values[0]")),
                ("empty-claim/not-among", Some("q3.empty_slots[0]")),
            ],
            "a claimed record outside the container's own `among` values fails with no \
             sibling, in either family that declares one"
        );
        assert!(
            found
                .failures
                .iter()
                .all(|f| f.message().contains("`unconnected`")),
            "a failure keeps the sentence naming the `among` slot; got: {:?}",
            found.failures
        );
        let unchecked = found.unchecked;
        assert_eq!(
            unchecked
                .iter()
                .map(|u| (u.annotation, u.count, Finding::kind(u), u.place()))
                .collect::<Vec<_>>(),
            vec![
                ("asserts_absence", 3, "absence-claim/unchecked", None),
                ("records_version_of", 1, "version-pin/unchecked", None),
                ("asserts_value", 3, "value-claim/unchecked", None),
                ("asserts_empty", 1, "empty-claim/unchecked", None),
            ],
            "an absence claim and a pin count once per record and slot however many values \
             they list, and a class-scoped claim only on the class it governs; a value claim \
             counts each entry, one that names no record included; a record stating nothing \
             counts nothing, and a claim already failed is not counted"
        );

        let sentence = unchecked[0].message();
        assert!(
            sentence.contains('3')
                && sentence.contains("`asserts_absence`")
                && Finding::message(&unchecked[0]) == sentence,
            "the sentence gives the count and the annotation; got: {sentence}"
        );

        let silent: serde_norway::Value =
            serde_norway::from_str("id: b2\nquestions:\n  - id: q4\n").expect("yaml");
        let silent = claims_without_siblings(
            &schema,
            &crate::instances::InstanceSet::from_linkml_data(&schema, &silent),
        );
        assert_eq!(
            (silent.failures.len(), silent.unchecked),
            (0, vec![]),
            "a dataset stating no claim has nothing failed or unchecked"
        );
    }

    #[test]
    fn each_cross_graph_finding_says_its_kind_and_the_place_it_is_about() {
        let value_claim = |kind| FailedValueClaim {
            entry: "q1.expected_values[0]".to_string(),
            record: "https://example.org/catalog/aws".to_string(),
            slot: "tier".to_string(),
            value: "silver".to_string(),
            kind,
        };
        let empty_claim = |kind| FailedEmptyClaim {
            entry: "q1.empty_slots[0]".to_string(),
            record: "https://example.org/catalog/aws".to_string(),
            slot: "tier".to_string(),
            kind,
        };
        let sibling = || "catalog".to_string();
        let findings: Vec<(Box<dyn Finding>, &str, &str)> = vec![
            (
                Box::new(UnresolvedSiblingReference {
                    referrer: "q1".to_string(),
                    property: "anchors".to_string(),
                    target: "cat:gone".to_string(),
                    expanded: "https://example.org/catalog/gone".to_string(),
                }),
                "reference/unresolved",
                "q1",
            ),
            (
                Box::new(UncoveredSiblingReference {
                    referrer: "q2".to_string(),
                    property: "anchors".to_string(),
                    target: "other:x".to_string(),
                }),
                "reference/uncovered",
                "q2",
            ),
            (
                Box::new(UnverifiedAbsence {
                    referrer: "q3".to_string(),
                    anchors: vec!["cat:aws".to_string()],
                    via: None,
                    values: Vec::new(),
                    joined_by: "p1".to_string(),
                }),
                "absence-claim/contradicted",
                "q3",
            ),
            (
                Box::new(UncarriedNarrowingSlot {
                    referrer: "q9".to_string(),
                    slot: "color".to_string(),
                    class: "Assessment".to_string(),
                    sibling: "catalog".to_string(),
                }),
                "absence-claim/slot-not-carried",
                "q9",
            ),
            (
                Box::new(UncheckableAbsence {
                    referrer: "q4".to_string(),
                    reason: "an anchor is null".to_string(),
                }),
                "absence-claim/uncheckable",
                "q4",
            ),
            (
                Box::new(VersionMismatch {
                    record: "b1".to_string(),
                    slot: "target_version".to_string(),
                    declared: "1.0.0".to_string(),
                    sibling: sibling(),
                    actual: "1.1.0".to_string(),
                }),
                "version-pin/mismatched",
                "b1",
            ),
            (
                Box::new(UncheckableVersion {
                    record: "b2".to_string(),
                    slot: "target_version".to_string(),
                    detail: "names no sibling".to_string(),
                }),
                "version-pin/uncheckable",
                "b2",
            ),
            (
                Box::new(value_claim(ValueClaimFailureKind::Differs {
                    sibling: sibling(),
                    actual: vec!["gold".to_string()],
                })),
                "value-claim/differs",
                "q1.expected_values[0]",
            ),
            (
                Box::new(value_claim(ValueClaimFailureKind::Unset {
                    sibling: sibling(),
                })),
                "value-claim/unset",
                "q1.expected_values[0]",
            ),
            (
                Box::new(value_claim(ValueClaimFailureKind::SlotNotCarried {
                    sibling: sibling(),
                    class: "Provider".to_string(),
                })),
                "value-claim/slot-not-carried",
                "q1.expected_values[0]",
            ),
            (
                Box::new(value_claim(ValueClaimFailureKind::NotAmong {
                    container: "q1".to_string(),
                    among: "unconnected".to_string(),
                })),
                "value-claim/not-among",
                "q1.expected_values[0]",
            ),
            (
                Box::new(UncheckableValueClaim {
                    entry: "q5.expected_values[2]".to_string(),
                    detail: "names no record".to_string(),
                }),
                "value-claim/uncheckable",
                "q5.expected_values[2]",
            ),
            (
                Box::new(empty_claim(EmptyClaimFailureKind::HasValue {
                    sibling: sibling(),
                    actual: vec!["gold".to_string()],
                })),
                "empty-claim/has-value",
                "q1.empty_slots[0]",
            ),
            (
                Box::new(empty_claim(EmptyClaimFailureKind::SlotNotCarried {
                    sibling: sibling(),
                    class: "Provider".to_string(),
                })),
                "empty-claim/slot-not-carried",
                "q1.empty_slots[0]",
            ),
            (
                Box::new(empty_claim(EmptyClaimFailureKind::NotAmong {
                    container: "q1".to_string(),
                    among: "expected_anchors".to_string(),
                })),
                "empty-claim/not-among",
                "q1.empty_slots[0]",
            ),
            (
                Box::new(UncheckableEmptyClaim {
                    entry: "q5.empty_slots[1]".to_string(),
                    detail: "names no record".to_string(),
                }),
                "empty-claim/uncheckable",
                "q5.empty_slots[1]",
            ),
            (
                Box::new(CountBoundExceeded {
                    record: "q6".to_string(),
                    class: "Question".to_string(),
                    bounding_slot: "budget".to_string(),
                    counted_slot: "anchors".to_string(),
                    count: 3,
                    bound: 2,
                    bound_by: "bench".to_string(),
                }),
                "count-bound/exceeded",
                "q6",
            ),
            (
                Box::new(IriCollision {
                    iri: "https://example.org/catalog/aws".to_string(),
                    occurrences: vec![],
                }),
                "dataset/iri-collision",
                "https://example.org/catalog/aws",
            ),
            (
                Box::new(UnintendedSplit {
                    id: "aws".to_string(),
                    class: "Provider".to_string(),
                    datasets: vec![],
                }),
                "dataset/unintended-split",
                "aws",
            ),
        ];
        for (finding, kind, place) in &findings {
            assert_eq!(
                (finding.kind(), finding.place()),
                (*kind, Some(*place)),
                "`{}` reports its kind and place",
                finding.message()
            );
            assert!(
                finding.message().contains(place),
                "the sentence of a `{kind}` finding names `{place}`; got: {}",
                finding.message()
            );
        }

        let unchecked = SLOT_SEMANTICS_FAMILIES
            .iter()
            .filter_map(|family| Some(family.sibling_check.as_ref()?.unchecked_kind));
        assert_eq!(
            findings
                .iter()
                .map(|(_, kind, _)| *kind)
                .chain(unchecked)
                .collect::<BTreeSet<_>>(),
            crate::findings::kind::ALL
                .iter()
                .copied()
                .filter(|kind| {
                    !kind.starts_with("conformance/")
                        && !kind.starts_with("schema/")
                        && !kind.ends_with("/invalid-declaration")
                        && ![
                            crate::findings::kind::CHECK_NO_RESOLVE_AGAINST,
                            crate::findings::kind::CHECK_SIBLING_DECLARES_NO_DATASETS,
                        ]
                        .contains(kind)
                })
                .collect(),
            "the findings here and each family's unchecked kind are every listed kind outside \
             conformance, the schema's load warnings, and the command's own check notes, each \
             once"
        );
    }

    #[test]
    fn value_claim_declaration_defects_are_load_warnings() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Question:\n    slots: [anchors, \
             claims, loose, bare, partial, typed, orphan_among, scalar, rangeless]\n  Claim:\n    slots: \
             [record, slot, value]\n  Claiming: {mixin: true, slots: [claims]}\n  Sketch: \
             {abstract: true, slots: [claims]}\n  Review: {slots: [citations, claims, \
             family_claims, lonely_claims, stray_claims]}\n  Aside: {}\n  AsideDraft: {is_a: Aside, abstract: true, slots: [record, slot, value]}\n  AbstractClaim: {abstract: true}\n  Narrow: {is_a: \
             AbstractClaim, slots: [record, slot, value]}\n  Lonely: {abstract: true, slots: \
             [record, slot, value]}\nslots:\n  stray_claims: {range: Aside, annotations: {asserts_value: {value: {record_slot: record, slot_slot: slot, value_slot: value}}}}\n  citations: {is_a: anchors, range: uri, \
             multivalued: true}\n  family_claims: {range: AbstractClaim, annotations: \
             {asserts_value: {value: {record_slot: record, slot_slot: slot, value_slot: \
             value}}}}\n  lonely_claims: {range: Lonely, annotations: {asserts_value: {value: \
             {record_slot: record, slot_slot: slot, value_slot: value}}}}\n  rangeless:\n    \
             annotations:\n      asserts_value:\n        \
             value:\n          record_slot: record\n          slot_slot: slot\n          value_slot: \
             value\n  scalar:\n    range: string\n    annotations:\n      \
             asserts_value:\n        value:\n          record_slot: record\n          slot_slot: \
             slot\n          value_slot: value\n  anchors: {range: uri, multivalued: true}\n  \
             record: {range: uri}\n  \
             slot: {range: string}\n  value: {range: string}\n  claims:\n    range: Claim\n    \
             multivalued: true\n    annotations:\n      asserts_value:\n        value:\n          \
             record_slot: record\n          slot_slot: slot\n          value_slot: value\n          \
             among: anchors\n  loose:\n    range: Claim\n    annotations:\n      asserts_value:\n        \
             value:\n          record_slot: record\n          slot_slot: slot\n          value_slot: \
             value\n          extra: 1\n  bare:\n    range: Claim\n    annotations:\n      \
             asserts_value:\n        value: null\n  partial:\n    range: Claim\n    annotations:\n      \
             asserts_value:\n        value:\n          record_slot: record\n          slot_slot: \
             slot\n  typed:\n    range: Claim\n    annotations:\n      asserts_value:\n        \
             value:\n          record_slot: record\n          slot_slot: 3\n          value_slot: \
             value\n  orphan_among:\n    range: Claim\n    annotations:\n      asserts_value:\n        \
             value:\n          record_slot: ghost\n          slot_slot: slot\n          value_slot: \
             value\n          among: phantom\n  orphan:\n    range: Claim\n    annotations:\n      \
             asserts_value:\n        value:\n          record_slot: record\n          slot_slot: \
             slot\n          value_slot: value\n",
        );
        let details: Vec<String> = value_claim_declaration_issues(&schema)
            .iter()
            .map(|i| i.message())
            .collect();
        let has = |slot: &str, needle: &str| {
            details
                .iter()
                .any(|d| d.contains(&format!("on slot `{slot}`")) && d.contains(needle))
        };
        assert!(
            has("loose", "unrecognized field `extra`"),
            "an unknown field is named: {details:?}"
        );
        assert!(
            has("bare", "must be a mapping"),
            "a null value is a defect: {details:?}"
        );
        assert!(
            has("partial", "needs `value_slot`"),
            "a missing field is named: {details:?}"
        );
        assert!(
            has("typed", "`slot_slot` must be a string"),
            "a non-string field is named: {details:?}"
        );
        assert!(
            has(
                "orphan_among",
                "`record_slot` names `ghost`, which its entry class `Claim` does not carry"
            ) && has(
                "orphan_among",
                "`among` names `phantom`, which `Question` does not carry"
            ),
            "named slots the entry class or the container does not carry are each named: \
             {details:?}"
        );
        assert!(
            has(
                "stray_claims",
                "`record_slot` names `record`, which its entry class `Aside` does not carry"
            ),
            "only a class under the range that can have records satisfies a named slot, not \
             an abstract subclass or an unrelated class that carries it: {details:?}"
        );
        assert!(
            has("scalar", "it ranges over `string`, which is not a class")
                && has("rangeless", "it has no class range"),
            "a slot whose entries are not records is refused: {details:?}"
        );
        assert!(
            has("orphan", "no class carries this slot"),
            "an uncarried annotated slot is named: {details:?}"
        );
        assert!(
            !details.iter().any(|d| d.contains("on slot `claims`")),
            "a well-formed declaration has no defects, judged by the classes that can have \
             records (not the mixin or abstract class lacking `among`) and satisfied by a slot \
             specializing `among`: {details:?}"
        );
        assert!(
            !details
                .iter()
                .any(|d| d.contains("on slot `family_claims`")
                    || d.contains("on slot `lonely_claims`")),
            "an abstract entry class is judged by the classes under it, or by itself when it \
             has none: {details:?}"
        );
        let bindings = value_claim_bindings(&schema);
        assert!(
            matches!(
                bindings.governing(&["Question".to_string()], "bare"),
                Some(ValueClaim::Malformed)
            ),
            "a defective declaration still binds, as uncheckable"
        );
        assert_eq!(
            bindings.governing(&["Question".to_string()], "claims"),
            Some(&ValueClaim::Of {
                record_slot: "record".to_string(),
                slot_slot: "slot".to_string(),
                value_slot: "value".to_string(),
                among: Some("anchors".to_string()),
            }),
        );
        assert!(value_claim_bindings(&SchemaDefinition::new("bare")).is_empty());
    }

    const SHELF: &str = "id: https://example.org/store\nname: store\nprefixes:\n  store: \
         https://example.org/store/\ndefault_prefix: store\nclasses:\n  Shelf:\n    \
         tree_root: true\n    slots: [id, capacity, bins]\n  Bin:\n    slots: [id, capacity, \
         items, extras, drawers, spare]\n  Drawer:\n    slots: [id, items]\nslots:\n  id: \
         {identifier: true}\n  capacity:\n    range: integer\n    annotations:\n      \
         bounds_count_of:\n        value:\n          counted_slot: items\n  bins: {range: \
         Bin, multivalued: true, inlined_as_list: true}\n  drawers: {range: Drawer, \
         multivalued: true, inlined_as_list: true}\n  spare: {range: Drawer}\n  items: {range: \
         string, multivalued: true}\n  extras: {is_a: items, range: string, multivalued: true}\n";

    fn shelf_schema() -> SchemaDefinition {
        parse(SHELF)
    }

    fn exceeded_bounds(data: &str) -> Vec<CountBoundExceeded> {
        exceeded_in(&shelf_schema(), data)
    }

    fn exceeded_in(schema: &SchemaDefinition, data: &str) -> Vec<CountBoundExceeded> {
        let data: serde_norway::Value = serde_norway::from_str(data).expect("yaml");
        let set = crate::instances::InstanceSet::from_linkml_data(schema, &data);
        let mut found = count_bounds_exceeded(schema, &set, &count_bound_bindings(schema));
        found.sort_by(|a, b| a.record.cmp(&b.record));
        found
    }

    fn exceeded(
        record: &str,
        class: &str,
        count: usize,
        bound: i64,
        by: &str,
    ) -> CountBoundExceeded {
        CountBoundExceeded {
            record: record.to_string(),
            class: class.to_string(),
            bounding_slot: "capacity".to_string(),
            counted_slot: "items".to_string(),
            count,
            bound,
            bound_by: by.to_string(),
        }
    }

    #[test]
    fn a_held_record_over_the_bound_exceeds_it_and_one_at_the_bound_does_not() {
        assert_eq!(
            exceeded_bounds(
                "id: s1\ncapacity: 3\nbins:\n  - {id: b1, items: [a]}\n  - {id: b2, items: [a, \
                 b, c]}\n  - {id: b3, items: [a, b, c, d]}\n"
            ),
            vec![exceeded("b3", "Bin", 4, 3, "s1")]
        );
    }

    #[test]
    fn a_bound_on_a_container_with_no_identifier_bounds_what_it_holds() {
        assert_eq!(
            exceeded_bounds("capacity: 3\nbins:\n  - {id: b1, items: [a, b, c, d]}\n"),
            vec![exceeded("b1", "Bin", 4, 3, crate::instances::DATASET)]
        );
        let counting_root = parse(&SHELF.replace(
            "slots: [id, capacity, bins]",
            "slots: [id, capacity, items, bins]",
        ));
        assert_eq!(
            exceeded_in(&counting_root, "capacity: 1\nitems: [a, b]\n"),
            vec![exceeded(
                crate::instances::DATASET,
                "Shelf",
                2,
                1,
                crate::instances::DATASET
            )],
            "the container's own values are counted"
        );
        let indexing_root = parse(&SHELF.replace(
            "slots: [id, capacity, bins]",
            "slots: [id, capacity, bins, drawers]",
        ));
        assert_eq!(
            exceeded_in(
                &indexing_root,
                "bins:\n  - {id: b1, capacity: 3, drawers: [{id: d1, items: [a, b, c, d]}]}\n\
                 drawers: [d1]\n"
            ),
            vec![exceeded("d1", "Drawer", 4, 3, "b1")],
            "the record holding d1 bounds it, not the container that also lists it"
        );
    }

    #[test]
    fn a_value_counts_once_however_often_the_counted_slot_and_its_specializations_hold_it() {
        assert_eq!(
            exceeded_bounds(
                "id: s1\ncapacity: 2\nbins:\n  - {id: b1, items: [a, a, b]}\n  - {id: b2, items: \
                 [a, b], extras: [b]}\n  - {id: b3, items: [a, b], extras: [c]}\n"
            ),
            vec![exceeded("b3", "Bin", 3, 2, "s1")]
        );
    }

    #[test]
    fn the_nearest_record_setting_the_bound_supplies_it_and_an_unset_one_hides_nothing() {
        assert_eq!(
            exceeded_bounds(
                "id: s1\ncapacity: 1\nbins:\n  - {id: b1, capacity: 5, items: [a, b]}\n  - {id: \
                 b2, drawers: [{id: d1, items: [a, b]}]}\n  - {id: b3, capacity: 3, drawers: \
                 [{id: d2, items: [a, b, c, d]}]}\n"
            ),
            vec![
                exceeded("d1", "Drawer", 2, 1, "s1"),
                exceeded("d2", "Drawer", 4, 3, "b3"),
            ]
        );
    }

    #[test]
    fn an_integral_float_bound_bounds_like_its_integer() {
        assert_eq!(
            exceeded_bounds("id: s1\ncapacity: 1.0\nbins:\n  - {id: b1, items: [a, b]}\n"),
            vec![exceeded("b1", "Bin", 2, 1, "s1")]
        );
    }

    #[test]
    fn the_finding_names_its_slots_count_bound_and_bounding_record() {
        let detail = exceeded("b3", "Bin", 4, 3, "s1").detail();
        for token in [
            "`items`",
            "`Bin`",
            "4 distinct",
            "the 3",
            "`capacity`",
            "`s1`",
        ] {
            assert!(detail.contains(token), "names {token}; got: {detail}");
        }
    }

    #[test]
    fn a_malformed_nearest_declaration_shadows_the_outer_bound() {
        let schema = parse(&SHELF.replace(
            "  Drawer:\n",
            "    slot_usage:\n      capacity: {annotations: {bounds_count_of: {value: null}}}\n  \
             Drawer:\n",
        ));
        assert_eq!(
            exceeded_in(
                &schema,
                "id: s1\ncapacity: 1\nbins:\n  - {id: b1, capacity: 5, items: [a, b]}\n"
            ),
            vec![]
        );
    }

    #[test]
    fn a_value_the_slot_cannot_hold_is_not_counted() {
        assert_eq!(
            exceeded_bounds("id: s1\ncapacity: 1\nbins:\n  - {id: b1, items: [a, {x: 1}]}\n"),
            vec![]
        );
    }

    #[test]
    fn a_record_cited_but_not_held_takes_no_bound_from_its_citer() {
        assert_eq!(
            exceeded_bounds(
                "id: s1\ncapacity: 5\nbins:\n  - {id: b1, capacity: 1, spare: d1}\n  - {id: \
                 b2, drawers: [{id: d1, items: [a, b]}]}\n"
            ),
            vec![]
        );
    }

    #[test]
    fn an_unusable_nearest_bound_shadows_the_outer_one() {
        assert_eq!(
            exceeded_bounds(
                "id: s1\ncapacity: 2\nbins:\n  - {id: b1, capacity: 1.5, items: [a, b, c]}\n"
            ),
            vec![],
            "a bin's own unusable bound is the nearest, so the shelf's does not reach it"
        );
    }

    // Conformance already reports such a value; counting by it too made
    // one fault two findings.
    #[test]
    fn a_bound_outside_its_slots_value_range_is_unusable() {
        // The minimum is the slot's type's, the maximum a `slot_usage` one.
        let schema = parse(
            &SHELF
                .replace(
                    "    range: integer\n    annotations:",
                    "    range: Positive\n    annotations:",
                )
                .replace(
                    "classes:\n",
                    "types:\n  Positive: {typeof: integer, minimum_value: 1}\nclasses:\n",
                )
                .replace(
                    "  Drawer:\n",
                    "    slot_usage:\n      capacity: {maximum_value: 3}\n  Drawer:\n",
                ),
        );
        let out_of_range = "id: s1\ncapacity: 0\nbins:\n  - {id: b1, items: [a]}\n  - {id: b2, \
                            capacity: 4, items: [a, b, c, d, e]}\n  - {id: b3, capacity: 3, \
                            items: [a, b, c, d]}\n";
        assert_eq!(
            exceeded_in(&schema, out_of_range),
            vec![exceeded("b3", "Bin", 4, 3, "b3")],
            "a bound below the minimum or above the maximum bounds nothing; one at the \
             maximum still counts"
        );
        let data: serde_norway::Value = serde_norway::from_str(out_of_range).expect("yaml");
        let set = crate::instances::InstanceSet::from_linkml_data(&schema, &data);
        let mut reported: Vec<(String, &str)> = crate::validate::validate_instances(&schema, &set)
            .iter()
            .map(|v| (v.place().unwrap_or_default().to_string(), v.kind()))
            .collect();
        reported.sort();
        assert_eq!(
            reported,
            vec![
                ("b2".to_string(), "conformance/above-maximum"),
                ("b3".to_string(), "count-bound/exceeded"),
                ("s1".to_string(), "conformance/below-minimum"),
            ],
            "each unusable bound is reported once, as a value outside its range"
        );
        assert_eq!(
            exceeded_in(
                &schema,
                "id: s1\ncapacity: 4\nbins:\n  - {id: b1, items: [a, b, c, d, e]}\n  - {id: \
                 b2, capacity: 5, items: [a, b, c, d, e, f]}\n  - {id: b4, capacity: 1, items: \
                 [a, b]}\n"
            ),
            vec![
                exceeded("b1", "Bin", 5, 4, "s1"),
                exceeded("b4", "Bin", 2, 1, "b4")
            ],
            "the value range is the bounding record's: a shelf's 4 is usable though a bin's \
             would not be; a bin's unusable 5 shadows the shelf's 4; a bound at the minimum \
             counts"
        );
    }

    #[test]
    fn only_records_whose_class_carries_the_counted_slot_are_counted() {
        assert_eq!(
            exceeded_bounds(
                "id: s1\ncapacity: -1\nbins:\n  - {id: b1, drawers: [{id: d1, items: [a]}]}\n"
            ),
            vec![
                exceeded("b1", "Bin", 0, -1, "s1"),
                exceeded("d1", "Drawer", 1, -1, "s1"),
            ],
            "the shelf carries no `items`, so even an impossible bound does not count it"
        );
    }

    #[test]
    fn an_integral_float_and_its_integer_are_one_value() {
        assert_eq!(
            exceeded_bounds("id: s1\ncapacity: 1\nbins:\n  - {id: b1, items: [1, 1.0]}\n"),
            vec![]
        );
    }

    #[test]
    fn a_record_with_no_bound_above_it_is_not_counted() {
        assert_eq!(
            exceeded_bounds("id: s1\nbins:\n  - {id: b1, items: [a, b, c, d, e]}\n"),
            vec![]
        );
    }

    #[test]
    fn count_bound_declaration_defects_are_load_warnings() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Vessel:\n    tree_root: true\n    \
             slots: [rootcap, boxes]\n  Box:\n    slots: [id, capacity, items, bare, loose, \
             partial, typed, selfish, ghostly, worded, many, size, rangeless, capped, narrowed]\n    \
             slot_usage:\n      narrowed: {multivalued: false}\n      \
             size: {range: integer, annotations: {bounds_count_of: {value: {counted_slot: \
             items}}}}\n  Label:\n    slots: [size]\nslots:\n  id: {identifier: true}\n  \
             boxes: {range: Box, multivalued: true, inlined_as_list: true}\n  items: {range: \
             string, multivalued: true}\n  capacity: {range: integer, annotations: \
             {bounds_count_of: {value: {counted_slot: items}}}}\n  rootcap: {range: integer, \
             annotations: {bounds_count_of: {value: {counted_slot: items}}}}\n  bare: {range: \
             integer, annotations: {bounds_count_of: {value: null}}}\n  loose: {range: integer, \
             annotations: {bounds_count_of: {value: {counted_slot: items, extra: 1}}}}\n  \
             partial: {range: integer, annotations: {bounds_count_of: {value: {}}}}\n  typed: \
             {range: integer, annotations: {bounds_count_of: {value: {counted_slot: 3}}}}\n  \
             selfish: {range: integer, annotations: {bounds_count_of: {value: {counted_slot: \
             selfish}}}}\n  ghostly: {range: integer, annotations: {bounds_count_of: {value: \
             {counted_slot: ghost}}}}\n  worded: {range: string, annotations: {bounds_count_of: \
             {value: {counted_slot: items}}}}\n  orphan: {range: integer, annotations: \
             {bounds_count_of: {value: {counted_slot: items}}}}\n  many: {range: integer, \
             multivalued: true, annotations: {bounds_count_of: {value: {counted_slot: items}}}}\n  \
             capped: {range: integer, maximum_cardinality: 3, annotations: {bounds_count_of: \
             {value: {counted_slot: items}}}}\n  narrowed: {range: integer, multivalued: true, \
             annotations: {bounds_count_of: {value: {counted_slot: items}}}}\n  \
             size: {range: string}\n  rangeless: {annotations: {bounds_count_of: {value: \
             {counted_slot: items}}}}\n",
        );
        let issues = count_bound_declaration_issues(&schema);
        let has = |slot: &str, needle: &str| {
            issues
                .iter()
                .any(|i| i.slot == slot && i.detail.contains(needle))
        };
        for (slot, needle) in [
            ("bare", "mapping"),
            ("loose", "`extra`"),
            ("partial", "needs `counted_slot`"),
            ("typed", "`counted_slot` must be a string"),
            ("selfish", "itself"),
            ("ghostly", "`ghost`"),
            ("worded", "`string`"),
            ("rangeless", "no range"),
            ("orphan", "no class carries"),
            ("rootcap", "tree_root"),
            ("many", "multivalued"),
            ("capped", "multivalued"),
        ] {
            assert!(
                has(slot, needle),
                "`{slot}`'s defect names {needle}: {issues:?}"
            );
        }
        assert!(
            !issues
                .iter()
                .any(|i| ["capacity", "size", "narrowed"].contains(&i.slot.as_str())),
            "a well-formed declaration has no defects, one in a class's `slot_usage` is not \
             judged by another class carrying the slot, and a slot its class's `slot_usage` \
             makes single-valued holds a bound: {issues:?}"
        );
        assert_eq!(
            count_bound_declaration_issues(&shelf_schema()),
            vec![],
            "an identified root and its records carry the bound with no defect"
        );
        let bindings = count_bound_bindings(&schema);
        assert_eq!(
            bindings.governing(&["Box".to_string()], "bare"),
            Some(&CountBound::Malformed),
            "a defective declaration still binds, and bounds nothing"
        );
        assert_eq!(
            bindings.governing(&["Box".to_string()], "capacity"),
            Some(&CountBound::Of {
                counted_slot: "items".to_string()
            }),
        );
    }

    #[test]
    fn a_value_claim_citing_no_record_of_the_dataset_is_uncheckable() {
        let wine = parse(
            "id: https://example.org/wine\nname: wine\nprefixes:\n  wine: https://example.org/wine/\n\
             default_prefix: wine\nclasses:\n  Cellar:\n    tree_root: true\n    attributes:\n      \
             wines: {range: Wine, multivalued: true, inlined_as_list: true}\n  Wine:\n    \
             attributes:\n      id: {identifier: true}\n      color: {}\n",
        );
        let bench = parse(
            "id: https://example.org/bench\nname: bench\nprefixes:\n  bench: https://example.org/bench/\n\
             default_prefix: bench\nclasses:\n  Question:\n    tree_root: true\n    attributes:\n      \
             id: {identifier: true}\n      expected_values:\n        range: ExpectedValue\n        \
             multivalued: true\n        annotations:\n          asserts_value:\n            value:\n              \
             record_slot: record\n              slot_slot: slot\n              value_slot: value\n  \
             ExpectedValue:\n    attributes:\n      id: {identifier: true}\n      record: {range: \
             uriorcurie}\n      slot: {}\n      value: {}\n",
        );
        let sets = [crate::instances::InstanceSet::from_linkml_data(
            &wine,
            &serde_norway::from_str("wines:\n  - {id: bordeaux, color: red}\n").expect("yaml"),
        )];
        let set = crate::instances::InstanceSet::from_linkml_data(
            &bench,
            &serde_norway::from_str("id: q1\nexpected_values: [red]\n").expect("yaml"),
        );
        let out = value_claims(
            &bench,
            &set,
            &value_claim_bindings(&bench),
            &SiblingRecords::index(&[SiblingGraph {
                entry: "wine",
                schema: &wine,
                sets: &sets,
            }]),
        );
        assert_eq!(
            out.uncheckable
                .iter()
                .map(|u| u.message())
                .collect::<Vec<_>>(),
            vec![
                "value claim `red` could not be checked: the entry names no record of this dataset"
            ],
            "an id at a claim slot holding references cites a record, and none answers to it"
        );
    }

    #[test]
    fn value_claims_read_the_claimed_value_by_the_sibling_slots_range() {
        let wine = parse(
            "id: https://example.org/wine\nname: wine\nprefixes:\n  wine: https://example.org/wine/\n  vin: \
             https://example.org/vin/\ndefault_prefix: wine\nclasses:\n  Cellar:\n    tree_root: true\n    slots: [id, wines, \
             regions]\n  Wine:\n    slots: [id, color, confidence, vintage, grapes, region, verdict, \
             blend, homepage, organic, contact, serial]\n  Region:\n    slots: [id]\nenums:\n  Color:\n    permissible_values:\n      \
             red: {}\n      white: {}\n      rose: {text: blush}\nslots:\n  id: {identifier: true}\n  wines: {range: Wine, \
             multivalued: true, inlined_as_list: true}\n  regions: {range: Region, multivalued: true, \
             inlined_as_list: true}\n  color: {range: Color}\n  confidence: {range: float}\n  \
             vintage: {range: integer}\n  grapes: {range: string, multivalued: true}\n  region: \
             {range: Region}\n  verdict: {range: string}\n  homepage: {range: uriorcurie}\n  \
             organic: {range: boolean}\n  contact: {range: uri}\n  serial: {range: integer}\n  blend:\n    any_of:\n      - range: string\n      - range: Region\n",
        );
        let full: serde_norway::Value = serde_norway::from_str(
            "id: cellar\nregions:\n  - {id: medoc}\nwines:\n  - {id: bordeaux, color: red, \
             confidence: 0.9, vintage: 2018, grapes: [merlot, cabernet], region: medoc, homepage: \
             'wine:site', organic: true, contact: 'mailto:a@example.org', serial: \
             9007199254740993}\n  - {id: plain, color: white, confidence: 1, contact: front-desk}\n  - {id: pinkie, color: \
             blush}\n",
        )
        .expect("yaml");
        let preview: serde_norway::Value =
            serde_norway::from_str("id: cellar\nwines:\n  - {id: bordeaux, color: white}\n")
                .expect("yaml");
        let full = crate::instances::InstanceSet::from_linkml_data(&wine, &full);
        let both = [
            full.clone(),
            crate::instances::InstanceSet::from_linkml_data(&wine, &preview),
        ];
        let bench = parse(
            "id: https://example.org/bench\nname: bench\nprefixes:\n  bench: \
             https://example.org/bench/\n  wine: https://example.org/wine/\ndefault_prefix: bench\n\
             classes:\n  Bench:\n    tree_root: true\n    slots: [id, questions, probes, audits, \
             reviews, anchors, expected_values]\n  Review:\n    slots: [id, citations, expected_values]\n  Audit:\n    slots: \
             [id, urls, checked_values, broken_values, sighted_values]\n  Probe:\n    \
             slots: [id, expected_values]\n  Question:\n    \
             slots: [id, anchors, citations, expected_values]\n  ExpectedValue:\n    slots: [record, \
             slot, value]\n  DomainRecord:\n    slots: [id]\n  Sighting:\n    slots: [seen, slot, value]\nslots:\n  id: {identifier: true}\n  seen: {range: uriorcurie}\n  sighted_values:\n    range: Sighting\n    multivalued: true\n    inlined_as_list: true\n    annotations:\n      asserts_value:\n        value:\n          record_slot: seen\n          slot_slot: slot\n          value_slot: value\n  \
             questions: {range: Question, multivalued: true, inlined_as_list: true}\n  probes: \
             {range: Probe, multivalued: true, inlined_as_list: true}\n  audits: {range: Audit, \
             multivalued: true, inlined_as_list: true}\n  reviews: {range: Review, multivalued: \
             true, inlined_as_list: true}\n  urls: {range: uri, multivalued: true}\n  \
             checked_values:\n    range: ExpectedValue\n    multivalued: true\n    inlined_as_list: \
             true\n    annotations:\n      asserts_value:\n        value:\n          record_slot: \
             record\n          slot_slot: slot\n          value_slot: value\n          among: urls\n  \
             broken_values:\n    range: ExpectedValue\n    multivalued: true\n    inlined_as_list: \
             true\n    annotations:\n      asserts_value:\n        value: null\n  anchors: \
             {range: DomainRecord, multivalued: true}\n  citations: {is_a: anchors, range: \
             DomainRecord, multivalued: true}\n  record: {range: DomainRecord}\n  slot: {range: \
             string}\n  value: {range: string}\n  expected_values:\n    range: ExpectedValue\n    \
             multivalued: true\n    inlined_as_list: true\n    annotations:\n      asserts_value:\n        \
             value:\n          record_slot: record\n          slot_slot: slot\n          \
             value_slot: value\n          among: anchors\n",
        );
        let bindings = value_claim_bindings(&bench);
        let check_in = |sets: &[crate::instances::InstanceSet], entry: &str| {
            let data: serde_norway::Value = serde_norway::from_str(&format!(
                "id: b1\nquestions:\n  - id: q1\n    anchors: [wine:bordeaux, wine:ghost, wine:pinkie]\n    \
                 citations: [wine:plain]\n    expected_values:\n      - {entry}\n"
            ))
            .expect("yaml");
            let set = crate::instances::InstanceSet::from_linkml_data(&bench, &data);
            value_claims(
                &bench,
                &set,
                &bindings,
                &SiblingRecords::index(&[SiblingGraph {
                    entry: "wine",
                    schema: &wine,
                    sets,
                }]),
            )
        };
        let check = |entry: &str| check_in(std::slice::from_ref(&full), entry);

        let vessel: serde_norway::Value = serde_norway::from_str(
            "anchors: [wine:bordeaux]\nexpected_values:\n  - {record: wine:bordeaux, slot: color, \
             value: white}\n",
        )
        .expect("yaml");
        let on_vessel = value_claims(
            &bench,
            &crate::instances::InstanceSet::from_linkml_data(&bench, &vessel),
            &bindings,
            &SiblingRecords::index(&[SiblingGraph {
                entry: "wine",
                schema: &wine,
                sets: std::slice::from_ref(&full),
            }]),
        );
        assert_eq!(
            (
                on_vessel.claims,
                on_vessel
                    .failures
                    .iter()
                    .map(|f| f.entry.as_str())
                    .collect::<Vec<_>>()
            ),
            (1, vec!["expected_values[0]"]),
            "a container with no identifier states its claim too: {on_vessel:?}"
        );

        for entry in [
            "{record: wine:bordeaux, slot: color, value: red}",
            "{record: wine:bordeaux, slot: confidence, value: '0.9'}",
            "{record: wine:bordeaux, slot: vintage, value: '2018'}",
            "{record: wine:bordeaux, slot: grapes, value: cabernet}",
            "{record: wine:bordeaux, slot: region, value: medoc}",
            "{record: wine:bordeaux, slot: region, value: 'wine:medoc'}",
            "{record: 'https://example.org/wine/bordeaux', slot: region, value: \
             'https://example.org/wine/medoc'}",
            "{record: wine:plain, slot: color, value: white}",
            "{record: wine:bordeaux, slot: homepage, value: 'https://example.org/wine/site'}",
            "{record: wine:bordeaux, slot: organic, value: 'True'}",
            "{record: wine:pinkie, slot: color, value: rose}",
            "{record: wine:pinkie, slot: color, value: blush}",
            "{record: wine:bordeaux, slot: contact, value: 'mailto:a@example.org'}",
            "{record: wine:bordeaux, slot: serial, value: '9007199254740993'}",
            "{record: wine:plain, slot: confidence, value: '1.0'}",
            "{record: wine:plain, slot: contact, value: front-desk}",
        ] {
            let holds = check(entry);
            assert_eq!(
                (holds.claims, holds.failed_claims, holds.uncheckable.len()),
                (1, 0, 0),
                "{entry} holds: {holds:?}"
            );
        }

        let sighted: serde_norway::Value = serde_norway::from_str(
            "id: b1\naudits:\n  - id: a2\n    sighted_values:\n      - {seen: 'wine:bordeaux', \
             slot: color, value: red}\n",
        )
        .expect("yaml");
        let sighted = value_claims(
            &bench,
            &crate::instances::InstanceSet::from_linkml_data(&bench, &sighted),
            &bindings,
            &SiblingRecords::index(&[SiblingGraph {
                entry: "wine",
                schema: &wine,
                sets: std::slice::from_ref(&full),
            }]),
        );
        assert_eq!(
            (
                sighted.claims,
                sighted.failed_claims,
                sighted.uncheckable.len()
            ),
            (1, 0, 0),
            "a record named by a scalar IRI or CURIE is read like a reference: {sighted:?}"
        );

        let failure = |entry: &str| {
            let failed = check(entry);
            assert_eq!(
                (
                    failed.claims,
                    failed.failed_claims,
                    failed.uncheckable.len()
                ),
                (1, 1, 0),
                "{entry} is evaluated and fails: {failed:?}"
            );
            failed.failures
        };
        let kinds = |failures: &[FailedValueClaim]| {
            failures.iter().map(|f| f.kind.clone()).collect::<Vec<_>>()
        };
        let differs = |actual: &[&str]| ValueClaimFailureKind::Differs {
            sibling: "wine".to_string(),
            actual: actual.iter().map(|a| a.to_string()).collect(),
        };
        let wrong_color = failure("{record: wine:bordeaux, slot: color, value: white}");
        assert_eq!(kinds(&wrong_color), [differs(&["red"])]);
        assert_eq!(
            wrong_color[0].message(),
            "value claim `q1.expected_values[0]`: claims https://example.org/wine/bordeaux \
             carries `white` at `color`, but in `wine` it carries `red`"
        );
        assert_eq!(
            kinds(&failure(
                "{record: wine:bordeaux, slot: confidence, value: '0.85'}"
            )),
            [differs(&["0.9"])]
        );
        assert_eq!(
            kinds(&failure(
                "{record: wine:bordeaux, slot: organic, value: 'false'}"
            )),
            [differs(&["true"])]
        );
        assert_eq!(
            kinds(&failure(
                "{record: wine:bordeaux, slot: serial, value: '9007199254740992'}"
            )),
            [differs(&["9007199254740993"])],
            "integers compare exactly, past the range a float holds"
        );
        assert_eq!(
            kinds(&failure(
                "{record: wine:bordeaux, slot: contact, value: 'mailto:b@example.org'}"
            )),
            [differs(&["mailto:a@example.org"])],
            "a scheme neither schema declares as a prefix is compared as written"
        );
        assert_eq!(
            kinds(&failure(
                "{record: wine:bordeaux, slot: grapes, value: syrah}"
            )),
            [differs(&["merlot", "cabernet"])],
            "a value missing from a multivalued slot lists every value the record carries"
        );
        let unset = failure("{record: wine:plain, slot: verdict, value: good}");
        assert_eq!(
            kinds(&unset),
            [ValueClaimFailureKind::Unset {
                sibling: "wine".to_string()
            }]
        );
        assert!(
            unset[0]
                .message()
                .ends_with("but in `wine` it carries no value there"),
            "{}",
            unset[0].message()
        );
        let uncarried = failure("{record: wine:bordeaux, slot: body, value: full}");
        assert_eq!(
            kinds(&uncarried),
            [ValueClaimFailureKind::SlotNotCarried {
                sibling: "wine".to_string(),
                class: "Wine".to_string()
            }]
        );
        assert!(
            uncarried[0]
                .message()
                .ends_with("but `body` is not a slot of its class `Wine` in `wine`"),
            "{}",
            uncarried[0].message()
        );
        let data: serde_norway::Value = serde_norway::from_str(
            "id: b1\nquestions:\n  - id: q1\n    anchors: [wine:plain]\n    expected_values:\n      \
             - {record: wine:bordeaux, slot: color, value: red}\n      - {record: wine:bordeaux, \
             slot: color, value: purple}\nprobes:\n  - id: p1\n    expected_values:\n      - \
             {record: wine:bordeaux, slot: color, value: red}\naudits:\n  - id: a1\n    urls: \
             ['https://example.org/wine/bordeaux']\n    checked_values:\n      - {record: \
             wine:bordeaux, slot: color, value: red}\n    broken_values:\n      - {record: \
             wine:bordeaux, slot: color, value: red}\n",
        )
        .expect("yaml");
        let set = crate::instances::InstanceSet::from_linkml_data(&bench, &data);
        let not_among = value_claims(
            &bench,
            &set,
            &bindings,
            &SiblingRecords::index(&[SiblingGraph {
                entry: "wine",
                schema: &wine,
                sets: std::slice::from_ref(&full),
            }]),
        );
        let not_among_q1 = ValueClaimFailureKind::NotAmong {
            container: "q1".to_string(),
            among: "anchors".to_string(),
        };
        assert_eq!(
            (
                not_among.claims,
                not_among.failed_claims,
                not_among
                    .failures
                    .iter()
                    .map(|f| (f.entry.as_str(), f.kind.clone()))
                    .collect::<Vec<_>>()
            ),
            (
                3,
                2,
                vec![
                    ("q1.expected_values[0]", not_among_q1.clone()),
                    ("q1.expected_values[1]", not_among_q1)
                ]
            ),
            "a record outside the anchors fails, whether its value agrees or cannot be read, \
             and one among a uri-ranged `among` holds: {not_among:?}"
        );
        assert_eq!(
            not_among.failures[0].message(),
            "value claim `q1.expected_values[0]`: https://example.org/wine/bordeaux is not among \
             `q1`'s `anchors`"
        );
        let mut uncheckable_entries: Vec<String> =
            not_among.uncheckable.iter().map(|u| u.message()).collect();
        uncheckable_entries.sort();
        assert_eq!(
            uncheckable_entries,
            [
                "value claim `a1.broken_values[0]` could not be checked: the declaration is \
                 defective (see the schema's load warnings)",
                "value claim `p1.expected_values[0]` could not be checked: `p1`'s class does not \
                 carry `anchors`, so whether the record is among it cannot be decided"
            ],
            "a defective declaration, and a container that cannot hold `among`, leave the \
             claim uncheckable, not failed"
        );

        let shared = check_in(&both, "{record: wine:bordeaux, slot: color, value: red}");
        assert_eq!(
            (shared.claims, shared.failed_claims, kinds(&shared.failures)),
            (1, 1, vec![differs(&["white"])]),
            "a record two sibling datasets mint must agree in each: {shared:?}"
        );

        let uncheckable = |entry: &str| {
            let out = check(entry);
            assert_eq!(
                (out.claims, out.uncheckable.len()),
                (0, 1),
                "{entry} is uncheckable: {out:?}"
            );
            out.uncheckable[0].message()
        };
        for (entry, reason) in [
            (
                "{record: wine:bordeaux, slot: confidence, value: zero point nine}",
                "`zero point nine` is not a number",
            ),
            (
                "{record: wine:bordeaux, slot: vintage, value: '2018.5'}",
                "`2018.5` is not an integer",
            ),
            (
                "{record: wine:bordeaux, slot: color, value: purple}",
                "`purple` is not a permissible value of `Color`",
            ),
            (
                "{record: wine:bordeaux, slot: confidence, value: 0.9}",
                "is a number, not a string — quote it",
            ),
            (
                "{record: wine:bordeaux, slot: color, value: true}",
                "is a boolean, not a string — quote it",
            ),
            (
                "{record: wine:ghost, slot: color, value: red}",
                "https://example.org/wine/ghost resolves to no sibling record",
            ),
            (
                "{record: wine:bordeaux, slot: color}",
                "the entry carries no `value`",
            ),
            ("{slot: color, value: red}", "the entry carries no `record`"),
            (
                "{record: wine:bordeaux, slot: organic, value: maybe}",
                "`maybe` is not a boolean",
            ),
            (
                "{record: [wine:bordeaux, wine:plain], slot: color, value: red}",
                "`record` is a list, not a reference or IRI",
            ),
            (
                "{record: wine:bordeaux, slot: color, value: [red, white]}",
                "`value` is a list, not a string",
            ),
            (
                "{record: wine:bordeaux, slot: {a: 1}, value: red}",
                "`slot` is an object, not a string",
            ),
            (
                "{record: true, slot: color, value: red}",
                "`record` is a boolean, not a reference or IRI",
            ),
            (
                "{record: wine:bordeaux, slot: blend, value: merlot}",
                "`blend` has alternative ranges",
            ),
            (
                "{record: wine:bordeaux, slot: homepage, value: 'vin:site'}",
                "`vin:site` uses the prefix `vin`, which this schema does not declare",
            ),
            (
                "{record: wine:bordeaux, slot: region, value: 'nope:medoc'}",
                "`nope:medoc` uses the prefix `nope`, which this schema does not declare",
            ),
        ] {
            let message = uncheckable(entry);
            assert!(
                message.starts_with("value claim `q1.expected_values[0]` could not be checked: ")
                    && message.contains(reason),
                "{entry}: expected `{reason}` in {message}"
            );
        }
        for entry in ["red", "true"] {
            let message = uncheckable(entry);
            assert_eq!(
                message,
                "value claim `q1.expected_values[0]` could not be checked: the entry is not a record",
                "an entry that is not a record of this dataset is uncheckable"
            );
        }

        let data: serde_norway::Value = serde_norway::from_str(
            "id: b1\nreviews:\n  - id: r1\n    citations: [wine:plain]\n    expected_values:\n      \
             - {record: wine:plain, slot: color, value: white}\n      - {record: wine:bordeaux, \
             slot: color, value: red}\n",
        )
        .expect("yaml");
        let set = crate::instances::InstanceSet::from_linkml_data(&bench, &data);
        let specialized = value_claims(
            &bench,
            &set,
            &bindings,
            &SiblingRecords::index(&[SiblingGraph {
                entry: "wine",
                schema: &wine,
                sets: std::slice::from_ref(&full),
            }]),
        );
        assert_eq!(
            (
                specialized.claims,
                specialized.uncheckable.len(),
                specialized
                    .failures
                    .iter()
                    .map(|f| (f.entry.as_str(), f.kind.clone()))
                    .collect::<Vec<_>>()
            ),
            (
                2,
                0,
                vec![(
                    "r1.expected_values[1]",
                    ValueClaimFailureKind::NotAmong {
                        container: "r1".to_string(),
                        among: "anchors".to_string(),
                    }
                )]
            ),
            "a container carrying only a slot that specializes `among` is checked against it: \
             {specialized:?}"
        );

        // Key-identified records scope under their dataset's root, so two
        // datasets each hold their own `p1`.
        let estate = parse(
            "id: https://example.org/estate\nname: estate\nprefixes:\n  estate: \
             https://example.org/estate/\ndefault_prefix: estate\nclasses:\n  Estate:\n    \
             tree_root: true\n    slots: [id, plots, vines]\n  Plot:\n    slots: [name]\n  Vine:\n    \
             slots: [name, plot]\nslots:\n  id: {identifier: true}\n  name: {key: true}\n  plots: \
             {range: Plot, multivalued: true, inlined_as_list: true}\n  vines: {range: Vine, \
             multivalued: true, inlined_as_list: true}\n  plot: {range: Plot}\n",
        );
        let estates = [
            "id: north\nplots:\n  - {name: p1}\n  - {name: p7}\nvines:\n  - {name: v1, plot: p1}\n",
            "id: south\nplots:\n  - {name: p1}\nvines:\n  - {name: v1, plot: p1}\n  - {name: v2, \
             plot: p7}\n",
            "id: east\nvines:\n  - {name: v4, plot: p1}\n",
        ]
        .map(|yaml| scoped_set(&estate, yaml));
        let data: serde_norway::Value = serde_norway::from_str(
            &"id: b1\naudits:\n  - id: a1\n    urls: [E/north/v1, E/south/v1, E/south/v2, \
              E/east/v4]\n    checked_values:\n      - {record: E/north/v1, slot: plot, value: \
              E/north/p1}\n      - {record: E/north/v1, slot: plot, value: p1}\n      - {record: \
              E/south/v1, slot: plot, value: E/north/p1}\n      - {record: E/south/v2, slot: plot, \
              value: E/north/p7}\n      - {record: E/east/v4, slot: plot, value: E/north/p1}\n      \
              - {record: E/east/v4, slot: plot, value: E/p1}\n"
                .replace("E/", "https://example.org/estate/"),
        )
        .expect("yaml");
        let set = crate::instances::InstanceSet::from_linkml_data(&bench, &data);
        let scoped = value_claims(
            &bench,
            &set,
            &bindings,
            &SiblingRecords::index(&[SiblingGraph {
                entry: "estate",
                schema: &estate,
                sets: &estates,
            }]),
        );
        let other_plot = ValueClaimFailureKind::Differs {
            sibling: "estate".to_string(),
            actual: vec!["p1".to_string()],
        };
        assert_eq!(
            (
                scoped.claims,
                scoped.uncheckable.len(),
                scoped
                    .failures
                    .iter()
                    .map(|f| (f.entry.as_str(), f.kind.clone()))
                    .collect::<Vec<_>>()
            ),
            (
                6,
                0,
                vec![
                    ("a1.checked_values[2]", other_plot.clone()),
                    ("a1.checked_values[4]", other_plot)
                ]
            ),
            "a reference is read in the dataset that states it, then as the one record of \
             that id among the sibling's datasets, then as the id's plain expansion: {scoped:?}"
        );
    }

    /// A malformed absence declaration warns instead of silently
    /// narrowing or widening the check: an unknown field is named, a
    /// `via_slot` no class carries is named (and the binding stays,
    /// reported uncheckable downstream rather than silently widened),
    /// and an annotated slot no class carries is named.
    #[test]
    fn absence_declaration_defects_are_load_warnings() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nslots:\n  unconnected:\n    range: uri\n    \
             annotations:\n      asserts_absence:\n        value:\n          via_slot: ghost\n          \
             joint_referent: true\n  orphan:\n    range: uri\n    annotations:\n      \
             asserts_absence:\n        value: null\nclasses:\n  Bench:\n    slots: \
             [unconnected]\n",
        );
        let issues = absence_declaration_issues(&schema);
        let details: Vec<&str> = issues.iter().map(|i| i.detail.as_str()).collect();
        assert!(
            details.iter().any(|d| d.contains("joint_referent")),
            "the unknown field is named; got: {details:?}"
        );
        assert!(
            details
                .iter()
                .any(|d| d.contains("ghost") && d.contains("no class")),
            "the missing via target is named; got: {details:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.slot == "orphan" && i.detail.contains("no class")),
            "the annotated-but-uncarried slot is named; got: {issues:?}"
        );
        let messages = schema_load_diagnostics(&schema);
        assert!(
            messages
                .iter()
                .any(|m| m.kind == kind::ABSENCE_CLAIM_INVALID_DECLARATION
                    && m.message.contains("asserts_absence")),
            "the load diagnostics carry the warnings; got: {messages:?}"
        );
        assert_eq!(
            absence_bindings(&schema).by_slot.keys().collect::<Vec<_>>(),
            vec!["orphan", "unconnected"],
            "defective declarations still bind; the defect is the warning's job"
        );
    }

    /// A slot annotated `expand_against: <slot>` declares that its
    /// scheme-less values expand against the named slot's value on the
    /// same record. Scope follows the absence declarations: top-level
    /// binds schema-wide, a class's own declaration binds that class,
    /// `slot_usage` overrides.
    #[test]
    fn expansion_declarations_read_every_annotated_slot() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nslots:\n  expected_anchors:\n    range: uri\n    \
             multivalued: true\n    annotations:\n      expand_against: target_schema\n  \
             target_schema:\n    range: uri\n  other_base:\n    range: uri\nclasses:\n  \
             Question:\n    slots: [expected_anchors, target_schema, other_base]\n    \
             slot_usage:\n      expected_anchors:\n        annotations:\n          \
             expand_against: other_base\n  Other:\n    slots: [expected_anchors, \
             target_schema]\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert_eq!(
            bindings.governing(&["Other".to_string()], "expected_anchors"),
            Some(&"target_schema".to_string()),
            "the top-level declaration governs a class without its own"
        );
        assert_eq!(
            bindings.governing(&["Question".to_string()], "expected_anchors"),
            Some(&"other_base".to_string()),
            "slot_usage overrides the top-level declaration for its class"
        );
        assert!(
            issues.iter().all(|i| !i.detail.contains("expand")),
            "well-formed declarations raise no issue; got: {issues:?}"
        );
    }

    /// The contract-schema shape: a
    /// class-ranged anchor slot whose range class exists only to type
    /// anchors into another graph. Expansion is allowed exactly when no
    /// site could still declare a local record of that class — every
    /// slot ranging it is itself declared external — and refused, naming
    /// the blocking site, while one is not.
    #[test]
    fn a_class_ranged_slot_expands_when_its_range_class_has_no_local_home() {
        let base = "id: https://example.org/cqa\nname: cqa\ndefault_range: string\nclasses:\n  \
                    Benchmark:\n    tree_root: true\n    slots: [id, target_schema, questions]\n  \
                    CompetencyQuestionAnswer:\n    slots: [id, target_schema, expected_anchors, \
                    unconnected_anchors]\n  DomainRecord:\n    slots: [id]\nslots:\n  id: \
                    {identifier: true}\n  target_schema: {range: uri}\n  questions: {range: \
                    CompetencyQuestionAnswer, multivalued: true}\n";

        // Only one of the two DomainRecord-ranged slots is declared
        // external: a local DomainRecord is still conceivable through the
        // other, so the declaration is refused naming it.
        let half = parse(&format!(
            "{base}  expected_anchors:\n    range: DomainRecord\n    multivalued: true\n    \
             annotations:\n      expand_against: target_schema\n  unconnected_anchors:\n    \
             range: DomainRecord\n    multivalued: true\n"
        ));
        let (bindings, issues) = expansion_declarations(&half);
        assert!(
            bindings.is_empty(),
            "one unannotated site keeps the class locally declarable"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.detail.contains("unconnected_anchors")),
            "the refusal names the blocking site; got: {issues:?}"
        );

        // Every DomainRecord-ranged slot declared external: no local
        // record can exist, so bare values are unambiguous and both bind.
        let full = parse(&format!(
            "{base}  expected_anchors:\n    range: DomainRecord\n    multivalued: true\n    \
             annotations:\n      expand_against: target_schema\n  unconnected_anchors:\n    \
             range: DomainRecord\n    multivalued: true\n    annotations:\n      \
             expand_against: target_schema\n"
        ));
        let (bindings, issues) = expansion_declarations(&full);
        assert!(
            issues.is_empty(),
            "no local home, no defect; got: {issues:?}"
        );
        assert_eq!(
            bindings.governing(
                &["CompetencyQuestionAnswer".to_string()],
                "expected_anchors"
            ),
            Some(&"target_schema".to_string()),
            "the class-ranged anchor slot binds"
        );

        // A tree_root collection ranging the class is a local home
        // whatever the anchor slots declare.
        let rooted = parse(
            &format!(
                "{base}  records: {{range: DomainRecord, multivalued: true}}\n  \
             expected_anchors:\n    range: DomainRecord\n    multivalued: true\n    \
             annotations:\n      expand_against: target_schema\n  unconnected_anchors:\n    \
             range: DomainRecord\n    multivalued: true\n    annotations:\n      \
             expand_against: target_schema\n"
            )
            .replace(
                "slots: [id, target_schema, questions]",
                "slots: [id, target_schema, questions, records]",
            ),
        );
        let (bindings, issues) = expansion_declarations(&rooted);
        assert!(
            bindings.is_empty(),
            "a collection slot ranging the class keeps it locally declarable"
        );
        assert!(
            issues.iter().any(|i| i.detail.contains("records")),
            "the refusal names the collection site; got: {issues:?}"
        );
    }

    /// Only declarations that actually bind vouch for their sites: one
    /// refused for its own defect leaves its slot an ordinary reference
    /// slot, so a sibling declaration sharing the range class is refused
    /// too rather than binding on a promise nothing keeps.
    #[test]
    fn a_refused_declaration_does_not_vouch_for_its_site() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Q:\n    slots: [expected_anchors, \
             unconnected_anchors, target_schema]\n  DomainRecord:\n    slots: [target_schema]\nslots:\n  \
             target_schema: {range: uri}\n  expected_anchors:\n    range: DomainRecord\n    \
             multivalued: true\n    annotations:\n      expand_against: target_schema\n  \
             unconnected_anchors:\n    range: DomainRecord\n    multivalued: true\n    \
             annotations:\n      expand_against: ghost\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(
            bindings.is_empty(),
            "the sibling of a refused declaration is refused too; got: {bindings:?}"
        );
        assert!(
            issues.iter().any(|i| i.detail.contains("ghost")),
            "the ghost base is reported; got: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.slot == "expected_anchors" && i.detail.contains("unconnected_anchors")),
            "the sibling refusal names the no-longer-external site; got: {issues:?}"
        );
    }

    /// Refusals cascade to a fixpoint: a declaration blocked through one
    /// of its range classes stops vouching for the others, refusing the
    /// declarations that leaned on it.
    #[test]
    fn a_blocked_declaration_stops_vouching_and_the_refusal_cascades() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  C:\n    slots: [a, b, u, base]\n  \
             Item: {}\n  Widget: {}\nslots:\n  base: {range: uri}\n  a:\n    range: Item\n    \
             multivalued: true\n    annotations:\n      expand_against: base\n  b:\n    \
             multivalued: true\n    any_of:\n      - range: Item\n      - range: Widget\n    \
             annotations:\n      expand_against: base\n  u:\n    range: Widget\n    \
             multivalued: true\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(
            bindings.is_empty(),
            "b is blocked through Widget, so a is blocked through b; got: {bindings:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.slot == "b" && i.detail.contains("`u`")),
            "b's refusal names u; got: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.slot == "a" && i.detail.contains("`b`")),
            "a's refusal names b, whose refusal un-vouched the Item site; got: {issues:?}"
        );
    }

    /// A class-scoped declaration vouches only for its own class's
    /// site: the same-named slot on another class, unannotated, is a
    /// blocker, not a beneficiary.
    #[test]
    fn a_class_scoped_declaration_vouches_only_for_its_own_class() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Q:\n    slots: [anchors, base]\n    \
             slot_usage:\n      anchors:\n        annotations:\n          expand_against: base\n  \
             R:\n    slots: [anchors, base]\n  Item: {}\nslots:\n  base: {range: uri}\n  \
             anchors:\n    range: Item\n    multivalued: true\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(
            bindings.is_empty(),
            "class R's unannotated site blocks Q's declaration; got: {bindings:?}"
        );
        assert!(
            issues.iter().any(|i| i.detail.contains("`R`")),
            "the refusal names the other class's site; got: {issues:?}"
        );
    }

    /// A range class that is itself a `tree_root` has local records as
    /// document roots, with no ranging slot needed — its declarations
    /// are refused outright.
    #[test]
    fn a_tree_root_range_class_is_a_local_home() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Node:\n    tree_root: true\n    \
             slots: [id, base_ns, parent]\nslots:\n  id: {identifier: true}\n  base_ns: {range: \
             uri}\n  parent:\n    range: Node\n    annotations:\n      expand_against: base_ns\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(bindings.is_empty(), "got: {bindings:?}");
        assert!(
            issues
                .iter()
                .any(|i| i.slot == "parent" && i.detail.contains("root")),
            "the refusal says the class's records are document roots; got: {issues:?}"
        );
    }

    /// Local records of a class also exist through its `is_a` family: a
    /// site ranging an ancestor can materialize a record of the class by
    /// type designator, so an unannotated ancestor-ranged site blocks.
    #[test]
    fn an_ancestor_ranged_site_blocks_the_descendants_declaration() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Benchmark:\n    tree_root: true\n    \
             slots: [id, records, expected_anchors, target_schema]\n  Entity:\n    slots: [id]\n  \
             DomainRecord:\n    is_a: Entity\nslots:\n  id: {identifier: true}\n  target_schema: \
             {range: uri}\n  records:\n    range: Entity\n    multivalued: true\n  \
             expected_anchors:\n    range: DomainRecord\n    multivalued: true\n    \
             annotations:\n      expand_against: target_schema\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(bindings.is_empty(), "got: {bindings:?}");
        assert!(
            issues
                .iter()
                .any(|i| i.slot == "expected_anchors" && i.detail.contains("records")),
            "the ancestor-ranged site is the blocker; got: {issues:?}"
        );
    }

    /// Every schema-load kind the kind list names is one a load emits: the
    /// diagnostics' kinds here, each from a schema that raises it, and the
    /// loader's own (a reader's drop, an override, a released
    /// identifier-key pair, no `tree_root`) in the loader's tests.
    #[test]
    fn every_listed_schema_load_kind_is_raised_by_some_schema() {
        let families = "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    slots: [anchor, \
             pinned, claims, empties, capped]\nslots:\n  empties:\n    range: string\n    \
             annotations:\n      asserts_empty:\n        value: null\n  capped:\n    range: integer\n    annotations:\n      \
             bounds_count_of:\n        value: null\n  anchor:\n    range: uri\n    annotations:\n      \
             expand_against: anchor\n  pinned:\n    range: string\n    annotations:\n      \
             records_version_of:\n        value:\n          sibling_slot: pinned\n  claims:\n    \
             range: string\n    annotations:\n      asserts_value:\n        value: null\n  \
             orphan:\n    range: uri\n    annotations:\n      asserts_absence:\n        value: \
             null\n";
        let unmodeled = format!("name: s\nclasses:\n  C:\n    {UNKNOWN_KEY}: []\n");
        let raising: &[(&str, &str)] = &[
            (kind::SCHEMA_UNMODELED_CONSTRUCT, &unmodeled),
            (
                kind::SCHEMA_UNIQUE_KEY_NAMES_NO_SLOT,
                "name: s\nclasses:\n  Keyed:\n    unique_keys:\n      k:\n        \
                 unique_key_slots: [missing]\n",
            ),
            (
                kind::SCHEMA_DANGLING_REFERENCE,
                "name: s\nclasses:\n  C:\n    attributes:\n      a:\n        range: Nowhere\n",
            ),
            (
                kind::SCHEMA_UNEXPANDABLE_URI,
                "name: s\nprefixes:\n  ex: https://example.org/\nclasses:\n  Widget:\n    \
                 class_uri: undeclared:Widget\n",
            ),
            (
                kind::SCHEMA_SPECIALIZATION_WITHOUT_PARENT,
                "name: s\nslots:\n  anchors: {}\n  citations:\n    is_a: anchors\n\
                 classes:\n  Partial:\n    slots: [citations]\n",
            ),
            (
                kind::SCHEMA_PROPERTY_IRI_COLLISION,
                "name: s\nclasses:\n  Recipe:\n    attributes:\n      id:\n        range: \
                 string\n  Image:\n    attributes:\n      id:\n        range: string\n",
            ),
            (
                kind::SCHEMA_CLASS_IRI_COLLISION,
                "name: s\nprefixes:\n  ex: https://example.org/s/\ndefault_prefix: ex\n\
                 classes:\n  status: {}\nenums:\n  Status: {}\n",
            ),
            (kind::SCHEMA_UNTYPED_SLOT, "name: s\nslots:\n  note: {}\n"),
            (
                kind::SCHEMA_TYPE_WITHOUT_BASE,
                "name: s\ntypes:\n  Uriless:\n    uri: xsd:integer\n",
            ),
            (
                kind::SCHEMA_UNMODELED_ANNOTATION_NESTING,
                "name: t\nslots:\n  s1:\n    annotations:\n      note:\n        value: hello\n\
                 \x20       annotations:\n          provenance: curated\n",
            ),
            (
                kind::SCHEMA_UNKNOWN_PANSCHEMA_ANNOTATION,
                "name: t\nclasses:\n  C:\n    annotations:\n      panschema:label:\n        \
                 value:\n          en: Human\n",
            ),
            (
                kind::SCHEMA_IMPOSSIBLE_RULE_VALUE,
                "name: s\nenums:\n  Verdict:\n    permissible_values:\n      approved: {}\n\
                 classes:\n  Answer:\n    attributes:\n      verdict:\n        range: Verdict\n\
                 \x20   rules:\n      - preconditions:\n          slot_conditions:\n            \
                 verdict:\n              equals_string: aproved\n",
            ),
            (
                kind::SCHEMA_MULTIPLE_TREE_ROOTS,
                "name: s\nclasses:\n  A:\n    tree_root: true\n  B:\n    tree_root: true\n",
            ),
            (kind::ABSENCE_CLAIM_INVALID_DECLARATION, families),
            (kind::ANCHOR_EXPANSION_INVALID_DECLARATION, families),
            (kind::VERSION_PIN_INVALID_DECLARATION, families),
            (kind::VALUE_CLAIM_INVALID_DECLARATION, families),
            (kind::EMPTY_CLAIM_INVALID_DECLARATION, families),
            (kind::COUNT_BOUND_INVALID_DECLARATION, families),
            (
                kind::SERVER_ASSIGNED_INVALID_DECLARATION,
                "name: s\nclasses:\n  C:\n    attributes:\n      rev:\n        range: integer\n\
                 \x20       annotations:\n          server_assigned: version\n",
            ),
        ];
        for (expected, yaml) in raising {
            let load = schema_load_diagnostics(&parse(yaml));
            assert!(
                load.iter().any(|warning| warning.kind == *expected),
                "a schema raising `{expected}` is reported under it; got: {load:?}"
            );
        }
        let loaders = [
            kind::SCHEMA_CONSTRUCT_DROPPED,
            kind::SCHEMA_ROOT_OVERRIDES_IMPORT,
            kind::SCHEMA_IDENTIFIER_KEY_CONFLICT,
            kind::SCHEMA_NO_TREE_ROOT,
        ];
        assert_eq!(
            raising
                .iter()
                .map(|(kind, _)| *kind)
                .chain(loaders)
                .collect::<BTreeSet<_>>(),
            kind::ALL
                .iter()
                .copied()
                .filter(|kind| kind.starts_with("schema/") || kind.ends_with("/invalid-declaration"))
                .collect(),
            "every listed schema-load kind is raised here or by the loader"
        );
    }

    /// The schema defects `--strict` refuses, each counted under its own
    /// category of the strict gate.
    #[test]
    fn strict_counts_each_refused_kind_once_under_its_category_and_no_other_kind() {
        let mut blocking = StrictBlocking::default();
        let mut refused = BTreeSet::new();
        for kind in kind::ALL {
            if let Some(count) = blocking.count_of(kind) {
                *count += 1;
                refused.insert(*kind);
            }
            assert_eq!(
                refused_under_strict(kind),
                refused.contains(kind),
                "`{kind}` is refused exactly when it is counted"
            );
        }
        assert_eq!(
            refused,
            BTreeSet::from([
                kind::SCHEMA_UNMODELED_CONSTRUCT,
                kind::SCHEMA_DANGLING_REFERENCE,
                kind::SCHEMA_PROPERTY_IRI_COLLISION,
                kind::SCHEMA_CLASS_IRI_COLLISION,
                kind::SCHEMA_UNTYPED_SLOT,
                kind::SCHEMA_TYPE_WITHOUT_BASE,
                kind::SCHEMA_IMPOSSIBLE_RULE_VALUE,
                kind::ABSENCE_CLAIM_INVALID_DECLARATION,
                kind::ANCHOR_EXPANSION_INVALID_DECLARATION,
                kind::VERSION_PIN_INVALID_DECLARATION,
                kind::VALUE_CLAIM_INVALID_DECLARATION,
                kind::EMPTY_CLAIM_INVALID_DECLARATION,
                kind::COUNT_BOUND_INVALID_DECLARATION,
                kind::SERVER_ASSIGNED_INVALID_DECLARATION,
            ])
        );
        assert_eq!(
            blocking,
            StrictBlocking {
                unmodeled: 1,
                dangling: 1,
                colliding: 2,
                untyped: 1,
                baseless: 1,
                impossible: 1,
                slot_semantics: SLOT_SEMANTICS_FAMILIES.len(),
            }
        );
    }

    /// The strict gate's arithmetic is exact: every family contributes
    /// its own count to the total, and the slot-semantics count is the
    /// sum of every declaration family.
    #[test]
    fn strict_blocking_sums_every_family_exactly() {
        let blocking = StrictBlocking {
            unmodeled: 1,
            dangling: 2,
            colliding: 4,
            untyped: 8,
            baseless: 16,
            impossible: 32,
            slot_semantics: 64,
        };
        assert_eq!(blocking.total(), 127, "each family counts once, added");

        // One defect per family (an uncarried absence slot, a
        // self-referencing expansion and pin, a null value and empty
        // claim): the shared category counts each.
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    slots: [anchor, pinned, \
             claims, empties, capped, rev]\nslots:\n  \
             rev:\n    range: integer\n    annotations:\n      server_assigned: version\n  \
             empties:\n    range: string\n    annotations:\n      asserts_empty:\n        value: null\n  \
             capped:\n    range: integer\n    annotations:\n      bounds_count_of:\n        value: null\n  \
             anchor:\n    range: uri\n    annotations:\n      expand_against: anchor\n  \
             pinned:\n    range: string\n    annotations:\n      records_version_of:\n        value:\n          \
             sibling_slot: pinned\n  \
             claims:\n    range: string\n    annotations:\n      asserts_value:\n        value: null\n  \
             orphan:\n    range: uri\n    annotations:\n      asserts_absence:\n        value: \
             null\n",
        );
        assert_eq!(
            strict_blocking(&schema).slot_semantics,
            SLOT_SEMANTICS_FAMILIES.len(),
            "one defect from each declaration family, summed"
        );
        let load = schema_load_diagnostics(&schema);
        for (annotation, family_kind) in [
            ("asserts_absence", "absence-claim/invalid-declaration"),
            ("expand_against", "anchor-expansion/invalid-declaration"),
            ("records_version_of", "version-pin/invalid-declaration"),
            ("asserts_value", "value-claim/invalid-declaration"),
            ("asserts_empty", "empty-claim/invalid-declaration"),
            ("bounds_count_of", "count-bound/invalid-declaration"),
            ("server_assigned", "server-assigned/invalid-declaration"),
        ] {
            assert!(
                load.iter().any(|m| m.kind == family_kind
                    && refused_under_strict(m.kind)
                    && m.message.contains(annotation)),
                "a defective `{annotation}` declaration is a `{family_kind}` load warning, \
                 which --strict refuses; got: {load:?}"
            );
        }
    }

    /// The declarability guard judges the *resolved* slot, so a
    /// `slot_usage` that carries only the annotation — its range
    /// inherited from the top-level declaration, the normal LinkML
    /// spelling — is judged by that inherited class range: with another
    /// site keeping the class locally declarable, the declaration is
    /// refused naming it.
    #[test]
    fn the_class_ranged_guard_reads_the_resolved_slot() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    slots: [refs, base]\n    \
             slot_usage:\n      refs:\n        annotations:\n          expand_against: base\n  \
             Audit:\n    slots: [held_items]\n  Item: {}\nslots:\n  refs:\n    range: Item\n    \
             multivalued: true\n  held_items:\n    range: Item\n    multivalued: true\n  base:\n    \
             range: uri\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(
            bindings.governing(&["Bench".to_string()], "refs").is_none(),
            "the inherited class range is seen through the resolved view"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.detail.contains("held_items") && i.detail.contains("locally declared")),
            "the refusal names the site keeping the class declarable; got: {issues:?}"
        );
    }

    /// One defective scope drops only itself: a class's bad declaration
    /// cannot disable the schema-wide one governing every other class.
    #[test]
    fn a_defective_scope_drops_only_itself() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Q:\n    slots: [expected_anchors, \
             target_schema]\n    slot_usage:\n      expected_anchors:\n        annotations:\n          \
             expand_against: ghost\n  R:\n    slots: [expected_anchors, target_schema]\nslots:\n  \
             expected_anchors:\n    range: uri\n    multivalued: true\n    annotations:\n      \
             expand_against: target_schema\n  target_schema:\n    range: uri\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert_eq!(
            bindings.governing(&["R".to_string()], "expected_anchors"),
            Some(&"target_schema".to_string()),
            "the healthy schema-wide declaration still governs other classes"
        );
        assert!(
            issues.iter().any(|i| i.detail.contains("ghost")),
            "the defective scope is reported; got: {issues:?}"
        );
    }

    /// A self-referential declaration and one on a slot no class
    /// carries are both refused: neither can ever expand anything.
    #[test]
    fn self_referential_and_uncarried_declarations_are_refused() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    slots: [anchor]\nslots:\n  \
             anchor:\n    range: uri\n    annotations:\n      expand_against: anchor\n  \
             orphan:\n    range: uri\n    annotations:\n      expand_against: anchor\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(bindings.is_empty(), "neither declaration binds");
        assert!(
            issues.iter().any(|i| i.detail.contains("itself")),
            "self-reference is named; got: {issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.slot == "orphan" && i.detail.contains("no class carries")),
            "the uncarried slot is named; got: {issues:?}"
        );
    }

    /// The static base check follows containment: a base carried only
    /// by a class no containment path from the governed class reaches
    /// can never be supplied, while the same base on a containing
    /// class binds.
    #[test]
    fn an_unreachable_base_is_refused_at_load() {
        let unreachable = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    tree_root: true\n    \
             slots: [id, questions]\n  Question:\n    slots: [id, expected_anchors]\n  \
             Elsewhere:\n    slots: [far_base]\n  DomainRecord:\n    slots: [id]\nslots:\n  \
             id: {identifier: true}\n  questions: {range: Question, multivalued: true}\n  \
             far_base: {range: uri}\n  expected_anchors:\n    range: DomainRecord\n    \
             multivalued: true\n    annotations:\n      expand_against: far_base\n",
        );
        let (bindings, issues) = expansion_declarations(&unreachable);
        assert!(bindings.is_empty(), "an unreachable base does not bind");
        assert!(
            issues.iter().any(|i| i.slot == "expected_anchors"
                && i.detail.contains("no containment walk can supply it")),
            "the unreachable base is refused; got: {issues:?}"
        );

        let reachable = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    tree_root: true\n    \
             slots: [id, far_base, questions]\n  Question:\n    slots: [id, expected_anchors]\n  \
             DomainRecord:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  questions: \
             {range: Question, multivalued: true}\n  far_base: {range: uri}\n  \
             expected_anchors:\n    range: DomainRecord\n    multivalued: true\n    \
             annotations:\n      expand_against: far_base\n",
        );
        let (bindings, issues) = expansion_declarations(&reachable);
        assert!(
            bindings
                .governing(&["Question".to_string()], "expected_anchors")
                .is_some(),
            "a base on the containing class binds; got: {issues:?}"
        );
    }

    /// A base that itself declares `expand_against` is refused: a base
    /// is read as authored, so expansions cannot chain through it.
    #[test]
    fn a_base_that_itself_expands_is_refused() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    slots: [id, \
             target_schema, other_base, expected_anchors]\nslots:\n  id: {identifier: true}\n  \
             other_base: {range: uri}\n  target_schema:\n    range: uri\n    annotations:\n      \
             expand_against: other_base\n  expected_anchors:\n    range: uri\n    multivalued: \
             true\n    annotations:\n      expand_against: target_schema\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(
            issues
                .iter()
                .any(|i| i.slot == "expected_anchors" && i.detail.contains("cannot chain")),
            "the chained declaration is refused; got: {issues:?}"
        );
        assert!(
            bindings
                .governing(&["Bench".to_string()], "target_schema")
                .is_some(),
            "the base's own declaration, whose base is plain, still binds"
        );
    }

    /// A base that resolves class-ranged everywhere it could be
    /// supplied is refused: its values are references, not a namespace
    /// string.
    #[test]
    fn a_class_ranged_base_is_refused() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    slots: [id, primary, \
             expected_anchors]\n  DomainRecord:\n    slots: [id]\nslots:\n  id: {identifier: \
             true}\n  primary: {range: DomainRecord}\n  expected_anchors:\n    range: uri\n    \
             multivalued: true\n    annotations:\n      expand_against: primary\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(bindings.is_empty(), "a class-ranged base does not bind");
        assert!(
            issues.iter().any(|i| i.slot == "expected_anchors"
                && i.detail.contains("class-ranged")
                && i.detail.contains("references")),
            "the class-ranged base is refused with its reason; got: {issues:?}"
        );
    }

    /// A defective `expand_against` declaration warns and does not
    /// expand: a class-ranged slot's bare values are in-dataset
    /// references, a base slot no class carries can never supply a
    /// base, and a non-string annotation value names no slot.
    #[test]
    fn expansion_declaration_defects_warn_and_do_not_bind() {
        let schema = parse(
            "id: https://example.org/t\nname: t\nclasses:\n  Bench:\n    slots: [refs, \
             held_items, anchors, loose, base]\n  Item: {}\nslots:\n  refs:\n    range: Item\n    \
             multivalued: true\n    annotations:\n      expand_against: base\n  held_items:\n    \
             range: Item\n    multivalued: true\n  anchors:\n    range: uri\n    \
             annotations:\n      expand_against: ghost\n  loose:\n    range: uri\n    \
             annotations:\n      expand_against:\n        value:\n          x: y\n  base:\n    \
             range: uri\n",
        );
        let (bindings, issues) = expansion_declarations(&schema);
        assert!(
            bindings.governing(&["Bench".to_string()], "refs").is_none(),
            "a class-ranged slot does not bind"
        );
        assert!(
            bindings
                .governing(&["Bench".to_string()], "anchors")
                .is_none(),
            "an uncarried base slot does not bind"
        );
        assert!(
            bindings
                .governing(&["Bench".to_string()], "loose")
                .is_none(),
            "a non-string value does not bind"
        );
        let details: Vec<&str> = issues.iter().map(|i| i.detail.as_str()).collect();
        assert!(
            details
                .iter()
                .any(|d| d.contains("locally declared") && d.contains("held_items")),
            "the still-declarable range class is named; got: {details:?}"
        );
        assert!(
            details.iter().any(|d| d.contains("ghost")),
            "the uncarried base slot is named; got: {details:?}"
        );
        assert!(
            details.iter().any(|d| d.contains("string")),
            "the non-string value is named; got: {details:?}"
        );
        let messages = schema_load_diagnostics(&schema);
        assert!(
            messages
                .iter()
                .any(|m| m.kind == kind::ANCHOR_EXPANSION_INVALID_DECLARATION
                    && m.message.contains("expand_against")),
            "the load diagnostics carry the warnings; got: {messages:?}"
        );
    }

    /// A class-scoped declaration (attribute or `slot_usage`) binds only
    /// records of that class: another class's same-named slot holds
    /// ordinary data, not absence claims.
    #[test]
    fn a_class_scoped_declaration_does_not_claim_other_classes_data() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        // `Bench` (the tree_root) carries plain `unconnected` references;
        // an unrelated class `Audit` declares the same-named attribute
        // with the assertion.
        let mut schema = claiming_schema();
        let mut audit = crate::linkml::ClassDefinition::new("Audit");
        let mut marked = crate::linkml::SlotDefinition::new("unconnected");
        marked.range = Some("uri".to_string());
        marked.multivalued = Some(true);
        marked
            .annotations
            .insert_raw("asserts_absence", serde_norway::Value::Null);
        audit.attributes.insert("unconnected".to_string(), marked);
        schema.classes.insert("Audit".to_string(), audit);

        let set = scoped_set(
            &schema,
            "id: b1\nunconnected:\n  - cellar:w1\n  - cellar:f1\n",
        );
        let declarations = absence_bindings(&schema);
        let found = unverified_absences(
            &schema,
            &set,
            &declarations,
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            (
                found.claims,
                found.unverified.len(),
                found.uncheckable.len()
            ),
            (0, 0, 0),
            "a Bench record's values are not Audit's claims; got unverified: {:?}",
            found.unverified
        );
    }

    /// `slot_usage` overrides the top-level declaration for its class,
    /// as it does for every other LinkML slot property: the class's
    /// records use the narrowed `via_slot`, so a joining record of an
    /// excluded class does not contradict the claim.
    #[test]
    fn slot_usage_narrowing_overrides_the_top_level_declaration() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let mut schema = claiming_schema();
        // Top-level: bare assertion. The claiming class narrows to
        // records of the class named by `via` — LINKED_DATA's joining
        // record `l1` is a `Link`, so narrowing to a class that is not
        // `Link` excludes it.
        let bench = schema.classes.get_mut("Bench").unwrap();
        let unconnected = bench.attributes.get_mut("unconnected").unwrap();
        unconnected
            .annotations
            .insert_raw("asserts_absence", serde_norway::Value::Null);
        let mut narrowed = crate::linkml::SlotDefinition::new("unconnected");
        let mut via_body = serde_norway::Mapping::new();
        via_body.insert("via_slot".into(), "via".into());
        narrowed
            .annotations
            .insert_raw("asserts_absence", serde_norway::Value::Mapping(via_body));
        bench.slot_usage.insert("unconnected".to_string(), narrowed);

        // The record narrows to the sibling's `Item` class: `l1` (a
        // `Link`) joining the anchors is outside the narrowed claim.
        let set = scoped_set(
            &schema,
            "id: b1\nvia: https://example.org/cellar/Item\nunconnected:\n  - cellar:w1\n  - cellar:f1\n",
        );
        let declarations = absence_bindings(&schema);
        let found = unverified_absences(
            &schema,
            &set,
            &declarations,
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 1);
        assert!(
            found.unverified.is_empty(),
            "the slot_usage narrowing governs, so the Link join is outside the claim; got: {:?}",
            found.unverified
        );
    }

    /// A malformed `via_slot` (non-string) poisons the binding: its
    /// claims are uncheckable, never evaluated wide of the author's
    /// declaration — the same rule as a `via_slot` no class carries.
    #[test]
    fn a_malformed_via_slot_makes_claims_uncheckable_not_wider() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let mut schema = claiming_schema();
        let bench = schema.classes.get_mut("Bench").unwrap();
        let unconnected = bench.attributes.get_mut("unconnected").unwrap();
        let mut body = serde_norway::Mapping::new();
        body.insert("via_slot".into(), serde_norway::Value::Number(42.into()));
        unconnected
            .annotations
            .insert_raw("asserts_absence", serde_norway::Value::Mapping(body));

        let set = scoped_set(
            &schema,
            "id: b1\nunconnected:\n  - cellar:w1\n  - cellar:f1\n",
        );
        let declarations = absence_bindings(&schema);
        let found = unverified_absences(
            &schema,
            &set,
            &declarations,
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            found.claims, 0,
            "an uncheckable claim is not counted as evaluated"
        );
        assert_eq!(
            (found.unverified.len(), found.uncheckable.len()),
            (0, 1),
            "the poisoned binding is uncheckable, not widened; got unverified: {:?}",
            found.unverified
        );
    }

    /// A binding whose `via_slot` no class carries narrows to a class no
    /// record can name: the claims it governs are reported uncheckable —
    /// never silently widened to "no record of any kind", which is a
    /// strictly stronger check than the author declared.
    #[test]
    fn an_uncarried_via_slot_makes_claims_uncheckable_not_wider() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();
        let set = scoped_set(
            &schema,
            "id: b1\nunconnected:\n  - cellar:w1\n  - cellar:f1\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("unconnected", Some("ghost")),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            found.claims, 0,
            "an uncheckable claim is not counted as evaluated"
        );
        assert_eq!(
            found.uncheckable.len(),
            1,
            "the narrowed claim is uncheckable; got unverified: {:?}, uncheckable: {:?}",
            found.unverified,
            found.uncheckable
        );
        assert!(
            found.unverified.is_empty(),
            "an uncheckable claim is not evaluated wide; got: {:?}",
            found.unverified
        );
    }

    /// The claiming side: `anchors` carries the record's full anchor set,
    /// `unconnected` the absence claim (a subset of it), `unconnected_iris`
    /// the same claim as IRI-valued scalars, `via` the optional class
    /// narrowing.
    fn claiming_schema() -> SchemaDefinition {
        let mut schema = benchmark_schema();
        let bench = schema.classes.get_mut("Bench").unwrap();
        let mut via = crate::linkml::SlotDefinition::new("via");
        via.range = Some("uri".to_string());
        bench.attributes.insert("via".to_string(), via);
        let mut unconnected = crate::linkml::SlotDefinition::new("unconnected");
        unconnected.range = Some("DomainRecord".to_string());
        unconnected.multivalued = Some(true);
        bench
            .attributes
            .insert("unconnected".to_string(), unconnected);
        let mut unconnected_iris = crate::linkml::SlotDefinition::new("unconnected_iris");
        unconnected_iris.range = Some("uri".to_string());
        unconnected_iris.multivalued = Some(true);
        bench
            .attributes
            .insert("unconnected_iris".to_string(), unconnected_iris);
        schema
    }

    const LINKED_DATA: &str =
        "id: est\nitems:\n  - {id: w1}\n  - {id: f1}\nlinks:\n  - {id: l1, a: w1, b: f1}\n";

    #[test]
    fn a_joined_absence_claim_is_reported() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();
        let set = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\n");
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 1);
        assert_eq!(
            found.unverified.len(),
            1,
            "l1 joins the anchors; got: {found:?}"
        );
        assert_eq!(found.unverified[0].referrer, "b1");
        assert_eq!(found.unverified[0].joined_by, "l1");
        assert!(
            found.unverified[0].message().contains("does not hold"),
            "got: {}",
            found.unverified[0].message()
        );

        let reasons = |schema: &SchemaDefinition, yaml: &str| {
            unverified_absences(
                schema,
                &scoped_set(schema, yaml),
                &AbsenceBindings::schema_wide("anchors", None),
                &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
            )
            .uncheckable
            .into_iter()
            .map(|u| u.reason)
            .collect::<Vec<_>>()
        };
        for (schema, yaml) in [
            (&schema, "id: b1\nanchors: cellar:w1\n"),
            (
                &query_claiming_schema(),
                "id: b1\nqueries:\n  - {id: q1, anchors: 'cellar:w1'}\n",
            ),
        ] {
            assert_eq!(
                reasons(schema, yaml),
                vec!["`anchors` holds one value, not a list of anchors"],
                "one anchor where a list belongs is uncheckable and says why, on the \
                 container and on a record: {yaml}"
            );
        }
        assert_eq!(
            reasons(&schema, "id: b1\nanchors: [7]\n"),
            vec!["an anchor value is a number, not a reference or IRI"],
            "a number citing no record is no anchor"
        );

        let vessel = scoped_set(&schema, "anchors:\n  - cellar:w1\n  - cellar:f1\n");
        let found = unverified_absences(
            &schema,
            &vessel,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            found
                .unverified
                .iter()
                .map(|u| (u.referrer.as_str(), u.joined_by.as_str()))
                .collect::<Vec<_>>(),
            vec![(crate::instances::DATASET, "l1")],
            "a container with no identifier states its claim too; got: {found:?}"
        );
    }

    #[test]
    fn a_container_holding_the_anchors_does_not_join_them() {
        // The root references everything it holds — w1 and l1 included —
        // but holding is not joining, per the claim's own semantics.
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();
        let set = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:w1\n  - cellar:l1\n");
        assert_eq!(
            unverified_absences(
                &schema,
                &set,
                &AbsenceBindings::schema_wide("anchors", None),
                &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
            )
            .unverified,
            vec![],
            "only the exempt container references both"
        );
    }

    #[test]
    fn via_narrows_the_claim_to_one_joining_class() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();
        let joined_via_link = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\nvia: https://example.org/cellar/Link\n",
        );
        assert_eq!(
            unverified_absences(
                &schema,
                &joined_via_link,
                &AbsenceBindings::schema_wide("anchors", Some("via")),
                &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
            )
            .unverified
            .len(),
            1,
            "a Link joins them, and Links are the claimed kind"
        );
        let narrowed_elsewhere = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\nvia: https://example.org/cellar/Item\n",
        );
        assert_eq!(
            unverified_absences(
                &schema,
                &narrowed_elsewhere,
                &AbsenceBindings::schema_wide("anchors", Some("via")),
                &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
            )
            .unverified,
            vec![],
            "no Item joins the anchors, so the narrowed claim holds"
        );

        let named_via = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\nvia: Link\n",
        );
        assert_eq!(
            unverified_absences(
                &schema,
                &named_via,
                &AbsenceBindings::schema_wide("anchors", Some("via")),
                &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
            )
            .unverified
            .len(),
            1,
            "a bare class name narrows like the designator's matcher: name first, IRI second"
        );
    }

    /// A record of an `is_a` descendant belongs to the narrowed class,
    /// so it joins the anchors as that class: a claim narrowed to `Link`
    /// is broken by a `Pairing` without a second record naming `Pairing`.
    #[test]
    fn via_narrowing_counts_a_joining_record_of_a_subclass() {
        let mut sibling_schema = linked_sibling_schema();
        let mut pairing = crate::linkml::ClassDefinition::new("Pairing");
        pairing.is_a = Some("Link".to_string());
        sibling_schema
            .classes
            .insert("Pairing".to_string(), pairing);
        let mut pairings = crate::linkml::SlotDefinition::new("pairings");
        pairings.range = Some("Pairing".to_string());
        pairings.multivalued = Some(true);
        sibling_schema
            .classes
            .get_mut("Root")
            .unwrap()
            .attributes
            .insert("pairings".to_string(), pairings);
        let sibling = scoped_set(
            &sibling_schema,
            "id: est\nitems:\n  - {id: w1}\n  - {id: f1}\npairings:\n  - {id: p1, a: w1, b: f1}\n",
        );
        let schema = claiming_schema();
        let joined_by = |claim: &str, via: Option<&str>| {
            unverified_absences(
                &schema,
                &scoped_set(&schema, claim),
                &AbsenceBindings::schema_wide("anchors", via),
                &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
            )
            .unverified
            .into_iter()
            .map(|u| u.joined_by)
            .collect::<Vec<_>>()
        };
        assert_eq!(
            joined_by("id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\n", None),
            ["p1"],
            "the pairing references both anchors"
        );
        assert_eq!(
            joined_by(
                "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\nvia: Link\n",
                Some("via")
            ),
            ["p1"],
            "a Pairing is a Link, so it breaks a claim narrowed to Link"
        );
    }

    /// A narrowing to the class `slot` names, with no values.
    fn via_slot(slot: &str) -> AbsenceVia {
        AbsenceVia::Slot {
            slot: slot.to_string(),
            narrowed_by: None,
        }
    }

    /// A wine catalog whose assessments join the wines they assess:
    /// `va-zin` (good, 0.8, a source, two tags), `va-merlot` (average,
    /// no confidence), and `ta-syrah`, a `TopAssessment` and so an
    /// `Assessment` (good, five stars, a `grade` its class reads as a
    /// `Verdict`), `va-syrah` (a `grade` of `excellent`, read as a
    /// string), and an identifier-less `Note` on the merlot (good). A
    /// `NumericAssessment` reads `score` as an integer and a
    /// `TextAssessment` as a string: `tx-merlot` scores the merlot
    /// `high`. `r-zin` is a `Review`, which mixes in `Rated` and so is no
    /// `Rated` by `is_a` (five stars).
    fn assessed_cellar() -> (SchemaDefinition, crate::instances::InstanceSet) {
        let schema = parse(
            "id: https://example.org/cellar\nname: cellar\ndefault_prefix: cellar\nprefixes:\n  \
             cellar: https://example.org/cellar/\ndefault_range: string\nenums:\n  Verdict:\n    \
             permissible_values: {good: {}, average: {}}\nslots:\n  id: {identifier: true}\n\
             classes:\n  Catalog:\n    tree_root: true\n    slots: [id]\n    attributes:\n      \
             wines: {range: Wine, multivalued: true, inlined_as_list: true}\n      \
             assessments: {range: Assessment, multivalued: true, inlined_as_list: true}\n      \
             top_assessments: {range: TopAssessment, multivalued: true, inlined_as_list: true}\n      \
             notes: {range: Note, multivalued: true, inlined_as_list: true}\n      \
             text_assessments: {range: TextAssessment, multivalued: true, inlined_as_list: true}\n      \
             reviews: {range: Review, multivalued: true, inlined_as_list: true}\n  \
             Wine:\n    slots: [id]\n  Assessment:\n    slots: [id]\n    attributes:\n      \
             wine: {range: Wine}\n      verdict: {range: Verdict}\n      \
             confidence: {range: float}\n      source: {}\n      tags: {multivalued: true}\n      \
             grade: {}\n  TopAssessment:\n    is_a: Assessment\n    attributes:\n      \
             stars: {range: integer}\n    slot_usage:\n      grade: {range: Verdict}\n  \
             Note:\n    attributes:\n      wine: {range: Wine}\n      verdict: {range: Verdict}\n  \
             NumericAssessment:\n    is_a: Assessment\n    attributes:\n      score: {range: integer}\n  \
             TextAssessment:\n    is_a: Assessment\n    attributes:\n      score: {}\n  \
             Rated:\n    mixin: true\n    attributes:\n      wine: {range: Wine}\n  \
             Review:\n    mixins: [Rated]\n    slots: [id]\n    attributes:\n      \
             stars: {range: integer}\n",
        );
        let set = scoped_set(
            &schema,
            "id: cat\nwines: [{id: zin}, {id: merlot}, {id: syrah}]\nassessments:\n  - {id: va-zin, \
             wine: zin, verdict: good, confidence: 0.8, source: Pairing guide, tags: [cellar, bold]}\n  \
             - {id: va-merlot, wine: merlot, verdict: average}\n  - {id: va-syrah, wine: syrah, \
             grade: excellent}\ntop_assessments:\n  - {id: ta-syrah, \
             wine: syrah, verdict: good, stars: 5, grade: good}\nnotes:\n  - {wine: merlot, verdict: \
             good}\ntext_assessments:\n  - {id: tx-merlot, wine: merlot, score: high}\nreviews:\n  \
             - {id: r-zin, wine: zin, stars: 5}\n",
        );
        (schema, set)
    }

    /// The claiming side of a narrowed absence: `unconnected` holds the
    /// anchors, `via` the connecting class, `connecting_values` the
    /// values a joining record must carry.
    fn narrowing_bench(narrowed_by: &str) -> SchemaDefinition {
        parse(&format!(
            "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  \
             bench: https://example.org/bench/\n  cellar: https://example.org/cellar/\n\
             default_range: string\nslots:\n  id: {{identifier: true}}\nclasses:\n  Bench:\n    \
             tree_root: true\n    slots: [id]\n    attributes:\n      unconnected:\n        \
             range: uri\n        multivalued: true\n        annotations:\n          \
             asserts_absence:\n            value: {narrowed_by}\n      via: {{range: uri}}\n      \
             connecting_values: {{range: ConnectingValue, multivalued: true, inlined_as_list: \
             true}}\n  ConnectingValue:\n    attributes:\n      slot: {{}}\n      value: {{}}\n"
        ))
    }

    const NARROWED_BY: &str = "{via_slot: via, narrowed_by: {values_slot: connecting_values, \
                               slot_slot: slot, value_slot: value}}";

    /// The verification of one claiming record, `id: b1` followed by
    /// `claim`, against the assessed cellar.
    fn narrowed_absence(claim: &str) -> AbsenceVerification {
        narrowed_absence_declared(NARROWED_BY, claim)
    }

    /// [`narrowed_absence`] under the declaration `narrowed_by`.
    fn narrowed_absence_declared(narrowed_by: &str, claim: &str) -> AbsenceVerification {
        let (sibling_schema, sibling) = assessed_cellar();
        let schema = narrowing_bench(narrowed_by);
        unverified_absences(
            &schema,
            &scoped_set(&schema, &format!("id: b1\n{claim}")),
            &absence_bindings(&schema),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        )
    }

    #[test]
    fn a_narrowed_absence_holds_when_no_joining_record_carries_every_value() {
        for (case, claim) in [
            (
                "another enum value",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 verdict, value: average}]\n",
            ),
            (
                "another string",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 source, value: House sommelier}]\n",
            ),
            (
                "one value of two",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 verdict, value: good}, {slot: confidence, value: '0.9'}]\n",
            ),
            (
                "the slot left unset",
                "unconnected: ['cellar:merlot']\nvia: Assessment\nconnecting_values: [{slot: \
                 confidence, value: '0.8'}]\n",
            ),
            (
                "a slot the joining record's own class does not carry",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 stars, value: '5'}]\n",
            ),
            (
                "an unreadable value listed before one the record does not carry",
                "unconnected: ['cellar:syrah']\nvia: Assessment\nconnecting_values: [{slot: \
                 grade, value: superb}, {slot: verdict, value: average}]\n",
            ),
            (
                "an unreadable value listed after one the record does not carry",
                "unconnected: ['cellar:syrah']\nvia: Assessment\nconnecting_values: [{slot: \
                 verdict, value: average}, {slot: grade, value: superb}]\n",
            ),
            (
                "a value not among a multivalued slot's",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 tags, value: rustic}]\n",
            ),
        ] {
            let found = narrowed_absence(claim);
            assert_eq!(
                (found.claims, found.contradicted_claims),
                (1, 0),
                "{case}: the one joining assessment does not carry every value, so the claim \
                 holds; got: {found:?}"
            );
        }
    }

    #[test]
    fn a_narrowed_absence_is_contradicted_by_a_joining_record_carrying_every_value() {
        for (case, claim, joined_by, values) in [
            (
                "an enum value",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 verdict, value: good}]\n",
                "va-zin",
                vec![("verdict", "good")],
            ),
            (
                "a number by numeric equality",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 confidence, value: '0.80'}]\n",
                "va-zin",
                vec![("confidence", "0.80")],
            ),
            (
                "a value among a multivalued slot's",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 tags, value: bold}]\n",
                "va-zin",
                vec![("tags", "bold")],
            ),
            (
                "a record of a subclass of the connecting class",
                "unconnected: ['cellar:syrah']\nvia: Assessment\nconnecting_values: [{slot: \
                 verdict, value: good}]\n",
                "ta-syrah",
                vec![("verdict", "good")],
            ),
            (
                "a slot only a subclass of the connecting class carries",
                "unconnected: ['cellar:syrah']\nvia: Assessment\nconnecting_values: [{slot: \
                 stars, value: '5'}]\n",
                "ta-syrah",
                vec![("stars", "5")],
            ),
            (
                "a value one subclass's range reads and another's does not",
                "unconnected: ['cellar:merlot']\nvia: Assessment\nconnecting_values: [{slot: \
                 score, value: high}]\n",
                "tx-merlot",
                vec![("score", "high")],
            ),
            (
                "a record with no identifier",
                "unconnected: ['cellar:merlot']\nvia: Note\nconnecting_values: [{slot: \
                 verdict, value: good}]\n",
                "cat.notes[0]",
                vec![("verdict", "good")],
            ),
            (
                "a readable carrying record beside one whose value cannot be read",
                "unconnected: ['cellar:syrah']\nvia: Assessment\nconnecting_values: [{slot: \
                 grade, value: excellent}]\n",
                "va-syrah",
                vec![("grade", "excellent")],
            ),
            (
                "no values listed, so the claim is unnarrowed",
                "unconnected: ['cellar:zin']\nvia: Assessment\n",
                "va-zin",
                vec![],
            ),
        ] {
            let found = narrowed_absence(claim);
            assert_eq!(
                (
                    found.contradicted_claims,
                    found
                        .unverified
                        .iter()
                        .map(|u| (u.joined_by.as_str(), u.values.clone()))
                        .collect::<Vec<_>>()
                ),
                (
                    1,
                    vec![(
                        joined_by,
                        values
                            .iter()
                            .map(|(s, v)| (s.to_string(), v.to_string()))
                            .collect()
                    )]
                ),
                "{case}: the joining record and the values it carries; got: {found:?}"
            );
        }
    }

    #[test]
    fn a_narrowing_slot_the_connecting_class_does_not_carry_fails_the_claim() {
        let found = narrowed_absence(
            "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: color, \
             value: red}, {slot: confidence, value: high}]\n",
        );
        assert_eq!(
            (
                found.claims,
                found.contradicted_claims,
                found.uncheckable.len()
            ),
            (1, 1, 0),
            "an uncarried slot fails outright, even beside a value no slot can read; got: \
             {found:?}"
        );
        assert_eq!(
            found.uncarried,
            vec![UncarriedNarrowingSlot {
                referrer: "b1".to_string(),
                slot: "color".to_string(),
                class: "Assessment".to_string(),
                sibling: "sibling".to_string(),
            }],
            "the finding names the slot, the connecting class, and the sibling"
        );

        let through_a_mixin = narrowed_absence(
            "unconnected: ['cellar:zin']\nvia: Rated\nconnecting_values: [{slot: stars, value: \
             '5'}]\n",
        );
        assert_eq!(
            through_a_mixin
                .uncarried
                .iter()
                .map(|u| (u.slot.as_str(), u.class.as_str()))
                .collect::<Vec<_>>(),
            vec![("stars", "Rated")],
            "a class mixing `Rated` in cannot join as `Rated`, so its slot does not count; got: \
             {through_a_mixin:?}"
        );
    }

    #[test]
    fn a_class_inheriting_a_narrowing_without_its_values_slot_leaves_the_claim_uncheckable() {
        let (sibling_schema, sibling) = assessed_cellar();
        let schema = parse(&format!(
            "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  \
             bench: https://example.org/bench/\n  cellar: https://example.org/cellar/\n\
             default_range: string\nslots:\n  id: {{identifier: true}}\nclasses:\n  Bench:\n    \
             tree_root: true\n    slots: [id]\n    attributes:\n      questions: {{range: \
             Question, multivalued: true, inlined_as_list: true}}\n      probes: {{range: Probe, \
             multivalued: true, inlined_as_list: true}}\n  Claimant:\n    mixin: true\n    \
             attributes:\n      unconnected:\n        range: uri\n        multivalued: true\n        \
             annotations:\n          asserts_absence:\n            value: {NARROWED_BY}\n      \
             via: {{range: uri}}\n  Question:\n    mixins: [Claimant]\n    slots: [id]\n    \
             attributes:\n      connecting_values: {{range: ConnectingValue, multivalued: true, \
             inlined_as_list: true}}\n  Probe:\n    mixins: [Claimant]\n    slots: [id]\n  \
             ConnectingValue:\n    attributes:\n      slot: {{}}\n      value: {{}}\n"
        ));
        let found = unverified_absences(
            &schema,
            &scoped_set(
                &schema,
                "id: b1\nprobes:\n  - {id: p1, unconnected: ['cellar:zin'], via: Assessment}\n",
            ),
            &absence_bindings(&schema),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            (
                found.claims,
                found
                    .uncheckable
                    .iter()
                    .filter(|u| u.referrer == "p1" && u.reason.contains("`connecting_values`"))
                    .count()
            ),
            (0, 1),
            "a Probe has nowhere to list values, so its narrowed claim is not evaluated wide; got: \
             {found:?}"
        );
    }

    #[test]
    fn a_narrowed_absence_that_cannot_be_read_is_uncheckable() {
        for (case, claim, named) in [
            (
                "a non-number at a numeric slot",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 confidence, value: high}]\n",
                "`high`",
            ),
            (
                "an unreadable value with no joining record",
                "unconnected: ['cellar:zin']\nvia: TopAssessment\nconnecting_values: [{slot: \
                 confidence, value: high}]\n",
                "`high`",
            ),
            (
                "an enum's non-member",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 verdict, value: excellent}]\n",
                "`excellent`",
            ),
            (
                "a value only a subclass's narrowed range rejects",
                "unconnected: ['cellar:syrah']\nvia: Assessment\nconnecting_values: [{slot: \
                 grade, value: superb}]\n",
                "`superb`",
            ),
            (
                "an entry with no value",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 verdict}]\n",
                "`value`",
            ),
            (
                "an entry that is not a record",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [verdict]\n",
                "`connecting_values`",
            ),
            (
                "an entry naming several slots",
                "unconnected: ['cellar:zin']\nvia: Assessment\nconnecting_values: [{slot: \
                 [verdict, source], value: good}]\n",
                "`slot`",
            ),
            (
                "values listed with no connecting class",
                "unconnected: ['cellar:zin']\nconnecting_values: [{slot: verdict, value: \
                 average}]\n",
                "`via`",
            ),
        ] {
            let found = narrowed_absence(claim);
            assert_eq!(
                (
                    found.claims,
                    found.unverified.len(),
                    found.uncarried.len(),
                    found
                        .uncheckable
                        .iter()
                        .filter(|u| u.reason.contains(named))
                        .count()
                ),
                (0, 0, 0, 1),
                "{case}: uncheckable, never evaluated, naming {named}; got: {found:?}"
            );
        }
    }

    #[test]
    fn a_values_slot_no_class_carries_leaves_the_claim_uncheckable() {
        let found = narrowed_absence_declared(
            "{via_slot: via, narrowed_by: {values_slot: ghost, slot_slot: slot, value_slot: \
             value}}",
            "unconnected: ['cellar:zin']\nvia: Assessment\n",
        );
        assert_eq!(
            (
                found.claims,
                found
                    .uncheckable
                    .iter()
                    .filter(|u| u.reason.contains("`ghost`"))
                    .count()
            ),
            (0, 1),
            "the narrowing can never be read, so the claim is not evaluated wide; got: {found:?}"
        );
    }

    #[test]
    fn an_unverified_absence_names_the_values_it_was_narrowed_by() {
        let absence = |values: &[(&str, &str)]| {
            UnverifiedAbsence {
                referrer: "b1".to_string(),
                anchors: vec!["cellar:zin".to_string()],
                via: Some("Assessment".to_string()),
                values: values
                    .iter()
                    .map(|(s, v)| (s.to_string(), v.to_string()))
                    .collect(),
                joined_by: "va-zin".to_string(),
            }
            .message()
        };
        let narrowed = absence(&[("verdict", "good"), ("confidence", "0.8")]);
        assert!(
            narrowed.contains("`verdict: good`") && narrowed.contains("`confidence: 0.8`"),
            "each value the joining record carries is named; got: {narrowed}"
        );
        let unnarrowed = absence(&[]);
        assert!(
            !unnarrowed.contains(" with "),
            "an unnarrowed claim names no values; got: {unnarrowed}"
        );
    }

    #[test]
    fn each_value_narrowing_defect_is_reported_once() {
        let defects = |narrowed_by: &str| {
            absence_declaration_issues(&narrowing_bench(narrowed_by))
                .into_iter()
                .map(|i| i.detail)
                .collect::<Vec<_>>()
        };
        for (case, narrowed_by, names) in [
            (
                "no via_slot",
                "{narrowed_by: {values_slot: connecting_values, slot_slot: slot, value_slot: \
                 value}}",
                &["`via_slot`"][..],
            ),
            (
                "not a mapping",
                "{via_slot: via, narrowed_by: 3}",
                &["`narrowed_by`"][..],
            ),
            (
                "an unknown field",
                "{via_slot: via, narrowed_by: {values_slot: connecting_values, slot_slot: slot, \
                 value_slot: value, extra: x}}",
                &["`extra`"][..],
            ),
            (
                "a missing field",
                "{via_slot: via, narrowed_by: {values_slot: connecting_values, slot_slot: slot}}",
                &["`value_slot`"][..],
            ),
            (
                "a non-string field",
                "{via_slot: via, narrowed_by: {values_slot: connecting_values, slot_slot: [s], \
                 value_slot: value}}",
                &["`slot_slot`"][..],
            ),
            (
                "a values_slot the carrying class does not carry",
                "{via_slot: via, narrowed_by: {values_slot: ghost, slot_slot: slot, value_slot: \
                 value}}",
                &["`ghost`", "`Bench`"][..],
            ),
            (
                "a values_slot that is not class-ranged",
                "{via_slot: via, narrowed_by: {values_slot: via, slot_slot: slot, value_slot: \
                 value}}",
                &["`via`", "`uri`"][..],
            ),
            (
                "an entry class lacking value_slot",
                "{via_slot: via, narrowed_by: {values_slot: connecting_values, slot_slot: slot, \
                 value_slot: amount}}",
                &["`amount`", "`ConnectingValue`"][..],
            ),
        ] {
            let found = defects(narrowed_by);
            assert_eq!(
                found
                    .iter()
                    .filter(|d| names.iter().all(|name| d.contains(name)))
                    .count(),
                1,
                "{case}: one defect naming {names:?}; got: {found:?}"
            );
        }
        assert_eq!(
            defects(NARROWED_BY),
            Vec::<String>::new(),
            "a well-formed narrowing raises no defect"
        );
    }

    #[test]
    fn a_narrowing_that_cannot_be_parsed_binds_malformed() {
        for (case, narrowed_by) in [
            (
                "no via_slot",
                "{narrowed_by: {values_slot: connecting_values, slot_slot: slot, value_slot: \
                 value}}",
            ),
            ("not a mapping", "{via_slot: via, narrowed_by: 3}"),
            (
                "a missing field",
                "{via_slot: via, narrowed_by: {values_slot: connecting_values, slot_slot: slot}}",
            ),
            (
                "a non-string field",
                "{via_slot: via, narrowed_by: {values_slot: connecting_values, slot_slot: [s], \
                 value_slot: value}}",
            ),
        ] {
            assert_eq!(
                absence_bindings(&narrowing_bench(narrowed_by))
                    .governing(&["Bench".to_string()], "unconnected"),
                Some(&AbsenceVia::Malformed),
                "{case}: the declaration binds, with its claims uncheckable, never unnarrowed"
            );
        }
    }

    /// A mixin declaring the narrowed slot carries no `values_slot` of
    /// its own; the class using it does. `loose` has no range at all,
    /// since the schema names no default.
    fn mixin_narrowing_schema(values_slot: &str) -> SchemaDefinition {
        parse(&format!(
            "id: https://example.org/bench\nname: bench\nclasses:\n  Claimant:\n    mixin: \
             true\n    attributes:\n      unconnected:\n        range: uri\n        \
             multivalued: true\n        annotations:\n          asserts_absence:\n            \
             value: {{via_slot: via, narrowed_by: {{values_slot: {values_slot}, slot_slot: slot, \
             value_slot: value}}}}\n  Bench:\n    mixins: [Claimant]\n    attributes:\n      \
             via: {{range: uri}}\n      loose: {{}}\n      connecting_values: {{range: \
             ConnectingValue, multivalued: true}}\n  ConnectingValue:\n    attributes:\n      \
             slot: {{range: string}}\n      value: {{range: string}}\n"
        ))
    }

    #[test]
    fn a_mixin_declaring_a_narrowing_is_judged_through_the_class_using_it() {
        assert_eq!(
            absence_declaration_issues(&mixin_narrowing_schema("connecting_values")),
            vec![],
            "the mixin carries no values_slot, and the class mixing it in does"
        );
    }

    #[test]
    fn a_values_slot_with_no_range_is_a_defect() {
        let issues = absence_declaration_issues(&mixin_narrowing_schema("loose"));
        assert_eq!(
            issues
                .iter()
                .filter(|i| i.detail.contains("`loose`") && i.detail.contains("no class range"))
                .count(),
            1,
            "its entries cannot be records; got: {issues:?}"
        );
    }

    /// The claiming side of an empty claim: `expected_anchors` is the
    /// `among` list and `empty_slots` holds the entries, each naming a
    /// `record` and a `slot`.
    fn empty_bench(declaration: &str) -> SchemaDefinition {
        parse(&empty_bench_text(declaration))
    }

    /// [`empty_bench`] as text, for a test that edits it before parsing.
    fn empty_bench_text(declaration: &str) -> String {
        format!(
            "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  \
             bench: https://example.org/bench/\n  cellar: https://example.org/cellar/\n\
             default_range: string\nslots:\n  id: {{identifier: true}}\nclasses:\n  Bench:\n    \
             tree_root: true\n    slots: [id]\n    attributes:\n      expected_anchors: {{range: \
             uri, multivalued: true}}\n      empty_slots:\n        range: EmptySlot\n        \
             multivalued: true\n        inlined_as_list: true\n        annotations:\n          \
             asserts_empty:\n            value: {declaration}\n  EmptySlot:\n    attributes:\n      \
             record: {{range: uri}}\n      slot: {{}}\n"
        )
    }

    const EMPTY_DECLARATION: &str =
        "{record_slot: record, slot_slot: slot, among: expected_anchors}";

    /// The empty claims of one claiming record, `id: b1` followed by
    /// `claim`, against `sibling`.
    fn empty_claims_against(
        sibling: (&SchemaDefinition, &crate::instances::InstanceSet),
        declaration: &str,
        claim: &str,
    ) -> EmptyClaimVerification {
        let schema = empty_bench(declaration);
        empty_claims(
            &schema,
            &scoped_set(&schema, &format!("id: b1\n{claim}")),
            &empty_claim_bindings(&schema),
            &SiblingRecords::index(&[sibling_graph(sibling.0, sibling.1)]),
        )
    }

    /// [`empty_claims_against`] the assessed cellar, under the usual
    /// declaration.
    fn empty_claim(claim: &str) -> EmptyClaimVerification {
        let (sibling_schema, sibling) = assessed_cellar();
        empty_claims_against((&sibling_schema, &sibling), EMPTY_DECLARATION, claim)
    }

    #[test]
    fn an_empty_claim_holds_when_the_record_carries_no_value_at_the_slot() {
        let (cellar, assessed) = assessed_cellar();
        let blank = scoped_set(
            &cellar,
            "id: cat\nwines: [{id: zin}]\nassessments:\n  - {id: va-blank, wine: zin, source: \
             null, tags: []}\n",
        );
        for (case, sibling, record, slot) in [
            ("an unset slot", &assessed, "va-merlot", "source"),
            ("an unset multivalued slot", &assessed, "va-syrah", "tags"),
            ("a slot set to null", &blank, "va-blank", "source"),
            ("a slot set to an empty list", &blank, "va-blank", "tags"),
        ] {
            let found = empty_claims_against(
                (&cellar, sibling),
                EMPTY_DECLARATION,
                &format!(
                    "expected_anchors: ['cellar:{record}']\nempty_slots: [{{record: \
                     'cellar:{record}', slot: {slot}}}]\n"
                ),
            );
            assert_eq!(
                (found.claims, found.failed_claims, found.uncheckable.len()),
                (1, 0, 0),
                "{case}: the claim is evaluated and holds; got: {found:?}"
            );
        }
    }

    #[test]
    fn an_empty_claim_fails_on_a_record_carrying_a_value_at_the_slot() {
        for (record, slot, actual) in [
            ("va-zin", "source", &["Pairing guide"][..]),
            ("va-zin", "tags", &["cellar", "bold"][..]),
        ] {
            let found = empty_claim(&format!(
                "expected_anchors: ['cellar:{record}']\nempty_slots: [{{record: \
                 'cellar:{record}', slot: {slot}}}]\n"
            ));
            assert_eq!(
                (
                    found.claims,
                    found.failed_claims,
                    found
                        .failures
                        .iter()
                        .map(|f| f.kind.clone())
                        .collect::<Vec<_>>()
                ),
                (
                    1,
                    1,
                    vec![EmptyClaimFailureKind::HasValue {
                        sibling: "sibling".to_string(),
                        actual: actual.iter().map(|a| a.to_string()).collect(),
                    }]
                ),
                "{record}'s {slot} names every value it carries; got: {found:?}"
            );
        }
        assert_eq!(
            empty_claim(
                "expected_anchors: ['cellar:va-zin']\nempty_slots: [{record: 'cellar:va-zin', \
                 slot: source}]\n"
            )
            .failures,
            vec![FailedEmptyClaim {
                entry: "b1.empty_slots[0]".to_string(),
                record: "https://example.org/cellar/va-zin".to_string(),
                slot: "source".to_string(),
                kind: EmptyClaimFailureKind::HasValue {
                    sibling: "sibling".to_string(),
                    actual: vec!["Pairing guide".to_string()],
                },
            }],
            "the failure names its entry, the record's IRI, and the slot"
        );
    }

    #[test]
    fn an_empty_claim_on_a_slot_the_records_class_does_not_carry_fails() {
        let found = empty_claim(
            "expected_anchors: ['cellar:zin']\nempty_slots: [{record: 'cellar:zin', slot: \
             verdict}]\n",
        );
        assert_eq!(
            found
                .failures
                .iter()
                .map(|f| f.kind.clone())
                .collect::<Vec<_>>(),
            vec![EmptyClaimFailureKind::SlotNotCarried {
                sibling: "sibling".to_string(),
                class: "Wine".to_string(),
            }],
            "a misspelled slot is always empty, so it fails rather than holds; got: {found:?}"
        );
    }

    #[test]
    fn an_empty_claim_about_a_record_outside_among_fails() {
        let found = empty_claim(
            "expected_anchors: ['cellar:zin']\nempty_slots: [{record: 'cellar:va-merlot', slot: \
             source}]\n",
        );
        assert_eq!(
            found
                .failures
                .iter()
                .map(|f| f.kind.clone())
                .collect::<Vec<_>>(),
            vec![EmptyClaimFailureKind::NotAmong {
                container: "b1".to_string(),
                among: "expected_anchors".to_string(),
            }],
            "the record's slot is empty, but the record is not among the anchors; got: \
             {found:?}"
        );
    }

    #[test]
    fn an_empty_claim_that_cannot_be_read_is_uncheckable() {
        for (case, entry, named) in [
            (
                "a record no sibling mints",
                "{record: 'cellar:ghost', slot: maker}",
                "https://example.org/cellar/ghost",
            ),
            (
                "an entry with no slot",
                "{record: 'cellar:va-zin'}",
                "`slot`",
            ),
            ("an entry with no record", "{slot: source}", "`record`"),
            (
                "an entry naming several slots",
                "{record: 'cellar:va-zin', slot: [source, tags]}",
                "`slot`",
            ),
        ] {
            let found = empty_claim(&format!(
                "expected_anchors: ['cellar:ghost', 'cellar:va-zin']\nempty_slots: [{entry}]\n"
            ));
            assert_eq!(
                (
                    found.claims,
                    found
                        .uncheckable
                        .iter()
                        .filter(|u| u.detail.contains(named))
                        .count()
                ),
                (0, 1),
                "{case}: uncheckable, never holding, naming {named}; got: {found:?}"
            );
        }
    }

    #[test]
    fn a_claim_about_a_record_defined_twice_in_its_sibling_is_uncheckable() {
        let cellar = parse(
            "id: https://example.org/cellar\nname: cellar\ndefault_prefix: cellar\nprefixes:\n  \
             cellar: https://example.org/cellar/\ndefault_range: string\nslots:\n  id: \
             {identifier: true}\nclasses:\n  Catalog:\n    tree_root: true\n    slots: [id]\n    \
             attributes:\n      assessments: {range: Assessment, multivalued: true, \
             inlined_as_list: true}\n      wines: {range: Wine, multivalued: true, \
             inlined_as_list: true}\n  Assessment:\n    slots: [id]\n    attributes:\n      \
             wine: {range: Wine, inlined: true}\n  Wine:\n    slots: [id]\n    attributes:\n      \
             maker: {}\n",
        );
        let twice = scoped_set(
            &cellar,
            "id: cat\nassessments:\n  - {id: va1, wine: {id: merlot}}\nwines:\n  - {id: merlot, \
             maker: sterling}\n",
        );
        assert_eq!(
            twice.duplicate_ids,
            vec!["merlot"],
            "the fixture defines merlot twice"
        );
        let found = empty_claims_against(
            (&cellar, &twice),
            EMPTY_DECLARATION,
            "expected_anchors: ['cellar:merlot']\nempty_slots: [{record: 'cellar:merlot', slot: \
             maker}]\n",
        );
        assert_eq!(
            (
                found.claims,
                found
                    .uncheckable
                    .iter()
                    .filter(|u| u.detail.contains("`merlot`"))
                    .count()
            ),
            (0, 1),
            "only one definition is read, so the claim is never counted as holding; got: \
             {found:?}"
        );
    }

    #[test]
    fn a_defective_empty_declaration_leaves_its_claims_uncheckable() {
        let (sibling_schema, sibling) = assessed_cellar();
        let found = empty_claims_against(
            (&sibling_schema, &sibling),
            "{record_slot: record}",
            "expected_anchors: ['cellar:va-merlot']\nempty_slots: [{record: 'cellar:va-merlot', \
             slot: source}]\n",
        );
        assert_eq!(
            (found.claims, found.uncheckable.len()),
            (0, 1),
            "a claim that would hold is not counted as holding; got: {found:?}"
        );
    }

    #[test]
    fn each_empty_declaration_defect_is_reported_once() {
        for (case, declaration, names) in [
            ("not a mapping", "3", &["`record_slot`", "`slot_slot`"][..]),
            (
                "a value_slot, which only a value claim takes",
                "{record_slot: record, slot_slot: slot, value_slot: value}",
                &["`value_slot`", "`among`"][..],
            ),
            (
                "a missing field",
                "{record_slot: record}",
                &["`slot_slot`"][..],
            ),
            (
                "a non-string field",
                "{record_slot: record, slot_slot: [slot]}",
                &["`slot_slot`"][..],
            ),
            (
                "a field the entry class does not carry",
                "{record_slot: target, slot_slot: slot}",
                &["`target`", "`EmptySlot`"][..],
            ),
            (
                "an among the container does not carry",
                "{record_slot: record, slot_slot: slot, among: anchors}",
                &["`anchors`", "`Bench`"][..],
            ),
        ] {
            let found = empty_claim_declaration_issues(&empty_bench(declaration));
            assert_eq!(
                found
                    .iter()
                    .filter(|i| i.slot == "empty_slots"
                        && names.iter().all(|name| i.detail.contains(name)))
                    .count(),
                1,
                "{case}: one defect naming {names:?}; got: {found:?}"
            );
        }
    }

    #[test]
    fn a_slot_claiming_both_a_value_and_no_value_is_a_defect() {
        let schema = parse(&empty_bench_text(EMPTY_DECLARATION).replace(
            "asserts_empty:",
            "asserts_value:\n            value: {record_slot: record, slot_slot: slot, \
             value_slot: slot}\n          asserts_empty:",
        ));
        let empty = empty_claim_declaration_issues(&schema);
        assert_eq!(
            (
                empty
                    .iter()
                    .filter(|i| i.slot == "empty_slots" && i.detail.contains("`asserts_value`"))
                    .count(),
                value_claim_declaration_issues(&schema)
                    .iter()
                    .filter(|i| i.detail.contains("`asserts_empty`"))
                    .count()
            ),
            (1, 0),
            "reported once, under the empty-claim family; got: {empty:?}"
        );
    }

    #[test]
    fn an_empty_claim_on_a_misshapen_value_is_uncheckable() {
        let (cellar, _) = assessed_cellar();
        let misshapen = scoped_set(
            &cellar,
            "id: cat\nwines: [{id: zin}]\nassessments:\n  - {id: va-list, wine: zin, source: []}\n",
        );
        let found = empty_claims_against(
            (&cellar, &misshapen),
            EMPTY_DECLARATION,
            "expected_anchors: ['cellar:va-list']\nempty_slots: [{record: 'cellar:va-list', \
             slot: source}]\n",
        );
        assert_eq!(
            (
                found.claims,
                found
                    .uncheckable
                    .iter()
                    .filter(|u| u.detail.contains("`source`") && u.detail.contains("a list"))
                    .count()
            ),
            (0, 1),
            "a list at a single-valued slot is the sibling's own error, neither empty nor a \
             value; got: {found:?}"
        );
    }

    #[test]
    fn a_well_formed_empty_declaration_raises_no_defect() {
        assert_eq!(
            empty_claim_declaration_issues(&empty_bench(EMPTY_DECLARATION)),
            vec![]
        );
    }

    #[test]
    fn an_empty_declaration_binds_malformed_only_when_it_cannot_be_read() {
        let bound = |declaration: &str| {
            empty_claim_bindings(&empty_bench(declaration))
                .governing(&["Bench".to_string()], "empty_slots")
                .cloned()
        };
        assert_eq!(
            bound("{record_slot: record}"),
            Some(EmptyClaim::Malformed),
            "a missing field leaves the claims uncheckable"
        );
        assert_eq!(
            bound("{record_slot: record, slot_slot: slot, value_slot: value}"),
            Some(EmptyClaim::Of {
                record_slot: "record".to_string(),
                slot_slot: "slot".to_string(),
                among: None,
            }),
            "an unknown field is reported but the fields it names are still read"
        );
    }

    #[test]
    fn an_empty_declaration_issue_names_the_annotation_and_the_slot() {
        let message = EmptyClaimDeclarationIssue {
            slot: "empty_slots".to_string(),
            detail: "a defect".to_string(),
        }
        .message();
        assert!(
            message.contains("`asserts_empty`") && message.contains("`empty_slots`"),
            "got: {message}"
        );
    }

    fn failed_empty_claim(kind: EmptyClaimFailureKind) -> String {
        FailedEmptyClaim {
            entry: "b1.empty_slots[0]".to_string(),
            record: "https://example.org/cellar/va-zin".to_string(),
            slot: "tags".to_string(),
            kind,
        }
        .message()
    }

    #[test]
    fn a_has_value_failure_names_the_entry_record_slot_sibling_and_each_value() {
        let message = failed_empty_claim(EmptyClaimFailureKind::HasValue {
            sibling: "catalog".to_string(),
            actual: vec!["cellar".to_string(), "bold".to_string()],
        });
        for token in [
            "`b1.empty_slots[0]`",
            "https://example.org/cellar/va-zin",
            "`tags`",
            "`catalog`",
            "`cellar`",
            "`bold`",
        ] {
            assert!(message.contains(token), "names {token}; got: {message}");
        }
    }

    #[test]
    fn a_slot_not_carried_failure_names_the_slot_class_and_sibling() {
        let message = failed_empty_claim(EmptyClaimFailureKind::SlotNotCarried {
            sibling: "catalog".to_string(),
            class: "Assessment".to_string(),
        });
        for token in [
            "`b1.empty_slots[0]`",
            "https://example.org/cellar/va-zin",
            "`tags`",
            "`Assessment`",
            "`catalog`",
        ] {
            assert!(message.contains(token), "names {token}; got: {message}");
        }
    }

    #[test]
    fn a_not_among_failure_names_the_record_container_and_list() {
        let message = failed_empty_claim(EmptyClaimFailureKind::NotAmong {
            container: "q1".to_string(),
            among: "expected_anchors".to_string(),
        });
        for token in [
            "`b1.empty_slots[0]`",
            "https://example.org/cellar/va-zin",
            "`q1`",
            "`expected_anchors`",
        ] {
            assert!(message.contains(token), "names {token}; got: {message}");
        }
    }

    #[test]
    fn spelled_list_reads_as_an_english_list() {
        for (names, spelled) in [
            (&[][..], ""),
            (&["a"][..], "`a`"),
            (&["a", "b"][..], "`a` and `b`"),
            (&["a", "b", "c"][..], "`a`, `b`, and `c`"),
        ] {
            assert_eq!(spelled_list(names), spelled, "{names:?}");
        }
    }

    #[test]
    fn absorbing_a_verification_adds_its_counts_and_appends_its_findings() {
        let failure = |entry: &str| FailedEmptyClaim {
            entry: entry.to_string(),
            record: "r".to_string(),
            slot: "s".to_string(),
            kind: EmptyClaimFailureKind::HasValue {
                sibling: "x".to_string(),
                actual: vec![],
            },
        };
        let uncheckable = |entry: &str| UncheckableEmptyClaim {
            entry: entry.to_string(),
            detail: "d".to_string(),
        };
        let mut total = EmptyClaimVerification {
            claims: 2,
            failed_claims: 1,
            failures: vec![failure("f1")],
            uncheckable: vec![uncheckable("u1")],
        };
        total.absorb(EmptyClaimVerification {
            claims: 3,
            failed_claims: 2,
            failures: vec![failure("f2")],
            uncheckable: vec![uncheckable("u2")],
        });
        assert_eq!(
            total,
            EmptyClaimVerification {
                claims: 5,
                failed_claims: 3,
                failures: vec![failure("f1"), failure("f2")],
                uncheckable: vec![uncheckable("u1"), uncheckable("u2")],
            }
        );
    }

    /// A subset absence claim: only the bound slot's values form the
    /// claim; the record's wider anchor set never enters it.
    #[test]
    fn a_subset_absence_claim_is_verified_over_only_its_own_anchors() {
        let sibling_schema = linked_sibling_schema();
        let uncovered_pair_joined = scoped_set(
            &sibling_schema,
            "id: est\nitems:\n  - {id: w1}\n  - {id: f1}\n  - {id: g1}\n\
             links:\n  - {id: l1, a: f1, b: g1}\n",
        );
        let schema = claiming_schema();
        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\n  - cellar:g1\n\
             unconnected:\n  - cellar:w1\n  - cellar:f1\n",
        );
        let holds = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("unconnected", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &uncovered_pair_joined)]),
        );
        assert_eq!(holds.claims, 1);
        assert_eq!(
            holds.unverified,
            vec![],
            "l1 joins f1–g1, a pair the claim does not cover"
        );

        let claimed_pair_joined = scoped_set(
            &sibling_schema,
            "id: est\nitems:\n  - {id: w1}\n  - {id: f1}\n  - {id: g1}\n\
             links:\n  - {id: l1, a: f1, b: g1}\n  - {id: l2, a: w1, b: f1}\n",
        );
        let contradicted = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("unconnected", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &claimed_pair_joined)]),
        );
        assert_eq!(
            contradicted.unverified.len(),
            1,
            "l2 joins exactly the claimed pair; got: {contradicted:?}"
        );
        assert_eq!(contradicted.unverified[0].joined_by, "l2");
    }

    /// A CURIE `via` expands against the referring schema exactly like the
    /// anchors beside it, so the natural spelling narrows correctly.
    #[test]
    fn a_curie_via_expands_like_the_anchors() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();
        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\nvia: cellar:Link\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", Some("via")),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            found.unverified.len(),
            1,
            "cellar:Link denotes the Link class; got: {found:?}"
        );

        // The prefix is the claiming schema's vocabulary: a sibling
        // minting the same namespace under its own prefix name still
        // answers to the claimer's spelling.
        let mut renamed_sibling = linked_sibling_schema();
        renamed_sibling.default_prefix = Some("store".to_string());
        renamed_sibling.prefixes.remove("cellar");
        renamed_sibling.prefixes.insert(
            "store".to_string(),
            "https://example.org/cellar/".to_string(),
        );
        let sibling = scoped_set(&renamed_sibling, LINKED_DATA);
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", Some("via")),
            &SiblingRecords::index(&[sibling_graph(&renamed_sibling, &sibling)]),
        );
        assert_eq!(
            found.unverified.len(),
            1,
            "the CURIE expands against the claiming schema, like the anchors beside it; \
             got: {found:?}"
        );
    }

    #[test]
    fn a_single_string_is_read_only_from_a_slot_holding_one_string() {
        use crate::instances::{Instance, InstanceValue, ScalarValue, SlotValue};
        let text = |v: &str| InstanceValue::Scalar(ScalarValue::String(v.into()));
        let holding = |values: Vec<InstanceValue>| Instance {
            id: "r".into(),
            iri: None,
            uri_unresolved: false,
            label: "r".into(),
            description: None,
            types: vec!["Bench".into()],
            literals: vec![],
            references: vec![],
            slot_values: vec![SlotValue {
                slot: "pinned".into(),
                values,
            }],
            scope: None,
            anonymous: false,
        };
        assert_eq!(
            single_string_at(&holding(vec![text("a")]), "pinned"),
            Ok(Some("a"))
        );
        assert_eq!(
            single_string_at(
                &holding(vec![InstanceValue::Unexpected(
                    crate::instances::ValueShape::List
                )]),
                "pinned"
            ),
            Err("`pinned` is a list, not a string".to_string())
        );
        assert_eq!(
            single_string_at(&holding(vec![text("a"), text("b")]), "pinned"),
            Err("`pinned` has several values where one is expected".to_string()),
            "a multivalued slot can still hold several"
        );
    }

    /// A `via` holding several values, a list where its one value
    /// belongs, a `via` naming no sibling class, and a malformed `via`
    /// value are each uncheckable — said so, never holding.
    #[test]
    fn uncheckable_via_claims_are_reported_never_holding() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();

        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:f1\nvia: ['cellar:Link', 'cellar:Item']\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", Some("via")),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 0);
        assert_eq!(
            found.unverified,
            vec![],
            "no first-value narrowing may be evaluated"
        );
        assert_eq!(
            found
                .uncheckable
                .iter()
                .map(|u| u.reason.as_str())
                .collect::<Vec<_>>(),
            vec!["its `via` value is a list, not a class reference"],
            "a list where `via`'s one value belongs"
        );

        let mut several = claiming_schema();
        several
            .classes
            .get_mut("Bench")
            .and_then(|bench| bench.attributes.get_mut("via"))
            .expect("via")
            .multivalued = Some(true);
        let found = unverified_absences(
            &several,
            &scoped_set(
                &several,
                "id: b1\nanchors:\n  - cellar:f1\nvia: ['cellar:Link', 'cellar:Item']\n",
            ),
            &AbsenceBindings::schema_wide("anchors", Some("via")),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert!(
            found.uncheckable.len() == 1
                && found.uncheckable[0].message().contains("one `via` value"),
            "a multivalued `via` holding two narrows by neither; got: {found:?}"
        );

        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\nvia: cellar:Pairings\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", Some("via")),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 0);
        assert_eq!(found.uncheckable.len(), 1, "got: {found:?}");
        assert!(
            found.uncheckable[0].message().contains("names no class"),
            "got: {}",
            found.uncheckable[0].message()
        );

        let schema = query_claiming_schema();
        let bad_via = scoped_set(
            &schema,
            "id: b1\nqueries:\n  - {id: q1, anchors: ['cellar:f1'], via: {oops: 1}}\n",
        );
        let found = unverified_absences(
            &schema,
            &bad_via,
            &AbsenceBindings::schema_wide("anchors", Some("via")),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 0);
        assert_eq!(
            found.unverified,
            vec![],
            "the unnarrowed claim must not be evaluated in the narrowed one's place"
        );
        assert_eq!(found.uncheckable.len(), 1, "got: {found:?}");
        assert!(
            found.uncheckable[0]
                .message()
                .contains("an object, not a class"),
            "got: {}",
            found.uncheckable[0].message()
        );
    }

    /// Anchors that collapse to fewer distinct IRIs, resolve to no sibling
    /// record, or load as null or malformed are each uncheckable.
    #[test]
    fn uncheckable_anchor_claims_are_reported_never_holding() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();

        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - https://example.org/cellar/w1\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.unverified, vec![], "no false contradiction");
        assert_eq!(found.uncheckable.len(), 1, "got: {found:?}");
        assert!(
            found.uncheckable[0]
                .message()
                .contains("fewer distinct IRIs"),
            "got: {}",
            found.uncheckable[0].message()
        );

        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - https://example.org/cellar/w1\n  - cellar:f1\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 0);
        assert_eq!(
            found.unverified,
            vec![],
            "the collapsed pair must not be checked in the triple's place"
        );
        assert_eq!(found.uncheckable.len(), 1, "got: {found:?}");

        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:w1\n  - cellar:ghost\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 0);
        assert_eq!(found.uncheckable.len(), 1, "got: {found:?}");
        assert!(
            found.uncheckable[0]
                .message()
                .contains("resolves to no sibling record"),
            "got: {}",
            found.uncheckable[0].message()
        );

        let schema = query_claiming_schema();
        let set = scoped_set(
            &schema,
            "id: b1\nqueries:\n  - {id: q1, anchors: ['cellar:w1', ~]}\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 0);
        assert_eq!(
            found.unverified,
            vec![],
            "the surviving anchor must not be checked alone"
        );
        assert_eq!(found.uncheckable.len(), 1, "got: {found:?}");
        assert!(
            found.uncheckable[0].message().contains("a null"),
            "got: {}",
            found.uncheckable[0].message()
        );

        let bad_anchor = scoped_set(
            &schema,
            "id: b1\nqueries:\n  - {id: q1, anchors: ['cellar:w1', 42]}\n",
        );
        let found = unverified_absences(
            &schema,
            &bad_anchor,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 0);
        assert_eq!(found.unverified, vec![], "no claim to contradict");
        assert_eq!(found.uncheckable.len(), 1, "got: {found:?}");
        assert!(
            found.uncheckable[0]
                .message()
                .contains("a number, not a reference or IRI"),
            "got: {}",
            found.uncheckable[0].message()
        );
    }

    /// Anchors authored as IRI-valued scalars (a `uri`-ranged slot) form
    /// the same claim reference-valued anchors do.
    #[test]
    fn scalar_iri_anchors_form_a_checkable_claim() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();
        let set = scoped_set(
            &schema,
            "id: b1\nunconnected_iris:\n  - https://example.org/cellar/w1\n  - https://example.org/cellar/f1\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("unconnected_iris", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 1);
        assert_eq!(found.unverified.len(), 1, "l1 joins them; got: {found:?}");
    }

    /// The container exemption is by identity: a record of the root class
    /// that is not the container still counts as a joining record.
    #[test]
    fn a_nested_root_class_record_still_joins() {
        let mut sibling_schema = linked_sibling_schema();
        let root = sibling_schema.classes.get_mut("Root").unwrap();
        let mut subroots = crate::linkml::SlotDefinition::new("subroots");
        subroots.range = Some("Root".to_string());
        subroots.multivalued = Some(true);
        root.attributes.insert("subroots".to_string(), subroots);
        for end in ["partner_a", "partner_b"] {
            let mut slot = crate::linkml::SlotDefinition::new(end);
            slot.range = Some("Item".to_string());
            root.attributes.insert(end.to_string(), slot.clone());
        }
        let sibling = scoped_set(
            &sibling_schema,
            "id: est\nitems:\n  - {id: w1}\n  - {id: f1}\n\
             subroots:\n  - {id: sub1, partner_a: w1, partner_b: f1}\n",
        );
        let schema = claiming_schema();
        let set = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\n");
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            found.unverified.len(),
            1,
            "sub1 is root-classed but not the container; got: {found:?}"
        );
        assert_eq!(found.unverified[0].joined_by, "sub1");
    }

    /// One claim contradicted in two sibling graphs is one contradicted
    /// claim with two contradictions — the counts stay distinct.
    #[test]
    fn a_claim_contradicted_in_two_graphs_counts_once() {
        let sibling_schema = linked_sibling_schema();
        let first = scoped_set(&sibling_schema, LINKED_DATA);
        let second = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();
        let set = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\n");
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[
                sibling_graph(&sibling_schema, &first),
                sibling_graph(&sibling_schema, &second),
            ]),
        );
        assert_eq!(found.claims, 1);
        assert_eq!(found.contradicted_claims, 1);
        assert_eq!(found.unverified.len(), 2, "one per joining record");
    }

    #[test]
    fn single_anchor_claims_are_checked_plain_and_via_narrowed() {
        let sibling_schema = linked_sibling_schema();
        let sibling = scoped_set(&sibling_schema, LINKED_DATA);
        let schema = claiming_schema();

        let contradicted = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:w1\n");
        let found = unverified_absences(
            &schema,
            &contradicted,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 1, "one anchor is a checkable claim");
        assert_eq!(
            found.unverified.len(),
            1,
            "l1 references w1, so the claim is false; got: {found:?}"
        );
        assert!(
            found.unverified[0].message().contains("references it"),
            "the single-anchor message reads as a reference claim; got: {}",
            found.unverified[0].message()
        );

        let holds = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:l1\n");
        let found = unverified_absences(
            &schema,
            &holds,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 1);
        assert_eq!(
            found.unverified,
            vec![],
            "only the exempt container references l1, so the claim holds"
        );

        let set = scoped_set(
            &schema,
            "id: b1\nanchors:\n  - cellar:f1\nvia: cellar:Link\n",
        );
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", Some("via")),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 1);
        assert_eq!(
            found.unverified.len(),
            1,
            "l1 is a Link referencing f1; got: {found:?}"
        );
        assert_eq!(found.unverified[0].joined_by, "l1");
        assert!(
            found.unverified[0]
                .message()
                .contains("`cellar:Link` record"),
            "a narrowed claim is reported as narrowed, not as the broader one; got: {}",
            found.unverified[0].message()
        );
    }

    /// `linked_sibling_schema` plus a `Shelf` class whose `held` slot
    /// contains `Item`s, so containment can occur below the root.
    fn shelved_sibling_schema() -> SchemaDefinition {
        let mut schema = linked_sibling_schema();
        let mut id = crate::linkml::SlotDefinition::new("id");
        id.identifier = true;
        let mut shelf = crate::linkml::ClassDefinition::new("Shelf");
        shelf.attributes.insert("id".to_string(), id);
        let mut held = crate::linkml::SlotDefinition::new("held");
        held.range = Some("Item".to_string());
        held.multivalued = Some(true);
        shelf.attributes.insert("held".to_string(), held);
        schema.classes.insert("Shelf".to_string(), shelf);
        let root = schema.classes.get_mut("Root").unwrap();
        let mut shelves = crate::linkml::SlotDefinition::new("shelves");
        shelves.range = Some("Shelf".to_string());
        shelves.multivalued = Some(true);
        root.attributes.insert("shelves".to_string(), shelves);
        schema
    }

    /// Holding a record — nested or inline — is not joining it; citing it
    /// by id or restating a declared record inline is.
    #[test]
    fn containment_never_joins_and_citations_always_do() {
        let sibling_schema = shelved_sibling_schema();

        // s1 inlines w1 and references f1 by id, under the same slot.
        let sibling = scoped_set(
            &sibling_schema,
            "id: est\nitems:\n  - {id: f1}\nshelves:\n  - {id: s1, held: [{id: w1}, f1]}\n",
        );
        let schema = claiming_schema();

        let held_only = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:w1\n");
        let found = unverified_absences(
            &schema,
            &held_only,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(found.claims, 1);
        assert_eq!(
            found.unverified,
            vec![],
            "s1 holds w1 inline, and holding is not joining; got: {found:?}"
        );

        let referenced = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:f1\n");
        let found = unverified_absences(
            &schema,
            &referenced,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            found.unverified.len(),
            1,
            "s1 references f1 by id, which does join; got: {found:?}"
        );
        assert_eq!(found.unverified[0].joined_by, "s1");

        let sibling = scoped_set(
            &sibling_schema,
            "id: est\nshelves:\n  - {id: s1, held: [{id: w1}, w1]}\n",
        );
        let set = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:w1\n");
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            found.unverified.len(),
            1,
            "s1 also cites w1 by id; got: {found:?}"
        );
        assert_eq!(found.unverified[0].joined_by, "s1");

        let mut sibling_schema = linked_sibling_schema();
        let mut cites = crate::linkml::SlotDefinition::new("cites");
        cites.range = Some("Item".to_string());
        cites.multivalued = Some(true);
        sibling_schema
            .classes
            .get_mut("Link")
            .unwrap()
            .attributes
            .insert("cites".to_string(), cites);
        let sibling = scoped_set(
            &sibling_schema,
            "id: est\nitems:\n  - {id: w1}\n  - {id: f1}\n\
             links:\n  - {id: l2, cites: [{id: w1}, {id: f1}]}\n",
        );
        let schema = claiming_schema();
        let set = scoped_set(&schema, "id: b1\nanchors:\n  - cellar:w1\n  - cellar:f1\n");
        let found = unverified_absences(
            &schema,
            &set,
            &AbsenceBindings::schema_wide("anchors", None),
            &SiblingRecords::index(&[sibling_graph(&sibling_schema, &sibling)]),
        );
        assert_eq!(
            found.unverified.len(),
            1,
            "l2 joins the records it restates inline; got: {found:?}"
        );
        assert_eq!(found.unverified[0].joined_by, "l2");
    }

    /// `claiming_schema` plus a nested `Query` class carrying its own
    /// `anchors`/`via`, so claims can sit below the dataset root — where
    /// a value that fits no slot kind loads as unusable rather than as a
    /// container-slot reference.
    fn query_claiming_schema() -> SchemaDefinition {
        let mut schema = claiming_schema();
        let mut id = crate::linkml::SlotDefinition::new("id");
        id.identifier = true;
        let mut query = crate::linkml::ClassDefinition::new("Query");
        query.attributes.insert("id".to_string(), id);
        let mut anchors = crate::linkml::SlotDefinition::new("anchors");
        anchors.range = Some("DomainRecord".to_string());
        anchors.multivalued = Some(true);
        query.attributes.insert("anchors".to_string(), anchors);
        let mut via = crate::linkml::SlotDefinition::new("via");
        via.range = Some("uri".to_string());
        query.attributes.insert("via".to_string(), via);
        schema.classes.insert("Query".to_string(), query);
        let bench = schema.classes.get_mut("Bench").unwrap();
        let mut queries = crate::linkml::SlotDefinition::new("queries");
        queries.range = Some("Query".to_string());
        queries.multivalued = Some(true);
        bench.attributes.insert("queries".to_string(), queries);
        schema
    }

    #[test]
    fn same_named_records_that_differ_in_content_are_not_reported() {
        // Two estates' `api-gateway` are different services sharing a generic
        // name — the case scoping exists to separate. Warning here would fire
        // on every correct separation and drown the real signal.
        let schema = scoped_schema();
        let acme = scoped_set(
            &schema,
            "id: acme\nproviders:\n  - {id: gw, name: Acme gateway}\n",
        );
        let contoso = scoped_set(
            &schema,
            "id: contoso\nproviders:\n  - {id: gw, name: Contoso gateway}\n",
        );
        assert!(
            cross_dataset_unintended_splits(
                &schema,
                &[("acme.yaml", &acme), ("contoso.yaml", &contoso)]
            )
            .is_empty(),
            "records that differ in content are two things, not one split"
        );
    }

    #[test]
    fn a_split_across_three_datasets_names_all_three() {
        // Three estates each defining `aws` locally is the same mistake, more
        // so — and the report must name every dataset holding a copy, since
        // the fix is to move it out of all of them.
        let schema = scoped_schema();
        let sets: Vec<_> = ["acme", "contoso", "initech"]
            .iter()
            .map(|est| {
                scoped_set(
                    &schema,
                    &format!("id: {est}\nproviders:\n  - {{id: aws, name: Amazon Web Services}}\n"),
                )
            })
            .collect();
        let labelled: Vec<(&str, &crate::instances::InstanceSet)> = vec![
            ("acme.yaml", &sets[0]),
            ("contoso.yaml", &sets[1]),
            ("initech.yaml", &sets[2]),
        ];
        let splits = cross_dataset_unintended_splits(&schema, &labelled);
        assert_eq!(splits.len(), 1, "one entity, one report; got: {splits:?}");
        assert_eq!(
            splits[0].datasets,
            vec![
                "acme.yaml".to_string(),
                "contoso.yaml".to_string(),
                "initech.yaml".to_string()
            ],
            "every dataset holding a copy is named"
        );
    }

    #[test]
    fn records_with_nothing_to_tell_them_apart_are_reported() {
        // Honest about the heuristic's edge: two thin records carrying only an
        // id really do have nothing distinguishing them, so this fires. The
        // report says "defined identically", which is exactly what is true —
        // the author adds detail or shares the record.
        let schema = scoped_schema();
        let acme = scoped_set(&schema, "id: acme\nproviders:\n  - {id: gw}\n");
        let contoso = scoped_set(&schema, "id: contoso\nproviders:\n  - {id: gw}\n");
        let splits = cross_dataset_unintended_splits(
            &schema,
            &[("acme.yaml", &acme), ("contoso.yaml", &contoso)],
        );
        assert_eq!(
            splits.len(),
            1,
            "indistinguishable records are reported, thin or not"
        );
        assert!(
            splits[0].message().contains("defined identically"),
            "and the message states the basis it fired on; got: {}",
            splits[0].message()
        );
    }

    #[test]
    fn records_that_did_not_scope_apart_are_left_to_the_collision_check() {
        // Same scope means they already denote one individual — that is the
        // collision case, and reporting it here too would double-report.
        let schema = scoped_schema();
        let preview = scoped_set(
            &schema,
            "id: acme\nproviders:\n  - {id: aws, name: Amazon Web Services}\n",
        );
        let full = scoped_set(
            &schema,
            "id: acme\nproviders:\n  - {id: aws, name: Amazon Web Services}\n",
        );
        assert!(
            cross_dataset_unintended_splits(
                &schema,
                &[("preview.yaml", &preview), ("full.yaml", &full)]
            )
            .is_empty(),
            "records sharing a scope have not split"
        );
    }

    #[test]
    fn scoping_retires_the_collision_two_estates_used_to_report() {
        // The regression slice 3 exists to be: once each dataset scopes under
        // its own root, the same id in two estates is two individuals, so
        // there is no longer a collision to report.
        let mut schema = collision_schema();
        schema.default_range = Some("string".to_string());
        let mut root = crate::linkml::ClassDefinition::new("Enterprise");
        root.tree_root = true;
        let mut id = crate::linkml::SlotDefinition::new("id");
        id.identifier = true;
        root.attributes.insert("id".to_string(), id);
        let mut deployments = crate::linkml::SlotDefinition::new("deployments");
        deployments.range = Some("Deployment".to_string());
        deployments.multivalued = Some(true);
        root.attributes
            .insert("deployments".to_string(), deployments);
        schema.classes.insert("Enterprise".to_string(), root);
        let mut dep = crate::linkml::ClassDefinition::new("Deployment");
        let mut key = crate::linkml::SlotDefinition::new("id");
        key.key = true;
        dep.attributes.insert("id".to_string(), key);
        schema.classes.insert("Deployment".to_string(), dep);

        let read = |yaml: &str| {
            let data: serde_norway::Value = serde_norway::from_str(yaml).unwrap();
            crate::instances::InstanceSet::from_linkml_data(&schema, &data)
        };
        let acme = read("id: acme\ndeployments:\n  - id: api-gateway\n");
        let contoso = read("id: contoso\ndeployments:\n  - id: api-gateway\n");
        assert!(
            cross_dataset_iri_collisions(
                &schema,
                &[("acme.yaml", &acme), ("contoso.yaml", &contoso)]
            )
            .is_empty(),
            "two scoped estates sharing a service name no longer merge"
        );
    }

    #[test]
    fn datasets_that_share_nothing_are_reported_as_nothing() {
        let schema = collision_schema();
        let a = dataset(&["merlot"]);
        let b = dataset(&["gamay"]);
        assert!(
            cross_dataset_iri_collisions(&schema, &[("a.yaml", &a), ("b.yaml", &b)]).is_empty(),
            "distinct ids across datasets are not a collision"
        );
    }

    #[test]
    fn resolved_instance_references_do_not_warn() {
        let set = crate::instances::InstanceSet {
            instances: vec![
                instance("wineA", &[("produced_by", "realWinery")]),
                instance("realWinery", &[]),
            ],
            ..Default::default()
        };
        assert!(
            dangling_instance_references(&set).is_empty(),
            "a reference to a defined instance is not dangling"
        );
    }

    /// Every declared URI no prefix expands is one finding, named by its
    /// element and field, and it is part of the load diagnostics; a
    /// declared prefix or an absolute IRI is not.
    #[test]
    fn an_unexpandable_declared_uri_is_a_load_diagnostic() {
        use super::{schema_load_diagnostics, unexpandable_declared_uris};
        use crate::linkml::{
            ClassDefinition, EnumDefinition, PermissibleValue, SchemaDefinition, SlotDefinition,
        };
        let mut schema = SchemaDefinition::new("s");
        schema
            .prefixes
            .insert("ex".to_string(), "https://example.org/".to_string());
        let mut widget = ClassDefinition::new("Widget");
        widget.class_uri = Some("undeclared:Widget".to_string());
        widget.subclass_of = Some("ex:Thing".to_string());
        widget.exact_mappings = vec!["https://schema.org/Thing".to_string()];
        let mut label = SlotDefinition::new("label");
        label.slot_uri = Some("nope:label".to_string());
        label.definition_uri = Some("gone:label".to_string());
        widget.attributes.insert("label".to_string(), label);
        schema.classes.insert("Widget".to_string(), widget);
        let mut color = EnumDefinition::new("Color");
        color.enum_uri = Some("unknown:ColorScheme".to_string());
        let mut red = PermissibleValue::new("red");
        red.meaning = Some("missing:red".to_string());
        color.permissible_values.insert("red".to_string(), red);
        schema.enums.insert("Color".to_string(), color);
        let mut zip = crate::linkml::TypeDefinition::new("Zip");
        zip.uri = Some("schema:PostalCode".to_string());
        zip.see_also = vec!["gone:zip".to_string()];
        zip.close_mappings = vec!["ex:Postcode".to_string()];
        schema.types.insert("Zip".to_string(), zip);
        let mut tally = crate::linkml::TypeDefinition::new("Tally");
        tally.uri = Some("xsd:nonNegativeInteger".to_string());
        schema.types.insert("Tally".to_string(), tally);

        let found = unexpandable_declared_uris(&schema);
        let seen: Vec<(String, &str, String)> = found
            .iter()
            .map(|u| (u.element.clone(), u.field, u.value.clone()))
            .collect();
        assert_eq!(
            seen,
            vec![
                (
                    "class `Widget`".to_string(),
                    "class_uri",
                    "undeclared:Widget".to_string()
                ),
                (
                    "attribute `label` of class `Widget`".to_string(),
                    "slot_uri",
                    "nope:label".to_string()
                ),
                (
                    "attribute `label` of class `Widget`".to_string(),
                    "definition_uri",
                    "gone:label".to_string()
                ),
                (
                    "enum `Color`".to_string(),
                    "enum_uri",
                    "unknown:ColorScheme".to_string()
                ),
                (
                    "enum `Color` value `red`".to_string(),
                    "meaning",
                    "missing:red".to_string()
                ),
                (
                    "type `Zip`".to_string(),
                    "uri",
                    "schema:PostalCode".to_string()
                ),
                ("type `Zip`".to_string(), "see_also", "gone:zip".to_string()),
            ],
            "only the undeclared prefixes are findings, and `xsd:` needs no binding"
        );
        assert_eq!(
            found[0].message(),
            "class `Widget` declares class_uri `undeclared:Widget`, which no declared prefix \
             expands; RDF outputs emit it verbatim, as an IRI that is not one",
            "the message names the element, the field, and the value"
        );
        let messages = schema_load_diagnostics(&schema);
        for finding in &found {
            assert!(
                messages.contains(&SchemaWarning::new(
                    kind::SCHEMA_UNEXPANDABLE_URI,
                    finding.message()
                )),
                "the load diagnostics carry {:?}",
                finding.message()
            );
        }
    }
}
