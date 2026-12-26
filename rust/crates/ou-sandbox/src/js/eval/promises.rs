//! Promises: how they settle, what reacts to that, and the functions of
//! `Promise`.

use super::event_loop::{resolving_functions, Microtask};
use super::*;

impl Evaluator {
    /// Settles `promise`, unless it is settled, and queues what waited for it.
    pub(super) fn settle(&self, promise: &Arc<JsPromise>, outcome: Settled) {
        let Some(waiting) = promise.settle(outcome.clone()) else {
            return;
        };
        if waiting.is_empty() && outcome.is_err() && self.is_first_turn.load(Relaxed) {
            self.rejected.lock().push(Arc::clone(promise));
        }
        let mut microtasks = self.microtasks.lock();
        for reaction in waiting {
            microtasks.push_back(Microtask::React(reaction, outcome.clone()));
        }
    }

    /// Does `kind` once `promise` is settled: next, if it is.
    pub(super) fn react(&self, promise: &Arc<JsPromise>, kind: ReactionKind) {
        if let Some((reaction, outcome)) = promise.react(PromiseReaction::new(kind)) {
            self.microtasks
                .lock()
                .push_back(Microtask::React(reaction, outcome));
        }
    }

    /// A promise rejected with `reason`.
    pub(super) fn rejected_with(&self, reason: JsValue) -> JsValue {
        let promise = JsPromise::pending();
        self.settle(&promise, Err(Rejection::new(reason)));
        JsValue::Promise(promise)
    }

    /// What `resolve(value)` does: `promise` gets the value, or settles as
    /// `value` does if that is a promise or has a `then`.
    pub(super) async fn resolve(
        &self,
        promise: &Arc<JsPromise>,
        value: JsValue,
        depth: usize,
    ) -> Result<(), SandboxError> {
        match value {
            JsValue::Promise(source) if Arc::ptr_eq(&source, promise) => {
                let reason = JsValue::error_instance(
                    "TypeError",
                    "Chaining cycle detected for promise #<Promise>".to_string(),
                );
                self.settle(promise, Err(Rejection::new(reason)));
            }
            JsValue::Promise(source) => {
                self.microtasks.lock().push_back(Microtask::Follow {
                    target: Arc::clone(promise),
                    source,
                });
            }
            JsValue::Undefined
            | JsValue::Null
            | JsValue::Bool(_)
            | JsValue::Number(_)
            | JsValue::BigInt(_)
            | JsValue::String(_)
            | JsValue::Symbol(_) => self.settle(promise, Ok(value)),
            object => match self.get_property_async(&object, "then", depth + 1).await {
                Ok(then) if then.is_function() => {
                    self.microtasks.lock().push_back(Microtask::CallThen {
                        target: Arc::clone(promise),
                        object,
                        then,
                    });
                }
                Ok(_) => self.settle(promise, Ok(object)),
                Err(error) => self.settle(promise, Err(self.rejection(error)?)),
            },
        }
        Ok(())
    }

    /// Settles `promise` as a function it stands for ended.
    pub(super) async fn settle_with(
        &self,
        promise: &Arc<JsPromise>,
        ended: Result<JsValue, SandboxError>,
        depth: usize,
    ) -> Result<(), SandboxError> {
        match ended {
            Ok(value) => self.resolve(promise, value, depth).await,
            Err(error) => {
                self.settle(promise, Err(self.rejection(error)?));
                Ok(())
            }
        }
    }

    /// `value` if it is a promise, and one resolved with it if not.
    pub(super) async fn promise_of(
        &self,
        value: JsValue,
        depth: usize,
    ) -> Result<Arc<JsPromise>, SandboxError> {
        if let JsValue::Promise(promise) = value {
            return Ok(promise);
        }
        let promise = JsPromise::pending();
        self.resolve(&promise, value, depth).await?;
        Ok(promise)
    }

    /// The rejection of a promise whose code threw `error`; `Err` if that
    /// ends the run instead.
    pub(super) fn rejection(&self, error: SandboxError) -> Result<Rejection, SandboxError> {
        if !is_catchable(&error) {
            return Err(error);
        }
        let reason = self.caught_from_error(&error);
        Ok(Rejection {
            reason,
            host_error: matches!(error, SandboxError::HttpError(_)).then_some(error),
        })
    }

    /// What an `await` of a promise rejected so throws.
    pub(super) fn thrown_by(&self, rejection: Rejection) -> SandboxError {
        match rejection.host_error {
            Some(SandboxError::HttpError(message)) => {
                *self.thrown.lock() = Some((message.clone(), rejection.reason));
                SandboxError::HttpError(message)
            }
            _ => self.throw_value(rejection.reason),
        }
    }

    pub(super) fn call_promise_method(
        &self,
        promise: &Arc<JsPromise>,
        method: &str,
        args: Vec<JsValue>,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let target = JsPromise::pending();
        let mut functions = args
            .into_iter()
            .map(|function| Some(function).filter(JsValue::is_function));
        let mut function = || functions.next().flatten();
        let kind = match method {
            "then" => ReactionKind::Then {
                on_fulfilled: function(),
                on_rejected: function(),
                target: Arc::clone(&target),
            },
            "catch" => ReactionKind::Then {
                on_fulfilled: None,
                on_rejected: function(),
                target: Arc::clone(&target),
            },
            "finally" => match function() {
                Some(callback) => ReactionKind::Finally {
                    callback,
                    target: Arc::clone(&target),
                },
                None => ReactionKind::Then {
                    on_fulfilled: None,
                    on_rejected: None,
                    target: Arc::clone(&target),
                },
            },
            _ => return Err(callee.not_a_function()),
        };
        self.react(promise, kind);
        Ok(JsValue::Promise(target))
    }

    /// `new Promise(executor)`
    pub(super) async fn construct_promise(
        &self,
        executor: JsValue,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        if !executor.is_function() {
            return Err(SandboxError::RuntimeError(format!(
                "TypeError: Promise resolver {} is not a function",
                executor.to_js_string()
            )));
        }
        let promise = JsPromise::pending();
        let (resolver, resolve, reject) = resolving_functions(&promise);
        let called = self
            .call_value(
                &executor,
                JsValue::Undefined,
                vec![resolve, reject],
                depth + 1,
                Callee::Callback(&executor),
            )
            .await;
        if let Err(error) = called {
            let rejection = self.rejection(error)?;
            if let Some(promise) = resolver.first_use() {
                self.settle(promise, Err(rejection));
            }
        }
        Ok(JsValue::Promise(promise))
    }

    pub(super) async fn call_promise_ns_method(
        &self,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        let mut args = args.into_iter();
        match method {
            "resolve" => {
                let value = args.next().unwrap_or(JsValue::Undefined);
                Ok(JsValue::Promise(self.promise_of(value, depth + 1).await?))
            }
            "reject" => Ok(self.rejected_with(args.next().unwrap_or(JsValue::Undefined))),
            "withResolvers" => {
                let promise = JsPromise::pending();
                let (_, resolve, reject) = resolving_functions(&promise);
                let mut out = JsObjectData::new();
                out.insert("promise".to_string(), JsValue::Promise(promise));
                out.insert("resolve".to_string(), resolve);
                out.insert("reject".to_string(), reject);
                Ok(JsValue::object_data(out))
            }
            "try" => {
                let function = args.next().unwrap_or(JsValue::Undefined);
                let promise = JsPromise::pending();
                let called = self
                    .call_value(
                        &function,
                        JsValue::Undefined,
                        args.collect(),
                        depth + 1,
                        Callee::Callback(&function),
                    )
                    .await;
                self.settle_with(&promise, called, depth + 1).await?;
                Ok(JsValue::Promise(promise))
            }
            "all" | "allSettled" | "any" | "race" => {
                let source = args.next().unwrap_or(JsValue::Undefined);
                let target = JsPromise::pending();
                match self.combine(method, source, &target, depth + 1).await {
                    Ok(()) => {}
                    Err(error) => self.settle(&target, Err(self.rejection(error)?)),
                }
                Ok(JsValue::Promise(target))
            }
            _ => Err(callee.not_a_function()),
        }
    }

    /// Settles `target` as `Promise.all`, `allSettled`, `any` or `race` of
    /// the items of `source` does.
    async fn combine(
        &self,
        method: &str,
        source: JsValue,
        target: &Arc<JsPromise>,
        depth: usize,
    ) -> Result<(), SandboxError> {
        let Some(items) = self.iterated_async(source.clone(), false, depth).await? else {
            return Err(not_iterable_value(&source));
        };
        self.charge_scan_count(items.len())?;
        let kind = match method {
            "all" => CombinedKind::All,
            "allSettled" => CombinedKind::AllSettled,
            "any" => CombinedKind::Any,
            _ => {
                for item in items.iter() {
                    self.host.check_budget(1)?;
                    let promise = self.promise_of(item.clone(), depth).await?;
                    self.react(
                        &promise,
                        ReactionKind::Then {
                            on_fulfilled: None,
                            on_rejected: None,
                            target: Arc::clone(target),
                        },
                    );
                }
                return Ok(());
            }
        };
        if items.is_empty() {
            self.finish_combined(kind, target, Vec::new());
            return Ok(());
        }
        let combined = Combined::new(kind, Arc::clone(target), items.len());
        for (index, item) in items.iter().enumerate() {
            self.host.check_budget(1)?;
            let promise = self.promise_of(item.clone(), depth).await?;
            self.react(
                &promise,
                ReactionKind::Item {
                    combined: Arc::clone(&combined),
                    index,
                },
            );
        }
        Ok(())
    }

    /// Adds how one item of a combination settled.
    pub(super) fn gather(&self, combined: &Combined, index: usize, outcome: Settled) {
        let value = match (combined.kind, outcome) {
            (CombinedKind::All, Ok(value)) => value,
            (CombinedKind::Any, Err(rejection)) => rejection.reason,
            (CombinedKind::All | CombinedKind::Any, outcome) => {
                return self.settle(&combined.target, outcome);
            }
            (CombinedKind::AllSettled, outcome) => {
                let (status, key, value) = match outcome {
                    Ok(value) => ("fulfilled", "value", value),
                    Err(rejection) => ("rejected", "reason", rejection.reason),
                };
                let mut entry = JsObjectData::new();
                entry.insert("status".to_string(), JsValue::string(status));
                entry.insert(key.to_string(), value);
                JsValue::object_data(entry)
            }
        };
        if let Some(values) = combined.put(index, value) {
            self.finish_combined(combined.kind, &combined.target, values);
        }
    }

    fn finish_combined(&self, kind: CombinedKind, target: &Arc<JsPromise>, values: Vec<JsValue>) {
        let values = JsValue::array(values);
        let outcome = match kind {
            CombinedKind::All | CombinedKind::AllSettled => Ok(values),
            CombinedKind::Any => Err(Rejection::new(new_error(
                "AggregateError",
                &[values, JsValue::string("All promises were rejected")],
            ))),
        };
        self.settle(target, outcome);
    }
}
