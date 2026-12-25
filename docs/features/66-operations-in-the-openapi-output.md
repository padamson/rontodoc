# Feature 66: Operations in the OpenAPI Output

**Feature:** The `openapi` output describes a service's operations as well as
its records: a path for each kind of record in the schema, with its requests,
responses, and errors.

**User Story:** As the author of a service whose records are defined by a
LinkML schema, I want the OpenAPI document that describes it generated from
that schema, so that clients and servers can be generated from one file that
I never edit by hand.

**Related:** [ADR-016](../adr/016-generating-a-data-store-and-a-service.md)
(the decisions behind this), [Feature 32](32-json-schema-writer.md) (the
components this adds to), [Feature 64](64-data-store-generator.md) and
[Feature 65](65-service-generator.md) (which build on it).

**Approach:** Vertical Slicing with Outside-In TDD

---

## The shape

This feature comes before 64 and 65. It is useful without either, since any
OpenAPI generator can read the document, and it names no Rust library.

### The example schema

Features 64 and 65 and ADR-016 use this schema too. Slice 1 commits it as a
test fixture.

```yaml
id: https://example.org/depot
name: depot
prefixes:
  linkml: https://w3id.org/linkml/
  depot: https://example.org/depot/
default_prefix: depot
default_range: string
imports: [linkml:types]
classes:
  Revisioned:
    mixin: true
    attributes:
      revision: {range: integer, annotations: {server_assigned: revision}}
      created_at: {range: datetime, annotations: {server_assigned: created_at}}
      updated_at: {range: datetime, annotations: {server_assigned: updated_at}}
  Depot:
    tree_root: true
    mixins: [Revisioned]
    attributes:
      id: {identifier: true, range: uriorcurie}
      name: {required: true}
      carriers: {range: Carrier, multivalued: true, inlined_as_list: true}
      products: {range: Product, multivalued: true, inlined_as_list: true}
      shipments: {range: Shipment, multivalued: true, inlined_as_list: true}
  Carrier:
    mixins: [Revisioned]
    attributes:
      id: {identifier: true, range: uriorcurie}
      name: {required: true}
  Product:
    mixins: [Revisioned]
    attributes:
      id: {identifier: true, range: uriorcurie}
      name: {required: true}
      tags: {multivalued: true}
  Shipment:
    mixins: [Revisioned]
    attributes:
      id: {identifier: true, range: uriorcurie}
      name: {required: true}
      carried_by: {range: Carrier, required: true}
      state: {range: StateEnum, required: true}
      related: {range: Product, multivalued: true}
      parcels: {range: Parcel, multivalued: true, inlined_as_list: true}
      notes: {range: Note, multivalued: true, inlined_as_list: true}
  Parcel:
    mixins: [Revisioned]
    attributes:
      id: {identifier: true, range: uriorcurie}
      product: {range: Product, required: true}
      packed: {range: boolean}
    unique_keys:
      parcel_product:
        unique_key_slots: [product]
  Note:
    attributes:
      text: {required: true}
enums:
  StateEnum:
    permissible_values: {open: {}, sealed: {}}
```

`Shipment`, `Product`, and `Carrier` are held by the root. A `Parcel` is held
by a `Shipment` and has an identifier, so it has a life of its own. A `Note`
has none, so it exists only inside its shipment.

### Manifest

```toml
[generate.depot]
openapi = "crates/api/openapi.json"

[generate.depot.operations]
fragment = "crates/api/openapi/extra.yaml"

[generate.depot.operations.roots.Depot]
prefix = "/v2"

[generate.depot.operations.resources.Carrier]
operations = ["read", "list"]
```

Without an `operations` section, the output is what it is today: components
and no paths. LinkML has no notion of an operation, so a schema alone is not
enough to say that a service exists.

### Operations

Each class with an identifier that a root holds, directly or through another
record, is a resource. Its URL uses the names of the slots that hold it, so
nothing has to guess an English plural:

| Request | Operation | Success |
|---|---|---|
| `GET /v2/shipments` | List | `200`, a page and a cursor for the next |
| `GET /v2/shipments/{id}` | Read | `200` with an `ETag` |
| `PUT /v2/shipments/{id}` | Create, with no `If-Match` | `201`, or `200` when repeated |
| `PUT /v2/shipments/{id}` | Update, with `If-Match` | `200` with the new `ETag` |
| `DELETE /v2/shipments/{id}` | Delete, with `If-Match` | `204` |

A parcel is the same beneath its holder, at
`/v2/shipments/{shipment_id}/parcels/{id}`. A resource in the manifest can
name the operations it keeps.

**A class without a revision** has no `ETag`. Its update and delete take
`If-Match: *`, which HTTP defines as "any stored version", so a client can
still say that it means to replace something. A class with a revision does not
accept `*`, and answers `428`.

**A class that holds itself**, directly or through others, has no last URL to
stop at. It gets no paths, and `generate` says so. The same goes for the other
classes the data store leaves out (feature 64).

A root is not a resource by default. It is what a request acts for, and
creating one is usually part of signing up. `operations` can turn it on.

Each operation has an `operationId` and one tag per resource, because the
generators that read the document name functions and group them by those.

### Requests and responses

- **A field the server assigns is marked in the schema** with the annotation
  `server_assigned`, whose value is `revision`, `created_at`, or
  `updated_at`. It is `readOnly` in the record's component.
- **A request has its own component**, `ShipmentInput`, which leaves those
  fields out. A generated client then cannot send one.
- **Create and update share a component**, since OpenAPI allows one body per
  method and path. Identified parts are optional in it: a create may carry
  them, and an update that carries them is refused, because they change
  through their own URLs.

### Errors

Every error is `application/problem+json` (RFC 9457), and every operation
lists the ones it can return.

| Status | When |
|---|---|
| `400` | The body is not JSON, or a query parameter does not fit |
| `404` | There is no such record, or the caller may not see it |
| `409` | The identifier or a unique key is taken, or the record is still referred to |
| `412` | `If-Match` is stale; the current record is in the body |
| `422` | The body does not fit its schema, or the record breaks a rule |
| `428` | The record exists and differs, and the request had no `If-Match`, or had `*` where a revision is needed |

### What the schema cannot say

Sign-in, uploads, and domain actions have no class behind them. The service
describes those in an OpenAPI fragment, `fragment` above, and the output is
one document with both. The fragment also carries `info` and the security
schemes.

---

## Vertical Slices

### Slice 1: The operations of one resource

**Status:** Completed

**User Value:** A client or a server for one kind of record can be generated
from a document nobody wrote by hand.

**Acceptance Criteria:**
- [x] With an `operations` section, the `openapi` output has the paths in the
  table above for each class a root holds directly, and `--check` reports the
  file as drifted when its bytes differ.
- [x] Without the section, the output has no paths.
- [x] The document passes an OpenAPI 3.1 validator that panschema did not
  write.
- [x] A slot marked `server_assigned` is `readOnly` in the record's component
  and absent from the request's.
- [x] An unknown `server_assigned` value, or one on a slot whose range does
  not fit it, is refused with a message naming the slot.
- [x] An enum-ranged slot has `type: string` beside its `enum`, in the
  OpenAPI and JSON Schema outputs both.
- [x] A schema class with the same name as a component the output adds
  (`ShipmentInput`, say) is refused before any output is written, with a
  message naming the class.

**Notes:**
- LinkML's own JSON Schema writes a type beside an enum
  (`conformance/snapshots/probe_json_schema_null.txt`). Without it,
  `openapi-to-rust` 0.12.0 types the field as arbitrary JSON; with it, the
  field is a Rust enum.
- `server_assigned` is modeled here, and features 64 and 65 read it.
- Until slice 2 gives parts their own paths, `generate` warns about each slot
  that holds identified records within a resource.

### Slice 2: Parts, roots, and exceptions

**Status:** Not Started

**User Value:** The document covers every kind of record in the schema, and
leaves out the operations a service does not offer.

**Acceptance Criteria:**
- [ ] A parcel's paths are beneath its shipment's, and take both identifiers.
- [ ] A part with no identifier has no path, and appears in the component of
  the record that holds it.
- [ ] A class that holds itself gets no paths, and the message names it.
- [ ] A class without a revision has no `ETag` in its responses, and its
  update and delete require `If-Match: *`.
- [ ] A resource whose manifest entry lists some operations has only those.
- [ ] A root has paths only when the manifest gives it operations.
- [ ] A manifest entry for a class that is not a resource is refused, and the
  message names the class.
- [ ] Two resources that would share a URL are refused, and the message names
  both. A `prefix` on a root separates them.

### Slice 3: One document for the whole service

**Status:** Not Started

**User Value:** Everything the service does is in one file.

**Acceptance Criteria:**
- [ ] The paths, components, security schemes, and `info` in the fragment
  appear in the document beside the generated ones.
- [ ] A fragment that redefines a generated path or component, or refers to a
  component the document does not have, is refused, and the message names it.
- [ ] A Swift client generated by Apple's Swift OpenAPI Generator from the
  document compiles, and reads an absent optional field and a null one the
  same way.

**Notes:**
- The Swift check runs by hand or on a macOS runner. It does not belong in
  the pre-commit hook.

---

## Out of scope

- **`PATCH`.** An update replaces the record's own slots. A partial update
  waits for a consumer that needs one.
- **Filters and custom sort orders.** Each waits for a consumer.
- **Batch and sync endpoints.** A create can be repeated safely, so a client
  can replay its queue one request at a time.
- **Other API styles.** The conventions here are one opinion. A service that
  wants another writes its own paths over the components, as today.

---

## Slice Priority and Dependencies

| Slice | Priority | Depends On | Status |
|-------|----------|------------|--------|
| Slice 1 | Must Have | None | Completed |
| Slice 2 | Must Have | Slice 1 | Not Started |
| Slice 3 | Must Have | Slice 1 | Not Started |

---

## Definition of Done

- [ ] All acceptance criteria are met and all slices are marked Completed
- [ ] All tests pass: `cargo nextest run`
- [ ] Library documentation is complete with examples: `cargo doc`
- [ ] No formatting errors or clippy warnings
- [ ] README.md, CHANGELOG.md, `docs/linkml-coverage.md`, and the shipped
  skill are updated
