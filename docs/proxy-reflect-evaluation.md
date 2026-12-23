# Proxy / Reflect Implementation Gap Survey — REQ-BAOJS-006

> Read-only research artifact. Only deliverable of this task.
> Scope: baojs interpreter (`crates/interpreter`). No source files modified.
> Normative anchor: ECMA-262 2020 §9.5 (Proxy internal methods), §26.1 (Reflect), §26.2 (Proxy constructor), §6.1.7.3 (invariants).
> Spec extraction: `/tmp/ecma262-es2020-spec/ecma262-2020.html` (§9.5.1–§9.5.14 + §26.1 + §26.2).

---

## 1. Existing Surface Evidence

### 1.1 ProxyObject skeleton

`crates/interpreter/src/object.rs:292-311` — `ProxyObject` struct:

```rust
pub struct ProxyObject {
    pub target: Value,
    pub handler: Option<Value>,
    pub revoked: bool,
}
```

`object.rs:37-39` — `CollectionSlot::Proxy(ProxyObject)` wraps the proxy as an ordinary object's collection slot, so the proxy keeps ordinary-object semantics (own property table + `[[Prototype]]` link) while its exotic behaviour lives in the slot (`object.rs:20-22` comment). `proxy_slots()` at `object.rs:721-728` extracts the slot, returning `None` for non-proxy objects.

### 1.2 Trap dispatch status (builtins.rs)

`builtins.rs:3785` — `proxy_trap(handler, name)` implements `GetMethod` (returns `Ok(None)` for absent `undefined`, `Ok(Some(trap))` for callable, `Err(TypeError)` for non-callable).

Per-trap implementation status:

| Trap | Method | Location | Status |
|------|--------|----------|--------|
| `getPrototypeOf` | `proxy_get_prototype_of` | `builtins.rs:3885` | implemented + invariant |
| `setPrototypeOf` | `proxy_set_prototype_of` | `builtins.rs:4923` | implemented + invariant |
| `isExtensible` | `proxy_is_extensible` | `builtins.rs:3953` | implemented + invariant |
| `preventExtensions` | `proxy_prevent_extensions` | `builtins.rs:3996` | implemented + invariant |
| `getOwnPropertyDescriptor` | `proxy_get_property_descriptor` | `builtins.rs:5407` | implemented + invariant |
| `defineProperty` | `proxy_define_property` | `builtins.rs:5555` | implemented + invariant |
| `has` | `proxy_has` | `builtins.rs:4038` | implemented + invariant |
| `get` | `proxy_get` | `builtins.rs:5061` | implemented + invariant (non-writable/non-configurable) |
| `set` | `proxy_set_value` | `builtins.rs:5129` | implemented + invariant |
| `deleteProperty` | `proxy_delete` | `builtins.rs:4103` | implemented + invariant (non-configurable/non-extensible) |
| `ownKeys` | `proxy_own_keys` | `builtins.rs:4194` | implemented + invariant (duplicates, non-configurable, non-extensible) |
| `apply` | — | — | **MISSING** (no `proxy_apply` / `[[Call]]`) |
| `construct` | — | — | **MISSING** (no `proxy_construct` / `[[Construct]]`) |

### 1.3 Fail-closed routing in Value::get_property

`value.rs:839-857` — the proxy arm of `Value::get_property`:

```rust
let proxy = proxy
    .handler
    .as_ref()
    .ok_or_else(|| JsError::type_error("Cannot perform 'get' on a revoked proxy"))?;
let trap = handler.get_property(&PropertyKey::from_str("get"));
match trap {
    Ok(Value::Undefined) | Err(_) => {
        proxy.target.get_property(key)  // no trap => target.[[Get]]
    }
    Ok(trap) if trap.is_callable() => Err(JsError::unsupported(
        "proxy 'get' trap dispatch requires the VM property-access pipeline (P2)",
    )),
    Ok(_) => Err(JsError::type_error("proxy handler's 'get' trap is not callable")),
}
```

So `Value::get_property` (used by `to_primitive`, `to_string`, `to_number`, `to_property_key` and the VM `GetProp`/`GetElem` paths) is **fail-closed** when a `get` trap exists: it returns `JsError::unsupported` instead of dispatching through the VM. The trap-aware `proxy_get` exists in `builtins.rs:5061` but is only reachable via `Reflect.get` (`reflect_get` at `builtins.rs:4594`), which calls `proxy_get` directly (`builtins.rs:4594-4603`). Thus `proxy.x` (VM path) hits the unsupported error while `Reflect.get(proxy, "x")` works.

### 1.4 Reflect surface

`builtins.rs:2574-2665` installs all 13 Reflect methods on the global `Reflect` object. All 13 are implemented in `builtins.rs:4331-4851`. `Reflect.apply` (`builtins.rs:4331`) and `Reflect.construct` (`builtins.rs:4346`) delegate to `Value::Function::call_sync`/`vm.construct` and do **not** route through proxy trap dispatch — they do not check `proxy_slots_or_none` on the target (confirmed: `reflect_apply` at line 4331 and `reflect_construct` at 4346 call `require_object_target` then dispatch to `vm.invoke`/`vm.construct` directly, bypassing the proxy `apply`/`construct` traps).

### 1.5 Revocable proxy

`proxy_revocable` at `builtins.rs:3818-3839` creates the proxy + a revoker native function carrying the slot under the unspellable name `"\u{0}baojs-revocable-proxy"` (`builtins.rs:3830`). `proxy_revoke` at `builtins.rs:3848-3879` reads the slot off the revoker, clears `target`/`handler`, sets `revoked = true`. Tests `proxy_revocable_and_revoke` and `proxy_revoked_target_throws` exist (`builtins.rs:6358-6387`). Revocation is idempotent (slot removed after first revoke).

### 1.6 GC tracing

`gc.rs` references Proxy at lines 1132, 1221, 1272. The trace arm handles `CollectionSlot::Proxy` by tracing `target` (strong edge) and `handler` (when `Some`). Revoked proxy traces nothing (test `revoked_proxy_traces_nothing` at `gc.rs:1265`).

### 1.7 Function target rejection (missing [[Call]]/[[Construct]])

`vm.rs:1031` `invoke` and `vm.rs:3290` `construct` and `vm.rs:1441` `call_sync` all match on `Value::Function` only:

```rust
let function = match callee {
    Value::Function(function) => function.clone(),
    other => return Err(JsError::type_error(format!("{} is not a function", other.type_of()))),
};
```

A Proxy whose target is a function is a `Value::Object` (proxy slots live in the collection slot, not in `Value::Function`), so `proxy()` / `new proxy()` / `proxy.apply(...)` all hit the "is not a function/constructor" TypeError. `is_callable`/`is_constructor` predicates (`value.rs`) do not inspect the proxy slot either.

### 1.8 Delete operator

There is **no `delete` operator** anywhere in the pipeline:
- `bytecode/src/lib.rs` `Instruction` enum (lines 49-210): no `Delete`/`DeleteElem`/`DeleteProp` variant.
- `parser/parser.rs`: `search_code` structural `Delete` returned 0 matches.
- `compiler/expr.rs`: 0 matches for `Delete`.
- `vm.rs`: 0 matches.

Only `Reflect.deleteProperty` (`builtins.rs:4537`, `reflect_delete_property`) is available, which calls `proxy_delete` for proxies or `target.delete_property` for ordinary objects. The `delete` unary operator is therefore unimplemented at the language level.

### 1.9 For-of / iteration protocol (relevant to proxy custom @@iterator)

`bytecode/src/lib.rs:140-160` — `OwnKeys { source }` and `IterValues { source }` materialise an eager snapshot; the compiler drives an explicit index register. The runtime has no `Symbol.iterator` consumption (`GetIterator` instruction at line 170 does read the well-known iterator method via `Symbol.iterator`). Map/Set install `@@iterator` (`builtins.rs:2390`, `2447`). For a Proxy target, `OwnKeys`/`IterValues` in the VM do **not** call the proxy's `ownKeys` trap — they read the underlying `JsObject.properties` directly, so a proxy wrapping an object does not participate in for-of through its trap.

### 1.10 Accessor descriptors

`object.rs` `PropertyAttributes` (lines 382-410) carries only `writable`/`configurable`/`enumerable` — no `get`/`set` accessor. `to_property_descriptor` (used by `proxy_define_property` at `builtins.rs:5576`) parses only data-descriptor fields. Accessor-based descriptors are unsupported engine-wide (documented in `object.rs:1-6`).

---

## 2. Spec Compliance Matrix (ECMA-262 2020 §9.5)

Invariants enforced per internal method (existing implementation):

| § | Method | Trap return validation | Target invariants checked |
|---|--------|------------------------|---------------------------|
| 9.5.1 | `[[GetPrototypeOf]]` | Object/null | non-extensible target forces same proto |
| 9.5.2 | `[[SetPrototypeOf]]` | boolean | non-extensible target forces same proto |
| 9.5.3 | `[[IsExtensible]]` | SameValue(boolean, target) | — |
| 9.5.4 | `[[PreventExtensions]]` | true only if target non-extensible | — |
| 9.5.5 | `[[GetOwnProperty]]` | Object/undefined; configurable/writable consistency; non-extensible existence | partial (see gaps below) |
| 9.5.6 | `[[DefineOwnProperty]]` | boolean; IsCompatiblePropertyDescriptor | partial |
| 9.5.7 | `[[HasProperty]]` | boolean | **non-configurable/non-extensible missing** (only checked in proxy_delete, not proxy_has) |
| 9.5.8 | `[[Get]]` | non-writable/non-configurable value match | accessor not modelled |
| 9.5.9 | `[[Set]]` | boolean; target desc consistency | partial (receiver not fully handled) |
| 9.5.10 | `[[Delete]]` | boolean; non-configurable/non-extensible guards | — |
| 9.5.11 | `[[OwnPropertyKeys]]` | duplicates, non-configurable presence, non-extensible presence | Symbol keys excluded; insertion order not enforced |
| 9.5.12 | `[[Call]]` | — | **NOT IMPLEMENTED** |
| 9.5.13 | `[[Construct]]` | — | **NOT IMPLEMENTED** |

### 2.1 Specific invariant gaps (verified against code)

1. **`proxy_has` (`builtins.rs:4038`)** — calls the `has` trap and returns its boolean, but does **not** enforce the §9.5.7 invariants: a non-configurable target property reported as absent must throw; a non-extensible target's existing property reported as absent must throw. (Compare with `proxy_delete` at `builtins.rs:4103` which does enforce the analogous guards.)

2. **`proxy_get_property_descriptor` (`builtins.rs:5407`)** — the invariant block at `builtins.rs:5510-5529` checks `targetDesc` configurable/writable mismatch, but the full §9.5.5 invariant list (non-existent on non-extensible, existent-only-if-owned on non-extensible, configurable-only-if-owned-non-configurable, non-configurable+non-writable only if owned) is partially covered; the "reported as existent on non-extensible unless owned" arm is present, but the "reported as non-existent when owned non-configurable" arm relies on the earlier `target_desc.is_none() && !extensible` check at line 5513.

3. **`proxy_own_keys` (`builtins.rs:4194`)** — collects only `PropertyKey::Index` and `PropertyKey::Name` (lines 4266-4277); `PropertyKey::Symbol` (line 344) is ignored, so a proxy target carrying Symbol-keyed own properties will not include them in the non-extensible "must contain all own keys" check, and the trap result filter rejects non-string keys entirely (`builtins.rs:4238-4244`). ECMA-262 §9.5.11 requires Symbol keys to be reportable.

4. **`proxy_get` (`builtins.rs:5061`)** — the non-writable/non-configurable invariant check at lines 5093-5123 compares `trap_result.same_value(&expected)` only; for accessor descriptors (none modelled) the getter would need to be re-invoked. Engine-wide limitation.

5. **`proxy_set_value` (`builtins.rs:5129`)** — the invariant block at `builtins.rs:5170-5200` (truncated in read) checks target desc consistency but the receiver-identity handling (§9.5.9 step 11: if receiver ≠ target and target desc is accessor, invoke setter with receiver) is not modelled because accessors are unimplemented.

### 2.2 Revocable proxy gaps

- `proxy_revoke` (`builtins.rs:3848`) recovers the revoker via `this` (the result object) or directly; if invoked with a receiver that is neither, it silently returns `undefined` (`builtins.rs:3865`) instead of throwing. Spec: revoke is a property of the revoker function; calling it with a wrong receiver should still revoke if the revoker can be recovered, otherwise TypeError. Minor.
- The revocation slot key `"\u{0}baojs-revocable-proxy"` is a leading-NUL sentinel; no user code can spell it, but the slot is stored in the revoker's `properties` `HashMap` (`builtins.rs:3830`), which is GC-traced. Acceptable.

---

## 3. Required Changes Map

### 3.1 [[Call]] / [[Construct]] (P0 — blocks function-target proxies)

Files: `vm.rs`, `value.rs`, `builtins.rs`.

- **`value.rs`**: add `is_callable()` / `is_constructor()` awareness of `CollectionSlot::Proxy` (check target's callability). Currently `is_callable` returns false for all `Value::Object`.
- **`vm.rs:1031` `invoke`** and **`vm.rs:1441` `call_sync`**: before rejecting non-`Function`, check `proxy_slots(value)`; if present and target is callable, dispatch `proxy_apply` trap (or fall through to target `[[Call]]`).
- **`vm.rs:3290` `construct`**: same for `[[Construct]]` → `proxy_construct` trap.
- **`builtins.rs`**: implement `proxy_apply(vm, proxy, target, this_arg, args)` and `proxy_construct(vm, proxy, target, args, new_target)` per §9.5.12/§9.5.13 with invariants (result of `apply` trap is any value; `construct` trap result must be Object; non-extensible target forces same prototype on construct result).
- **`vm.rs` Call/Construct instruction arms** (search for `Instruction::Call`/`Instruction::Construct` dispatch in `execute_instruction`): currently resolve callee register → `Value`; if `Value::Object` with proxy slot and callable target, route through `invoke`/`construct` instead of erroring.

Estimated: ~400 lines in builtins + ~80 lines in vm + ~20 in value.

### 3.2 Delete operator (P1 — language-level gap)

Files: `bytecode/src/lib.rs`, `parser/parser.rs`, `compiler/expr.rs`, `vm.rs`.

- Add `Instruction::Delete { dst, object, name }` or reuse `GetProp`-style with a `DeleteProp { object, name }` variant. The simplest: a `DeleteProp { dst, object, name }` writing a boolean.
- Parser: parse `delete` unary expression (`UnaryOp` or a dedicated `Expr::Delete`).
- Compiler: lower to the new instruction.
- VM: dispatch to `target.delete_property(key)` for ordinary objects, `proxy_delete` for proxies, with strict-mode TypeError on failure (non-configurable, non-extensible).
- Also handle `delete obj[key]` (computed) via `DeleteElem`.

Estimated: ~120 lines across 4 files + tests.

### 3.3 Unified property-access trap dispatch (P0 — correctness)

Files: `value.rs`, `vm.rs`, `builtins.rs`.

- `Value::get_property` must either (a) become VM-aware (needs `&mut Vm`) — invasive, or (b) be split into `get_property` (ordinary, no trap) + a VM-level `get_property_with_traps` used by `GetProp`/`GetElem`/`CallMethod`/`to_primitive`.
- The existing `proxy_get` in `builtins.rs:5061` is the trap-aware version; it takes `&mut Vm`. The VM's `GetProp` arm should check `proxy_slots(object)` and call `proxy_get` (or `reflect_get`-equivalent) instead of `Value::get_property`.
- Same for `SetProp`/`SetElem` → `proxy_set_value` / `ordinary_set_with_receiver`.
- Same for `HasProperty` (used by `in` operator, `hasOwnProperty`).
- `to_primitive`/`to_string`/`to_number`/`to_property_key` in `value.rs` call `value.get_property(...)` for `valueOf`/`toString`; for a proxy target these must also go through trap dispatch, or `get_property` must handle the proxy trap itself (option (a)).

Estimated: ~250 lines.

### 3.4 Accessor descriptors (P2 — engine-wide)

Files: `object.rs`, `builtins.rs`, `value.rs`.

- Add `get: Option<Value>` / `set: Option<Value>` to `PropertyAttributes` (or a separate `AccessorDescriptor`).
- `to_property_descriptor` must parse `get`/`set`.
- `proxy_get_property_descriptor` / `proxy_define_property` must build accessor descriptors.
- `Value::get_property`/`set_property` must invoke accessor getters/setters with the correct receiver.
- This is a large cross-cutting change; recommend as a separate REQ (REQ-BAOJS-007 accessor slice) rather than folding into REQ-BAOJS-006.

### 3.5 Symbol keys in ownKeys (P1)

Files: `builtins.rs` (proxy_own_keys), `object.rs` (own_string_keys).

- `proxy_own_keys` must collect `PropertyKey::Symbol` keys from the target and allow Symbol entries in the trap result array.
- The trap result filter at `builtins.rs:4238-4244` must accept `Value::Symbol` in addition to `Value::String`.
- `own_string_keys` → rename to `own_keys` returning `Vec<PropertyKey>`.

Estimated: ~60 lines.

### 3.6 For-of through proxy (P2)

Files: `vm.rs` (OwnKeys/IterValues instruction handlers), `builtins.rs`.

- The `OwnKeys`/`IterValues` VM handlers must call the proxy's `ownKeys`/`get` traps when the source is a proxy, rather than reading `JsObject.properties` directly.
- Alternatively, route `for (k in proxy)` through `Reflect.ownKeys` + `Reflect.get`.

### 3.7 Receiver identity in [[Set]] (P1)

Files: `builtins.rs` (proxy_set_value, ordinary_set_with_receiver).

- `proxy_set_value` already receives `receiver`; the no-trap path calls `ordinary_set_with_receiver` (`builtins.rs:5151`). Verify `ordinary_set_with_receiver` propagates the receiver to accessor setters (blocked on 3.4) and to `set_property_checked`.

---

## 4. Dependencies Already Satisfied (do not re-survey)

- **Symbol primitives** (REQ-BAOJS-002 §20.4): `JsSymbol`, `well_known_iterator`, `well_known_to_string_tag`, `well_known_async_iterator`. Landed.
- **Iteration protocol** (REQ-BAOJS-002 §7.4): `GetIterator`/`IteratorNext`/`IteratorClose`/`GetAsyncIterator` instructions. Landed.
- **WeakRef / WeakMap / WeakSet**: implemented with GC tracing. Landed.
- **GC v1** (generational tracing): `gc.rs` traces Proxy target/handler. Landed.
- **Realm intrinsics**: `object_prototype`, `function_prototype`, `realm_object_prototype()`. Landed.
- **`call_sync` / `construct` / `invoke`**: exist and handle user + native functions. Extension point for proxy.
- **`to_property_descriptor` / `FromPropertyDescriptor`**: exist for data descriptors. Extension point for accessors.

---

## 5. Open Questions (13)

1. **Proxy wrapping a function — realm of the wrapper.** When `new Proxy(fn, handler)` is called, the resulting proxy is a `Value::Object` with `CollectionSlot::Proxy`. Should `proxy.type_of()` return `"function"` (mirroring target) or `"object"`? Spec: `typeof` of a Proxy whose target is callable returns `"function"` (§12.5.5 TypeOf for proxy). The engine's `type_of()` for `Value::Object` returns `"object"`. Need a proxy-aware `type_of`.

2. **Invariant check timing for `[[Get]]`.** §9.5.8 steps 10-12 check the target descriptor *after* the trap returns. The current `proxy_get` (`builtins.rs:5093`) reads `target.borrow().get(key)` and attributes at trap-call time (before the trap runs) for the invariant — but reads them *after* `vm.call_sync` returns (line 5095+), which is correct. Confirm no stale borrow across the call. (Currently OK.)

3. **`get` trap receiver argument.** §9.5.8 passes `Receiver` (the original receiver, possibly a derived proxy) as the third argument. `proxy_get` passes `receiver.clone()` (`builtins.rs:5090`). Correct. But when invoked via the VM `GetProp` path, the receiver is the proxy itself (or the original object for inherited access) — need to thread the receiver through `value_get_property` → `proxy_get`.

4. **`set` trap and receiver.** §9.5.9 step 11: if `targetDesc` is an accessor and receiver ≠ target, invoke the setter with receiver. Blocked on accessor support (3.4). Until then, the no-trap path `ordinary_set_with_receiver` must at minimum write to `receiver` if it owns the property.

5. **`has` trap invariants.** §9.5.7: if target has a non-configurable own property `P`, the `has` trap must return `true`; if target is non-extensible and owns `P`, same. Current `proxy_has` returns the trap result verbatim. Needs the guard block (mirror `proxy_delete`).

6. **`ownKeys` and Symbol keys.** §9.5.11 step 9 allows Symbol keys in the trap result (they are property keys). The current filter rejects non-`String` (`builtins.rs:4238-4244`). Need to accept `Value::Symbol` and convert to `PropertyKey::Symbol`.

7. **`ownKeys` insertion order.** §9.5.11 step 12 requires array indices ascending, then string keys in insertion order, then symbol keys in insertion order. The current `proxy_own_keys` returns the trap result order verbatim (spec-correct for the trap result), but the no-trap path (`own_string_keys` at `builtins.rs:4216`) returns indices then names in `HashMap` iteration order — non-deterministic. Needs `BTreeMap`/ordered collection.

8. **`getOwnPropertyDescriptor` and accessor descriptors.** §9.5.5 step 14 `ToPropertyDescriptor` accepts accessor descriptors. Current `to_property_descriptor` only parses data fields. Blocked on 3.4.

9. **`construct` trap and `newTarget`.** §9.5.13 passes `newTarget` as the third argument. The current `reflect_construct` (`builtins.rs:4346`) accepts an optional `newTarget` argument. `proxy_construct` must forward it. Also, the proxy's `[[Construct]]` must create the instance from `target.prototype` (or `newTarget.prototype`), not the proxy's (proxy has no `prototype`).

10. **`apply` trap and `thisArg`.** §9.5.12 passes `thisArgument` and `argumentsList`. The current `reflect_apply` (`builtins.rs:4331`) passes `this` and args. `proxy_apply` must forward and allow the trap to override the receiver.

11. **Revoker invocation with wrong receiver.** §26.2.2.1.1 step 1: if `this` is not the revoker's result object, throw TypeError. Current `proxy_revoke` silently returns `undefined` (`builtins.rs:3865`). Should throw.

12. **Proxy as `instanceof` RHS.** §12.10.4 `instanceof` calls `GetPrototypeOf`/`HasInstance`. For a proxy target that is a function, `HasInstance` must invoke the proxy's `getPrototypeOf` trap. Current `instance_of` (`vm.rs:3364`) reads `ctor.prototype` via `function.properties` — fails for proxy (not a `Value::Function`). Needs proxy-aware `get_prototype` + `get` trap dispatch.

13. **Interaction with `to_primitive` / `to_string` / `to_number`.** These call `value.get_property("valueOf"/"toString")`. For a proxy, the `get` trap must fire. With the fail-closed `Value::get_property` arm (`value.rs:840`), any proxy with a `get` trap makes `ToPrimitive` throw `Unsupported`. Either (a) make `get_property` VM-aware, or (b) route `to_primitive` through a trap-aware path. Recommend (a) as part of 3.3.

---

## 4. Priority Summary

| Priority | Gap | Files | Est. lines |
|----------|-----|-------|------------|
| P0 | `[[Call]]`/`[[Construct]]` traps + proxy-as-callable | vm.rs, value.rs, builtins.rs | ~500 |
| P0 | Unified trap dispatch in VM property access | vm.rs, value.rs, builtins.rs | ~250 |
| P1 | `delete` operator (language level) | bytecode, parser, compiler, vm | ~120 |
| P1 | `has` trap invariants | builtins.rs | ~30 |
| P1 | `ownKeys` Symbol keys + insertion order | builtins.rs, object.rs | ~60 |
| P1 | Receiver identity in `[[Set]]` | builtins.rs | ~40 |
| P1 | Revoker wrong-receiver throws | builtins.rs | ~5 |
| P2 | Accessor descriptors (engine-wide) | object.rs, builtins.rs, value.rs | ~400 |
| P2 | For-of through proxy traps | vm.rs, builtins.rs | ~80 |
| P2 | `instanceof` proxy RHS | vm.rs, value.rs | ~40 |
| P2 | `type_of` proxy callable | value.rs | ~10 |
| P3 | `getOwnPropertyDescriptor` invariant completeness | builtins.rs | ~20 |

---

## 5. File Change Index (for future implementer)

| File | Change |
|------|--------|
| `crates/interpreter/src/object.rs` | `ProxyObject` already sufficient; add Symbol-key collection to `own_string_keys` (rename to `own_keys`); accessor fields in `PropertyAttributes` (P2) |
| `crates/interpreter/src/value.rs` | `is_callable`/`is_constructor` proxy-aware; `get_property`/`set_property` trap dispatch or VM-aware split; `type_of` proxy callable |
| `crates/interpreter/src/vm.rs` | `invoke`/`construct`/`call_sync` proxy arms; `GetProp`/`SetProp`/`GetElem`/`SetElem`/`HasProperty` trap routing; delete operator instruction; `instance_of` proxy RHS; `OwnKeys`/`IterValues` proxy trap routing |
| `crates/interpreter/src/builtins.rs` | `proxy_apply`, `proxy_construct`; fix `proxy_has` invariants; `proxy_own_keys` Symbol support; `proxy_revoke` throw on wrong receiver; install wiring (already installed) |
| `crates/bytecode/src/lib.rs` | `DeleteProp`/`DeleteElem` instruction variants + encode/decode |
| `crates/interpreter/src/parser/parser.rs` | `delete` unary expression parsing |
| `crates/interpreter/src/compiler/expr.rs` | lower `delete` to new instruction |
| `crates/interpreter/src/gc.rs` | already traces proxy (no change needed) |
| `crates/interpreter/src/builtins.rs` tests | add apply/construct/delete/has-invariant/ownkeys-symbol tests |

---

## 6. Verification notes

- All line numbers verified via `search_code` (LSP) symbol profiles and direct `Read` of the cited ranges.
- No `cargo build`/`cargo test`/`cargo clippy` was run (research-only task).
- The report is the sole write artifact; no `crates/` source was modified.

---

## 7. Conclusion

REQ-BAOJS-006 ("Proxy/Reflect per ECMA-262 full ES2020, no grading") is **partially implemented**: 11 of 13 traps have native implementations with most invariants, and all 13 Reflect methods exist. The two blocking gaps are (a) `[[Call]]`/`[[Construct]]` are entirely missing, making function-target proxies unusable, and (b) the VM property-access pipeline does not dispatch through the trap-aware `proxy_get`/`proxy_set_value`, so `proxy.x` (as opposed to `Reflect.get(proxy, "x")`) hits a fail-closed `Unsupported` error whenever a `get` trap is present. Secondary gaps: no `delete` operator at the language level, `has` trap invariants unenforced, `ownKeys` excludes Symbol keys and has non-deterministic no-trap ordering, accessor descriptors unmodelled engine-wide, and several minor invariant-completeness items. Recommended implementation order: P0 (call/construct + unified dispatch) → P1 (delete operator, has invariants, ownKeys symbols, receiver identity, revoker throw) → P2 (accessors, for-of, instanceof, type_of) → P3.
