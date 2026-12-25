//! Shared LinkML resolution services consumed by every writer.
//!
//! Every output writer (HTML, Rust, graph JSON, future SHACL / SQL)
//! needs the same answers about a LinkML schema: what's the effective
//! set of slots on a class once `is_a` chains, mixins, and
//! `slot_usage` overrides have been resolved? Without one resolver
//! shared across writers, each writer rolls its own walker — three
//! copies, three correctness bugs to find independently.
//!
//! This module is the single source of truth. Writers import
//! [`resolve_effective_slots`] and consume the result; no writer
//! should walk `is_a` / `mixins` / `slot_usage` directly anymore.
//!
//! Resolution follows LinkML's reference implementation: the ancestor
//! order of `SchemaView.class_ancestors` and the field-by-field fold of
//! `induced_slot`, measured by the probes in `conformance/`.

use std::collections::{BTreeMap, BTreeSet};

use crate::linkml::{
    ClassDefinition, EnumDefinition, PermissibleValue, SchemaDefinition, SlotDefinition,
};

/// How a resolved slot reached the class it was resolved for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InheritancePath {
    /// Chain of `is_a` ancestors walked from the class's parent down
    /// to the defining class: `["B", "A"]` when `D is_a B is_a A`
    /// and `A` defines the slot.
    IsA(Vec<String>),
    /// Name of the mixin listed on the class (the slot may originate
    /// deeper — `from` names the definer, this names the hop).
    Mixin(String),
}

/// Origin of a resolved slot, from the perspective of the class
/// passed to [`resolve_effective_slots_with_provenance`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provenance {
    /// Defined on the class itself (inline `attributes` or a
    /// `slots:` reference).
    Direct,
    /// Contributed by an ancestor or mixin. `from` is the defining
    /// class; an ancestor that itself refined the slot counts as the
    /// definer of what the class actually inherits.
    Inherited { from: String, via: InheritancePath },
    /// Overridden at this class — by `slot_usage`, or by an inline
    /// attribute shadowing an inherited slot. `from` is where the
    /// overridden base came from (the class itself when the base was
    /// direct).
    Refined { from: String, by_slot_usage: bool },
}

impl Provenance {
    /// Human-readable origin for display — `"mixin Named"`,
    /// `"Identifiable via mixin Auditable"`, or just the defining
    /// class name for `is_a` inheritance. `None` when the slot
    /// originates at `here` (direct slots, and refinements of the
    /// class's own slots), so consumers can render nothing for the
    /// common case.
    pub fn origin_label(&self, here: &str) -> Option<String> {
        match self {
            Provenance::Direct => None,
            Provenance::Refined { from, .. } => (from != here).then(|| from.clone()),
            Provenance::Inherited { from, via } => Some(match via {
                InheritancePath::Mixin(m) if m == from => format!("mixin {m}"),
                InheritancePath::Mixin(m) => format!("{from} via mixin {m}"),
                InheritancePath::IsA(_) => from.clone(),
            }),
        }
    }
}

/// The range a slot resolves to *for a specific class*, after that
/// class's `slot_usage` has been applied — LinkML's induced-slot view.
///
/// `slot_usage` can narrow an inherited range three ways, all captured
/// here: replace an inherited `any_of` union with a smaller one,
/// intersect the union down to a single `range` (so the wide inherited
/// union no longer lingers), or set `maximum_cardinality: 0` to say
/// "this class permits no value." Without this view a consumer reading
/// the raw `definition` sees the inherited union even where the class
/// narrowed it (the scalar-`range`-over-`any_of` case leaves both
/// populated on the definition).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InducedRange {
    /// The effective range targets for this class: one entry for a
    /// scalar range, several for an `any_of` union, empty when the
    /// slot is suppressed or names no resolvable range.
    pub ranges: Vec<String>,
    /// The ranges a value at the slot is read under: the merged
    /// definition's [`value_ranges`], where a range beside the union binds
    /// unless it is the default range. Empty when the slot is suppressed.
    pub values: Vec<String>,
    /// `maximum_cardinality: 0` — the class declares the slot but
    /// permits no value. Renderers show "has no value" and draw
    /// no range edge; `ranges` is empty in this case.
    pub suppressed: bool,
}

/// A slot definition paired with where it came from and its induced
/// per-class range. Output of [`resolve_effective_slots_with_provenance`];
/// consumers that don't care about origin use [`resolve_effective_slots`]
/// instead.
#[derive(Debug, Clone)]
pub struct ResolvedSlot {
    pub definition: SlotDefinition,
    pub provenance: Provenance,
    pub induced: InducedRange,
}

impl ResolvedSlot {
    /// The ranges a value at this slot is read under: the induced
    /// [`InducedRange::values`] when the schema supplies them, else the
    /// declared scalar range — the one definition the loader, `verify`,
    /// and the declaration checks share.
    pub fn effective_ranges(&self) -> &[String] {
        if self.induced.values.is_empty() {
            self.definition.range.as_slice()
        } else {
            &self.induced.values
        }
    }
}

/// The effective set of slots that show up as fields on the generated
/// struct / HTML class card / graph hover card: every slot the class or an
/// ancestor (through `is_a` or a mixin) lists in `slots:`, declares as an
/// attribute, or refines in `slot_usage`, each resolved as LinkML's
/// `induced_slot` resolves it. The base is the first attribute in
/// [`class_ancestors`] order, else the top-level definition, and each
/// field takes the value of the first ancestor in that order whose
/// `slot_usage` sets it, so a mixin's refinement outranks the `is_a`
/// parent's. A value range is the exception: `minimum_value` and
/// `maximum_value` each take the tightest bound any of them states.
pub fn resolve_effective_slots(
    class: &ClassDefinition,
    schema: &SchemaDefinition,
) -> BTreeMap<String, SlotDefinition> {
    let ancestors = ancestors_of(&class.name, class, schema);
    slot_names(&ancestors, schema)
        .into_iter()
        .map(|name| (name.to_string(), induced_slot(&ancestors, schema, name).0))
        .collect()
}

/// The class's effective `designates_type` slot name, when it carries
/// one — the slot whose authored value names a record's class.
pub fn designator_slot_of(class: &ClassDefinition, schema: &SchemaDefinition) -> Option<String> {
    designator_in(resolve_effective_slots(class, schema).iter())
}

/// The `designates_type` slot among an already-resolved slot set — the
/// one selection rule, shared by every consumer however it caches its
/// resolution.
pub fn designator_in<'a>(
    slots: impl IntoIterator<Item = (&'a String, &'a SlotDefinition)>,
) -> Option<String> {
    slots
        .into_iter()
        .find(|(_, slot)| slot.designates_type)
        .map(|(name, _)| name.clone())
}

/// Whether `class` satisfies a range naming `target`: the same class, or a
/// descendant of it through `is_a`. Mixins are not walked — a range (or a
/// type designator) names a class an instance is expected to *be*, and
/// `is_a` is the relation that answers that.
pub fn class_satisfies(schema: &SchemaDefinition, class: &str, target: &str) -> bool {
    let mut current = class;
    // Revisiting a class means a malformed `is_a` cycle; stop rather than spin.
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    loop {
        if current == target {
            return true;
        }
        if !seen.insert(current) {
            return false;
        }
        match schema.classes.get(current).and_then(|c| c.is_a.as_deref()) {
            Some(parent) => current = parent,
            None => return false,
        }
    }
}

/// Whether a record of `class` is a record of `target`: the same class,
/// or a descendant through `is_a` or `mixins`, which the OWL states alike
/// as `rdfs:subClassOf`, so a reference meets the shapes' `sh:class` here.
pub fn record_is_a(schema: &SchemaDefinition, class: &str, target: &str) -> bool {
    class == target
        || class_ancestors(schema, class)
            .iter()
            .any(|(ancestor, _)| *ancestor == target)
}

/// [`resolve_effective_slots`] plus per-slot [`Provenance`], answering
/// "where did this come from?" relative to the class passed in
/// ([`provenance_of`]).
pub fn resolve_effective_slots_with_provenance(
    class: &ClassDefinition,
    schema: &SchemaDefinition,
) -> BTreeMap<String, ResolvedSlot> {
    let ancestors = ancestors_of(&class.name, class, schema);
    slot_names(&ancestors, schema)
        .into_iter()
        .map(|name| {
            let (definition, induced) = induced_slot(&ancestors, schema, name);
            (
                name.to_string(),
                ResolvedSlot {
                    definition,
                    provenance: provenance_of(&ancestors, schema, name),
                    induced,
                },
            )
        })
        .collect()
}

/// `class_name` and its ancestors in the order LinkML's
/// `SchemaView.class_ancestors` lists them: each class's mixins, in the
/// order declared, before its `is_a` parent, every ancestor listed when
/// it is first reached and the last one reached expanded next. This is
/// the precedence of slot refinement: a field takes its value from the
/// first ancestor here that sets it. Empty when `class_name` is not a
/// class of the schema.
pub fn class_ancestors<'a>(
    schema: &'a SchemaDefinition,
    class_name: &'a str,
) -> Vec<(&'a str, &'a ClassDefinition)> {
    schema
        .classes
        .get(class_name)
        .map(|class| ancestors_of(class_name, class, schema))
        .unwrap_or_default()
}

/// [`class_ancestors`] from a class already in hand. A cycle or a diamond
/// lists each class once.
///
/// Classes are identified by address rather than by `name`, because a name
/// is not reliably unique: a schema deserialized without the reader's
/// name back-fill leaves every name empty, which under name-keying made
/// each class look like a repeat of the last and silently truncated the
/// `is_a` chain — inherited slots, identifiers included, went missing. The
/// map owns its classes for the whole resolution, so their addresses are
/// stable and distinguish them whatever their names say.
fn ancestors_of<'a>(
    name: &'a str,
    class: &'a ClassDefinition,
    schema: &'a SchemaDefinition,
) -> Vec<(&'a str, &'a ClassDefinition)> {
    let mut order = vec![(name, class)];
    let mut seen = BTreeSet::from([std::ptr::from_ref(class) as usize]);
    let mut todo = vec![class];
    while let Some(current) = todo.pop() {
        for parent_name in current.mixins.iter().chain(&current.is_a) {
            if let Some(parent) = schema.classes.get(parent_name)
                && seen.insert(std::ptr::from_ref(parent) as usize)
            {
                todo.push(parent);
                order.push((parent_name, parent));
            }
        }
    }
    order
}

/// Where a declaration folded into an induced slot sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclarationSite<'a> {
    TopLevel,
    Attribute(&'a str),
    SlotUsage(&'a str),
}

impl<'a> DeclarationSite<'a> {
    /// The class the declaration sits on; `None` for the top level.
    pub(crate) fn class(self) -> Option<&'a str> {
        match self {
            DeclarationSite::TopLevel => None,
            DeclarationSite::Attribute(class) | DeclarationSite::SlotUsage(class) => Some(class),
        }
    }
}

impl std::fmt::Display for DeclarationSite<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeclarationSite::TopLevel => write!(f, "top-level `slots:`"),
            DeclarationSite::Attribute(class) => write!(f, "attribute in class `{class}`"),
            DeclarationSite::SlotUsage(class) => write!(f, "slot_usage in class `{class}`"),
        }
    }
}

/// The declarations LinkML's `induced_slot` folds into `slot`, in the
/// order it applies them: the base (the first ancestor's attribute, else
/// the top-level definition), then every ancestor's `slot_usage` from the
/// last in [`class_ancestors`] order to the class itself, so a nearer one
/// overrides a farther one.
pub(crate) fn declarations_in<'a>(
    ancestors: &[(&'a str, &'a ClassDefinition)],
    schema: &'a SchemaDefinition,
    slot: &str,
) -> impl DoubleEndedIterator<Item = (DeclarationSite<'a>, &'a SlotDefinition)> {
    let base = ancestors
        .iter()
        .find_map(|(name, class)| {
            class
                .attributes
                .get(slot)
                .map(|def| (DeclarationSite::Attribute(name), def))
        })
        .or_else(|| {
            schema
                .slots
                .get(slot)
                .map(|def| (DeclarationSite::TopLevel, def))
        });
    let usages = ancestors.iter().rev().filter_map(|(name, class)| {
        class
            .slot_usage
            .get(slot)
            .map(|def| (DeclarationSite::SlotUsage(name), def))
    });
    base.into_iter().chain(usages)
}

/// `slot`'s definition and induced range as `induced_slot` folds its
/// declarations ([`declarations_in`]); with no base, the farthest
/// `slot_usage` introduces the slot. Every slot in [`slot_names`] has a
/// declaration to start from.
///
/// The induced range is the nearest declaration's that names one, per
/// LinkML's induced-slot semantics: an `any_of` union's member ranges, else
/// the single `range`. So a `slot_usage` naming a scalar `range` narrows an
/// inherited union to that member, and one that names neither (only
/// tightening `required`, say) leaves a farther narrowing standing. The
/// ranges a value is read under are the merged definition's
/// [`value_ranges`], where a range beside the union binds as well.
/// `maximum_cardinality: 0` suppresses it: the class permits no value.
fn induced_slot(
    ancestors: &[(&str, &ClassDefinition)],
    schema: &SchemaDefinition,
    slot: &str,
) -> (SlotDefinition, InducedRange) {
    let mut declarations = declarations_in(ancestors, schema, slot);
    let (_, base) = declarations
        .next()
        .expect("every slot in `slot_names` has a declaration");
    let mut definition = base.clone();
    let mut ranges = declared_ranges(base);
    for (_, usage) in declarations {
        merge_slot_override(&mut definition, usage);
        // The default range restated beside a union narrows nothing, as
        // LinkML leaves it out there ([`binding_range`]).
        let restates_default = usage.any_of.is_empty()
            && !definition.any_of.is_empty()
            && usage.range.is_some()
            && usage.range == schema.default_range;
        if let Some(narrowed) = declared_ranges(usage).filter(|_| !restates_default) {
            ranges = Some(narrowed);
        }
    }
    let suppressed = definition.maximum_cardinality == Some(0);
    let induced = if suppressed {
        InducedRange {
            suppressed,
            ..InducedRange::default()
        }
    } else {
        InducedRange {
            ranges: ranges.unwrap_or_default(),
            values: value_ranges(&definition, schema)
                .into_iter()
                .map(String::from)
                .collect(),
            suppressed,
        }
    };
    (definition, induced)
}

/// A facet a value meets, and the type that states it where the slot or
/// union branch it is read at states none of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stated<'a, T> {
    pub value: T,
    pub of_type: Option<&'a str>,
}

/// A pattern a value meets ([`Stated`]).
pub type StatedPattern<'a> = Stated<'a, &'a str>;

/// A bound a value meets ([`Stated`]).
pub type StatedBound<'a> = Stated<'a, f64>;

/// The facets a value at a slot or a union branch meets, each the nearest
/// one stated: the declaration's own, else the nearest up the `typeof`
/// chain of the type its range names, as LinkML's validator reads them
/// (`conformance/probe_custom_types.py`). A type's bound is replaced, not
/// tightened, by one a nearer type or the slot states.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StatedFacets<'a> {
    pub pattern: Option<StatedPattern<'a>>,
    pub minimum: Option<StatedBound<'a>>,
    pub maximum: Option<StatedBound<'a>>,
}

impl<'a> StatedFacets<'a> {
    fn at(def: &'a SlotDefinition, range: Option<&str>, schema: &'a SchemaDefinition) -> Self {
        Self::stated(Some(def), range, schema)
    }

    /// The facets every value of type `name` meets: the nearest of each
    /// up its `typeof` chain, as at a slot that states none of its own.
    pub fn of_type(name: &str, schema: &'a SchemaDefinition) -> Self {
        Self::stated(None, Some(name), schema)
    }

    fn stated(
        own: Option<&'a SlotDefinition>,
        range: Option<&str>,
        schema: &'a SchemaDefinition,
    ) -> Self {
        let chain = range
            .map(|range| crate::primitives::type_chain(schema, range))
            .unwrap_or_default();
        Self {
            pattern: nearest(own.and_then(|def| def.pattern.as_deref()), &chain, |t| {
                t.pattern.as_deref()
            }),
            minimum: nearest(own.and_then(|def| def.minimum_value), &chain, |t| {
                t.minimum_value
            }),
            maximum: nearest(own.and_then(|def| def.maximum_value), &chain, |t| {
                t.maximum_value
            }),
        }
    }

    /// The minimum and maximum values alone.
    pub fn bounds(&self) -> (Option<f64>, Option<f64>) {
        (
            self.minimum.map(|bound| bound.value),
            self.maximum.map(|bound| bound.value),
        )
    }
}

/// `own`, else the nearest value `facet` reads up `chain`.
fn nearest<'a, T>(
    own: Option<T>,
    chain: &[(&'a str, &'a crate::linkml::TypeDefinition)],
    facet: impl Fn(&'a crate::linkml::TypeDefinition) -> Option<T>,
) -> Option<Stated<'a, T>> {
    own.map(|value| Stated {
        value,
        of_type: None,
    })
    .or_else(|| {
        chain.iter().find_map(|&(name, type_def)| {
            Some(Stated {
                value: facet(type_def)?,
                of_type: Some(name),
            })
        })
    })
}

/// The facets a value at `slot` meets: its own, else its type's, the type
/// being the one its [`binding_range`] names. A default range beside a
/// union binds nothing, so its type's facets do not apply.
pub fn slot_facets<'a>(slot: &'a SlotDefinition, schema: &'a SchemaDefinition) -> StatedFacets<'a> {
    StatedFacets::at(slot, binding_range(slot, schema), schema)
}

/// The facets a value at a union branch meets: the branch's own, else its
/// type's. The range a branch names binds whether or not it is the default
/// range, so its type's facets apply either way.
pub fn branch_facets<'a>(
    branch: &'a SlotDefinition,
    schema: &'a SchemaDefinition,
) -> StatedFacets<'a> {
    StatedFacets::at(branch, branch.range.as_deref(), schema)
}

/// The range `slot` states beside its `any_of`, which binds as well as
/// the union, as LinkML's validator reads it: its `range`, unless that is
/// the schema's `default_range`, which LinkML leaves out beside a union.
pub fn binding_range<'a>(slot: &'a SlotDefinition, schema: &SchemaDefinition) -> Option<&'a str> {
    slot.range
        .as_deref()
        .filter(|range| slot.any_of.is_empty() || schema.default_range.as_deref() != Some(*range))
}

/// The ranges one declaration names: its `any_of` members when it has a
/// union, else its `range`; `None` when it names neither.
fn declared_ranges(def: &SlotDefinition) -> Option<Vec<String>> {
    if !def.any_of.is_empty() {
        Some(def.any_of.iter().filter_map(|m| m.range.clone()).collect())
    } else {
        def.range.clone().map(|range| vec![range])
    }
}

/// The ranges `slot`'s values are read under: its [`binding_range`], or
/// with none, the ranges its `any_of` branches name. A value is a
/// reference where these are all classes, and an enum value an IRI where
/// they are all enums; the loader and the RDF writers read a slot
/// through this, so a value and its property's declaration agree.
pub fn value_ranges<'a>(slot: &'a SlotDefinition, schema: &SchemaDefinition) -> Vec<&'a str> {
    match binding_range(slot, schema) {
        Some(range) => vec![range],
        None => slot
            .any_of
            .iter()
            .filter_map(|branch| branch.range.as_deref())
            .collect(),
    }
}

/// Fill each specializing slot's unset fields from its `is_a` parent
/// chain — LinkML's slot inheritance. Nearer ancestors win; a field the
/// child states is never touched. Runs at load time before
/// [`materialize_default_range`] (an inherited explicit range beats the
/// file's default) and once more after imports merge, so a parent
/// declared in another file contributes to fields still unset. For
/// `range` the ordering holds across files too: a specializing slot's
/// default fill is deferred past the post-merge pass, so a cross-file
/// parent's range always beats the root's `default_range`.
///
/// `range`, `description`, `pattern`, `ifabsent`, the bounds, the
/// inlining flags, and `any_of` inherit. `required`, `multivalued`, and
/// the plain boolean metaslots do not, where LinkML inherits `required`
/// and `multivalued`: a divergence recorded in `docs/linkml-coverage.md`.
pub fn resolve_slot_inheritance(schema: &mut SchemaDefinition) {
    // Snapshot of every slot definition by name, so fills read stable
    // pre-inheritance ancestors while the live definitions mutate.
    // Top-level slots shadow same-named attributes, matching `find_slot`.
    let mut defs: BTreeMap<String, SlotDefinition> = BTreeMap::new();
    for class in schema.classes.values() {
        for (name, def) in &class.attributes {
            defs.entry(name.clone()).or_insert_with(|| def.clone());
        }
    }
    for (name, def) in &schema.slots {
        defs.insert(name.clone(), def.clone());
    }

    let fill = |own_name: &str, slot: &mut SlotDefinition| {
        let mut seen: Vec<String> = vec![own_name.to_string()];
        let mut next = slot.is_a.clone();
        while let Some(parent_name) = next {
            if seen.contains(&parent_name) {
                break;
            }
            let Some(parent) = defs.get(&parent_name) else {
                break;
            };
            inherit_unset(slot, parent);
            next = parent.is_a.clone();
            seen.push(parent_name);
        }
    };
    for (name, slot) in schema.slots.iter_mut() {
        fill(name, slot);
    }
    for class in schema.classes.values_mut() {
        for (name, attribute) in class.attributes.iter_mut() {
            fill(name, attribute);
        }
    }
}

/// Copy `parent`'s value into `child` for every inheritable metaslot the
/// child leaves unset.
fn inherit_unset(child: &mut SlotDefinition, parent: &SlotDefinition) {
    macro_rules! inherit_opt {
        ($field:ident) => {
            if child.$field.is_none() {
                child.$field = parent.$field.clone();
            }
        };
    }
    inherit_opt!(range);
    inherit_opt!(description);
    inherit_opt!(pattern);
    inherit_opt!(ifabsent);
    inherit_opt!(minimum_cardinality);
    inherit_opt!(maximum_cardinality);
    inherit_opt!(minimum_value);
    inherit_opt!(maximum_value);
    inherit_opt!(inlined);
    inherit_opt!(inlined_as_list);
    if child.any_of.is_empty() && !parent.any_of.is_empty() {
        child.any_of = parent.any_of.clone();
    }
}

/// Fill the schema's `default_range` into its own rangeless slot
/// definitions — top-level `slots:` entries and every class's inline
/// `attributes`. Runs once per schema file at load time, *before* imports
/// merge, with an import's `default_range` already replaced by the root's:
/// LinkML types every rangeless slot from the importing schema's default,
/// wherever the slot is declared. No later consumer — resolver, writer, or
/// validator — needs to know defaults exist.
///
/// A slot that states anything more specific is left alone: an explicit
/// `range`, an `any_of` union whose branches carry ranges, or
/// `maximum_cardinality: 0` (the author saying "no value", where a range
/// would contradict the induced view). An `any_of` whose branches carry
/// only facets — patterns, bounds — constrains values it never types, so
/// the default fills its range like any other rangeless slot.
///
/// A still-rangeless slot with `is_a` is not filled here: its parent may
/// live in a file this pass cannot see, and an inherited range beats any
/// default — LinkML's derivation order is ancestors first, default last.
/// Such a slot instead records the default it would take with itself, and
/// [`materialize_deferred_default_range`] completes the fill after the
/// cross-file inheritance pass, from that recorded default.
pub fn materialize_default_range(schema: &mut SchemaDefinition) {
    let Some(default) = schema.default_range.clone() else {
        return;
    };
    for_each_slot_definition(schema, |slot| {
        if default_range_would_fill(slot) {
            if slot.is_a.is_none() {
                slot.range = Some(default.clone());
            } else {
                slot.annotations
                    .insert(DEFERRED_DEFAULT_KEY.to_string(), default.clone());
            }
        }
    });
}

/// The transient marker [`materialize_default_range`] leaves on a
/// specializing slot it deferred, carrying the default it would have taken.
/// It travels with the definition through the imports merge and is
/// removed by [`materialize_deferred_default_range`] before anything else
/// observes the schema.
const DEFERRED_DEFAULT_KEY: &str = "panschema:deferred_default_range";

/// The post-merge completion of [`materialize_default_range`]: each slot
/// the per-file pass deferred takes its recorded default now, unless the
/// cross-file inheritance pass gave it a range — ancestors first, default
/// last. Slots that were never deferred (an OWL/Turtle-sourced property
/// with no `rdfs:range`, whose file has no default) are untouched and stay
/// genuinely rangeless.
pub fn materialize_deferred_default_range(schema: &mut SchemaDefinition) {
    for_each_slot_definition(schema, |slot| {
        // `remove` unconditionally, so the transient marker is cleared
        // whatever shape user YAML managed to smuggle under its key.
        let deferred = slot.annotations.remove(DEFERRED_DEFAULT_KEY);
        if let Some(serde_norway::Value::String(default)) = deferred
            && default_range_would_fill(slot)
        {
            slot.range = Some(default);
        }
    });
}

/// One traversal over every slot definition the default-range passes
/// touch — top-level `slots:` and class `attributes:` — so the immediate
/// and deferred passes can never visit different containers.
fn for_each_slot_definition(schema: &mut SchemaDefinition, mut f: impl FnMut(&mut SlotDefinition)) {
    for slot in schema.slots.values_mut() {
        f(slot);
    }
    for class in schema.classes.values_mut() {
        for attribute in class.attributes.values_mut() {
            f(attribute);
        }
    }
}

/// Whether a declared `default_range` would type this slot — the one
/// definition of "rangeless" shared by [`materialize_default_range`] and
/// the untyped-slot diagnostic, so what the loader fills and what the
/// diagnostic reports can never drift apart.
pub fn default_range_would_fill(slot: &SlotDefinition) -> bool {
    slot.range.is_none()
        && !slot.any_of.iter().any(|branch| branch.range.is_some())
        && slot.maximum_cardinality != Some(0)
}

/// Every slot the first class in `ancestors` has: those it or an ancestor
/// lists in `slots:` (with a top-level definition), declares as an
/// attribute, or refines in `slot_usage`.
fn slot_names<'a>(
    ancestors: &[(&str, &'a ClassDefinition)],
    schema: &SchemaDefinition,
) -> BTreeSet<&'a str> {
    ancestors
        .iter()
        .flat_map(|(_, class)| {
            class
                .attributes
                .keys()
                .chain(class.slot_usage.keys())
                .chain(class.slots.iter().filter(|s| schema.slots.contains_key(*s)))
        })
        .map(String::as_str)
        .collect()
}

/// Whether `class` declares `slot` as an attribute or refines it in
/// `slot_usage`.
fn declares(class: &ClassDefinition, slot: &str) -> bool {
    class.attributes.contains_key(slot) || class.slot_usage.contains_key(slot)
}

/// Whether `class` lists `slot` in `slots:` and the schema defines it.
fn lists(class: &ClassDefinition, schema: &SchemaDefinition, slot: &str) -> bool {
    schema.slots.contains_key(slot) && class.slots.iter().any(|s| s == slot)
}

/// Where `slot` comes from for the first class in `ancestors`. The origin
/// is the first ancestor, in [`class_ancestors`] order, that declares the
/// slot as an attribute or refines it in `slot_usage`, else the first that
/// lists it in `slots:`. A class that declares or refines an inherited slot
/// itself is [`Provenance::Refined`] from that origin; one that only
/// inherits it is [`Provenance::Inherited`] along [`inheritance_path`].
fn provenance_of(
    ancestors: &[(&str, &ClassDefinition)],
    schema: &SchemaDefinition,
    slot: &str,
) -> Provenance {
    let ((here, class), inherited) = ancestors
        .split_first()
        .expect("ancestors_of lists the class first");
    let origin = inherited
        .iter()
        .find(|(_, c)| declares(c, slot))
        .or_else(|| inherited.iter().find(|(_, c)| lists(c, schema, slot)));
    let refines = class.slot_usage.contains_key(slot);
    match origin {
        Some((from, _)) if declares(class, slot) => Provenance::Refined {
            from: from.to_string(),
            by_slot_usage: refines,
        },
        Some((from, origin)) => Provenance::Inherited {
            from: from.to_string(),
            via: inheritance_path(class, origin, schema),
        },
        // A class refining a slot it declares or lists itself.
        None if refines && (class.attributes.contains_key(slot) || lists(class, schema, slot)) => {
            Provenance::Refined {
                from: here.to_string(),
                by_slot_usage: true,
            }
        }
        // A `slot_usage` with nothing beneath it introduces the slot here.
        None => Provenance::Direct,
    }
}

/// How `class` reaches its ancestor `origin`: the `is_a` chain from the
/// parent up to `origin` when it is on the class's own `is_a` lineage,
/// else the first mixin listed along that lineage whose ancestors include
/// it. The mixin is the hop worth naming, so a mixin reached from an `is_a`
/// parent is still reported as a mixin path.
fn inheritance_path(
    class: &ClassDefinition,
    origin: &ClassDefinition,
    schema: &SchemaDefinition,
) -> InheritancePath {
    let mut chain = Vec::new();
    let mut lineage = vec![class];
    let mut current = class;
    while let Some(parent_name) = &current.is_a
        && let Some(parent) = schema.classes.get(parent_name)
        && !lineage.iter().any(|c| std::ptr::eq(*c, parent))
    {
        chain.push(parent_name.clone());
        if std::ptr::eq(parent, origin) {
            return InheritancePath::IsA(chain);
        }
        lineage.push(parent);
        current = parent;
    }
    lineage
        .iter()
        .flat_map(|c| &c.mixins)
        .find(|name| {
            schema.classes.get(*name).is_some_and(|mixin| {
                ancestors_of(name, mixin, schema)
                    .iter()
                    .any(|(_, a)| std::ptr::eq(*a, origin))
            })
        })
        .map_or(InheritancePath::IsA(chain), |name| {
            InheritancePath::Mixin(name.clone())
        })
}

/// Every declaration of `slot` that LinkML folds into `class_name`'s
/// induced slot, each with the site it sits at, in the order they apply:
/// the base (the first attribute in [`class_ancestors`] order, else the
/// top-level definition), then each ancestor's `slot_usage`, farthest
/// first. An attribute replaces only the top-level base; every
/// `slot_usage` still applies over it. Empty when the class does not have the
/// slot. [`resolve_effective_slots`] folds
/// the same declarations, and checks on what the LinkML metamodel allows
/// read them site by site.
pub fn linkml_slot_declarations<'a>(
    schema: &'a SchemaDefinition,
    class_name: &'a str,
    slot: &str,
) -> Vec<(String, &'a SlotDefinition)> {
    let ancestors = class_ancestors(schema, class_name);
    let has_slot = ancestors
        .iter()
        .any(|(_, class)| declares(class, slot) || lists(class, schema, slot));
    if !has_slot {
        return Vec::new();
    }
    declarations_in(&ancestors, schema, slot)
        .map(|(site, def)| (site.to_string(), def))
        .collect()
}

/// Merge a `slot_usage` override into an inherited/base slot definition.
/// Only `Option` and `Vec` fields get overwritten when the override
/// supplies a non-default value, so a `slot_usage` entry that just
/// refines `range` doesn't accidentally reset `required` or `multivalued`
/// on the inherited slot.
///
/// Bool fields are copied only when the override sets them to `true`.
/// LinkML schemas in practice use `slot_usage` to tighten constraints
/// (make optional → required, single → multivalued), not loosen them; the
/// pre-Option<bool> IR can't distinguish "override sets false explicitly"
/// from "override omits the field." This compromise covers the common
/// case faithfully.
fn merge_slot_override(target: &mut SlotDefinition, source: &SlotDefinition) {
    // Enrollment check: every field is named (no `..`), so adding a field
    // to `SlotDefinition` fails to compile here until this merge decides
    // whether `slot_usage` carries it — instead of silently dropping it,
    // which is how `inverse` and `slot_uri` went unenrolled.
    let SlotDefinition {
        name: _,
        description: _,
        deprecated: _,
        aliases: _,
        see_also: _,
        examples: _,
        range: _,
        domain: _,
        ifabsent: _,
        required: _,
        multivalued: _,
        designates_type: _,
        minimum_cardinality: _,
        maximum_cardinality: _,
        pattern: _,
        identifier: _,
        key: _,
        inlined: _,
        inlined_as_list: _,
        slot_uri: _,
        // A `slot_usage` restates a slot in the class's own file; the slot
        // is still defined where it was.
        definition_uri: _,
        inverse: _,
        is_a: _,
        symmetric: _,
        asymmetric: _,
        reflexive: _,
        irreflexive: _,
        transitive: _,
        minimum_value: _,
        maximum_value: _,
        any_of: _,
        exact_mappings: _,
        close_mappings: _,
        related_mappings: _,
        narrow_mappings: _,
        broad_mappings: _,
        annotations: _,
    } = *source;

    /// Clone the source field into the target when the source field is
    /// `Some`. Skips when source is `None` so the inherited value wins.
    macro_rules! merge_opt {
        ($field:ident) => {
            if source.$field.is_some() {
                target.$field = source.$field.clone();
            }
        };
    }
    /// Copy a `Copy` source field to the target when the source is `Some`.
    macro_rules! merge_opt_copy {
        ($field:ident) => {
            if source.$field.is_some() {
                target.$field = source.$field;
            }
        };
    }

    merge_opt!(range);
    merge_opt!(description);
    merge_opt!(pattern);
    merge_opt!(ifabsent);
    merge_opt!(is_a);
    merge_opt_copy!(minimum_cardinality);
    merge_opt_copy!(maximum_cardinality);
    // LinkML combines a value range across the layers, so a `slot_usage`
    // can tighten a bound and never loosen it.
    let tighter = |inherited: Option<f64>, stated: Option<f64>, pick: fn(f64, f64) -> f64| match (
        inherited, stated,
    ) {
        (Some(inherited), Some(stated)) => Some(pick(inherited, stated)),
        (inherited, stated) => inherited.or(stated),
    };
    target.minimum_value = tighter(target.minimum_value, source.minimum_value, f64::max);
    target.maximum_value = tighter(target.maximum_value, source.maximum_value, f64::min);
    merge_opt_copy!(required);
    merge_opt_copy!(multivalued);
    merge_opt_copy!(inlined);
    merge_opt_copy!(inlined_as_list);

    if !source.any_of.is_empty() {
        target.any_of = source.any_of.clone();
    }
    if source.designates_type {
        target.designates_type = true;
    }
    // A schema the load accepts never sets both `identifier` and `key` along
    // one chain, so this clear acts only on one loaded as released, or
    // resolved without the load: the `slot_usage` flag replaces the slot's,
    // as it did before the load refused the pair.
    if source.identifier {
        target.identifier = true;
        target.key = false;
    }
    if source.key {
        target.key = true;
        target.identifier = false;
    }
}

/// Effective cardinality of a resolved slot: the answer every writer
/// should display, after explicit `minimum_cardinality` /
/// `maximum_cardinality` bounds and the `required` / `multivalued`
/// flags have been reconciled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cardinality {
    pub required: bool,
    pub multivalued: bool,
    pub min: Option<u32>,
    pub max: Option<u32>,
}

/// Compute the effective cardinality of a slot. Pass a slot that has
/// already been through [`resolve_effective_slots`] — the
/// `slot_usage` overlay happens there, so this is a pure view with no
/// resolution logic of its own.
///
/// Precedence per bound (highest wins): an explicit
/// `minimum_cardinality` decides `required` (`min >= 1`); an explicit
/// `maximum_cardinality` decides `multivalued` (`max > 1`); each flag
/// is the fallback when its bound is absent. An `identifier` or `key`
/// slot is required whatever its bounds say, as in linkml-runtime's
/// `induced_slot`, and an explicit lower bound below one is raised to one
/// so `min` agrees with `required`.
pub fn effective_cardinality(slot: &SlotDefinition) -> Cardinality {
    let identifies = slot.identifies_records();
    Cardinality {
        required: identifies
            || slot
                .minimum_cardinality
                .map_or(slot.required.unwrap_or(false), |min| min >= 1),
        multivalued: slot
            .maximum_cardinality
            .map_or(slot.multivalued.unwrap_or(false), |max| max > 1),
        min: slot
            .minimum_cardinality
            .map(|min| if identifies { min.max(1) } else { min }),
        max: slot.maximum_cardinality,
    }
}

/// The range of the identifier a record of `class` is cited by, `string`
/// when it states none; `None` for a class with no identifier or key,
/// whose records nothing cites.
pub fn cited_by_range(class: &ClassDefinition, schema: &SchemaDefinition) -> Option<String> {
    let slots = resolve_effective_slots(class, schema);
    let (_, identifier) = record_id_slot(&slots)?;
    Some(
        identifier
            .range
            .clone()
            .unwrap_or_else(|| "string".to_string()),
    )
}

/// Whether a record of the class named `class` is cited by an integer:
/// its identifier is integer-ranged, as LinkML reads an integer there
/// (`conformance/probe_property_shapes.py`). Otherwise a string cites it.
pub fn cited_by_integer(class: &str, schema: &SchemaDefinition) -> bool {
    schema.classes.get(class).is_some_and(|class| {
        let slots = resolve_effective_slots(class, schema);
        cited_by_integer_in(&slots, schema)
    })
}

/// [`cited_by_integer`] for a class whose effective `slots` are in hand.
pub fn cited_by_integer_in<'a>(
    slots: impl IntoIterator<Item = (&'a String, &'a SlotDefinition)>,
    schema: &SchemaDefinition,
) -> bool {
    record_id_slot(slots)
        .and_then(|(_, identifier)| identifier.range.as_deref())
        .and_then(|range| crate::primitives::effective_primitive(schema, range))
        == Some("integer")
}

/// The slot that names a class's records: its `identifier` if it has one,
/// else a `key`, whatever their names. Every output that names or scopes a
/// record decides it here, so they agree on which slot that is.
pub fn record_id_slot<'a>(
    slots: impl IntoIterator<Item = (&'a String, &'a SlotDefinition)>,
) -> Option<(&'a String, &'a SlotDefinition)> {
    let mut first_key = None;
    for (name, slot) in slots {
        if slot.identifier {
            return Some((name, slot));
        }
        if slot.key && first_key.is_none() {
            first_key = Some((name, slot));
        }
    }
    first_key
}

/// Whether a class-ranged slot holds its records rather than referencing
/// them, as linkml-runtime's `is_inlined` decides: declared `inlined` or
/// `inlined_as_list`, else inlined unless the range class names its
/// records with an `identifier`. `range_slots` are the range class's
/// effective slots. A `key` does not make a class referenceable from
/// outside its container, so a slot ranged on a key-only class always
/// holds its records, `inlined: false` or not. The one rule the reader,
/// the verifier and every writer read inlining from.
pub fn is_inlined<'a>(
    slot: &SlotDefinition,
    range_slots: impl IntoIterator<Item = (&'a String, &'a SlotDefinition)>,
) -> bool {
    !matches!(holding(slot, range_slots), Holding::Reference(_))
}

/// The classes whose records can hold a `class_name` record inline,
/// directly or through records they hold: each has a slot that inlines
/// ([`is_inlined`]) the class or one of its ancestors, or inlines such a
/// holder. A slot that only references the class holds none of its
/// records, a `tree_root`'s included.
pub fn inlining_holders(schema: &SchemaDefinition, class_name: &str) -> BTreeSet<String> {
    InliningHolders::new(schema).of(class_name)
}

/// [`inlining_holders`] of any class of a schema, resolving its slots once
/// however many classes are asked about.
pub struct InliningHolders<'s> {
    schema: &'s SchemaDefinition,
    /// The classes with a slot that inlines each class itself.
    inlined_by: BTreeMap<String, BTreeSet<&'s str>>,
}

impl<'s> InliningHolders<'s> {
    pub fn new(schema: &'s SchemaDefinition) -> Self {
        let resolved: BTreeMap<&String, BTreeMap<String, ResolvedSlot>> = schema
            .classes
            .iter()
            .map(|(name, class)| (name, resolve_effective_slots_with_provenance(class, schema)))
            .collect();
        let mut inlined_by: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        for (holder, slots) in &resolved {
            for rs in slots.values() {
                for range in rs.effective_ranges() {
                    if let Some(range_slots) = resolved.get(range)
                        && is_inlined(
                            &rs.definition,
                            range_slots.iter().map(|(name, r)| (name, &r.definition)),
                        )
                    {
                        inlined_by
                            .entry(range.to_string())
                            .or_default()
                            .insert(holder);
                    }
                }
            }
        }
        InliningHolders { schema, inlined_by }
    }

    /// The classes whose records can hold a `class_name` record inline.
    pub fn of(&self, class_name: &str) -> BTreeSet<String> {
        let mut holders = BTreeSet::new();
        let mut held = vec![class_name.to_string()];
        while let Some(class) = held.pop() {
            for (ancestor, _) in class_ancestors(self.schema, &class) {
                for holder in self.inlined_by.get(ancestor).into_iter().flatten() {
                    if holders.insert((*holder).to_string()) {
                        held.push((*holder).to_string());
                    }
                }
            }
        }
        holders
    }
}

/// How a class-ranged slot holds the records it names.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Holding<'a> {
    /// Each value is a record's identifier: the range's `identifier` slot,
    /// whose range types the value.
    Reference(&'a SlotDefinition),
    /// A single-valued slot holds one record inline.
    Record,
    /// A multivalued slot holds its records as a list.
    List,
    /// A multivalued slot holds its records as a mapping keyed by the
    /// named slot, the range's identifier or key, whose value is the rest
    /// of the record.
    Dict(&'a String),
}

/// The [`Holding`] LinkML's generators give a class-ranged slot, measured
/// against `linkml.validator` by `conformance/probe_inlining.py`. A slot
/// ranged on a class with an `identifier` references it unless it
/// declares `inlined` or `inlined_as_list`. An inlined single-valued slot
/// holds one record. A multivalued one holds a list when it declares
/// `inlined_as_list` or the range has no slot to index by, and a dict
/// keyed by the range's [`record_id_slot`] otherwise. `range_slots` are
/// the range class's effective slots.
pub fn holding<'a>(
    slot: &SlotDefinition,
    range_slots: impl IntoIterator<Item = (&'a String, &'a SlotDefinition)>,
) -> Holding<'a> {
    let names = record_id_slot(range_slots);
    match names {
        Some((_, id)) if id.identifier && !declares_inlining(slot) => Holding::Reference(id),
        _ if !effective_cardinality(slot).multivalued => Holding::Record,
        Some((key, _)) if slot.inlined_as_list != Some(true) => Holding::Dict(key),
        _ => Holding::List,
    }
}

/// Whether `slot` itself declares that it holds its records inline, by
/// `inlined` or `inlined_as_list`, whatever its range. The declared half of
/// [`holding`]; LinkML takes no id string in place of a record there.
pub(crate) fn declares_inlining(slot: &SlotDefinition) -> bool {
    slot.inlined == Some(true) || slot.inlined_as_list == Some(true)
}

/// The slot a compact dict entry fills: LinkML lets a dict value be a
/// bare scalar when the class has **one** effective slot beyond its
/// identifier or key, and beyond any type designator, which carries the
/// class rather than the payload. `None` with zero or several candidates,
/// since nothing then says which slot the scalar fills.
pub fn compact_dict_slot<'a>(
    slots: impl IntoIterator<Item = (&'a String, &'a SlotDefinition)>,
) -> Option<&'a String> {
    let mut open = slots
        .into_iter()
        .filter(|(_, s)| !s.identifier && !s.key && !s.designates_type)
        .map(|(name, _)| name);
    match (open.next(), open.next()) {
        (Some(name), None) => Some(name),
        _ => None,
    }
}

/// Resolve a slot's effective domain class names. LinkML lets the
/// domain be expressed two ways: the slot's own `domain:`, or — the
/// common case — one or more classes listing the slot in their `slots:`
/// (the computed `domain_of` inverse). A slot can therefore have
/// *several* domains (e.g. `executes` used by both `Analysis` and
/// `Experimentation`). Prefer the slot's explicit `domain:` (a single
/// entry); otherwise return every class (in deterministic `BTreeMap`
/// order) that references the slot. Empty when no class uses it.
pub fn resolve_slot_domains(
    schema: &SchemaDefinition,
    slot_name: &str,
    slot: &SlotDefinition,
) -> Vec<String> {
    if let Some(domain) = &slot.domain {
        return vec![domain.clone()];
    }
    schema
        .classes
        .iter()
        .filter(|(_, c)| c.slots.iter().any(|s| s == slot_name))
        .map(|(name, _)| name.clone())
        .collect()
}

/// Expand a CURIE-shaped value against the schema's `prefixes:`
/// table, falling back to `default_prefix` for bare names.
///
/// `urn:` is treated as an absolute IRI scheme even though it lacks
/// `://`, so `urn:isbn:9780123456789` passes through unchanged
/// instead of being parsed as a CURIE under the (unlikely) `urn`
/// prefix.
pub fn expand_curie(schema: &SchemaDefinition, value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with("urn:") {
        return Some(value.to_string());
    }
    if let Some((prefix, rest)) = value.split_once(':') {
        return schema
            .prefixes
            .get(prefix)
            .map(|base| format!("{base}{rest}"));
    }
    let base = default_namespace(schema)?;
    Some(format!("{base}{value}"))
}

// ---------------------------------------------------------------------------
// Element identity: the one derivation of every IRI panschema mints for a
// schema element or a reference target, shared by every projection so the
// RDF graph, the SHACL shapes, the graph exports, and the docs name one thing
// by one IRI.
// ---------------------------------------------------------------------------

/// [`expand_curie`] for a site that must emit *something*: an input nothing
/// expands comes back verbatim. Whether that happened is the caller's to
/// report; this returns no warning of its own.
pub fn expand_curie_or_verbatim(schema: &SchemaDefinition, name: &str) -> String {
    expand_curie(schema, name).unwrap_or_else(|| name.to_string())
}

/// The ontology's base IRI — the schema `id`, or the shared fallback.
pub fn ontology_iri_string(schema: &SchemaDefinition) -> &str {
    schema
        .id
        .as_deref()
        .unwrap_or("http://example.org/ontology")
}

/// Absolute IRI for a class: its `class_uri` (CURIE-expanded) or LinkML's
/// default, its CamelCased name under the default prefix. The single source
/// of class-IRI derivation, shared by the OWL graph and the SHACL shapes
/// graph so a shape targets exactly the IRI the OWL output declares.
pub fn class_iri_string(
    name: &str,
    class_def: &ClassDefinition,
    schema: &SchemaDefinition,
) -> String {
    class_def
        .class_uri
        .as_deref()
        .map(|c| expand_curie_or_verbatim(schema, c))
        .unwrap_or_else(|| default_iri(name, camelcase, schema))
}

/// How an authored class designation matches a candidate set.
pub enum ClassMatch<'a> {
    One(&'a str),
    Several,
    None,
}

/// The candidate `authored` names — by exact class name, or by IRI/CURIE
/// equality with the class's minted IRI ([`class_iri_by_name`]); the name
/// arm is load-bearing for a class whose declared `class_uri` differs
/// from its default-prefix mint. Several matches (duplicate `class_uri`
/// declarations) are no match: a designation must name one thing. Type
/// designators and the absence check's `via` narrowing both resolve
/// through here, so the two rules cannot drift apart.
pub fn class_named_by<'a>(
    schema: &SchemaDefinition,
    candidates: &[&'a String],
    authored: &str,
) -> ClassMatch<'a> {
    class_named_by_expanded(schema, schema, candidates, authored)
}

/// Every spelling [`class_named_by`] resolves to `class`: its name, its
/// minted IRI, each CURIE the schema's prefixes can form for that IRI,
/// and the bare local name the default prefix expands to it. This is
/// the enumeration inverse of the matcher — the Rust writer compiles it
/// into generated dispatch tables — and the equivalence test in this
/// module keeps the two from drifting apart.
pub fn class_spellings(schema: &SchemaDefinition, class: &str) -> Vec<String> {
    let iri = class_iri_by_name(class, schema);
    let mut spellings = vec![class.to_string()];
    for (prefix, base) in &schema.prefixes {
        if let Some(rest) = iri.strip_prefix(base.as_str()) {
            spellings.push(format!("{prefix}:{rest}"));
            // A bare word expands through the default prefix, so the
            // IRI's local name under it is a spelling of its own.
            if schema.default_prefix.as_deref() == Some(prefix) && rest != class {
                spellings.push(rest.to_string());
            }
        }
    }
    spellings.push(iri);
    spellings
}

/// [`class_named_by`] with the two schema roles split: an IRI or CURIE
/// spelling of `authored` expands against `expansion_schema` — the
/// schema whose document authored the value — while the candidates'
/// IRIs mint from their own `schema`. A type designator's record and
/// classes share one schema; an absence claim's `via` is authored in
/// the claiming schema and names a sibling's class.
pub fn class_named_by_expanded<'a>(
    expansion_schema: &SchemaDefinition,
    schema: &SchemaDefinition,
    candidates: &[&'a String],
    authored: &str,
) -> ClassMatch<'a> {
    let mut hit: Option<&'a str> = None;
    let note = |name: &'a str, hit: &mut Option<&'a str>| -> bool {
        if hit.is_some_and(|h| h != name) {
            return true;
        }
        *hit = Some(name);
        false
    };
    for candidate in candidates {
        if candidate.as_str() == authored && note(candidate, &mut hit) {
            return ClassMatch::Several;
        }
    }
    if hit.is_none() {
        // The IRI derivation only runs when no bare name matched — the
        // dominant authoring style never pays for it.
        let authored_iri = resolve_reference_iri(expansion_schema, authored);
        for candidate in candidates {
            if class_iri_by_name(candidate, schema) == authored_iri && note(candidate, &mut hit) {
                return ClassMatch::Several;
            }
        }
    }
    match hit {
        Some(name) => ClassMatch::One(name),
        None => ClassMatch::None,
    }
}

/// Absolute IRI for a class referenced by name — its declaration's
/// `class_uri` when it has one, else the shared fallback. The one derivation
/// for every site that holds a class *name* rather than its definition
/// (parents, domains, ranges, union members, inverses), so none of them can
/// drift from what the class's own declaration emits.
pub fn class_iri_by_name(name: &str, schema: &SchemaDefinition) -> String {
    match schema.classes.get(name) {
        Some(class_def) => class_iri_string(name, class_def, schema),
        // A CURIE or IRI names a class defined elsewhere.
        None if name.contains(':') => resolve_reference_iri(schema, name),
        None => default_iri(name, camelcase, schema),
    }
}

/// Absolute IRI for a slot referenced by *name* — its declaration's
/// `slot_uri` when it has one, else the shared fallback. Resolved through
/// the shared by-name lookup, so a reference to an attribute-declared
/// slot (`inverse`, slot-level `is_a`) gets the IRI that attribute's own
/// emission uses.
pub fn slot_iri_by_name(name: &str, schema: &SchemaDefinition) -> String {
    match schema.find_slot(name) {
        Some(def) => slot_iri_string(name, def, schema),
        // A CURIE or IRI names a slot defined elsewhere.
        None if name.contains(':') => resolve_reference_iri(schema, name),
        None => default_iri(name, underscore, schema),
    }
}

/// LinkML's default URI for an element that declares none:
/// `{default_prefix}:{local}`, expanded, where `local` is the name cased as
/// linkml-runtime cases it (`case` is [`camelcase`] for a class or enum,
/// [`underscore`] for a slot), so the two tools mint identical IRIs for the
/// same schema. A schema without a usable `default_prefix` falls back to
/// `{id}#{local}`, since LinkML has nothing to expand against there either.
fn default_iri(name: &str, case: fn(&str) -> String, schema: &SchemaDefinition) -> String {
    let local = case(name);
    expand_curie(schema, &local)
        .unwrap_or_else(|| format!("{}#{}", ontology_iri_string(schema), local))
}

/// Give each class, slot, attribute, and enum `imported` defines without a
/// URI the IRI LinkML mints for it in its own file, under that file's
/// default prefix, and each slot, attribute, and type that IRI as its
/// `definition_uri`: a type's `uri` names its literals' datatype, so it
/// cannot carry the pin, and a slot's `slot_uri` may be another
/// vocabulary's term, judged against the namespace the slot is native to. Merged
/// into a root whose default namespace is `root_namespace`, a bare name
/// would mint there instead, so an element would change IRI by being
/// imported. Nothing changes when the two namespaces are the same, or when
/// `imported` has no bound default prefix to mint under. The pin is the
/// full IRI, which no prefix the merge rebinds can move.
pub(crate) fn pin_default_uris(imported: &mut SchemaDefinition, root_namespace: Option<&str>) {
    let Some(namespace) = default_namespace(imported).map(str::to_string) else {
        return;
    };
    if root_namespace == Some(namespace.as_str()) {
        return;
    }
    let pin = |uri: &mut Option<String>, name: &str, case: fn(&str) -> String| {
        uri.get_or_insert_with(|| format!("{namespace}{}", case(name)));
    };
    for (name, class) in imported.classes.iter_mut() {
        pin(&mut class.class_uri, name, camelcase);
        for (slot_name, attribute) in class.attributes.iter_mut() {
            pin(&mut attribute.slot_uri, slot_name, underscore);
            pin(&mut attribute.definition_uri, slot_name, underscore);
        }
    }
    for (name, slot) in imported.slots.iter_mut() {
        pin(&mut slot.slot_uri, name, underscore);
        pin(&mut slot.definition_uri, name, underscore);
    }
    for (name, enum_def) in imported.enums.iter_mut() {
        pin(&mut enum_def.enum_uri, name, camelcase);
    }
    for (name, type_def) in imported.types.iter_mut() {
        pin(&mut type_def.definition_uri, name, camelcase);
    }
}

/// The base a bare element name mints under: the expansion of the
/// schema's `default_prefix`, when it declares one its `prefixes` bind.
pub(crate) fn default_namespace(schema: &SchemaDefinition) -> Option<&str> {
    let prefix = schema.default_prefix.as_deref()?;
    schema.prefixes.get(prefix).map(String::as_str)
}

/// The IRI a display surface shows for class `name`, as `(iri, unresolved)`:
/// see [`display_iri`].
pub fn class_display_iri(
    name: &str,
    class_def: &ClassDefinition,
    schema: &SchemaDefinition,
) -> (Option<String>, bool) {
    display_iri(schema, class_def.class_uri.as_deref(), name, camelcase)
}

/// The IRI a display surface shows for slot `name`, as `(iri, unresolved)`:
/// see [`display_iri`].
pub fn slot_display_iri(
    name: &str,
    slot_def: &SlotDefinition,
    schema: &SchemaDefinition,
) -> (Option<String>, bool) {
    display_iri(schema, slot_def.slot_uri.as_deref(), name, underscore)
}

/// The IRI a display surface shows for enum `name`, as `(iri, unresolved)`:
/// see [`display_iri`].
pub fn enum_display_iri(
    name: &str,
    enum_def: &EnumDefinition,
    schema: &SchemaDefinition,
) -> (Option<String>, bool) {
    display_iri(schema, enum_def.enum_uri.as_deref(), name, camelcase)
}

/// An element's IRI for display. A declared URI resolves as
/// [`resolve_node_uri`] resolves it: expanded, or kept verbatim and flagged
/// unresolved when no declared prefix expands it. An element that declares
/// none shows LinkML's default IRI, the one [`class_iri_string`],
/// [`slot_iri_string`] and [`enum_iri_string`] mint, or nothing when the
/// schema has no default prefix, where the RDF output's `{schema id}#` IRI
/// is a placeholder the schema does not imply.
fn display_iri(
    schema: &SchemaDefinition,
    declared: Option<&str>,
    name: &str,
    case: fn(&str) -> String,
) -> (Option<String>, bool) {
    let (iri, unresolved) = resolve_node_uri(schema, declared);
    (
        iri.or_else(|| expand_curie(schema, &case(name))),
        unresolved,
    )
}

/// linkml-runtime's `camelcase`: commas dropped, the name split on
/// underscores and whitespace, and each word's first letter uppercased.
fn camelcase(name: &str) -> String {
    name.replace(',', "")
        .replace('_', " ")
        .split_whitespace()
        .map(crate::instances::capitalize_first)
        .collect()
}

/// linkml-runtime's `underscore`: each whitespace run an underscore, commas
/// dropped, and hyphens underscores.
fn underscore(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join("_")
        .replace(',', "")
        .replace('-', "_")
}

/// The IRI of an enum's permissible value, matched against either the value
/// key or its `text`, or `None` when the enum does not permit it. Mirrors the
/// derivation used when the enum's individuals are emitted, so the A-box and
/// the T-box name the same thing.
pub fn enum_value_iri(
    enum_name: &str,
    enum_def: &EnumDefinition,
    authored: &str,
    schema: &SchemaDefinition,
) -> Option<String> {
    let key = crate::rules::permitted_value_key(enum_def, authored)?;
    Some(permissible_value_iri(
        enum_name,
        key,
        &enum_def.permissible_values[key],
        schema,
    ))
}

/// The IRI of a permissible value by its key: its `meaning` expanded, or
/// `{enum IRI}#{key}` with the key percent-encoded, as gen-owl mints it.
/// The one derivation behind the T-box individual the enum declares and
/// every A-box value that names it.
pub fn permissible_value_iri(
    enum_name: &str,
    key: &str,
    pv: &PermissibleValue,
    schema: &SchemaDefinition,
) -> String {
    pv.meaning
        .as_deref()
        .map(|m| expand_curie_or_verbatim(schema, m))
        .unwrap_or_else(|| {
            let enum_iri = enum_iri_string(enum_name, schema);
            format!(
                "{enum_iri}{}{}",
                value_separator(&enum_iri),
                quote_value(key)
            )
        })
}

/// The key of the value [`permissible_value_iri`] minted as `value_iri`
/// under `enum_iri`, or `None` for an IRI it did not derive there, such as
/// a value's `meaning`.
pub fn permissible_value_key(enum_iri: &str, value_iri: &str) -> Option<String> {
    let tail = value_iri
        .strip_prefix(enum_iri)?
        .strip_prefix(value_separator(enum_iri))?;
    unquote_value(tail)
}

/// gen-owl joins a value to its enum with `#`. An enum IRI that already
/// has a fragment takes `/`, since a second `#` is not a valid IRI.
fn value_separator(enum_iri: &str) -> char {
    if enum_iri.contains('#') { '/' } else { '#' }
}

/// Python's `quote(value.strip(), safe="")`, the encoding gen-owl gives a
/// permissible value: every byte but an unreserved ASCII character
/// percent-encoded.
fn quote_value(value: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for byte in value.trim().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// The inverse of [`quote_value`], or `None` for a malformed escape or a
/// result that is not UTF-8.
fn unquote_value(encoded: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let hex = tail.get(..2)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

/// Absolute IRI for an enum: its `enum_uri` (CURIE-expanded) or LinkML's
/// default, its CamelCased name under the default prefix, the same rule
/// classes follow.
pub fn enum_iri_string(name: &str, schema: &SchemaDefinition) -> String {
    schema
        .enums
        .get(name)
        .and_then(|e| e.enum_uri.as_deref())
        .map(|uri| expand_curie_or_verbatim(schema, uri))
        .unwrap_or_else(|| default_iri(name, camelcase, schema))
}

/// Absolute IRI for a custom type's OWL datatype: its `uri`
/// (CURIE-expanded) where that is outside the built-in vocabularies, else
/// its own IRI in the file that defines it, which is its `definition_uri`
/// where the type has one and otherwise its CamelCased name under the
/// default prefix. A datatype RDF or XSD defines is theirs to define, so a
/// type whose `uri` names one is declared at its own IRI and stated equal
/// to it.
pub fn type_iri_string(
    name: &str,
    type_def: &crate::linkml::TypeDefinition,
    schema: &SchemaDefinition,
) -> String {
    type_def
        .uri
        .as_deref()
        .map(|uri| crate::primitives::type_uri_iri(schema, uri))
        .filter(|iri| !crate::primitives::in_builtin_vocabulary(iri))
        .or_else(|| type_def.definition_uri.clone())
        .unwrap_or_else(|| default_iri(name, camelcase, schema))
}

/// The kind of element that mints a class-level IRI: a class or an enum
/// (each an `owl:Class`), or a custom type (an `rdfs:Datatype`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ElementKind {
    Class,
    Enum,
    Type,
}

impl std::fmt::Display for ElementKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Class => "class",
            Self::Enum => "enum",
            Self::Type => "type",
        })
    }
}

/// Every class, enum, and custom type by the IRI it mints
/// ([`class_iri_string`], [`enum_iri_string`], [`type_iri_string`]), each
/// IRI's elements sorted. A type named as one of LinkML's own is LinkML's,
/// and mints nothing here.
pub fn element_iris(schema: &SchemaDefinition) -> BTreeMap<String, Vec<(ElementKind, &str)>> {
    let mut by_iri: BTreeMap<String, Vec<(ElementKind, &str)>> = BTreeMap::new();
    for (name, class) in &schema.classes {
        by_iri
            .entry(class_iri_string(name, class, schema))
            .or_default()
            .push((ElementKind::Class, name));
    }
    for name in schema.enums.keys() {
        by_iri
            .entry(enum_iri_string(name, schema))
            .or_default()
            .push((ElementKind::Enum, name));
    }
    for (name, type_def) in &schema.types {
        if crate::primitives::canonical_primitive(name).is_none() {
            by_iri
                .entry(type_iri_string(name, type_def, schema))
                .or_default()
                .push((ElementKind::Type, name));
        }
    }
    for elements in by_iri.values_mut() {
        elements.sort_unstable();
    }
    by_iri
}

/// The custom types the OWL declares as datatypes, by name, with each
/// one's IRI: every type [`element_iris`] lists that reaches a primitive
/// and whose IRI no other element mints. OWL 2 DL lets no IRI name both a
/// class and a datatype, and gives a datatype one definition.
pub fn datatype_iris(schema: &SchemaDefinition) -> BTreeMap<&str, String> {
    element_iris(schema)
        .into_iter()
        .filter_map(|(iri, elements)| match elements.as_slice() {
            [(ElementKind::Type, name)] => Some((*name, iri)),
            _ => None,
        })
        .filter(|(name, _)| crate::primitives::effective_primitive(schema, name).is_some())
        .collect()
}

/// Absolute IRI for a slot: its `slot_uri` (CURIE-expanded) or LinkML's
/// default, its underscored name under the default prefix. Shared by the
/// OWL graph and the SHACL shapes graph.
pub fn slot_iri_string(name: &str, slot_def: &SlotDefinition, schema: &SchemaDefinition) -> String {
    slot_def
        .slot_uri
        .as_deref()
        .map(|s| expand_curie_or_verbatim(schema, s))
        .unwrap_or_else(|| default_iri(name, underscore, schema))
}

/// The slot's `slot_uri`, expanded, when it is a term another vocabulary
/// mints: outside the namespace the slot is native to. A `definition_uri`,
/// which the loader pins on an imported slot and the OWL reader sets on a
/// property of the ontology's own, names that namespace: the IRI less the
/// slot's underscored name it was minted from, else up to its last `/` or
/// `#`. Without one, or with one no prefix expands, the slot is native to
/// the schema ([`in_native_namespace`]). A `slot_uri` no prefix expands
/// names no term to judge.
pub fn foreign_slot_iri(
    name: &str,
    slot_def: &SlotDefinition,
    schema: &SchemaDefinition,
) -> Option<String> {
    let term = expand_curie(schema, slot_def.slot_uri.as_deref()?)?;
    let native = match slot_def
        .definition_uri
        .as_deref()
        .and_then(|uri| expand_curie(schema, uri))
    {
        Some(native) => {
            let namespace = native
                .strip_suffix(underscore(name).as_str())
                .unwrap_or_else(|| namespace_of(&native));
            term.starts_with(namespace)
        }
        None => in_native_namespace(schema, &term),
    };
    (!native).then_some(term)
}

/// Whether `iri` is a term of the schema's own: under its default prefix,
/// or, with none, under its `id` and `/`, where LinkML mints its elements,
/// or `#`, where panschema mints them and an OWL source puts its terms.
pub fn in_native_namespace(schema: &SchemaDefinition, iri: &str) -> bool {
    if let Some(namespace) = default_namespace(schema) {
        return iri.starts_with(namespace);
    }
    let id = ontology_iri_string(schema);
    if id.ends_with(['/', '#']) {
        return iri.starts_with(id);
    }
    iri.strip_prefix(id)
        .is_some_and(|rest| rest.starts_with(['/', '#']))
}

/// An IRI's namespace: everything up to and including its last `/` or `#`.
pub fn namespace_of(iri: &str) -> &str {
    &iri[..iri.rfind(['/', '#']).map_or(0, |end| end + 1)]
}

/// The namespace panschema mints a schema's elements and records in: its
/// default prefix's expansion, else its ontology IRI and `#`.
pub fn native_namespace(schema: &SchemaDefinition) -> String {
    default_namespace(schema)
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}#", ontology_iri_string(schema)))
}

/// The IRI a reference target (or bare record id) denotes: prefix or
/// absolute-IRI expansion against the schema, falling back to the
/// ontology-fragment mint for a target nothing expands. One derivation
/// shared by instance minting, reference emission, and the cross-graph
/// resolution check, so they cannot disagree on what a name points at.
pub fn resolve_reference_iri(schema: &SchemaDefinition, target: &str) -> String {
    expand_curie(schema, target)
        .unwrap_or_else(|| format!("{}#{}", ontology_iri_string(schema), target))
}

/// Resolve a node's URI for display via [`expand_curie`], which keeps
/// full IRIs (`http(s)://`, `urn:`) verbatim, expands a known
/// `prefix:local` curie against the schema's prefixes, and expands a
/// bare name against the default prefix. When it can't resolve — an
/// unrecognized prefix, or a bare name with no default prefix — the
/// value is surfaced verbatim and flagged so the hover marks it `?`.
/// Returns `(display_uri, unresolved)`.
pub fn resolve_node_uri(schema: &SchemaDefinition, uri: Option<&str>) -> (Option<String>, bool) {
    match uri {
        None => (None, false),
        Some(v) => match expand_curie(schema, v) {
            Some(full) => (Some(full), false),
            None => (Some(v.to_string()), true),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_slot_domain_prefers_explicit_then_class_membership() {
        let mut schema = SchemaDefinition::new("dom");

        // An explicit `domain:` on the slot wins (single entry).
        let mut explicit = SlotDefinition::new("explicit");
        explicit.domain = Some("DeclaredDomain".to_string());
        assert_eq!(
            resolve_slot_domains(&schema, "explicit", &explicit),
            vec!["DeclaredDomain".to_string()]
        );

        // No explicit domain → *every* class listing the slot in
        // `slots:`, in deterministic order.
        let used = SlotDefinition::new("used");
        let mut act = ClassDefinition::new("Act");
        act.slots = vec!["used".to_string()];
        schema.classes.insert("Act".to_string(), act);
        let mut exp = ClassDefinition::new("Experiment");
        exp.slots = vec!["used".to_string()];
        schema.classes.insert("Experiment".to_string(), exp);
        assert_eq!(
            resolve_slot_domains(&schema, "used", &used),
            vec!["Act".to_string(), "Experiment".to_string()]
        );

        // A slot no class references has no resolvable domain.
        let orphan = SlotDefinition::new("orphan");
        assert!(resolve_slot_domains(&schema, "orphan", &orphan).is_empty());
    }

    /// A schema exercising `is_a`, mixins, and `slot_usage` overlay all
    /// at once. Pins the public surface of [`resolve_effective_slots`] —
    /// detailed coverage of each individual rule lives in
    /// the Rust writer's tests, which exercise the same code path
    /// via the writer that originally housed it. This test guards
    /// against an accidental signature change or an interaction bug
    /// between the rules that the single-rule tests would miss.
    #[test]
    fn resolves_is_a_mixin_and_slot_usage_in_one_walk() {
        let mut schema = SchemaDefinition::new("compound");

        // Root class with one direct slot.
        let mut root = ClassDefinition::new("Root");
        let mut root_field = SlotDefinition::new("rootField");
        root_field.range = Some("string".into());
        root.attributes.insert("rootField".into(), root_field);
        schema.classes.insert("Root".into(), root);

        // Mixin contributing one slot.
        let mut mixin = ClassDefinition::new("Auditable");
        let mut created_at = SlotDefinition::new("createdAt");
        created_at.range = Some("datetime".into());
        mixin.attributes.insert("createdAt".into(), created_at);
        schema.classes.insert("Auditable".into(), mixin);

        // Leaf class: inherits Root, mixes in Auditable, adds its own
        // direct slot, refines `rootField`'s range via `slot_usage`.
        let mut leaf = ClassDefinition::new("Leaf");
        leaf.is_a = Some("Root".into());
        leaf.mixins = vec!["Auditable".into()];
        let mut leaf_only = SlotDefinition::new("leafOnly");
        leaf_only.range = Some("integer".into());
        leaf.attributes.insert("leafOnly".into(), leaf_only);

        let mut refined = SlotDefinition::new("rootField");
        refined.range = Some("Identifier".into());
        refined.required = Some(true);
        leaf.slot_usage.insert("rootField".into(), refined);
        schema.classes.insert("Leaf".into(), leaf);

        let resolved = resolve_effective_slots(&schema.classes["Leaf"], &schema);

        // Every contributing rule appears in the output.
        assert_eq!(resolved.len(), 3, "expected rootField, createdAt, leafOnly");
        assert_eq!(
            resolved["rootField"].range.as_deref(),
            Some("Identifier"),
            "slot_usage range refinement should win"
        );
        assert!(
            resolved["rootField"].required == Some(true),
            "slot_usage required=true should propagate"
        );
        assert_eq!(
            resolved["createdAt"].range.as_deref(),
            Some("datetime"),
            "mixin slot should be flattened in"
        );
        assert_eq!(
            resolved["leafOnly"].range.as_deref(),
            Some("integer"),
            "direct attribute should be present"
        );
    }

    /// Builds: A defines `name`; B is_a A; C is_a A (mixin-usable);
    /// D is_a B, mixins [C]. The diamond fixture for provenance.
    fn diamond_schema() -> SchemaDefinition {
        let mut schema = SchemaDefinition::new("diamond");
        let mut a = ClassDefinition::new("A");
        a.attributes
            .insert("name".into(), SlotDefinition::new("name"));
        schema.classes.insert("A".into(), a);
        let mut b = ClassDefinition::new("B");
        b.is_a = Some("A".into());
        schema.classes.insert("B".into(), b);
        let mut c = ClassDefinition::new("C");
        c.is_a = Some("A".into());
        schema.classes.insert("C".into(), c);
        let mut d = ClassDefinition::new("D");
        d.is_a = Some("B".into());
        d.mixins = vec!["C".into()];
        schema.classes.insert("D".into(), d);
        schema
    }

    #[test]
    fn provenance_direct_slot_is_direct() {
        let schema = diamond_schema();
        let resolved = resolve_effective_slots_with_provenance(&schema.classes["A"], &schema);
        assert_eq!(resolved["name"].provenance, Provenance::Direct);
        assert_eq!(resolved["name"].provenance.origin_label("A"), None);
    }

    #[test]
    fn provenance_tracks_is_a_chain_to_definer() {
        let schema = diamond_schema();
        let resolved = resolve_effective_slots_with_provenance(&schema.classes["B"], &schema);
        assert_eq!(
            resolved["name"].provenance,
            Provenance::Inherited {
                from: "A".into(),
                via: InheritancePath::IsA(vec!["A".into()]),
            }
        );
        assert_eq!(
            resolved["name"].provenance.origin_label("B").as_deref(),
            Some("A")
        );
    }

    #[test]
    fn provenance_diamond_reports_is_a_path_deterministically() {
        // D reaches A.name both via is_a (B → A) and via mixin C.
        // The is_a path is processed first and mixins never
        // overwrite, so the reported path is the is_a chain.
        let schema = diamond_schema();
        let resolved = resolve_effective_slots_with_provenance(&schema.classes["D"], &schema);
        assert_eq!(
            resolved["name"].provenance,
            Provenance::Inherited {
                from: "A".into(),
                via: InheritancePath::IsA(vec!["B".into(), "A".into()]),
            }
        );
    }

    #[test]
    fn provenance_mixin_slot_names_the_mixin_hop() {
        let mut schema = SchemaDefinition::new("s");
        let mut named = ClassDefinition::new("Named");
        named
            .attributes
            .insert("name".into(), SlotDefinition::new("name"));
        schema.classes.insert("Named".into(), named);
        let mut person = ClassDefinition::new("Person");
        person.mixins = vec!["Named".into()];
        schema.classes.insert("Person".into(), person);

        let resolved = resolve_effective_slots_with_provenance(&schema.classes["Person"], &schema);
        assert_eq!(
            resolved["name"].provenance,
            Provenance::Inherited {
                from: "Named".into(),
                via: InheritancePath::Mixin("Named".into()),
            }
        );
        assert_eq!(
            resolved["name"]
                .provenance
                .origin_label("Person")
                .as_deref(),
            Some("mixin Named")
        );
    }

    #[test]
    fn provenance_mixin_inherited_slot_keeps_definer_names_hop() {
        // The mixin itself inherits the slot: from = the definer,
        // via = the mixin hop the consuming class actually lists.
        let mut schema = SchemaDefinition::new("s");
        let mut base = ClassDefinition::new("Identifiable");
        base.attributes
            .insert("id".into(), SlotDefinition::new("id"));
        schema.classes.insert("Identifiable".into(), base);
        let mut mixin = ClassDefinition::new("Auditable");
        mixin.is_a = Some("Identifiable".into());
        schema.classes.insert("Auditable".into(), mixin);
        let mut doc = ClassDefinition::new("Document");
        doc.mixins = vec!["Auditable".into()];
        schema.classes.insert("Document".into(), doc);

        let resolved =
            resolve_effective_slots_with_provenance(&schema.classes["Document"], &schema);
        assert_eq!(
            resolved["id"].provenance,
            Provenance::Inherited {
                from: "Identifiable".into(),
                via: InheritancePath::Mixin("Auditable".into()),
            }
        );
        assert_eq!(
            resolved["id"]
                .provenance
                .origin_label("Document")
                .as_deref(),
            Some("Identifiable via mixin Auditable")
        );
    }

    #[test]
    fn provenance_names_the_mixin_that_declares_a_slot_the_parent_also_supplies() {
        let cases = [
            (
                "the mixin's attribute is the base",
                "  Named:\n    attributes:\n      name: {pattern: '^attr'}\n",
            ),
            (
                "the mixin's slot_usage refines it",
                "  Named:\n    slot_usage:\n      name: {required: true}\n",
            ),
        ];
        for (case, named) in cases {
            let schema = parse(&format!(
                "slots:\n  name: {{}}\nclasses:\n  Entity: {{slots: [name]}}\n{named}  \
                 Thing: {{is_a: Entity, mixins: [Named]}}\n"
            ));
            let resolved =
                resolve_effective_slots_with_provenance(&schema.classes["Thing"], &schema);
            assert_eq!(
                resolved["name"].provenance,
                Provenance::Inherited {
                    from: "Named".into(),
                    via: InheritancePath::Mixin("Named".into()),
                },
                "{case}"
            );
        }
    }

    #[test]
    fn provenance_slot_usage_marks_refined_with_origin() {
        let mut schema = SchemaDefinition::new("s");
        let mut parent = ClassDefinition::new("Parent");
        parent
            .attributes
            .insert("field".into(), SlotDefinition::new("field"));
        schema.classes.insert("Parent".into(), parent);
        let mut child = ClassDefinition::new("Child");
        child.is_a = Some("Parent".into());
        let mut tighten = SlotDefinition::new("field");
        tighten.required = Some(true);
        child.slot_usage.insert("field".into(), tighten);
        schema.classes.insert("Child".into(), child);

        let resolved = resolve_effective_slots_with_provenance(&schema.classes["Child"], &schema);
        assert_eq!(
            resolved["field"].provenance,
            Provenance::Refined {
                from: "Parent".into(),
                by_slot_usage: true,
            }
        );
        assert!(resolved["field"].definition.required == Some(true));
        assert_eq!(
            resolved["field"]
                .provenance
                .origin_label("Child")
                .as_deref(),
            Some("Parent"),
            "a refined inherited slot still points at its origin"
        );
    }

    /// LinkML's derivation order for a specializing slot: an inherited
    /// range beats the default, and the default fills only what the whole
    /// chain leaves unset.
    #[test]
    fn a_specializing_slots_range_comes_from_ancestors_first_default_last() {
        let mut schema = SchemaDefinition::new("s");
        schema.default_range = Some("string".to_string());
        let mut parent = SlotDefinition::new("anchors");
        parent.range = Some("uriorcurie".to_string());
        schema.slots.insert("anchors".into(), parent);
        let mut child = SlotDefinition::new("citations");
        child.is_a = Some("anchors".to_string());
        schema.slots.insert("citations".into(), child);
        let mut orphan = SlotDefinition::new("labels");
        orphan.is_a = Some("nothing_known".to_string());
        schema.slots.insert("labels".into(), orphan);

        resolve_slot_inheritance(&mut schema);
        materialize_default_range(&mut schema);
        materialize_deferred_default_range(&mut schema);

        assert_eq!(
            schema.slots["citations"].range.as_deref(),
            Some("uriorcurie"),
            "the parent's range wins over the default"
        );
        assert_eq!(
            schema.slots["labels"].range.as_deref(),
            Some("string"),
            "a chain that yields no range falls back to the default, last"
        );
    }

    /// Materializing `default_range` fills exactly the slots that state
    /// nothing more specific: rangeless top-level `slots:` and class
    /// `attributes` gain the default, while an explicit `range`, an
    /// `any_of` union, and a `maximum_cardinality: 0` "no value" slot are
    /// all left alone. Once materialized, the resolver's induced view
    /// carries the default like any declared range.
    #[test]
    fn materializing_the_default_range_fills_only_slots_that_state_nothing() {
        let mut schema = SchemaDefinition::new("s");
        schema.default_range = Some("string".to_string());
        schema
            .slots
            .insert("title".into(), SlotDefinition::new("title"));
        let mut class = ClassDefinition::new("Item");
        class
            .attributes
            .insert("question".into(), SlotDefinition::new("question"));
        let mut explicit = SlotDefinition::new("count");
        explicit.range = Some("integer".to_string());
        class.attributes.insert("count".into(), explicit);
        let mut union = SlotDefinition::new("either");
        let mut branch_a = SlotDefinition::new("a");
        branch_a.range = Some("string".to_string());
        let mut branch_b = SlotDefinition::new("b");
        branch_b.range = Some("integer".to_string());
        union.any_of = vec![branch_a, branch_b];
        class.attributes.insert("either".into(), union);
        let mut facets = SlotDefinition::new("coded");
        facets.any_of = vec![
            {
                let mut p = SlotDefinition::new("");
                p.pattern = Some("^a".to_string());
                p
            },
            {
                let mut p = SlotDefinition::new("");
                p.pattern = Some("^b".to_string());
                p
            },
        ];
        class.attributes.insert("coded".into(), facets);
        let mut no_value = SlotDefinition::new("legacy");
        no_value.maximum_cardinality = Some(0);
        class.attributes.insert("legacy".into(), no_value);
        schema.classes.insert("Item".into(), class);

        materialize_default_range(&mut schema);

        assert_eq!(
            schema.slots["title"].range.as_deref(),
            Some("string"),
            "a rangeless top-level slot takes the default"
        );
        let item = &schema.classes["Item"];
        assert_eq!(
            item.attributes["question"].range.as_deref(),
            Some("string"),
            "a rangeless attribute takes the default"
        );
        assert_eq!(
            item.attributes["count"].range.as_deref(),
            Some("integer"),
            "an explicit range is untouched"
        );
        assert!(
            item.attributes["either"].range.is_none(),
            "an any_of union whose branches carry ranges does not gain a scalar range"
        );
        assert_eq!(
            item.attributes["coded"].range.as_deref(),
            Some("string"),
            "an any_of whose branches carry only facets constrains values it never \
             types, so the default fills it like any rangeless slot"
        );
        assert!(
            item.attributes["legacy"].range.is_none(),
            "a no-value slot does not gain a range its induced view denies"
        );

        let resolved = resolve_effective_slots_with_provenance(&schema.classes["Item"], &schema);
        assert_eq!(
            resolved["question"].induced.ranges,
            vec!["string".to_string()],
            "the induced view carries the materialized default like any declared range"
        );
    }

    /// A `slot_usage` override can introduce a specialization: `is_a` set
    /// there lands on the effective definition, where the validator
    /// enforces it for that class's records. The scope is the class —
    /// RDF's `rdfs:subPropertyOf` is a global axiom, so a class-scoped
    /// override deliberately does not emit one.
    #[test]
    fn slot_usage_can_declare_a_slot_specialization() {
        let mut schema = SchemaDefinition::new("s");
        schema
            .slots
            .insert("anchors".into(), SlotDefinition::new("anchors"));
        schema
            .slots
            .insert("citations".into(), SlotDefinition::new("citations"));
        let mut class = ClassDefinition::new("Answer");
        class.slots = vec!["anchors".into(), "citations".into()];
        let mut usage = SlotDefinition::new("citations");
        usage.is_a = Some("anchors".to_string());
        class.slot_usage.insert("citations".into(), usage);
        schema.classes.insert("Answer".into(), class);

        let resolved = resolve_effective_slots(&schema.classes["Answer"], &schema);
        assert_eq!(resolved["citations"].is_a.as_deref(), Some("anchors"));
    }

    /// A specializing slot inherits its parent chain's unset metaslots —
    /// nearest ancestor first — while everything the child states stays
    /// its own. A cyclic chain terminates rather than spinning.
    #[test]
    fn a_slot_inherits_unset_fields_from_its_parent_chain() {
        let mut schema = SchemaDefinition::new("s");
        let mut grandparent = SlotDefinition::new("references");
        grandparent.range = Some("integer".to_string());
        grandparent.pattern = Some("^r".to_string());
        schema.slots.insert("references".into(), grandparent);
        let mut parent = SlotDefinition::new("anchors");
        parent.is_a = Some("references".to_string());
        parent.range = Some("string".to_string());
        parent.description = Some("anchor set".to_string());
        schema.slots.insert("anchors".into(), parent);
        let mut child = SlotDefinition::new("citations");
        child.is_a = Some("anchors".to_string());
        child.description = Some("cited subset".to_string());
        schema.slots.insert("citations".into(), child);

        resolve_slot_inheritance(&mut schema);

        let citations = &schema.slots["citations"];
        assert_eq!(
            citations.range.as_deref(),
            Some("string"),
            "the nearest ancestor's range wins"
        );
        assert_eq!(
            citations.description.as_deref(),
            Some("cited subset"),
            "a field the child states is never touched"
        );
        assert_eq!(
            citations.pattern.as_deref(),
            Some("^r"),
            "a field no nearer ancestor states comes from the grandparent"
        );

        let mut cyclic = SchemaDefinition::new("c");
        let mut a = SlotDefinition::new("a");
        a.is_a = Some("b".to_string());
        let mut b = SlotDefinition::new("b");
        b.is_a = Some("a".to_string());
        b.range = Some("string".to_string());
        cyclic.slots.insert("a".into(), a);
        cyclic.slots.insert("b".into(), b);
        resolve_slot_inheritance(&mut cyclic);
        assert_eq!(
            cyclic.slots["a"].range.as_deref(),
            Some("string"),
            "a cycle terminates after one lap, keeping what it gathered"
        );
    }

    /// A parent's `any_of` union inherits onto a child that states none,
    /// and never onto a child that states its own.
    #[test]
    fn a_parent_union_inherits_only_where_the_child_states_none() {
        let mut schema = SchemaDefinition::new("s");
        let mut parent = SlotDefinition::new("value");
        let mut int_branch = SlotDefinition::new("i");
        int_branch.range = Some("integer".to_string());
        let mut bool_branch = SlotDefinition::new("b");
        bool_branch.range = Some("boolean".to_string());
        parent.any_of = vec![int_branch, bool_branch];
        schema.slots.insert("value".into(), parent);
        let mut bare = SlotDefinition::new("bare");
        bare.is_a = Some("value".to_string());
        schema.slots.insert("bare".into(), bare);
        let mut own = SlotDefinition::new("own");
        own.is_a = Some("value".to_string());
        let mut string_branch = SlotDefinition::new("s");
        string_branch.range = Some("string".to_string());
        own.any_of = vec![string_branch];
        schema.slots.insert("own".into(), own);

        resolve_slot_inheritance(&mut schema);

        assert_eq!(
            schema.slots["bare"].any_of.len(),
            2,
            "a union-less child takes the parent's union"
        );
        assert_eq!(
            schema.slots["own"].any_of.len(),
            1,
            "a child's own union is never overwritten"
        );
        assert_eq!(
            schema.slots["own"].any_of[0].range.as_deref(),
            Some("string")
        );
    }

    /// An inherited explicit range beats the file's `default_range`:
    /// inheritance resolves first, so the default fills only slots that
    /// neither state nor inherit a range.
    #[test]
    fn an_inherited_range_beats_the_default_range() {
        let mut schema = SchemaDefinition::new("s");
        schema.default_range = Some("string".to_string());
        let mut parent = SlotDefinition::new("anchors");
        parent.range = Some("integer".to_string());
        schema.slots.insert("anchors".into(), parent);
        let mut child = SlotDefinition::new("citations");
        child.is_a = Some("anchors".to_string());
        schema.slots.insert("citations".into(), child);

        resolve_slot_inheritance(&mut schema);
        materialize_default_range(&mut schema);

        assert_eq!(
            schema.slots["citations"].range.as_deref(),
            Some("integer"),
            "inheritance runs before the default fill"
        );
    }

    /// An attribute-declared child inherits from a top-level parent — the
    /// chain resolves across both declaration sites, matching `find_slot`.
    #[test]
    fn an_attribute_child_inherits_from_a_top_level_parent() {
        let mut schema = SchemaDefinition::new("s");
        let mut parent = SlotDefinition::new("anchors");
        parent.range = Some("integer".to_string());
        schema.slots.insert("anchors".into(), parent);
        let mut class = ClassDefinition::new("Answer");
        let mut child = SlotDefinition::new("citations");
        child.is_a = Some("anchors".to_string());
        class.attributes.insert("citations".into(), child);
        schema.classes.insert("Answer".into(), class);

        resolve_slot_inheritance(&mut schema);

        assert_eq!(
            schema.classes["Answer"].attributes["citations"]
                .range
                .as_deref(),
            Some("integer")
        );
    }

    /// Without a `default_range`, materialization is a no-op — the default
    /// is opt-in, not an implicit string.
    #[test]
    fn no_default_range_leaves_a_rangeless_slot_alone() {
        let mut schema = SchemaDefinition::new("s");
        let mut class = ClassDefinition::new("Item");
        class
            .attributes
            .insert("question".into(), SlotDefinition::new("question"));
        schema.classes.insert("Item".into(), class);

        materialize_default_range(&mut schema);

        assert!(
            schema.classes["Item"].attributes["question"]
                .range
                .is_none()
        );
    }

    /// A slot whose `any_of` branches carry only facets (no `range:`)
    /// resolves the same whether or not the schema declares a
    /// `default_range` — an unrelated schema-level setting must not change
    /// how an untouched slot renders or validates.
    #[test]
    fn a_facet_only_union_resolves_identically_with_and_without_a_default() {
        let build = |default: Option<&str>| {
            let mut schema = SchemaDefinition::new("s");
            schema.default_range = default.map(str::to_string);
            let mut class = ClassDefinition::new("Item");
            let mut score = SlotDefinition::new("score");
            score.range = Some("integer".to_string());
            let mut low = SlotDefinition::new("low");
            low.maximum_value = Some(5.0);
            let mut sentinel = SlotDefinition::new("sentinel");
            sentinel.minimum_value = Some(-1.0);
            score.any_of = vec![low, sentinel];
            class.attributes.insert("score".into(), score);
            schema.classes.insert("Item".into(), class);
            materialize_default_range(&mut schema);
            resolve_effective_slots_with_provenance(&schema.classes["Item"], &schema)["score"]
                .induced
                .clone()
        };

        assert_eq!(
            build(None),
            build(Some("string")),
            "declaring a default the slot never uses must not alter its induced view"
        );
    }

    /// A `slot_usage` entry carries the inlining declarations onto the
    /// class's view of a shared slot, the standard way a class says how it
    /// holds a shared collection.
    #[test]
    fn slot_usage_carries_inlining_onto_the_shared_slot() {
        let mut schema = SchemaDefinition::new("s");
        let mut shared = SlotDefinition::new("things");
        shared.range = Some("Thing".into());
        shared.multivalued = Some(true);
        schema.slots.insert("things".into(), shared);

        let mut root = ClassDefinition::new("Root");
        root.slots.push("things".into());
        let mut usage = SlotDefinition::new("things");
        usage.inlined_as_list = Some(true);
        root.slot_usage.insert("things".into(), usage);
        schema.classes.insert("Root".into(), root);
        let mut other = ClassDefinition::new("Other");
        other.slots.push("things".into());
        let mut usage = SlotDefinition::new("things");
        usage.inlined = Some(false);
        other.slot_usage.insert("things".into(), usage);
        schema.classes.insert("Other".into(), other);

        let root = resolve_effective_slots(&schema.classes["Root"], &schema);
        assert_eq!(root["things"].inlined_as_list, Some(true));
        assert_eq!(root["things"].inlined, None, "an unset flag stays unset");
        let other = resolve_effective_slots(&schema.classes["Other"], &schema);
        assert_eq!(other["things"].inlined, Some(false));
        assert_eq!(other["things"].inlined_as_list, None);
    }

    /// LinkML's `induced_slot` lets `slot_usage` tighten a value range and
    /// never loosen it (`conformance/probe_slot_usage_value_range.py`).
    #[test]
    fn slot_usage_tightens_the_value_range_of_the_shared_slot() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "id: https://example.org/v\nname: v\nclasses:\n  Shelf:\n    slots: [capacity]\n  \
             Bin:\n    slots: [capacity]\n    slot_usage:\n      capacity: {maximum_value: 3}\n  \
             Drawer:\n    slots: [capacity]\n    slot_usage:\n      capacity: {minimum_value: 2}\n  \
             Crate:\n    slots: [capacity]\n    slot_usage:\n      capacity: {minimum_value: 0}\n  \
             Tray:\n    is_a: Bin\n    slot_usage:\n      capacity: {maximum_value: 5}\n  \
             Lid:\n    is_a: Bin\n    slot_usage:\n      capacity: {maximum_value: 2}\n\
             slots:\n  capacity: {range: integer, minimum_value: 1}\n",
        )
        .expect("schema");
        let range = |class: &str| {
            let slot = &resolve_effective_slots(&schema.classes[class], &schema)["capacity"];
            (slot.minimum_value, slot.maximum_value)
        };
        assert_eq!(
            ["Shelf", "Bin", "Drawer", "Crate", "Tray", "Lid"].map(range),
            [
                (Some(1.0), None),
                (Some(1.0), Some(3.0)),
                (Some(2.0), None),
                (Some(1.0), None),
                (Some(1.0), Some(3.0)),
                (Some(1.0), Some(2.0)),
            ],
            "a `slot_usage` bound applies only where it is tighter than the inherited one"
        );
    }

    /// LinkML's `induced_slot` takes the nearest `ifabsent`: a class's
    /// `slot_usage` replaces the slot's own, and supplies one where the slot
    /// states none (`conformance/probe_slot_usage_overrides.py`).
    #[test]
    fn slot_usage_restates_the_default_of_the_shared_slot() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "id: https://example.org/o\nname: o\nclasses:\n  Thing:\n    slots: [shade]\n  \
             Lamp:\n    slots: [shade]\n    slot_usage:\n      shade: {ifabsent: string(blue)}\n  \
             Desk:\n    attributes:\n      shade: {}\n    slot_usage:\n      \
             shade: {ifabsent: string(green)}\n  \
             Sconce:\n    is_a: Lamp\n\
             slots:\n  shade: {ifabsent: string(red)}\n",
        )
        .expect("schema");
        let default = |class: &str| {
            resolve_effective_slots(&schema.classes[class], &schema)["shade"]
                .ifabsent
                .clone()
        };
        assert_eq!(
            ["Thing", "Lamp", "Desk", "Sconce"].map(default),
            [
                Some("string(red)".to_string()),
                Some("string(blue)".to_string()),
                Some("string(green)".to_string()),
                Some("string(blue)".to_string()),
            ],
            "the nearest `ifabsent` statement wins, a class's `slot_usage` over its slot's"
        );
    }

    /// LinkML's `induced_slot` takes the nearest statement of `required` and
    /// `multivalued`, a stated `false` included, rather than combining them
    /// (`conformance/probe_slot_usage_overrides.py`).
    #[test]
    fn the_nearest_statement_of_required_and_multivalued_wins() {
        let schema = parse(
            "slots:\n  name: {required: true}\n  label: {}\n  tags: {multivalued: true}\n  codes: {}\n  \
             stated: {required: false, multivalued: false}\n\
             classes:\n  \
             Draft:\n    slots: [name]\n    slot_usage:\n      name: {required: false}\n  \
             Single:\n    slots: [tags]\n    slot_usage:\n      tags: {multivalued: false}\n  \
             Base:\n    slots: [label, codes]\n    slot_usage:\n      \
             label: {required: true}\n      codes: {multivalued: true}\n  \
             Child:\n    is_a: Base\n    slot_usage:\n      \
             label: {required: false}\n      codes: {multivalued: false}\n  \
             Firm:\n    slots: [stated]\n    slot_usage:\n      \
             stated: {required: true, multivalued: true}\n",
        );
        let induced = |(class, slot): (&'static str, &'static str)| {
            let cardinality = effective_cardinality(
                &resolve_effective_slots(&schema.classes[class], &schema)[slot],
            );
            (class, slot, cardinality.required, cardinality.multivalued)
        };
        assert_eq!(
            [
                ("Draft", "name"),
                ("Base", "label"),
                ("Child", "label"),
                ("Single", "tags"),
                ("Base", "codes"),
                ("Child", "codes"),
                ("Firm", "stated"),
            ]
            .map(induced),
            [
                ("Draft", "name", false, false),
                ("Base", "label", true, false),
                ("Child", "label", false, false),
                ("Single", "tags", false, false),
                ("Base", "codes", false, true),
                ("Child", "codes", false, false),
                ("Firm", "stated", true, true),
            ],
            "(class, slot, required, multivalued) as LinkML induces them"
        );
    }

    #[test]
    fn inlining_holders_follow_inlining_up_from_the_class_and_its_ancestors() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "
id: https://example.org/h
name: h
default_range: string
classes:
  Entry: {}
  Question:
    is_a: Entry
    attributes:
      id: {identifier: true}
  Section:
    attributes:
      questions: {range: Question, multivalued: true, inlined_as_list: true}
      subsections: {range: Section, multivalued: true, inlined_as_list: true}
  Shelf:
    attributes:
      sections: {range: Section, multivalued: true}
  Bin:
    attributes:
      entries: {range: Entry, multivalued: true, inlined_as_list: true}
  Bench:
    tree_root: true
    attributes:
      questions: {range: Question, multivalued: true}
",
        )
        .expect("parse schema");
        assert_eq!(
            inlining_holders(&schema, "Question"),
            BTreeSet::from([
                "Bin".to_string(),
                "Section".to_string(),
                "Shelf".to_string()
            ])
        );
    }

    /// The one inlining rule, measured against LinkML: a declaration wins,
    /// else the range decides. An identifier makes the records
    /// referenceable and a key alone does not; a multivalued inline slot
    /// keys a dict by whichever the range has.
    #[test]
    fn holding_follows_the_declaration_then_the_ranges_identity() {
        let slot = |name: &str, identifier: bool, key: bool| {
            let mut s = SlotDefinition::new(name);
            s.identifier = identifier;
            s.key = key;
            (name.to_string(), s)
        };
        let (id, code, label) = (
            slot("id", true, false),
            slot("code", false, true),
            slot("label", false, false),
        );
        let identified: &[&(String, SlotDefinition)] = &[&id, &label];
        let keyed: &[&(String, SlotDefinition)] = &[&code, &label];
        let neither: &[&(String, SlotDefinition)] = &[&label];
        let declared = |multivalued: bool, inlined: Option<bool>, listed: Option<bool>| {
            let mut s = SlotDefinition::new("s");
            s.multivalued = Some(multivalued);
            s.inlined = inlined;
            s.inlined_as_list = listed;
            s
        };
        let reference = Holding::Reference(&id.1);
        let cases = [
            (declared(true, None, None), identified, reference),
            (declared(true, Some(false), None), identified, reference),
            (
                declared(true, Some(true), None),
                identified,
                Holding::Dict(&id.0),
            ),
            (declared(true, None, Some(true)), identified, Holding::List),
            (declared(false, None, None), identified, reference),
            (
                declared(false, Some(true), None),
                identified,
                Holding::Record,
            ),
            (declared(true, None, None), keyed, Holding::Dict(&code.0)),
            (
                declared(true, Some(false), None),
                keyed,
                Holding::Dict(&code.0),
            ),
            (declared(true, None, Some(true)), keyed, Holding::List),
            (declared(false, None, None), keyed, Holding::Record),
            (declared(true, None, None), neither, Holding::List),
            (declared(true, Some(true), None), neither, Holding::List),
            (declared(false, None, None), neither, Holding::Record),
        ];
        for (s, range, expected) in cases {
            let range_names: Vec<&String> = range.iter().map(|(n, _)| n).collect();
            assert_eq!(
                holding(&s, range.iter().map(|(n, d)| (n, d))),
                expected,
                "multivalued {}, inlined {:?}, inlined_as_list {:?}, range {range_names:?}",
                s.multivalued == Some(true),
                s.inlined,
                s.inlined_as_list,
            );
        }
        let mut bounded = declared(false, Some(true), None);
        bounded.maximum_cardinality = Some(3);
        assert_eq!(
            holding(&bounded, identified.iter().map(|(n, d)| (n, d))),
            Holding::Dict(&id.0),
            "a maximum above one makes the slot multivalued"
        );

        assert!(!is_inlined(
            &declared(true, None, None),
            identified.iter().map(|(n, d)| (n, d))
        ));
        assert!(is_inlined(
            &declared(true, None, None),
            keyed.iter().map(|(n, d)| (n, d))
        ));
    }

    #[test]
    fn a_compact_dict_entry_fills_the_one_open_slot() {
        let named = |name: &str, f: fn(&mut SlotDefinition)| {
            let mut s = SlotDefinition::new(name);
            f(&mut s);
            (name.to_string(), s)
        };
        let id = named("id", |s| s.identifier = true);
        let code = named("code", |s| s.key = true);
        let kind = named("kind", |s| s.designates_type = true);
        let label = named("label", |_| {});
        let note = named("note", |_| {});
        let pick = |slots: &[&(String, SlotDefinition)]| {
            compact_dict_slot(slots.iter().map(|(n, s)| (n, s))).cloned()
        };
        assert_eq!(pick(&[&id, &kind, &label]), Some("label".to_string()));
        assert_eq!(pick(&[&code, &label]), Some("label".to_string()));
        assert_eq!(pick(&[&id, &label, &note]), None, "two open slots");
        assert_eq!(pick(&[&id, &kind]), None, "no open slot");
    }

    #[test]
    fn provenance_inline_attribute_shadowing_inherited_is_refined() {
        let mut schema = SchemaDefinition::new("s");
        let mut parent = ClassDefinition::new("Parent");
        parent
            .attributes
            .insert("field".into(), SlotDefinition::new("field"));
        schema.classes.insert("Parent".into(), parent);
        let mut child = ClassDefinition::new("Child");
        child.is_a = Some("Parent".into());
        let mut shadow = SlotDefinition::new("field");
        shadow.range = Some("integer".into());
        child.attributes.insert("field".into(), shadow);
        schema.classes.insert("Child".into(), child);

        let resolved = resolve_effective_slots_with_provenance(&schema.classes["Child"], &schema);
        assert_eq!(
            resolved["field"].provenance,
            Provenance::Refined {
                from: "Parent".into(),
                by_slot_usage: false,
            }
        );
    }

    #[test]
    fn provenance_refinement_of_own_slot_renders_no_origin() {
        // slot_usage over the class's own attribute: Refined with
        // from = the class itself, which origin_label suppresses.
        let mut schema = SchemaDefinition::new("s");
        let mut thing = ClassDefinition::new("Thing");
        thing
            .attributes
            .insert("field".into(), SlotDefinition::new("field"));
        let mut tighten = SlotDefinition::new("field");
        tighten.required = Some(true);
        thing.slot_usage.insert("field".into(), tighten);
        schema.classes.insert("Thing".into(), thing);

        let resolved = resolve_effective_slots_with_provenance(&schema.classes["Thing"], &schema);
        assert_eq!(
            resolved["field"].provenance,
            Provenance::Refined {
                from: "Thing".into(),
                by_slot_usage: true,
            }
        );
        assert_eq!(resolved["field"].provenance.origin_label("Thing"), None);
    }

    #[test]
    fn provenance_variant_keeps_definitions_identical_to_plain_resolution() {
        // The two public entry points are the same walk; their
        // definitions must never diverge.
        let schema = diamond_schema();
        for class in schema.classes.values() {
            let plain = resolve_effective_slots(class, &schema);
            let with_prov = resolve_effective_slots_with_provenance(class, &schema);
            assert_eq!(plain.len(), with_prov.len());
            for (name, def) in &plain {
                assert_eq!(def.name, with_prov[name].definition.name);
            }
        }
    }

    /// Helper: a global slot whose range is an `any_of` union over the
    /// given member class names.
    fn union_slot(name: &str, members: &[&str]) -> SlotDefinition {
        let mut slot = SlotDefinition::new(name);
        slot.any_of = members
            .iter()
            .map(|m| {
                let mut branch = SlotDefinition::new(name);
                branch.range = Some((*m).to_string());
                branch
            })
            .collect();
        slot
    }

    /// A scimantic-shaped fixture: abstract `Act` carries `hasInput` /
    /// `hasOutput` as wide `any_of` unions; subclasses narrow them via
    /// `slot_usage` (single range, smaller union, or `max_cardinality: 0`).
    fn act_facets_schema() -> SchemaDefinition {
        let mut schema = SchemaDefinition::new("acts");
        schema.slots.insert(
            "hasInput".into(),
            union_slot(
                "hasInput",
                &[
                    "Question",
                    "Result",
                    "Dataset",
                    "Annotation",
                    "SourceDocument",
                ],
            ),
        );
        schema.slots.insert(
            "hasOutput".into(),
            union_slot("hasOutput", &["Result", "Dataset", "Annotation"]),
        );

        let mut act = ClassDefinition::new("Act");
        act.slots = vec!["hasInput".into(), "hasOutput".into()];
        schema.classes.insert("Act".into(), act);

        // Helper to add a subclass with slot_usage overrides.
        let mut add_subclass = |name: &str, usage: Vec<(&str, SlotDefinition)>| {
            let mut c = ClassDefinition::new(name);
            c.is_a = Some("Act".into());
            for (slot, def) in usage {
                c.slot_usage.insert(slot.into(), def);
            }
            schema.classes.insert(name.into(), c);
        };

        // Analysis: scalar range narrows each union to one member.
        let mut analysis_in = SlotDefinition::new("hasInput");
        analysis_in.range = Some("Dataset".into());
        let mut analysis_out = SlotDefinition::new("hasOutput");
        analysis_out.range = Some("Result".into());
        add_subclass(
            "Analysis",
            vec![("hasInput", analysis_in), ("hasOutput", analysis_out)],
        );

        // EvidenceExtraction: a smaller any_of replaces the inherited union.
        add_subclass(
            "EvidenceExtraction",
            vec![(
                "hasInput",
                union_slot("hasInput", &["Annotation", "SourceDocument"]),
            )],
        );

        // QuestionFormation: a different narrowed union.
        add_subclass(
            "QuestionFormation",
            vec![("hasInput", union_slot("hasInput", &["Question", "Result"]))],
        );

        // EvidenceAssessment: max_cardinality 0 suppresses the output.
        let mut no_output = SlotDefinition::new("hasOutput");
        no_output.maximum_cardinality = Some(0);
        add_subclass("EvidenceAssessment", vec![("hasOutput", no_output)]);

        // DesignOfExperiment: max_cardinality 0 suppresses the input.
        let mut no_input = SlotDefinition::new("hasInput");
        no_input.maximum_cardinality = Some(0);
        add_subclass("DesignOfExperiment", vec![("hasInput", no_input)]);

        schema
    }

    fn induced_of(schema: &SchemaDefinition, class: &str, slot: &str) -> InducedRange {
        resolve_effective_slots_with_provenance(&schema.classes[class], schema)[slot]
            .induced
            .clone()
    }

    #[test]
    fn induced_base_union_passes_through_unrefined_class() {
        let schema = act_facets_schema();
        // Act itself doesn't narrow — the full union is induced.
        assert_eq!(
            induced_of(&schema, "Act", "hasInput").ranges,
            vec![
                "Question".to_string(),
                "Result".into(),
                "Dataset".into(),
                "Annotation".into(),
                "SourceDocument".into()
            ]
        );
    }

    #[test]
    fn induced_scalar_slot_usage_intersects_inherited_union() {
        let schema = act_facets_schema();
        // The lingering inherited union must NOT survive — the scalar
        // range narrows it to a single member.
        assert_eq!(
            induced_of(&schema, "Analysis", "hasInput").ranges,
            vec!["Dataset".to_string()]
        );
        assert_eq!(
            induced_of(&schema, "Analysis", "hasOutput").ranges,
            vec!["Result".to_string()]
        );
    }

    #[test]
    fn a_nearer_slot_usage_naming_no_range_keeps_a_farther_narrowing() {
        let mut schema = act_facets_schema();
        let mut required = SlotDefinition::new("hasInput");
        required.required = Some(true);
        let mut req = ClassDefinition::new("Req");
        req.slot_usage.insert("hasInput".into(), required.clone());
        schema.classes.insert("Req".into(), req);
        let mut through_mixin = ClassDefinition::new("ThroughMixin");
        through_mixin.is_a = Some("Analysis".into());
        through_mixin.mixins = vec!["Req".into()];
        schema.classes.insert("ThroughMixin".into(), through_mixin);
        let mut own = ClassDefinition::new("Own");
        own.is_a = Some("Analysis".into());
        own.slot_usage.insert("hasInput".into(), required);
        schema.classes.insert("Own".into(), own);

        for class in ["ThroughMixin", "Own"] {
            assert_eq!(
                induced_of(&schema, class, "hasInput").ranges,
                ["Dataset"],
                "{class}"
            );
        }
    }

    #[test]
    fn lifting_a_suppression_keeps_a_farther_narrowing() {
        let mut schema = act_facets_schema();
        let mut no_input = ClassDefinition::new("NoInput");
        no_input.is_a = Some("Analysis".into());
        let mut suppress = SlotDefinition::new("hasInput");
        suppress.maximum_cardinality = Some(0);
        no_input.slot_usage.insert("hasInput".into(), suppress);
        schema.classes.insert("NoInput".into(), no_input);
        let mut lifted = ClassDefinition::new("Lifted");
        lifted.is_a = Some("NoInput".into());
        let mut lift = SlotDefinition::new("hasInput");
        lift.maximum_cardinality = Some(1);
        lifted.slot_usage.insert("hasInput".into(), lift);
        schema.classes.insert("Lifted".into(), lifted);

        assert!(induced_of(&schema, "NoInput", "hasInput").suppressed);
        assert_eq!(
            induced_of(&schema, "Lifted", "hasInput"),
            InducedRange {
                ranges: vec!["Dataset".into()],
                values: vec!["Dataset".into()],
                suppressed: false,
            }
        );
    }

    /// The card and the graph show a slot's union, which LinkML reads with
    /// the range beside it binding as well, unless that is the default. A
    /// `slot_usage` restating the default range beside an inherited union
    /// narrows nothing, so they show the union there too.
    #[test]
    fn the_induced_ranges_keep_the_union_and_the_values_bind_the_range_beside_it() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "
name: s
default_range: string
slots:
  mood: {range: Mood}
  held: {any_of: [{range: Claim}, {range: Method}]}
classes:
  Claim: {}
  Method: {}
  Mood: {}
  Note:
    slots: [mood, held]
    slot_usage:
      mood: {any_of: [{range: Mood}, {range: string}]}
      held: {range: string}
",
        )
        .expect("parse schema");
        for (slot, ranges, values) in [
            ("mood", ["Mood", "string"].as_slice(), ["Mood"].as_slice()),
            (
                "held",
                ["Claim", "Method"].as_slice(),
                ["Claim", "Method"].as_slice(),
            ),
        ] {
            let induced = induced_of(&schema, "Note", slot);
            assert_eq!(induced.ranges, ranges, "{slot}: the union the card shows");
            assert_eq!(
                induced.values, values,
                "{slot}: the ranges a value is read under"
            );
        }
    }

    #[test]
    fn induced_slot_usage_any_of_replaces_inherited_union() {
        let schema = act_facets_schema();
        assert_eq!(
            induced_of(&schema, "EvidenceExtraction", "hasInput").ranges,
            vec!["Annotation".to_string(), "SourceDocument".into()]
        );
        assert_eq!(
            induced_of(&schema, "QuestionFormation", "hasInput").ranges,
            vec!["Question".to_string(), "Result".into()]
        );
    }

    #[test]
    fn induced_max_cardinality_zero_suppresses_without_dropping_slot() {
        let schema = act_facets_schema();

        let assessment = induced_of(&schema, "EvidenceAssessment", "hasOutput");
        assert!(assessment.suppressed, "max_cardinality 0 marks suppressed");
        assert!(
            assessment.ranges.is_empty(),
            "a suppressed slot has no ranges"
        );

        let design = induced_of(&schema, "DesignOfExperiment", "hasInput");
        assert!(design.suppressed);
        assert!(design.ranges.is_empty());

        // The suppressed slot is still part of the class's declared set —
        // suppression hides its value, it doesn't drop the slot.
        let resolved = resolve_effective_slots(&schema.classes["EvidenceAssessment"], &schema);
        assert!(
            resolved.contains_key("hasOutput"),
            "suppressed slot stays in the resolved set"
        );
    }

    #[test]
    fn induced_scalar_range_slot_has_single_member() {
        // A plain scalar-range slot (no any_of, no slot_usage) induces
        // a one-member range list.
        let mut schema = SchemaDefinition::new("s");
        let mut c = ClassDefinition::new("C");
        let mut field = SlotDefinition::new("field");
        field.range = Some("string".into());
        c.attributes.insert("field".into(), field);
        schema.classes.insert("C".into(), c);

        assert_eq!(
            induced_of(&schema, "C", "field").ranges,
            vec!["string".to_string()]
        );
    }

    #[test]
    fn induced_narrowing_inherited_through_a_second_is_a_hop() {
        // Analysis narrows hasInput; a class is_a Analysis without
        // re-refining inherits the narrowed [Dataset], not the union.
        let mut schema = act_facets_schema();
        let mut sub = ClassDefinition::new("SubAnalysis");
        sub.is_a = Some("Analysis".into());
        schema.classes.insert("SubAnalysis".into(), sub);
        assert_eq!(
            induced_of(&schema, "SubAnalysis", "hasInput").ranges,
            vec!["Dataset".to_string()],
            "the parent's narrowing carries through the second is_a hop"
        );
    }

    #[test]
    fn effective_cardinality_explicit_bounds_override_flags() {
        // Explicit cardinality fields win over the bool flags: a slot
        // flagged required+multivalued but bounded 0..1 is effectively
        // optional and single-valued.
        let mut slot = SlotDefinition::new("s");
        slot.required = Some(true);
        slot.multivalued = Some(true);
        slot.minimum_cardinality = Some(0);
        slot.maximum_cardinality = Some(1);

        let card = effective_cardinality(&slot);
        assert!(!card.required);
        assert!(!card.multivalued);
        assert_eq!(card.min, Some(0));
        assert_eq!(card.max, Some(1));
    }

    #[test]
    fn effective_cardinality_min_one_unbounded_max_keeps_multivalued_flag() {
        // min: 1 forces required; an absent max defers to the
        // multivalued flag.
        let mut slot = SlotDefinition::new("s");
        slot.multivalued = Some(true);
        slot.minimum_cardinality = Some(1);

        let card = effective_cardinality(&slot);
        assert!(card.required);
        assert!(card.multivalued);
        assert_eq!(card.min, Some(1));
        assert_eq!(card.max, None);
    }

    #[test]
    fn effective_cardinality_max_above_one_forces_multivalued() {
        let mut slot = SlotDefinition::new("s");
        slot.maximum_cardinality = Some(5);

        let card = effective_cardinality(&slot);
        assert!(!card.required);
        assert!(card.multivalued);
        assert_eq!(card.max, Some(5));
    }

    #[test]
    fn effective_cardinality_falls_back_to_flags_when_bounds_absent() {
        let mut slot = SlotDefinition::new("s");
        slot.required = Some(true);

        let card = effective_cardinality(&slot);
        assert!(card.required);
        assert!(!card.multivalued);
        assert_eq!(card.min, None);
        assert_eq!(card.max, None);
    }

    #[test]
    fn effective_cardinality_identifier_and_key_slots_are_required() {
        // linkml-runtime's induced_slot sets required on either flag, and
        // keeps it over an explicit `minimum_cardinality: 0`.
        let mut identifier = SlotDefinition::new("id");
        identifier.identifier = true;
        let mut key = SlotDefinition::new("code");
        key.key = true;
        let mut bounded_identifier = SlotDefinition::new("id");
        bounded_identifier.identifier = true;
        bounded_identifier.minimum_cardinality = Some(0);

        for (what, slot, min) in [
            ("identifier", identifier, None),
            ("key", key, None),
            ("identifier bounded 0..", bounded_identifier, Some(1)),
        ] {
            let card = effective_cardinality(&slot);
            assert!(card.required, "{what} slot reads as required");
            assert!(!card.multivalued, "{what} slot stays single-valued");
            assert_eq!(
                card.min, min,
                "{what} slot's lower bound agrees with required"
            );
        }
    }

    #[test]
    fn record_id_slot_prefers_the_identifier_then_a_key() {
        let slot = |name: &str, identifier: bool, key: bool| {
            let mut s = SlotDefinition::new(name);
            s.identifier = identifier;
            s.key = key;
            (name.to_string(), s)
        };
        let pick = |slots: &[(String, SlotDefinition)]| {
            let map: BTreeMap<String, SlotDefinition> = slots.iter().cloned().collect();
            record_id_slot(&map).map(|(name, _)| name.clone())
        };

        assert_eq!(
            pick(&[slot("code", false, true), slot("sku", true, false)]),
            Some("sku".to_string()),
            "the identifier wins over a key that sorts first"
        );
        assert_eq!(
            pick(&[slot("code", false, true), slot("label", false, false)]),
            Some("code".to_string()),
            "a key names the records when there is no identifier"
        );
        assert_eq!(
            pick(&[slot("alpha", false, true), slot("beta", false, true)]),
            Some("alpha".to_string()),
            "of two keys, the first in name order names the records"
        );
        assert_eq!(
            pick(&[slot("label", false, false)]),
            None,
            "a class with neither has no record-id slot"
        );
    }

    #[test]
    fn effective_cardinality_after_slot_usage_required_preserves_inherited_multivalued() {
        // A slot_usage that only tightens `required` must not disturb
        // the inherited multivalued framing once the resolved slot is
        // viewed through the cardinality lens.
        let mut schema = SchemaDefinition::new("s");
        let mut parent = ClassDefinition::new("Parent");
        let mut tags = SlotDefinition::new("tags");
        tags.multivalued = Some(true);
        parent.attributes.insert("tags".into(), tags);
        schema.classes.insert("Parent".into(), parent);

        let mut child = ClassDefinition::new("Child");
        child.is_a = Some("Parent".into());
        let mut tighten = SlotDefinition::new("tags");
        tighten.required = Some(true);
        child.slot_usage.insert("tags".into(), tighten);
        schema.classes.insert("Child".into(), child);

        let resolved = resolve_effective_slots(&schema.classes["Child"], &schema);
        let card = effective_cardinality(&resolved["tags"]);
        assert!(card.required, "slot_usage required=true applies");
        assert!(card.multivalued, "inherited multivalued is preserved");
    }

    fn schema_with_prov_default() -> SchemaDefinition {
        let mut schema = SchemaDefinition::new("prov_default");
        schema
            .prefixes
            .insert("prov".to_string(), "http://www.w3.org/ns/prov#".to_string());
        schema.default_prefix = Some("prov".to_string());
        schema
    }

    #[test]
    fn expand_curie_expands_known_prefix() {
        let schema = schema_with_prov_default();
        assert_eq!(
            expand_curie(&schema, "prov:Entity").as_deref(),
            Some("http://www.w3.org/ns/prov#Entity")
        );
    }

    #[test]
    fn expand_curie_returns_none_for_unknown_prefix() {
        let schema = schema_with_prov_default();
        assert!(expand_curie(&schema, "fictional:Foo").is_none());
    }

    #[test]
    fn expand_curie_passes_through_absolute_http_urls() {
        let schema = schema_with_prov_default();
        assert_eq!(
            expand_curie(&schema, "http://example.org/foo").as_deref(),
            Some("http://example.org/foo")
        );
        assert_eq!(
            expand_curie(&schema, "https://example.org/bar").as_deref(),
            Some("https://example.org/bar")
        );
        assert_eq!(
            expand_curie(&schema, "urn:isbn:9780123456789").as_deref(),
            Some("urn:isbn:9780123456789")
        );
    }

    #[test]
    fn expand_curie_uses_default_prefix_for_bare_names() {
        let schema = schema_with_prov_default();
        assert_eq!(
            expand_curie(&schema, "Entity").as_deref(),
            Some("http://www.w3.org/ns/prov#Entity")
        );
    }

    #[test]
    fn expand_curie_returns_none_for_bare_name_without_default_prefix() {
        let mut schema = SchemaDefinition::new("no_default");
        schema
            .prefixes
            .insert("prov".to_string(), "http://www.w3.org/ns/prov#".to_string());
        assert!(expand_curie(&schema, "Entity").is_none());
    }

    #[test]
    fn expand_curie_returns_none_for_empty_input() {
        let schema = schema_with_prov_default();
        assert!(expand_curie(&schema, "").is_none());
    }

    #[test]
    fn inheritance_resolves_even_when_class_names_are_unset() {
        // A schema built by any route that leaves `ClassDefinition.name`
        // empty — deserializing a literal without the reader's name
        // back-fill, or constructing one by hand — must still resolve
        // `is_a`. Keying the cycle guard on the name made every class
        // collide under the empty string, so a parent looked already
        // visited and its slots, including an inherited identifier,
        // silently vanished from the child.
        let mut schema = SchemaDefinition::new("unnamed");
        let mut parent = ClassDefinition::new("");
        parent.attributes.insert("id".to_string(), {
            let mut s = SlotDefinition::new("");
            s.identifier = true;
            s
        });
        let mut child = ClassDefinition::new("");
        child.is_a = Some("Parent".to_string());
        assert_eq!(parent.name, "", "fixture premise: names are unset");
        assert_eq!(child.name, "", "fixture premise: names are unset");
        schema.classes.insert("Parent".to_string(), parent);
        schema.classes.insert("Child".to_string(), child);

        let resolved =
            resolve_effective_slots(schema.classes.get("Child").expect("Child"), &schema);
        assert!(
            resolved.contains_key("id"),
            "the child must inherit the parent's identifier; got: {:?}",
            resolved.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_is_a_cycle_still_terminates() {
        // The guard's real job. Two classes naming each other as parent
        // must not recurse forever, with or without names set.
        let mut schema = SchemaDefinition::new("cyclic");
        let mut a = ClassDefinition::new("");
        a.is_a = Some("B".to_string());
        let mut b = ClassDefinition::new("");
        b.is_a = Some("A".to_string());
        schema.classes.insert("A".to_string(), a);
        schema.classes.insert("B".to_string(), b);
        let _ = resolve_effective_slots(schema.classes.get("A").expect("A"), &schema);
    }

    /// `class_spellings` is the enumeration inverse of `class_named_by`:
    /// every spelling it emits must resolve to its class through the
    /// matcher, and the matcher-accepted spellings — the bare local name
    /// the default prefix expands included — must all be emitted.
    #[test]
    fn class_spellings_and_the_matcher_agree() {
        let mut schema = crate::linkml::SchemaDefinition::new("s");
        schema.default_prefix = Some("ex".to_string());
        schema
            .prefixes
            .insert("ex".to_string(), "https://example.org/x/".to_string());
        schema
            .classes
            .insert("Lamp".to_string(), ClassDefinition::new("Lamp"));
        // A class whose `class_uri` local name differs from its class
        // name answers to both.
        let mut bar = ClassDefinition::new("Bar");
        bar.class_uri = Some("ex:Foo".to_string());
        schema.classes.insert("Bar".to_string(), bar);

        for class in ["Lamp", "Bar"] {
            let spellings = class_spellings(&schema, class);
            let class_string = class.to_string();
            let candidates = [&class_string];
            for spelling in &spellings {
                assert!(
                    matches!(
                        class_named_by(&schema, &candidates, spelling),
                        ClassMatch::One(_)
                    ),
                    "every emitted spelling resolves through the matcher: `{spelling}`"
                );
            }
        }
        let bar_spellings = class_spellings(&schema, "Bar");
        for accepted in ["Bar", "Foo", "ex:Foo", "https://example.org/x/Foo"] {
            assert!(
                bar_spellings.iter().any(|s| s == accepted),
                "the matcher accepts `{accepted}`, so the enumeration must emit it; got: \
                 {bar_spellings:?}"
            );
        }

        // Without a default prefix there is no bare-word expansion, so
        // the bare local name must not be emitted — the matcher would
        // resolve it to nothing.
        schema.default_prefix = None;
        let mut bar = ClassDefinition::new("Bar");
        bar.class_uri = Some("ex:Foo".to_string());
        schema.classes.insert("Bar".to_string(), bar);
        let spellings = class_spellings(&schema, "Bar");
        let bar_string = "Bar".to_string();
        for spelling in &spellings {
            assert!(
                matches!(
                    class_named_by(&schema, &[&bar_string], spelling),
                    ClassMatch::One(_)
                ),
                "every emitted spelling must still resolve without a default prefix: \
                 `{spelling}`; got: {spellings:?}"
            );
        }
    }

    #[test]
    fn expand_curie_or_verbatim_expands_known_prefix_to_absolute_iri() {
        let schema = schema_with_prefixes();
        assert_eq!(
            expand_curie_or_verbatim(&schema, "cco:ont00000005"),
            "https://www.commoncoreontologies.org/ont00000005"
        );
        assert_eq!(
            expand_curie_or_verbatim(&schema, "obo:BFO_0000015"),
            "http://purl.obolibrary.org/obo/BFO_0000015"
        );
    }

    #[test]
    fn expand_curie_or_verbatim_passes_absolute_url_through_unchanged() {
        // A class_uri that's already a full URL must not be re-expanded
        // (would corrupt the IRI by treating part of the URL as a prefix).
        let schema = schema_with_prefixes();
        let already_absolute = "http://example.org/already/absolute";
        assert_eq!(
            expand_curie_or_verbatim(&schema, already_absolute),
            already_absolute
        );
    }

    #[test]
    fn expand_curie_or_verbatim_passes_bare_name_through_unchanged() {
        // Without a `default_prefix`, a bare name has no expansion, so it
        // passes through and the caller (build_rdf_graph) applies the
        // `{ontology}#{name}` fallback.
        let schema = schema_with_prefixes();
        assert_eq!(expand_curie_or_verbatim(&schema, "BareName"), "BareName");
    }

    #[test]
    fn expand_curie_or_verbatim_uses_default_prefix_for_bare_names() {
        // With a `default_prefix`, a bare name expands against it — the same
        // decision the HTML writer's shared `linkml_resolve::expand_curie`
        // makes, so the two can't disagree.
        let mut schema = SchemaDefinition::new("s");
        schema
            .prefixes
            .insert("ex".to_string(), "http://example.org/".to_string());
        schema.default_prefix = Some("ex".to_string());
        assert_eq!(
            expand_curie_or_verbatim(&schema, "Thing"),
            "http://example.org/Thing"
        );
    }

    #[test]
    fn expand_curie_or_verbatim_unknown_prefix_passes_through() {
        // A CURIE whose prefix isn't in `schema.prefixes` is suspicious
        // but not necessarily wrong (e.g. user typo, or external prefix
        // not yet declared). Pass through so build_rdf_graph can still
        // produce output; the tracing::warn alerts the user. The
        // observable behaviour here is the pass-through; the warn fires
        // via tracing and is checked via integration tests if needed.
        let schema = schema_with_prefixes();
        assert_eq!(
            expand_curie_or_verbatim(&schema, "undeclared:thing"),
            "undeclared:thing"
        );
    }

    fn parse(body: &str) -> SchemaDefinition {
        serde_norway::from_str(&format!("id: https://example.org/t\nname: t\n{body}"))
            .expect("parse schema")
    }

    /// The OWL declares a datatype for a custom type alone at its IRI: not
    /// for one minting a class's or another type's IRI, and not for one
    /// named as LinkML's own.
    #[test]
    fn a_datatype_is_a_type_minting_an_iri_of_its_own() {
        let schema = parse(
            "prefixes:
  t: https://example.org/t/
default_prefix: t
types:
  Punned: {typeof: double, uri: t:Ratio}
  Code: {typeof: string, uri: t:Code}
  Coded: {typeof: integer, uri: t:Code}
  Tally: {typeof: integer, uri: xsd:nonNegativeInteger}
  string: {uri: xsd:string, base: str}
classes:
  Ratio: {}
",
        );
        assert_eq!(
            datatype_iris(&schema),
            BTreeMap::from([("Tally", "https://example.org/t/Tally".to_string())])
        );
    }

    /// A type's facets are the nearest of each up its `typeof` chain.
    #[test]
    fn a_type_s_facets_are_the_nearest_of_each_up_its_typeof_chain() {
        let schema = parse(
            "types:
  Zip: {typeof: string, pattern: '^[0-9]{5}$', minimum_value: 0}
  Local: {typeof: Zip, pattern: '^9', minimum_value: 1}
  Leaf: {typeof: Local, maximum_value: 20}
",
        );
        let facets = |name| {
            let facets = StatedFacets::of_type(name, &schema);
            (
                facets.pattern.map(|p| (p.value, p.of_type)),
                facets.minimum.map(|b| (b.value, b.of_type)),
                facets.maximum.map(|b| (b.value, b.of_type)),
            )
        };
        assert_eq!(
            facets("Leaf"),
            (
                Some(("^9", Some("Local"))),
                Some((1.0, Some("Local"))),
                Some((20.0, Some("Leaf")))
            )
        );
        assert_eq!(
            facets("Zip"),
            (
                Some(("^[0-9]{5}$", Some("Zip"))),
                Some((0.0, Some("Zip"))),
                None
            )
        );
    }

    /// The order `conformance/probe_mixin_merge.py` reads from LinkML's
    /// `SchemaView.class_ancestors`.
    #[test]
    fn class_ancestors_list_mixins_before_is_a_in_linkmls_discovery_order() {
        let schema = parse(
            "classes:\n  Entity: {}\n  FirstBase: {mixin: true}\n  \
             First: {mixin: true, is_a: FirstBase}\n  SecondBase: {mixin: true}\n  \
             Second: {mixin: true, is_a: SecondBase}\n  \
             Thing: {is_a: Entity, mixins: [First, Second]}\n",
        );
        let order: Vec<&str> = class_ancestors(&schema, "Thing")
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(
            order,
            [
                "Thing",
                "First",
                "Second",
                "Entity",
                "SecondBase",
                "FirstBase"
            ]
        );
    }

    #[test]
    fn class_ancestors_stop_at_an_is_a_cycle() {
        let schema = parse("classes:\n  A: {is_a: B}\n  B: {is_a: A}\n");
        let order: Vec<&str> = class_ancestors(&schema, "A")
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(order, ["A", "B"]);
    }

    /// Each expected `pattern` is what LinkML's `induced_slot` reports for
    /// the same shape in `conformance/probe_mixin_merge.py`.
    #[test]
    fn a_field_takes_the_first_value_in_linkml_ancestor_order() {
        let cases = [
            (
                "the mixin refines, the parent is silent",
                "  Entity: {slots: [name]}\n  \
                 Named:\n    mixin: true\n    slot_usage:\n      name: {pattern: '^mixin'}\n  \
                 Thing: {is_a: Entity, mixins: [Named]}\n",
                "^mixin",
            ),
            (
                "the mixin outranks the parent",
                "  Entity:\n    slots: [name]\n    slot_usage:\n      name: {pattern: '^parent'}\n  \
                 Named:\n    mixin: true\n    slot_usage:\n      name: {pattern: '^mixin'}\n  \
                 Thing: {is_a: Entity, mixins: [Named]}\n",
                "^mixin",
            ),
            (
                "the parent outranks the mixin's own ancestor",
                "  Entity:\n    slots: [name]\n    slot_usage:\n      name: {pattern: '^parent'}\n  \
                 NamedBase:\n    mixin: true\n    slot_usage:\n      name: {pattern: '^mixin-base'}\n  \
                 Named: {mixin: true, is_a: NamedBase}\n  \
                 Thing: {is_a: Entity, mixins: [Named]}\n",
                "^parent",
            ),
            (
                "the first mixin outranks the second",
                "  Entity: {slots: [name]}\n  \
                 First:\n    mixin: true\n    slot_usage:\n      name: {pattern: '^first'}\n  \
                 Second:\n    mixin: true\n    slot_usage:\n      name: {pattern: '^second'}\n  \
                 Thing: {is_a: Entity, mixins: [First, Second]}\n",
                "^first",
            ),
            (
                "the second mixin's ancestor outranks the first's",
                "  Entity: {slots: [name]}\n  \
                 FirstBase:\n    mixin: true\n    slot_usage:\n      name: {pattern: '^first-base'}\n  \
                 First: {mixin: true, is_a: FirstBase}\n  \
                 SecondBase:\n    mixin: true\n    slot_usage:\n      name: {pattern: '^second-base'}\n  \
                 Second: {mixin: true, is_a: SecondBase}\n  \
                 Thing: {is_a: Entity, mixins: [First, Second]}\n",
                "^second-base",
            ),
            (
                "the class's own slot_usage outranks every ancestor",
                "  Entity:\n    slots: [name]\n    slot_usage:\n      name: {pattern: '^parent'}\n  \
                 Named:\n    mixin: true\n    slot_usage:\n      name: {pattern: '^mixin'}\n  \
                 Thing:\n    is_a: Entity\n    mixins: [Named]\n    \
                 slot_usage:\n      name: {pattern: '^own'}\n",
                "^own",
            ),
            (
                "a mixin's attribute is the base over the parent's top-level slot",
                "  Entity: {slots: [name]}\n  \
                 Named:\n    mixin: true\n    attributes:\n      name: {pattern: '^attr'}\n  \
                 Thing: {is_a: Entity, mixins: [Named]}\n",
                "^attr",
            ),
            (
                "a parent's slot_usage applies over the child's redeclaring attribute",
                "  Entity:\n    slots: [name]\n    slot_usage:\n      name: {pattern: '^parent'}\n  \
                 Thing:\n    is_a: Entity\n    attributes:\n      name: {pattern: '^attr'}\n",
                "^parent",
            ),
        ];
        for (case, classes, expected) in cases {
            let schema = parse(&format!("slots:\n  name: {{}}\nclasses:\n{classes}"));
            let slots = resolve_effective_slots(&schema.classes["Thing"], &schema);
            assert_eq!(
                slots.get("name").and_then(|s| s.pattern.as_deref()),
                Some(expected),
                "{case}"
            );
        }
    }

    #[test]
    fn a_mixins_slot_usage_requires_and_narrows_a_slot_the_parent_supplies() {
        let schema = parse(
            "slots:\n  name: {range: string}\nclasses:\n  Entity: {slots: [name]}\n  \
             Named:\n    mixin: true\n    slot_usage:\n      name: {required: true, range: integer}\n  \
             Thing: {is_a: Entity, mixins: [Named]}\n",
        );
        let slots = resolve_effective_slots_with_provenance(&schema.classes["Thing"], &schema);
        let name = &slots["name"];
        assert!(
            name.definition.required == Some(true),
            "required: {:?}",
            name.definition
        );
        assert_eq!(name.definition.range.as_deref(), Some("integer"));
        assert_eq!(name.induced.ranges, ["integer"]);
    }

    #[test]
    fn a_slot_usage_on_an_unlisted_slot_refines_the_top_level_definition() {
        let schema = parse(
            "slots:\n  title: {required: true}\nclasses:\n  \
             Thing:\n    slot_usage:\n      title: {pattern: '^usage'}\n",
        );
        let slots = resolve_effective_slots(&schema.classes["Thing"], &schema);
        let title = &slots["title"];
        assert!(
            title.required == Some(true),
            "required from the top-level slot: {title:?}"
        );
        assert_eq!(title.pattern.as_deref(), Some("^usage"));
    }

    /// The schema `conformance/probe_permissible_value_iri.py` puts through
    /// LinkML's gen-owl, under the default prefix `namespace`.
    fn unconventionally_named_schema(namespace: &str) -> SchemaDefinition {
        parse(&format!(
            "prefixes:\n  ex: '{namespace}'\n  skos: http://www.w3.org/2004/02/skos/core#\n\
             default_prefix: ex\n\
             enums:\n  item_status:\n    permissible_values:\n      planned: {{}}\n      \
             in progress: {{}}\n      a/b: {{}}\n      café: {{}}\n      \
             done: {{meaning: skos:Concept}}\n  \
             declared:\n    enum_uri: skos:DeclaredScheme\n    permissible_values:\n      only: {{}}\n\
             classes:\n  person_record: {{slots: [has owner, in-stock]}}\n\
             slots:\n  has owner: {{}}\n  in-stock: {{}}\n"
        ))
    }

    /// Each expected IRI is the one gen-owl mints for the same element in
    /// `conformance/probe_permissible_value_iri.py`.
    #[test]
    fn an_element_without_a_declared_uri_gets_the_iri_gen_owl_mints() {
        let ns = "https://example.org/t/";
        let schema = unconventionally_named_schema(ns);
        for (minted, expected) in [
            (class_iri_by_name("person_record", &schema), "PersonRecord"),
            (
                class_iri_by_name("unlisted_class", &schema),
                "UnlistedClass",
            ),
            (enum_iri_string("item_status", &schema), "ItemStatus"),
            (slot_iri_by_name("has owner", &schema), "has_owner"),
            (slot_iri_by_name("in-stock", &schema), "in_stock"),
            (slot_iri_by_name("unlisted slot", &schema), "unlisted_slot"),
        ] {
            assert_eq!(minted, format!("{ns}{expected}"));
        }
    }

    /// A type's datatype is at its own `uri` where that is not XSD's, and
    /// otherwise at the CamelCased name gen-owl gives it
    /// (`conformance/probe_custom_types.py`); an XSD datatype is XSD's to
    /// define.
    #[test]
    fn a_type_s_datatype_iri_is_its_uri_outside_the_builtin_vocabularies() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "name: t
prefixes:
  t: https://example.org/t/
  u: https://example.org/units/
default_prefix: t
types:
  zip_code: {typeof: string}
  Ratio: {typeof: double, uri: u:ratio}
  Tally: {typeof: integer, uri: xsd:nonNegativeInteger}
  Spelled: {uri: 'http://www.w3.org/2001/XMLSchema#integer', base: str}
  Tagged: {typeof: string, uri: 'http://www.w3.org/1999/02/22-rdf-syntax-ns#langString'}
  Real: {typeof: double, uri: 'http://www.w3.org/2002/07/owl#real'}
  Counted:
    typeof: integer
    uri: xsd:nonNegativeInteger
    definition_uri: https://example.org/lib/Counted
",
        )
        .expect("parse");
        let iri = |name: &str| type_iri_string(name, &schema.types[name], &schema);
        assert_eq!(
            [
                iri("zip_code"),
                iri("Ratio"),
                iri("Tally"),
                iri("Spelled"),
                iri("Tagged"),
                iri("Real"),
                iri("Counted"),
            ],
            [
                "https://example.org/t/ZipCode",
                "https://example.org/units/ratio",
                "https://example.org/t/Tally",
                "https://example.org/t/Spelled",
                "https://example.org/t/Tagged",
                "https://example.org/t/Real",
                "https://example.org/lib/Counted",
            ],
            "a `uri` outside RDF, RDFS, OWL, and XSD is the IRI, else the type's \
             `definition_uri`, else its name under the default prefix"
        );
    }

    #[test]
    fn a_slot_is_foreign_when_its_slot_uri_is_outside_its_defining_schemas_namespace() {
        let schema: SchemaDefinition = serde_norway::from_str(
            "name: main
id: https://example.org/main
prefixes:
  main: https://example.org/main/
  lib: https://example.org/lib/
  dcterms: http://purl.org/dc/terms/
  rdfs: http://www.w3.org/2000/01/rdf-schema#
  RO: http://purl.obolibrary.org/obo/RO_
default_prefix: main
slots:
  plain: {}
  title: {slot_uri: 'dcterms:title'}
  renamed: {slot_uri: 'main:labelText'}
  borrowed: {slot_uri: 'lib:count'}
  count: {slot_uri: 'https://example.org/lib/count', definition_uri: 'https://example.org/lib/count'}
  creator: {slot_uri: 'dcterms:creator', definition_uri: 'lib:creator'}
  tally: {slot_uri: 'lib:tallyOf', definition_uri: 'https://example.org/lib/tally'}
  nearby: {slot_uri: 'https://example.org/library/x', definition_uri: 'lib:nearby'}
  part: {slot_uri: 'RO:0000057', definition_uri: 'http://purl.obolibrary.org/obo/FOO_part'}
  urned: {slot_uri: 'dcterms:creator', definition_uri: 'urn:example:lib:urned'}
  mistyped: {slot_uri: 'dcterms:creator', definition_uri: 'libb:mistyped'}
  label: {slot_uri: 'rdfs:label'}
  beside: {slot_uri: 'https://example.org/mainframe/beside'}
  aliased: {slot_uri: 'https://example.org/lib/aliasedTerm', definition_uri: 'lib:otherName'}
  strayed: {slot_uri: 'https://example.org/library/y', definition_uri: 'lib:otherName'}
",
        )
        .expect("parse");
        let foreign = |name: &str| foreign_slot_iri(name, &schema.slots[name], &schema);
        assert_eq!(
            [
                "plain", "title", "renamed", "borrowed", "count", "creator", "tally", "nearby",
                "part", "urned", "mistyped", "label", "beside", "aliased", "strayed",
            ]
            .map(foreign),
            [
                None,
                Some("http://purl.org/dc/terms/title".to_string()),
                None,
                Some("https://example.org/lib/count".to_string()),
                None,
                Some("http://purl.org/dc/terms/creator".to_string()),
                None,
                Some("https://example.org/library/x".to_string()),
                Some("http://purl.obolibrary.org/obo/RO_0000057".to_string()),
                Some("http://purl.org/dc/terms/creator".to_string()),
                Some("http://purl.org/dc/terms/creator".to_string()),
                Some("http://www.w3.org/2000/01/rdf-schema#label".to_string()),
                Some("https://example.org/mainframe/beside".to_string()),
                None,
                Some("https://example.org/library/y".to_string()),
            ],
            "a `slot_uri` is foreign outside the namespace its `definition_uri` mints the \
             slot's name in (else up to its last `/` or `#`), or, where the `definition_uri` \
             does not expand or is absent, outside the schema's default prefix"
        );

        let bare: SchemaDefinition = serde_norway::from_str(
            "name: bare
id: https://example.org/bare
prefixes:
  bare: https://example.org/bare/
slots:
  renamed: {slot_uri: 'bare:labelText'}
  hashed: {slot_uri: 'https://example.org/bare#hashed'}
  typo: {slot_uri: 'dct:title'}
  elsewhere: {slot_uri: 'https://example.org/barefoot/x'}
",
        )
        .expect("parse");
        let slashed: SchemaDefinition = serde_norway::from_str(
            "name: slashed
id: https://example.org/slashed/
slots:
  own: {slot_uri: 'https://example.org/slashed/own'}
",
        )
        .expect("parse");
        assert_eq!(
            foreign_slot_iri("own", &slashed.slots["own"], &slashed),
            None,
            "an `id` ending in `/` is the namespace itself"
        );
        let underscored: SchemaDefinition = serde_norway::from_str(
            "name: underscored
id: https://example.org/u
prefixes:
  ex: https://example.org/ex_
default_prefix: ex
slots:
  own: {slot_uri: 'ex:term'}
  beside: {slot_uri: 'https://example.org/other/term'}
",
        )
        .expect("parse");
        assert_eq!(
            [
                foreign_slot_iri("renamed", &bare.slots["renamed"], &bare),
                foreign_slot_iri("hashed", &bare.slots["hashed"], &bare),
                foreign_slot_iri("typo", &bare.slots["typo"], &bare),
                foreign_slot_iri("elsewhere", &bare.slots["elsewhere"], &bare),
            ],
            [
                None,
                None,
                None,
                Some("https://example.org/barefoot/x".to_string())
            ],
            "with no default prefix a schema's own terms are under its `id` and `/`, where \
             LinkML mints them, or `#`, where panschema does; a `slot_uri` no prefix expands \
             names no term to judge"
        );
        assert_eq!(
            [
                foreign_slot_iri("own", &underscored.slots["own"], &underscored),
                foreign_slot_iri("beside", &underscored.slots["beside"], &underscored),
            ],
            [None, Some("https://example.org/other/term".to_string())],
            "a default prefix is its namespace as written, whatever it ends in"
        );
    }

    #[test]
    fn a_declared_enum_uri_wins_over_the_default() {
        let schema = unconventionally_named_schema("https://example.org/t/");
        assert_eq!(
            enum_iri_string("declared", &schema),
            "http://www.w3.org/2004/02/skos/core#DeclaredScheme"
        );
    }

    /// A reference to an element defined elsewhere is not a name to case:
    /// `skos:Concept_scheme` would otherwise become `Skos:ConceptScheme`.
    #[test]
    fn a_curie_naming_an_element_elsewhere_expands_as_written() {
        let schema = unconventionally_named_schema("https://example.org/t/");
        assert_eq!(
            class_iri_by_name("skos:Concept_scheme", &schema),
            "http://www.w3.org/2004/02/skos/core#Concept_scheme"
        );
        assert_eq!(
            slot_iri_by_name("skos:pref-label", &schema),
            "http://www.w3.org/2004/02/skos/core#pref-label"
        );
    }

    /// A value without `meaning` is `{enum IRI}#{percent-encoded value}`,
    /// as gen-owl mints it in `conformance/probe_permissible_value_iri.py`.
    /// Where the enum IRI already ends in a fragment, gen-owl's second `#`
    /// would make an invalid IRI, so the value takes `/` there instead.
    #[test]
    fn a_permissible_value_iri_percent_encodes_the_value_after_the_enum_iri() {
        for (ns, sep) in [
            ("https://example.org/t/", "#"),
            ("https://example.org/t#", "/"),
        ] {
            let schema = unconventionally_named_schema(ns);
            let item_status = &schema.enums["item_status"];
            for (key, tail) in [
                ("planned", "planned"),
                ("in progress", "in%20progress"),
                ("a/b", "a%2Fb"),
                ("café", "caf%C3%A9"),
            ] {
                assert_eq!(
                    permissible_value_iri(
                        "item_status",
                        key,
                        &item_status.permissible_values[key],
                        &schema
                    ),
                    format!("{ns}ItemStatus{sep}{tail}"),
                    "{key:?} under {ns}"
                );
            }
        }
        let schema = unconventionally_named_schema("https://example.org/t/");
        assert_eq!(
            permissible_value_iri(
                "declared",
                "only",
                &schema.enums["declared"].permissible_values["only"],
                &schema
            ),
            "http://www.w3.org/2004/02/skos/core#DeclaredScheme/only",
            "a declared enum_uri with a fragment takes `/` too"
        );
    }

    #[test]
    fn a_permissible_values_meaning_is_its_iri() {
        let schema = unconventionally_named_schema("https://example.org/t/");
        assert_eq!(
            permissible_value_iri(
                "item_status",
                "done",
                &schema.enums["item_status"].permissible_values["done"],
                &schema
            ),
            "http://www.w3.org/2004/02/skos/core#Concept"
        );
    }

    /// The OWL reader keys a value by what this returns, so every key must
    /// come back from the IRI it was minted as, and a `meaning` IRI from
    /// outside the enum's namespace must not pass for a derived one.
    #[test]
    fn a_permissible_value_key_reads_back_from_the_iri_it_minted() {
        for ns in ["https://example.org/t/", "https://example.org/t#"] {
            let schema = unconventionally_named_schema(ns);
            let item_status = &schema.enums["item_status"];
            let enum_iri = enum_iri_string("item_status", &schema);
            for (key, pv) in &item_status.permissible_values {
                let minted = permissible_value_iri("item_status", key, pv, &schema);
                let expected = pv.meaning.is_none().then_some(key.as_str());
                assert_eq!(
                    permissible_value_key(&enum_iri, &minted).as_deref(),
                    expected,
                    "{minted} under {ns}"
                );
            }
        }
    }

    #[test]
    fn an_elements_display_iri_is_the_iri_rdf_mints_for_it() {
        let schema = unconventionally_named_schema("https://example.org/t/");
        let class = &schema.classes["person_record"];
        let slot = &schema.slots["has owner"];
        let item_status = &schema.enums["item_status"];
        let declared = &schema.enums["declared"];
        for (shown, minted) in [
            (
                class_display_iri("person_record", class, &schema),
                class_iri_by_name("person_record", &schema),
            ),
            (
                slot_display_iri("has owner", slot, &schema),
                slot_iri_by_name("has owner", &schema),
            ),
            (
                enum_display_iri("item_status", item_status, &schema),
                enum_iri_string("item_status", &schema),
            ),
            (
                enum_display_iri("declared", declared, &schema),
                enum_iri_string("declared", &schema),
            ),
        ] {
            assert_eq!(shown, (Some(minted.clone()), false), "{minted}");
        }
    }

    #[test]
    fn a_declared_uri_no_prefix_expands_displays_as_written_and_flagged() {
        let schema = parse(
            "prefixes:\n  ex: https://example.org/t/\ndefault_prefix: ex\n\
             classes:\n  Orphan: {class_uri: 'unknown:Foo'}\n",
        );
        assert_eq!(
            class_display_iri("Orphan", &schema.classes["Orphan"], &schema),
            (Some("unknown:Foo".to_string()), true)
        );
    }

    #[test]
    fn an_element_without_a_declared_uri_displays_none_without_a_default_prefix() {
        let schema = parse("classes:\n  Thing: {}\nslots:\n  name: {}\nenums:\n  Status: {}\n");
        for (element, shown) in [
            (
                "class",
                class_display_iri("Thing", &schema.classes["Thing"], &schema),
            ),
            (
                "slot",
                slot_display_iri("name", &schema.slots["name"], &schema),
            ),
            (
                "enum",
                enum_display_iri("Status", &schema.enums["Status"], &schema),
            ),
        ] {
            assert_eq!(shown, (None, false), "{element}");
        }
    }

    /// Each expected spelling is what linkml-runtime's `formatutils`
    /// returns for the same input.
    #[test]
    fn names_case_the_way_linkml_runtime_cases_them() {
        for (name, camel, under) in [
            ("item_status", "ItemStatus", "item_status"),
            ("type", "Type", "type"),
            ("ItemStatus", "ItemStatus", "ItemStatus"),
            ("has owner", "HasOwner", "has_owner"),
            ("a__b, c", "ABC", "a__b_c"),
            (" padded ", "Padded", "padded"),
            ("in-stock", "In-stock", "in_stock"),
            ("x_y-z", "XY-z", "x_y_z"),
        ] {
            assert_eq!(camelcase(name), camel, "camelcase({name:?})");
            assert_eq!(underscore(name), under, "underscore({name:?})");
        }
    }

    /// Each expected spelling is what Python's
    /// `urllib.parse.quote(text.strip(), safe="")` returns, the encoding
    /// gen-owl gives a permissible value.
    #[test]
    fn a_value_percent_encodes_the_way_gen_owl_quotes_it() {
        for (raw, encoded) in [
            ("in progress", "in%20progress"),
            ("a/b", "a%2Fb"),
            ("café", "caf%C3%A9"),
            ("x~y.z-_", "x~y.z-_"),
            ("a+b&c#d", "a%2Bb%26c%23d"),
            (" trimmed ", "trimmed"),
        ] {
            assert_eq!(quote_value(raw), encoded, "quote_value({raw:?})");
        }
    }

    /// `%+F` is the case `u8::from_str_radix` alone would accept.
    #[test]
    fn an_escape_quote_value_never_produces_decodes_to_nothing() {
        for malformed in ["%+F", "%2", "%zz", "%C3"] {
            assert_eq!(
                unquote_value(malformed),
                None,
                "unquote_value({malformed:?})"
            );
        }
    }

    fn schema_with_prefixes() -> SchemaDefinition {
        let mut schema = SchemaDefinition::new("s");
        schema.id = Some("http://example.org/s".to_string());
        schema.prefixes.insert(
            "cco".to_string(),
            "https://www.commoncoreontologies.org/".to_string(),
        );
        schema.prefixes.insert(
            "obo".to_string(),
            "http://purl.obolibrary.org/obo/".to_string(),
        );
        schema
    }
}
