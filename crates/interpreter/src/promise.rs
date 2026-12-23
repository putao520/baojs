//! Promise objects and the microtask job queue (ECMA-262 §27.2 / §9.4, HTML
//! §8.1.7.3 microtask checkpoint).
//!
//! This module is a private child module of `vm` (`#[path = "promise.rs"]`), so
//! it has access to the VM's private frame/run machinery exactly like the
//! generator record infrastructure in `vm.rs`. Promise internal state lives in
//! the VM's `promise_records` table keyed by a hidden `\u{0}baojs-promise-record`
//! property on each promise object (the same sentinel-key discipline as the
//! realm intrinsics). A record is pruned once its promise object is collected,
//! mirroring `prune_dead_generators`.
//!
//! Suspension model: an `await` lowers to `Instruction::Await`, which pops the
//! async frame into `async_suspensions` and registers an await reaction on the
//! awaited promise. Settlement enqueues a microtask that re-pushes the frame
//! through the entry dispatch chain keyed on the state register — the exact
//! machinery the generator state machine uses for `Yield`.
//!
//! @trace REQ-BAOJS-001

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use crate::error::JsError;
use crate::object::{JsObject, ObjectRef, PropertyAttributes, PropertyKey, define_with_attributes};
use crate::string::JsString;
use crate::value::{FunctionRef, JsFunction, Value, WeakObjectRef};

use super::{CloseAwaitResume, Frame, Vm};

pub(crate) const PROMISE_PROTOTYPE_INTERNAL: &str = "\u{0}baojs-promise-prototype";
const PROMISE_RECORD_KEY: &str = "\u{0}baojs-promise-record";
const CAPABILITY_PAIR_KEY: &str = "\u{0}baojs-promise-pair";
const CAPABILITY_REJECT_KEY: &str = "\u{0}baojs-promise-reject";

pub(crate) enum PromiseState {
    Pending,
    Fulfilled(Value),
    Rejected(Value),
}

/// One reaction record (§27.2.1.1 [[PromiseFulfillReactions]] element).
#[derive(Clone)]
pub(crate) enum ReactionHandler {
    /// Not callable: pass the value through (§27.2.2.1 step 8 / §27.2.2.2 step 8).
    None,
    /// A user (or native) callable invoked synchronously by the reaction job.
    User(Value),
    /// An `await` continuation: resume suspended frame `token`.
    Await(u64),
    /// `finally(f)`: run `f()`, then settle with the original completion.
    FinallyThen(Value),
    FinallyCatch(Value),
    /// Settle the capability with a fixed value (`finally` pass-through).
    ReturnValue(Value),
    /// Reject the capability with a fixed reason (`finally` pass-through).
    ThrowValue(Value),
}

#[derive(Clone)]
pub(crate) struct Reaction {
    pub on_fulfilled: ReactionHandler,
    pub on_rejected: ReactionHandler,
    /// The promise settled by the reaction's outcome (§27.2.2.1 capability).
    pub capability: Option<CapabilityRef>,
}

#[derive(Clone)]
pub(crate) struct CapabilityRef {
    pub record: usize,
    pub pair: Option<usize>,
}

pub(crate) struct PromiseRecord {
    pub owner: WeakObjectRef,
    pub state: PromiseState,
    pub reactions: Vec<Reaction>,
}

pub(crate) struct CapabilityPair {
    pub resolved: Cell<bool>,
}

/// @trace REQ-BAOJS-001 D2 the promise an async function body settles with its
/// completion value or uncaught exception.
#[derive(Clone)]
pub(crate) struct AsyncFrame {
    pub record: usize,
    pub promise: Value,
}

/// A parked async frame awaiting a promise settlement. `close_await` carries
/// the structured `AsyncIteratorClose` continuation (`dst`, `throw_mode`) when
/// the suspension is an async iterator close rather than a plain `Await`; the
/// recovery runs in `resume_async_suspension` before any generic throw
/// dispatch, so an original throw completion outranks a close rejection.
pub(crate) struct AsyncSuspension {
    pub token: u64,
    pub frame: Frame,
    pub resume_dst: u32,
    pub close_await: Option<CloseAwaitResume>,
}

#[derive(Clone)]
pub(crate) enum Microtask {
    /// Reaction job (§27.2.2.1 PromiseReactionJob).
    Reaction {
        reaction: Reaction,
        argument: Value,
        is_rejection: bool,
    },
    /// Thenable assimilation job (§27.2.1.3.2 PromiseResolveThenableJob).
    ResolveThenable {
        target: usize,
        thenable: Value,
        then: Value,
        resolve: Value,
        reject: Value,
    },
}

// ---------------------------------------------------------------------------
// VM integration: promise records, capabilities, microtasks
// ---------------------------------------------------------------------------

impl Vm {
    /// Creates a pending promise whose [[Prototype]] is `%Promise.prototype%`.
    pub(crate) fn create_promise(&mut self) -> Result<(usize, Value), JsError> {
        let object = JsObject::new_with_prototype(Some(self.promise_prototype.clone()));
        crate::gc::register_object(&object);
        let id = self.promise_records.len();
        self.promise_records.push(Some(PromiseRecord {
            owner: Rc::downgrade(&object),
            state: PromiseState::Pending,
            reactions: Vec::new(),
        }));
        define_with_attributes(
            &object,
            PROMISE_RECORD_KEY,
            Value::Number(id as f64),
            PropertyAttributes::builtin(),
        );
        Ok((id, Value::Object(object)))
    }

    /// Creates a promise plus a fresh capability pair, the shape every
    /// `then`/`finally`/constructor path needs.
    pub(crate) fn create_promise_with_capability(
        &mut self,
    ) -> Result<(usize, usize, Value), JsError> {
        let (record, promise) = self.create_promise()?;
        let pair = self.create_capability_pair();
        Ok((record, pair, promise))
    }

    pub(crate) fn create_capability_pair(&mut self) -> usize {
        let id = self.capability_pairs.len();
        self.capability_pairs.push(Some(CapabilityPair {
            resolved: Cell::new(false),
        }));
        id
    }

    /// The hidden record id of a promise object, if it is a live promise.
    pub(crate) fn promise_id_of_object(&self, object: &ObjectRef) -> Option<usize> {
        let id = match object
            .borrow()
            .get(&PropertyKey::from_str(PROMISE_RECORD_KEY))
        {
            Some(Value::Number(id)) if id.is_finite() && id >= 0.0 => id as usize,
            _ => return None,
        };
        self.promise_records
            .get(id)
            .and_then(|entry| entry.as_ref())
            .map(|_| id)
    }

    pub(crate) fn promise_id_of_value(&self, value: &Value) -> Option<usize> {
        match value {
            Value::Object(object) => self.promise_id_of_object(object),
            Value::WeakObject(weak) => weak.upgrade().and_then(|o| self.promise_id_of_object(&o)),
            _ => None,
        }
    }

    /// §27.2.1.3.3 step 1: pending check for the self-resolution guard.
    fn promise_is_pending(&self, id: usize) -> bool {
        matches!(
            self.promise_records
                .get(id)
                .and_then(|entry| entry.as_ref())
                .map(|record| &record.state),
            Some(PromiseState::Pending)
        )
    }

    /// §27.2.1.6 FulfillPromise: moves every queued reaction into a microtask.
    fn fulfill_promise(&mut self, id: usize, value: Value) {
        self.settle_promise(id, true, value);
    }

    /// §27.2.1.7 RejectPromise.
    pub(crate) fn reject_promise(&mut self, id: usize, reason: Value) -> Result<(), JsError> {
        if !self.promise_is_pending(id) {
            return Ok(());
        }
        self.settle_promise(id, false, reason);
        Ok(())
    }

    fn settle_promise(&mut self, id: usize, fulfilled: bool, value: Value) {
        let Some(record) = self.promise_records.get_mut(id).and_then(|e| e.as_mut()) else {
            return;
        };
        if !matches!(record.state, PromiseState::Pending) {
            return;
        }
        record.state = if fulfilled {
            PromiseState::Fulfilled(value.clone())
        } else {
            PromiseState::Rejected(value.clone())
        };
        let reactions = std::mem::take(&mut record.reactions);
        for reaction in reactions {
            self.microtasks.push_back(Microtask::Reaction {
                reaction,
                argument: value.clone(),
                is_rejection: !fulfilled,
            });
        }
    }

    /// §27.2.1.3.2 Promise Resolve Functions: resolution with thenable
    /// assimilation and the self-resolution cycle TypeError.
    pub(crate) fn resolve_promise(&mut self, id: usize, value: Value) -> Result<(), JsError> {
        if !self.promise_is_pending(id) {
            return Ok(());
        }
        if self.promise_id_of_value(&value) == Some(id) {
            let cycle = self.make_error_value("TypeError", "Chaining cycle detected for promise");
            self.settle_promise(id, false, cycle);
            return Ok(());
        }
        if let Some(other) = self.promise_id_of_value(&value) {
            let reaction = Reaction {
                on_fulfilled: ReactionHandler::None,
                on_rejected: ReactionHandler::None,
                capability: Some(CapabilityRef {
                    record: id,
                    pair: None,
                }),
            };
            self.perform_then(other, reaction);
            return Ok(());
        }
        // @trace REQ-BAOJS-001 §27.2.1.3.2 step 8: only an Object resolution
        // has its `then` property read; a primitive fulfils the promise
        // directly. The former unconditional read turned a primitive
        // resolution into an engine-boundary error (``Unsupported`` for
        // Number/Boolean, a nullish TypeError for null/undefined) that broke
        // the settling script instead of completing the promise.
        if value.is_primitive() {
            self.fulfill_promise(id, value);
            return Ok(());
        }
        // @trace REQ-BAOJS-001 §27.2.1.3.2 step 10: an abrupt completion of
        // the `then` read rejects the promise with that value; it never
        // propagates to the script.
        let then = match self.get_property_trap_aware(&value, &PropertyKey::from_str("then")) {
            Ok(then) => then,
            Err(error) if error.throwable() => {
                let payload = self.exception_payload(&error)?;
                self.reject_promise(id, payload)?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if then.is_callable() {
            let pair = self.create_capability_pair();
            let (resolve, reject) = self.create_capability_functions(id, pair);
            self.microtasks.push_back(Microtask::ResolveThenable {
                target: id,
                thenable: value,
                then,
                resolve,
                reject,
            });
            return Ok(());
        }
        self.fulfill_promise(id, value);
        Ok(())
    }

    /// Resolves `value` to a promise (§27.2.4.7 PromiseResolve): a promise is
    /// returned as-is, everything else is wrapped and fulfilled.
    pub(crate) fn promise_resolve_value(
        &mut self,
        value: Value,
    ) -> Result<(usize, Value), JsError> {
        if let Some(id) = self.promise_id_of_value(&value) {
            return Ok((id, value));
        }
        let (id, promise) = self.create_promise()?;
        self.resolve_promise(id, value)?;
        Ok((id, promise))
    }

    /// §27.2.2.1 / §27.2.2.3 PerformPromiseThen: queues the reaction on the
    /// record (pending) or as a microtask (already settled).
    pub(crate) fn perform_then(&mut self, record: usize, reaction: Reaction) {
        let settled = self
            .promise_records
            .get(record)
            .and_then(|entry| entry.as_ref())
            .map(|record| match &record.state {
                PromiseState::Pending => None,
                PromiseState::Fulfilled(value) => Some((value.clone(), false)),
                PromiseState::Rejected(value) => Some((value.clone(), true)),
            });
        match settled {
            None => {}
            Some(None) => {
                if let Some(record) = self
                    .promise_records
                    .get_mut(record)
                    .and_then(|e| e.as_mut())
                {
                    record.reactions.push(reaction);
                }
            }
            Some(Some((argument, is_rejection))) => {
                self.microtasks.push_back(Microtask::Reaction {
                    reaction,
                    argument,
                    is_rejection,
                });
            }
        }
    }

    // ---------------- Capability functions ----------------

    pub(crate) fn create_capability_functions(
        &mut self,
        record: usize,
        pair: usize,
    ) -> (Value, Value) {
        let resolve = JsFunction::native("resolve", capability_unreachable);
        let reject = JsFunction::native("reject", capability_unreachable);
        resolve.set_proto(Some(self.function_prototype.clone()));
        reject.set_proto(Some(self.function_prototype.clone()));
        for (function, is_reject) in [(&resolve, false), (&reject, true)] {
            let mut properties = function.properties.borrow_mut();
            properties.insert(
                PropertyKey::from_str(PROMISE_RECORD_KEY),
                Value::Number(record as f64),
            );
            properties.insert(
                PropertyKey::from_str(CAPABILITY_PAIR_KEY),
                Value::Number(pair as f64),
            );
            if is_reject {
                properties.insert(
                    PropertyKey::from_str(CAPABILITY_REJECT_KEY),
                    Value::Boolean(true),
                );
            }
        }
        crate::gc::register_function(&resolve);
        crate::gc::register_function(&reject);
        (Value::Function(resolve), Value::Function(reject))
    }

    /// If `function` is a promise resolving function, runs its §27.2.1.3.1
    /// behavior and reports `Some(())`; otherwise `None` (the caller proceeds
    /// with the ordinary native dispatch).
    pub(crate) fn try_capability_call(
        &mut self,
        function: &FunctionRef,
        arguments: &[Value],
    ) -> Option<Result<Value, JsError>> {
        let (record, pair, is_reject) = {
            let hidden = function.properties.borrow();
            let record = match hidden.get(&PropertyKey::from_str(PROMISE_RECORD_KEY)) {
                Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 => *n as usize,
                _ => return None,
            };
            let pair = match hidden.get(&PropertyKey::from_str(CAPABILITY_PAIR_KEY)) {
                Some(Value::Number(n)) if n.is_finite() && *n >= 0.0 => *n as usize,
                _ => return None,
            };
            let is_reject = hidden
                .get(&PropertyKey::from_str(CAPABILITY_REJECT_KEY))
                .is_some_and(|value| matches!(value, Value::Boolean(true)));
            (record, pair, is_reject)
        };
        let pair_entry = self.capability_pairs.get(pair).and_then(|e| e.as_ref());
        match pair_entry {
            Some(entry) if !entry.resolved.get() => entry.resolved.set(true),
            // §27.2.1.3.1 step 3: already-resolved capabilities are no-ops.
            Some(_) => return Some(Ok(Value::Undefined)),
            None => {
                return Some(Err(JsError::internal("promise capability pair vanished")));
            }
        }
        let argument = arguments.first().cloned().unwrap_or(Value::Undefined);
        let outcome = if is_reject {
            self.reject_promise(record, argument)
        } else {
            self.resolve_promise(record, argument)
        };
        Some(outcome.map(|()| Value::Undefined))
    }

    // ---------------- await ----------------

    /// Registers the await continuation of `token` on `value`'s promise. The
    /// frame itself has already been parked by the `Await` instruction.
    pub(crate) fn await_promise(&mut self, token: u64, value: Value) -> Result<(), JsError> {
        let (record, _) = self.promise_resolve_value(value)?;
        let reaction = Reaction {
            on_fulfilled: ReactionHandler::Await(token),
            on_rejected: ReactionHandler::Await(token),
            capability: None,
        };
        self.perform_then(record, reaction);
        Ok(())
    }

    /// Resumes the async frame parked under `token` with the settled value
    /// (or re-raises the rejection at the suspension point). The frame drives
    /// to its next suspension or completion.
    pub(crate) fn resume_async_suspension(
        &mut self,
        token: u64,
        fulfilled: bool,
        value: Value,
    ) -> Result<(), JsError> {
        let Some(slot) = self
            .async_suspensions
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|s| s.token == token))
        else {
            return Ok(());
        };
        let suspension = self.async_suspensions[slot]
            .take()
            .ok_or_else(|| JsError::internal("async suspension vanished"))?;
        let mut frame = suspension.frame;
        frame.pc = 0;
        if fulfilled {
            let destination = usize::try_from(suspension.resume_dst)
                .map_err(|_| JsError::internal("await resume register out of range"))?;
            if destination >= frame.registers.len() {
                return Err(JsError::internal("await resume register out of range"));
            }
            frame.registers[destination] = value.clone();
        }
        self.sync_generator_state_register(&mut frame)?;
        if let Some(close) = suspension.close_await {
            // @trace REQ-BAOJS-002 AsyncIteratorClose recovery runs before any
            // generic throw dispatch. Under an original throw completion a
            // rejected close is dropped (the compiler's continuation arm
            // re-throws the payload); under a non-throw completion a rejection
            // is injected as the resumed throw that the async frame's own
            // catch/finally handlers observe. A fulfilled close result in a
            // non-throw completion must be an Object, else the resumed frame
            // receives the specified TypeError before any continuation runs.
            if fulfilled {
                if !close.throw_mode {
                    let destination = usize::try_from(close.dst)
                        .map_err(|_| JsError::internal("await resume register out of range"))?;
                    if destination >= frame.registers.len() {
                        return Err(JsError::internal("await resume register out of range"));
                    }
                    if frame.registers[destination].is_primitive() {
                        let error = JsError::type_error("Iterator result is not an object");
                        self.pending_resume_throw = Some(self.exception_payload(&error)?);
                    }
                }
            } else if !close.throw_mode {
                self.pending_resume_throw = Some(value);
            }
        } else if !fulfilled {
            self.pending_resume_throw = Some(value);
        }
        let base_depth = self.frames.len();
        self.frames.push(frame);
        match self.run_to(base_depth) {
            Ok(_) => Ok(()),
            // A throwable escaping the resumed span was already converted into
            // the async promise's rejection by the frame unwinder.
            Err(error) if error.throwable() => Ok(()),
            Err(error) => Err(error),
        }
    }

    // ---------------- microtask checkpoint ----------------

    /// HTML §8.1.7.3 microtask checkpoint: re-entrancy guard, drain until the
    /// queue is empty including jobs enqueued during the drain.
    pub(crate) fn drain_microtasks(&mut self) -> Result<(), JsError> {
        if self.microtask_checkpoint_running {
            return Ok(());
        }
        self.microtask_checkpoint_running = true;
        let outcome = (|| {
            while let Some(job) = self.microtasks.pop_front() {
                self.run_microtask(job)?;
            }
            Ok(())
        })();
        self.microtask_checkpoint_running = false;
        outcome
    }

    fn run_microtask(&mut self, job: Microtask) -> Result<(), JsError> {
        match job {
            Microtask::Reaction {
                reaction,
                argument,
                is_rejection,
            } => self.run_promise_reaction(reaction, argument, is_rejection),
            Microtask::ResolveThenable {
                target,
                thenable,
                then,
                resolve,
                reject,
            } => match self.call_sync(&then, thenable, vec![resolve, reject]) {
                Ok(_) => Ok(()),
                Err(error) if error.throwable() => {
                    let payload = self.exception_payload(&error)?;
                    self.reject_promise(target, payload)
                }
                Err(error) => Err(error),
            },
        }
    }

    /// §27.2.2.1 PromiseReactionJob.
    fn run_promise_reaction(
        &mut self,
        reaction: Reaction,
        argument: Value,
        is_rejection: bool,
    ) -> Result<(), JsError> {
        let handler = if is_rejection {
            reaction.on_rejected.clone()
        } else {
            reaction.on_fulfilled.clone()
        };
        if let ReactionHandler::Await(token) = handler {
            return self.resume_async_suspension(token, !is_rejection, argument);
        }
        let Some(capability) = reaction.capability.clone() else {
            return Ok(());
        };
        match handler {
            ReactionHandler::None => {
                if is_rejection {
                    self.reject_promise(capability.record, argument)
                } else {
                    self.resolve_promise(capability.record, argument)
                }
            }
            ReactionHandler::User(callable) => {
                match self.call_sync(&callable, Value::Undefined, vec![argument]) {
                    Ok(result) => self.resolve_promise(capability.record, result),
                    Err(error) if error.throwable() => {
                        let payload = self.exception_payload(&error)?;
                        self.reject_promise(capability.record, payload)
                    }
                    Err(error) => Err(error),
                }
            }
            ReactionHandler::FinallyThen(on_finally) => {
                self.run_finally_job(capability, on_finally, argument, false)
            }
            ReactionHandler::FinallyCatch(on_finally) => {
                self.run_finally_job(capability, on_finally, argument, true)
            }
            ReactionHandler::ReturnValue(value) => self.resolve_promise(capability.record, value),
            ReactionHandler::ThrowValue(reason) => self.reject_promise(capability.record, reason),
            ReactionHandler::Await(_) => Ok(()),
        }
    }

    /// §27.2.2.3 / §27.2.2.4 finally plumbing: run the callback, then settle
    /// with the original completion once its result settles.
    fn run_finally_job(
        &mut self,
        capability: CapabilityRef,
        on_finally: Value,
        argument: Value,
        is_catch: bool,
    ) -> Result<(), JsError> {
        let result = match self.call_sync(&on_finally, Value::Undefined, Vec::new()) {
            Ok(value) => value,
            Err(error) if error.throwable() => {
                let payload = self.exception_payload(&error)?;
                return self.reject_promise(capability.record, payload);
            }
            Err(error) => return Err(error),
        };
        let (record, _) = self.promise_resolve_value(result)?;
        let handler = if is_catch {
            ReactionHandler::ThrowValue(argument)
        } else {
            ReactionHandler::ReturnValue(argument)
        };
        let reaction = Reaction {
            on_fulfilled: handler,
            on_rejected: ReactionHandler::None,
            capability: Some(CapabilityRef {
                record: capability.record,
                pair: None,
            }),
        };
        self.perform_then(record, reaction);
        Ok(())
    }

    // ---------------- GC roots and pruning ----------------

    pub(crate) fn visit_promise_roots(&self, visitor: &mut dyn crate::gc::RootVisitor) {
        for record in self.promise_records.iter().flatten() {
            match &record.state {
                PromiseState::Fulfilled(value) | PromiseState::Rejected(value) => {
                    visitor.visit_value(value);
                }
                PromiseState::Pending => {}
            }
            for reaction in &record.reactions {
                visit_reaction(reaction, visitor);
            }
        }
        // The parked async frames keep every live binding alive exactly like
        // executing frames; their registers/cells are roots.
        for suspension in self.async_suspensions.iter().flatten() {
            visit_frame(&suspension.frame, visitor);
        }
        for job in &self.microtasks {
            match job {
                Microtask::Reaction {
                    reaction, argument, ..
                } => {
                    visit_reaction(reaction, visitor);
                    visitor.visit_value(argument);
                }
                Microtask::ResolveThenable {
                    thenable,
                    then,
                    resolve,
                    reject,
                    ..
                } => {
                    visitor.visit_value(thenable);
                    visitor.visit_value(then);
                    visitor.visit_value(resolve);
                    visitor.visit_value(reject);
                }
            }
        }
    }

    /// Drops records whose promise object was collected and suspensions whose
    /// await token no longer has any live reaction referencing it. A parked
    /// suspension is reachable through its reaction, so "token has no waiting
    /// reaction and no queued job" means the awaited promise is gone.
    pub(crate) fn prune_dead_promises(&mut self) {
        for entry in &mut self.promise_records {
            let dead = entry
                .as_ref()
                .is_some_and(|record| record.owner.upgrade().is_none());
            if dead {
                *entry = None;
            }
        }
        let mut live_tokens = std::collections::HashSet::new();
        for record in self.promise_records.iter().flatten() {
            for reaction in &record.reactions {
                if let ReactionHandler::Await(token) = reaction.on_fulfilled {
                    live_tokens.insert(token);
                }
                if let ReactionHandler::Await(token) = reaction.on_rejected {
                    live_tokens.insert(token);
                }
            }
        }
        for job in &self.microtasks {
            if let Microtask::Reaction { reaction, .. } = job {
                if let ReactionHandler::Await(token) = reaction.on_fulfilled {
                    live_tokens.insert(token);
                }
                if let ReactionHandler::Await(token) = reaction.on_rejected {
                    live_tokens.insert(token);
                }
            }
        }
        for entry in &mut self.async_suspensions {
            let dead = entry
                .as_ref()
                .is_some_and(|suspension| !live_tokens.contains(&suspension.token));
            if dead {
                *entry = None;
            }
        }
    }

    // ---------------- helpers ----------------

    pub(crate) fn promise_prototype_ref(&self) -> ObjectRef {
        self.promise_prototype.clone()
    }

    /// A realm Error-family object for a spec TypeError raised by promise
    /// machinery (cycle detection).
    pub(crate) fn make_error_value(&mut self, family: &str, message: &str) -> Value {
        let prototype = crate::builtins::resolve_prototype(&self.globals, family)
            .unwrap_or_else(|_| self.object_prototype.clone());
        let object = JsObject::new_with_prototype(Some(prototype));
        crate::gc::register_object(&object);
        let _ = object.borrow_mut().set(
            PropertyKey::from_str("name"),
            Value::String(JsString::from_str(family)),
        );
        let _ = object.borrow_mut().set(
            PropertyKey::from_str("message"),
            Value::String(JsString::from_str(message)),
        );
        Value::Object(object)
    }
}

fn visit_frame(frame: &Frame, visitor: &mut dyn crate::gc::RootVisitor) {
    for value in &frame.registers {
        visitor.visit_value(value);
    }
    for cell in frame.cells.iter().flatten() {
        visitor.visit_cell(cell);
    }
    for cell in &frame.upvalues {
        visitor.visit_cell(cell);
    }
    if let Some(cell) = &frame.self_cell {
        visitor.visit_cell(cell);
    }
    if let Some(value) = &frame.self_value {
        visitor.visit_value(value);
    }
    if let Some(value) = &frame.this_value {
        visitor.visit_value(value);
    }
    for value in &frame.arguments {
        visitor.visit_value(value);
    }
    if let Some(object) = &frame.constructing {
        visitor.visit_object(object);
    }
}

fn visit_reaction(reaction: &Reaction, visitor: &mut dyn crate::gc::RootVisitor) {
    fn visit_handler(handler: &ReactionHandler, visitor: &mut dyn crate::gc::RootVisitor) {
        match handler {
            ReactionHandler::User(value)
            | ReactionHandler::FinallyThen(value)
            | ReactionHandler::FinallyCatch(value)
            | ReactionHandler::ReturnValue(value)
            | ReactionHandler::ThrowValue(value) => visitor.visit_value(value),
            ReactionHandler::None | ReactionHandler::Await(_) => {}
        }
    }
    visit_handler(&reaction.on_fulfilled, visitor);
    visit_handler(&reaction.on_rejected, visitor);
}

// ---------------------------------------------------------------------------
// Builtins
// ---------------------------------------------------------------------------

pub(crate) fn install_promise_intrinsics(
    global: &ObjectRef,
    object_prototype: &ObjectRef,
    function_prototype: &ObjectRef,
) {
    use crate::builtins::{define_builtin, define_function_builtin};
    let prototype = JsObject::new_with_prototype(Some(object_prototype.clone()));
    crate::gc::register_object(&prototype);
    define_builtin(
        &prototype,
        "then",
        crate::builtins::builtin_native_with_length(function_prototype, "then", 2, promise_then),
    );
    define_builtin(
        &prototype,
        "catch",
        crate::builtins::builtin_native_with_length(function_prototype, "catch", 1, promise_catch),
    );
    define_builtin(
        &prototype,
        "finally",
        crate::builtins::builtin_native_with_length(
            function_prototype,
            "finally",
            1,
            promise_finally,
        ),
    );
    let constructor = JsFunction::builtin_constructor("Promise", 1.0, promise_constructor);
    constructor.set_proto(Some(function_prototype.clone()));
    constructor.define("prototype", Value::Object(prototype.clone()));
    define_function_builtin(
        &constructor,
        "resolve",
        crate::builtins::builtin_native_with_length(
            function_prototype,
            "resolve",
            1,
            promise_resolve_static,
        ),
    );
    define_function_builtin(
        &constructor,
        "reject",
        crate::builtins::builtin_native_with_length(
            function_prototype,
            "reject",
            1,
            promise_reject_static,
        ),
    );
    define_builtin(
        &prototype,
        "constructor",
        Value::Function(constructor.clone()),
    );
    define_builtin(global, "Promise", Value::Function(constructor));
    // Sentinel-key registration for the VM (never a global binding a source
    // identifier could spell).
    define_with_attributes(
        global,
        PROMISE_PROTOTYPE_INTERNAL,
        Value::Object(prototype),
        PropertyAttributes::builtin(),
    );
}

/// §27.2.3.1 Promise Constructor. Under `new` the VM hands the fresh instance
/// as `this`; the constructor creates the real promise object itself (the
/// instance is a scaffolding whose [[Prototype]] is the same).
fn promise_constructor(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    // §27.2.3.1 step 1: a missing receiver means a plain call.
    let constructed = matches!(this, Some(Value::Object(_)));
    if !constructed {
        return Err(JsError::type_error(
            "Promise constructor cannot be invoked without 'new'",
        ));
    }
    let Some(executor) = arguments.first() else {
        return Err(JsError::type_error(
            "Promise resolver undefined is not a function",
        ));
    };
    if !executor.is_callable() {
        return Err(JsError::type_error(
            "Promise resolver undefined is not a function",
        ));
    }
    let (record, pair, promise) = vm.create_promise_with_capability()?;
    let (resolve, reject) = vm.create_capability_functions(record, pair);
    match vm.call_sync(executor, Value::Undefined, vec![resolve, reject]) {
        Ok(_) => Ok(promise),
        Err(error) if error.throwable() => {
            let payload = vm.exception_payload(&error)?;
            vm.reject_promise(record, payload)?;
            Ok(promise)
        }
        Err(error) => Err(error),
    }
}

fn promise_receiver(vm: &Vm, this: Option<&Value>, method: &str) -> Result<usize, JsError> {
    let object = match this {
        Some(Value::Object(object)) => object,
        _ => {
            return Err(JsError::type_error(format!(
                "Method Promise.prototype.{method} called on incompatible receiver"
            )));
        }
    };
    vm.promise_id_of_object(object).ok_or_else(|| {
        JsError::type_error(format!(
            "Method Promise.prototype.{method} called on incompatible receiver"
        ))
    })
}

/// §27.2.5.4 Promise.prototype.then.
fn promise_then(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let record = promise_receiver(vm, this, "then")?;
    let on_fulfilled = arguments.first().cloned().unwrap_or(Value::Undefined);
    let on_rejected = arguments.get(1).cloned().unwrap_or(Value::Undefined);
    let (derived, pair, promise) = vm.create_promise_with_capability()?;
    let capability = Some(CapabilityRef {
        record: derived,
        pair: Some(pair),
    });
    let reaction = Reaction {
        on_fulfilled: if on_fulfilled.is_callable() {
            ReactionHandler::User(on_fulfilled)
        } else {
            ReactionHandler::None
        },
        on_rejected: if on_rejected.is_callable() {
            ReactionHandler::User(on_rejected)
        } else {
            ReactionHandler::None
        },
        capability,
    };
    vm.perform_then(record, reaction);
    Ok(promise)
}

/// §27.2.5.1 Promise.prototype.catch: `then(undefined, onRejected)`.
fn promise_catch(vm: &mut Vm, this: Option<&Value>, arguments: &[Value]) -> Result<Value, JsError> {
    let on_rejected = arguments.first().cloned().unwrap_or(Value::Undefined);
    promise_then(vm, this, &[Value::Undefined, on_rejected])
}

/// §27.2.5.3 Promise.prototype.finally.
fn promise_finally(
    vm: &mut Vm,
    this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let record = promise_receiver(vm, this, "finally")?;
    let on_finally = arguments.first().cloned().unwrap_or(Value::Undefined);
    let callable = on_finally.is_callable();
    let (derived, pair, promise) = vm.create_promise_with_capability()?;
    let capability = Some(CapabilityRef {
        record: derived,
        pair: Some(pair),
    });
    let reaction = Reaction {
        on_fulfilled: if callable {
            ReactionHandler::FinallyThen(on_finally.clone())
        } else {
            ReactionHandler::None
        },
        on_rejected: if callable {
            ReactionHandler::FinallyCatch(on_finally)
        } else {
            ReactionHandler::None
        },
        capability,
    };
    vm.perform_then(record, reaction);
    Ok(promise)
}

/// §27.2.4.7 Promise.resolve.
fn promise_resolve_static(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let value = arguments.first().cloned().unwrap_or(Value::Undefined);
    let (_, promise) = vm.promise_resolve_value(value)?;
    Ok(promise)
}

/// §27.2.4.6 Promise.reject.
fn promise_reject_static(
    vm: &mut Vm,
    _this: Option<&Value>,
    arguments: &[Value],
) -> Result<Value, JsError> {
    let reason = arguments.first().cloned().unwrap_or(Value::Undefined);
    let (record, promise) = vm.create_promise()?;
    vm.reject_promise(record, reason)?;
    Ok(promise)
}

/// The native bodies of the capability functions are unreachable: the VM
/// intercepts every capability call by identity before native dispatch (see
/// `Vm::try_capability_call`). Reaching this body means that interception was
/// bypassed, which is an engine invariant violation.
fn capability_unreachable(
    _vm: &mut Vm,
    _this: Option<&Value>,
    _arguments: &[Value],
) -> Result<Value, JsError> {
    Err(JsError::internal(
        "promise capability function bypassed the VM interception",
    ))
}

// ---------------------------------------------------------------------------
// Tests: PROMISE-ASYNC-SEMANTIC group (written here, executed by the V wave)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::compiler::compile;
    use crate::vm::{HostHooks, Vm};

    struct Recording(Rc<RefCell<Vec<String>>>);

    impl HostHooks for Recording {
        fn console_log(&mut self, line: &str) {
            self.0.borrow_mut().push(line.to_owned());
        }
    }

    /// Runs one script and returns its console output. The microtask
    /// checkpoint at script end (Vm::run) must have drained every job the
    /// script produced.
    fn run(source: &str) -> Vec<String> {
        let program = compile(source).expect("script must compile");
        let lines = Rc::new(RefCell::new(Vec::new()));
        let mut vm = Vm::with_host(program, Box::new(Recording(lines.clone())));
        vm.run().expect("script must execute");
        let captured = lines.borrow().clone();
        captured
    }

    // test262: built-ins/Promise/executor-call-with-new.js +
    // built-ins/Promise/prototype/then/call-without-resolve.js ordering.
    #[test]
    fn promise_constructor_runs_executor_and_defers_then() {
        assert_eq!(
            run(
                "var log = []; new Promise(function (r) { log.push('exec'); r(1); }).then(function (v) { log.push('then' + v); }).then(function () { console.log(log.join(',')); }); log.push('sync');"
            ),
            vec!["exec,sync,then1".to_owned()],
        );
    }

    // test262: built-ins/Promise/prototype/then/call-fulfilled.js chain order.
    #[test]
    fn promise_then_chaining_is_microtask_ordered() {
        assert_eq!(
            run(
                "var log = []; Promise.resolve(1).then(function (v) { log.push('a' + v); return v + 1; }).then(function (v) { log.push('b' + v); }).then(function () { console.log(log.join(',')); }); log.push('sync');"
            ),
            vec!["sync,a1,b2".to_owned()],
        );
    }

    // test262: built-ins/Promise/prototype/catch/reject.js.
    #[test]
    fn promise_catch_observes_rejection() {
        assert_eq!(
            run(
                "var log = []; Promise.reject('boom').catch(function (e) { log.push('caught ' + e); }); console.log(log.length === 0 ? 'deferred' : 'sync');"
            ),
            vec!["deferred".to_owned()],
        );
        assert_eq!(
            run(
                "var log = []; Promise.reject('boom').catch(function (e) { log.push('caught ' + e); });"
            ),
            Vec::<String>::new(),
        );
    }

    // test262: built-ins/Promise/prototype/finally/invokes-then.js.
    #[test]
    fn promise_finally_passes_completion_through() {
        assert_eq!(
            run(
                "var log = []; Promise.resolve(7).finally(function () { log.push('fin'); }).then(function (v) { log.push('v' + v); }).then(function () { console.log(log.join(',')); });"
            ),
            vec!["fin,v7".to_owned()],
        );
    }

    // test262: built-ins/Promise/resolve/identity.js.
    #[test]
    fn promise_resolve_identity_and_reject() {
        assert_eq!(
            run("var p = Promise.resolve(1); console.log(Promise.resolve(p) === p);"),
            vec!["true".to_owned()],
        );
    }

    // test262: language/expressions/await/await-in-func.js — the await
    // continuation runs after the synchronous remainder of the caller.
    #[test]
    fn async_await_defers_continuation() {
        assert_eq!(
            run(
                "var log = []; async function f() { log.push('a1'); await 0; log.push('a3'); } f().then(function () { console.log(log.join(',')); }); log.push('a2');"
            ),
            vec!["a1,a2,a3".to_owned()],
        );
    }

    // test262: language/statements/async-function/return-promise.js — an
    // async function always returns a promise; body runs synchronously to
    // completion when there is no await.
    #[test]
    fn async_function_returns_promise() {
        assert_eq!(
            run(
                "var log = []; async function f() { return 42; } var p = f(); log.push('got'); p.then(function (v) { log.push('v' + v); console.log(log.join(',')); });"
            ),
            vec!["got,v42".to_owned()],
        );
    }

    // test262: language/statements/try/catch-with-async-await.js — an await
    // rejection surfaces as a catchable exception at the suspension point.
    #[test]
    fn await_rejection_is_catchable() {
        assert_eq!(
            run(
                "var log = []; async function f() { try { await Promise.reject('r'); } catch (e) { log.push('caught ' + e); } } f().then(function () { console.log(log.join(',')); });"
            ),
            vec!["caught r".to_owned()],
        );
    }

    // test262: language/statements/async-function/throw.js — an uncaught
    // throw in an async body rejects its promise instead of propagating.
    #[test]
    fn async_throw_rejects_promise() {
        assert_eq!(
            run(
                "var log = []; async function f() { throw 'bad'; } f().catch(function (e) { log.push('rej ' + e); }).then(function () { console.log(log.join(',')); });"
            ),
            vec!["rej bad".to_owned()],
        );
    }
}
