# Upcasters

An upcaster rewrites an open case's data so that the case can [move](trail.md#case-moves) to the adopted spec version when its data fails the adopted schema, for example because the adopted schema adds a required field. A protocol names it, and the host, `telar check` and the scenario `adopt` step call it before the move ([ADR 0008](../adr/0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)). The move records what it returned, and replay never runs it. The rules a move with an upcast holds are in [Upcasts](trail.md#upcasts).

## Declare an upcaster

Declare it with `defineUpcaster` from `telar/spec`, list it in `defineInstallation({ upcasters })`, and name it in the protocol that added the fields:

```ts
import { defineInstallation, defineUpcaster, fields, installation, protocol, role, step, t } from "telar/spec";

const addOwner = defineUpcaster({
  id: "acme/upcaster/work/1",
  upcast: ({ data }) => ({ data: { ...data, owner: "unassigned" } }),
});

const work = protocol("work", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: fields({ title: t.string({ nonEmpty: true }), owner: t.string({ nonEmpty: true }) }),
  upcaster: addOwner.id,
  steps: [step("finish", { from: "open", to: "done" })],
});

const spec = () =>
  installation({
    name: "acme",
    roles: [role("worker", { view: "all" })],
    classes: [],
    root: work,
    protocols: [work],
    roster: { seating: {}, caps: {}, grants: {} },
  });

export const acme = defineInstallation({ name: "acme", spec, upcasters: [addOwner] });
```

| Field | Type | Rule |
| --- | --- | --- |
| `id` | `<installation>/upcaster/<name>/<v>` | The namespace is the installation's name |
| `upcast` | `(input) => { data }` | Returns the whole new data object. Throw `UpcasterError(code, message)` for a case it cannot rewrite |

`upcast` receives:

| Field | Value |
| --- | --- |
| `case`, `protocol`, `state` | The case's id, protocol and current state |
| `from`, `to` | The case's spec version and the adopted version |
| `data` | The case's data |
| `facts` | The case's facts in trail order, each `{ id, batch, kind, payload }` with the [trail](trail.md) payload |

Derive new values from `data` and `facts` only, because the move records the result once. QuickJS gives it no clock, network or files.

## Refusals

| Code | When | Fix |
| --- | --- | --- |
| `UNKNOWN_UPCASTER` | At `telar check`, a protocol names an upcaster the installation does not list | Declare it with `defineUpcaster` and list it in `upcasters` |
| `INVALID_UPCASTER` | `defineUpcaster` gets a malformed id, or `defineInstallation` gets an upcaster outside its namespace or the same id twice | Use `<installation>/upcaster/<name>/<v>` once |
| `INVALID_UPCAST` | `upcast` returned something other than `{ data: object }` | Return exactly that shape |

A failed call keeps the case pinned with `upcaster <id> failed: <message>`, and [`telar status`](cli.md#telar-status) shows that reason.

## API entries

### `UpcasterError`
```ts
import { UpcasterError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof UpcasterError>, [code: string, message: string]>, Eq<Flat<UpcasterError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "UpcasterError"`) thrown by an upcaster or [`defineUpcaster`](#defineupcaster) with `code` (such as `INVALID_UPCASTER` or `INVALID_UPCAST`) and `message`. See [Migration](../learn/05-versions-and-queries.md#migration).

### `defineUpcaster`
```ts
import { defineUpcaster, type Upcast, type UpcastInput, type Upcaster, type UpcasterId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineUpcaster, <const Id extends UpcasterId>(input: { readonly id: Id; readonly upcast: (input: UpcastInput) => Upcast }) => Upcaster<Id>> = true;
```
Declares a frozen [`Upcaster`](#upcaster) from `id` (`<installation>/upcaster/<name>/<v>`) and `upcast`; throws [`UpcasterError`](#upcastererror) (`INVALID_UPCASTER`) on a bad id. See [Migration](../learn/05-versions-and-queries.md#migration).

### `isValidUpcasterId`
```ts
import { isValidUpcasterId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidUpcasterId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<installation>/upcaster/<name>/<v>`. See [Migration](../learn/05-versions-and-queries.md#migration).

### `AnyUpcaster`
```ts
import type { AnyUpcaster, Upcaster } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyUpcaster, Upcaster> = true;
```
Type-erased alias for [`Upcaster`](#upcaster) accepted by `defineInstallation({ upcasters })`. See [Migration](../learn/05-versions-and-queries.md#migration).

### `Upcaster`
```ts
import type { Upcast, UpcastInput, Upcaster } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Upcaster<"acme/upcaster/u/1">, { readonly id: "acme/upcaster/u/1"; readonly upcast: (input: UpcastInput) => Upcast }> = true;
```
Declared upcaster pairing a typed [`UpcasterId`](#upcasterid) with its `upcast(input)` function. See [Migration](../learn/05-versions-and-queries.md#migration).

### `UpcasterId`
```ts
import type { UpcasterId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<UpcasterId, `${string}/upcaster/${string}/${number}`> = true;
```
Template literal string type `<installation>/upcaster/<name>/<v>` that a protocol's `upcaster` names. See [Migration](../learn/05-versions-and-queries.md#migration).

### `UpcastInput`
```ts
import type { UpcastData, UpcastFact, UpcastInput } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<UpcastInput, { readonly case: string; readonly protocol: string; readonly state: string; readonly from: string; readonly to: string; readonly data: UpcastData; readonly facts: readonly UpcastFact[] }> = true;
```
What `upcast` receives: the case, its versions, its data and its facts. See [Migration](../learn/05-versions-and-queries.md#migration).

### `UpcastFact`
```ts
import type { UpcastFact } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<UpcastFact, { readonly id: string; readonly batch: string; readonly kind: string; readonly payload: unknown }> = true;
```
One of the case's trail facts: its id, batch, kind and [trail](trail.md) payload. See [Migration](../learn/05-versions-and-queries.md#migration).

### `UpcastData`
```ts
import type { UpcastData } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<UpcastData, Readonly<Record<string, unknown>>> = true;
```
A case's data object, as `upcast` receives and returns it. See [Migration](../learn/05-versions-and-queries.md#migration).

### `Upcast`
```ts
import type { Upcast, UpcastData } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Upcast, { readonly data: UpcastData }> = true;
```
What `upcast` returns: the whole new data object. See [Migration](../learn/05-versions-and-queries.md#migration).
