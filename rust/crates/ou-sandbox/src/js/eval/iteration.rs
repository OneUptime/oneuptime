//! Going through the items of a value one at a time: `for…of`, spreads,
//! destructuring, and the generators of the script.

use super::event_loop::Position;
use super::*;

/// The generator whose body runs.
#[derive(Debug, Clone)]
pub(super) enum GeneratorBody {
    /// Of a `function*`: what it and its caller hand each other.
    Sync(Arc<Mutex<Exchange>>),
    /// Of an `async function*`.
    Async(Arc<AsyncGenerator>),
}

/// Items that were there when a loop began, charged until it ends.
#[derive(Debug)]
pub(super) struct Listed {
    items: std::vec::IntoIter<JsValue>,
    _held: Charged,
}

impl From<Vec<JsValue>> for Listed {
    fn from(items: Vec<JsValue>) -> Self {
        Self {
            _held: Charged::new(items.footprint()),
            items: items.into_iter(),
        }
    }
}

/// What a loop goes through.
#[derive(Debug)]
pub(super) enum Iteration {
    /// Items that were there when the loop began.
    List(Listed),
    /// An array, read as it is when an item's turn comes.
    Array {
        cell: SharedCell<JsArrayData>,
        index: usize,
    },
    /// An iterator of a built-in value.
    Iterator(Arc<Mutex<ListIterator>>),
    /// A generator of the script.
    Generator(Arc<Generator>),
    /// An async generator of the script, in a `for await`.
    AsyncGenerator(Arc<AsyncGenerator>),
    /// An iterator the script wrote, with its `next`.
    Object { iterator: JsValue, next: JsValue },
    /// An async iterator the script wrote, with its `next`.
    AsyncObject { iterator: JsValue, next: JsValue },
}

/// What a generator's body gave when it was run on.
#[derive(Debug)]
pub(super) enum Given {
    /// It stopped at a `yield`.
    Yielded(JsValue),
    /// It ended.
    Returned(JsValue),
}

impl Iteration {
    fn over(iterator: ListIterator) -> Self {
        Self::Iterator(Arc::new(Mutex::new(iterator)))
    }

    /// Whether each step is waited for, and its item not again.
    pub(super) fn awaits_its_steps(&self) -> bool {
        matches!(self, Self::AsyncGenerator(_) | Self::AsyncObject { .. })
    }
}

impl Evaluator {
    /// How to go through `value`; `None` if there is no going through it.
    pub(super) async fn iteration(
        &self,
        value: JsValue,
        is_async: bool,
        depth: usize,
    ) -> Result<Option<Iteration>, SandboxError> {
        Ok(Some(match value {
            JsValue::Array(cell) => Iteration::Array { cell, index: 0 },
            JsValue::Native(NativeHandle::Map(cell)) => {
                Iteration::over(ListIterator::over_map(&cell, Part::Entries))
            }
            JsValue::Native(NativeHandle::Set(cell)) => {
                Iteration::over(ListIterator::over_set(&cell, Part::Values))
            }
            JsValue::Native(NativeHandle::Iterator(iterator)) => Iteration::Iterator(iterator),
            JsValue::Native(NativeHandle::Generator(generator)) => Iteration::Generator(generator),
            JsValue::Native(NativeHandle::AsyncGenerator(generator)) if is_async => {
                Iteration::AsyncGenerator(generator)
            }
            JsValue::Object(_)
            | JsValue::Function(_)
            | JsValue::Class(_)
            | JsValue::Native(NativeHandle::Proxy(_)) => {
                return self.iteration_of_object(&value, is_async, depth).await;
            }
            other => match self.iterated(other)? {
                Some(items) => Iteration::List(items.into()),
                None => return Ok(None),
            },
        }))
    }

    async fn iteration_of_object(
        &self,
        value: &JsValue,
        is_async: bool,
        depth: usize,
    ) -> Result<Option<Iteration>, SandboxError> {
        for name in ["asyncIterator", "iterator"] {
            let is_async_iterator = name == "asyncIterator";
            if is_async_iterator && !is_async {
                continue;
            }
            let key = JsSymbol::well_known_key(name);
            let method = self.get_property_async(value, &key, depth + 1).await?;
            if !method.is_function() {
                continue;
            }
            let iterator = self
                .call_value(
                    &method,
                    value.clone(),
                    Vec::new(),
                    depth + 1,
                    Callee::Callback(&method),
                )
                .await?;
            return Ok(Some(match iterator {
                JsValue::Native(NativeHandle::Iterator(iterator)) => Iteration::Iterator(iterator),
                JsValue::Native(NativeHandle::Generator(generator)) => {
                    Iteration::Generator(generator)
                }
                JsValue::Native(NativeHandle::AsyncGenerator(generator)) if is_async_iterator => {
                    Iteration::AsyncGenerator(generator)
                }
                iterator if iterator.is_object() => {
                    let next = self
                        .get_property_async(&iterator, "next", depth + 1)
                        .await?;
                    if is_async_iterator {
                        Iteration::AsyncObject { iterator, next }
                    } else {
                        Iteration::Object { iterator, next }
                    }
                }
                _ => {
                    return Err(SandboxError::RuntimeError(format!(
                        "TypeError: Result of the Symbol.{name} method is not an object"
                    )));
                }
            }));
        }
        Ok(None)
    }

    /// The next item, `None` after the last one.
    pub(super) async fn next_item(
        &self,
        iteration: &mut Iteration,
        depth: usize,
    ) -> Result<Option<JsValue>, SandboxError> {
        self.host.check_budget(1)?;
        match iteration {
            Iteration::List(listed) => Ok(listed.items.next()),
            Iteration::Array { cell, index } => {
                let item = cell.lock().items.get(*index).cloned();
                *index += 1;
                Ok(item)
            }
            Iteration::Iterator(iterator) => Ok(iterator.lock().next()),
            Iteration::Generator(generator) => {
                match self
                    .run_generator(generator, Sent::Next(JsValue::Undefined), depth + 1)
                    .await?
                {
                    Given::Yielded(item) => Ok(Some(item)),
                    Given::Returned(_) => Ok(None),
                }
            }
            Iteration::AsyncGenerator(generator) => {
                let sent = Sent::Next(JsValue::Undefined);
                let answer = self.ask_generator(generator, sent, depth + 1).await?;
                let step = self.await_value(answer, depth + 1).await?;
                self.item_of(&step, depth).await
            }
            Iteration::Object { iterator, next } => {
                let step = self.call_step(iterator, next, Vec::new(), depth).await?;
                self.item_of(&step, depth).await
            }
            Iteration::AsyncObject { iterator, next } => {
                let step = self.call_step(iterator, next, Vec::new(), depth).await?;
                let step = self.await_value(step, depth + 1).await?;
                self.item_of(&step, depth).await
            }
        }
    }

    /// Calls a method of an iterator the script wrote.
    async fn call_step(
        &self,
        iterator: &JsValue,
        method: &JsValue,
        args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        if !method.is_function() {
            return Err(SandboxError::RuntimeError(format!(
                "TypeError: {} is not a function",
                method.to_js_string()
            )));
        }
        self.call_value(
            method,
            iterator.clone(),
            args,
            depth + 1,
            Callee::Callback(method),
        )
        .await
    }

    /// The item an iterator's `next` answered with, `None` if it is done.
    async fn item_of(&self, step: &JsValue, depth: usize) -> Result<Option<JsValue>, SandboxError> {
        if self.is_done(step, depth).await? {
            return Ok(None);
        }
        self.get_property_async(step, "value", depth + 1)
            .await
            .map(Some)
    }

    /// Tells what a loop goes through that it stops before the last item.
    pub(super) async fn close(
        &self,
        iteration: &Iteration,
        depth: usize,
    ) -> Result<(), SandboxError> {
        match iteration {
            Iteration::List(_) | Iteration::Array { .. } | Iteration::Iterator(_) => {}
            Iteration::Generator(generator) => {
                self.run_generator(generator, Sent::Return(JsValue::Undefined), depth + 1)
                    .await?;
            }
            Iteration::AsyncGenerator(generator) => {
                let sent = Sent::Return(JsValue::Undefined);
                let answer = self.ask_generator(generator, sent, depth + 1).await?;
                self.await_value(answer, depth + 1).await?;
            }
            Iteration::Object { iterator, .. } | Iteration::AsyncObject { iterator, .. } => {
                let Some(method) = self.optional_method(iterator, "return", depth).await? else {
                    return Ok(());
                };
                let mut answer = self.call_step(iterator, &method, Vec::new(), depth).await?;
                if matches!(iteration, Iteration::AsyncObject { .. }) {
                    answer = self.await_value(answer, depth + 1).await?;
                }
                if !answer.is_object() {
                    return Err(SandboxError::RuntimeError(format!(
                        "TypeError: {} is not an object",
                        answer.to_js_string()
                    )));
                }
            }
        }
        Ok(())
    }

    /// As [`Self::close`], for a loop that `error` ends: that one goes on,
    /// whatever the closing says.
    pub(super) async fn close_after(
        &self,
        iteration: &Iteration,
        error: SandboxError,
        depth: usize,
    ) -> SandboxError {
        if ends_the_run(&error) {
            return error;
        }
        let thrown = self.thrown.lock().take();
        let closed = self.close(iteration, depth).await;
        *self.thrown.lock() = thrown;
        match closed {
            Err(fatal) if !is_catchable(&fatal) => fatal,
            _ => error,
        }
    }

    /// Every item of `value`; `None` if there is no going through it.
    pub(super) fn iterated_async<'a>(
        &'a self,
        value: JsValue,
        is_async: bool,
        depth: usize,
    ) -> IterFuture<'a> {
        Box::pin(async move {
            let Some(mut iteration) = self.iteration(value, is_async, depth).await? else {
                return Ok(None);
            };
            match iteration {
                Iteration::List(listed) => {
                    return Ok(Some(Tracked::new(listed.items.collect())));
                }
                Iteration::Array { cell, .. } => return Ok(Some(Tracked::new(cell.snapshot()))),
                _ => {}
            }
            let mut items = Tracked::new(Vec::new());
            while let Some(item) = self.next_item(&mut iteration, depth).await? {
                items.edit(|items| items.push(item));
                self.host.memory.check()?;
            }
            Ok(Some(items))
        })
    }

    /// A generator over the body of `func`, whose parameters are bound in
    /// `scope`.
    pub(super) fn new_generator(
        &self,
        func: &JsFunction,
        scope: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let code = self.body_code(func, scope, depth)?;
        self.waits_at.store(depth, Relaxed);
        let bytes = self.waiting_bytes(depth);
        Ok(JsValue::Native(if func.is_async {
            let mut body = self.coroutine(code, depth);
            body.charged.change(bytes);
            NativeHandle::AsyncGenerator(AsyncGenerator::new(body))
        } else {
            NativeHandle::Generator(Generator::new(code, depth, bytes))
        }))
    }

    /// The body of `func` as code to run piece by piece.
    pub(super) fn body_code(
        &self,
        func: &JsFunction,
        scope: Arc<Mutex<EnvFrame>>,
        depth: usize,
    ) -> Result<Code, SandboxError> {
        let evaluator = self.shared()?;
        let code = Arc::clone(&func.code);
        Ok(Code::new(async move {
            let ended = evaluator.exec_block(&code.body, scope, depth + 1).await;
            evaluator.call_result(ended)
        }))
    }

    /// Runs a generator's body on from where it is, up to its next `yield` or
    /// its end.
    pub(super) fn run_generator<'a>(
        &'a self,
        generator: &'a Arc<Generator>,
        sent: Sent,
        depth: usize,
    ) -> Pin<Box<dyn Future<Output = Result<Given, SandboxError>> + Send + 'a>> {
        Box::pin(async move {
            self.check_depth(depth)?;
            let state = std::mem::replace(&mut *generator.state.lock(), GeneratorState::Running);
            let mut code = match (state, sent) {
                (GeneratorState::Running, _) => {
                    return Err(SandboxError::RuntimeError(
                        "TypeError: Generator is already running".to_string(),
                    ));
                }
                (GeneratorState::New(code), Sent::Next(_)) => code,
                (GeneratorState::Yielded(code), sent) => {
                    generator.exchange.lock().sent = Some(sent);
                    code
                }
                (GeneratorState::New(_) | GeneratorState::Done, sent) => {
                    *generator.state.lock() = GeneratorState::Done;
                    return match sent {
                        Sent::Next(_) => Ok(Given::Returned(JsValue::Undefined)),
                        Sent::Return(value) => Ok(Given::Returned(value)),
                        Sent::Throw(reason) => Err(self.throw_value(reason)),
                    };
                }
            };
            let position = Position {
                coroutine: self.running.load(Relaxed),
                lift: self.lift_for(generator.depth, depth),
            };
            let body = GeneratorBody::Sync(Arc::clone(&generator.exchange));
            match self.step(position, Some(body), &mut code).await {
                Poll::Pending => {
                    let bytes = self.waiting_bytes(generator.depth);
                    generator.charged.lock().change(bytes);
                    *generator.state.lock() = GeneratorState::Yielded(code);
                    let yielded = generator.exchange.lock().yielded.take();
                    Ok(Given::Yielded(yielded.unwrap_or(JsValue::Undefined)))
                }
                Poll::Ready(ended) => {
                    *generator.state.lock() = GeneratorState::Done;
                    generator.charged.lock().change(0);
                    match ended {
                        Err(SandboxError::GeneratorReturned) => {
                            let value = generator.exchange.lock().returning.take();
                            Ok(Given::Returned(value.unwrap_or(JsValue::Undefined)))
                        }
                        ended => ended.map(Given::Returned),
                    }
                }
            }
        })
    }

    /// Asks an async generator for more. Gives the promise of its answer.
    pub(super) async fn ask_generator(
        &self,
        generator: &Arc<AsyncGenerator>,
        sent: Sent,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let answer = JsPromise::pending();
        let request = Request::new(sent, Arc::clone(&answer));
        generator.requests.lock().push_back(request);
        let is_busy = matches!(
            *generator.state.lock(),
            AsyncGeneratorState::Running | AsyncGeneratorState::Yielding
        );
        if !is_busy {
            self.serve_requests(generator, depth).await?;
        }
        Ok(JsValue::Promise(answer))
    }

    /// Runs an async generator's body on for the oldest request, or answers
    /// all of them if the body has ended.
    async fn serve_requests(
        &self,
        generator: &Arc<AsyncGenerator>,
        depth: usize,
    ) -> Result<(), SandboxError> {
        self.check_depth(depth)?;
        loop {
            let asked = generator
                .requests
                .lock()
                .front_mut()
                .and_then(|request| request.sent.take());
            let Some(sent) = asked else {
                return Ok(());
            };
            let state =
                std::mem::replace(&mut *generator.state.lock(), AsyncGeneratorState::Running);
            let mut body = match (state, sent) {
                (AsyncGeneratorState::New(body), Sent::Next(_)) => body,
                (AsyncGeneratorState::Yielded(body), sent) => {
                    generator.exchange.lock().sent = Some(sent);
                    body
                }
                (_, Sent::Return(value)) => {
                    // The value is awaited, and later requests wait for that.
                    let evaluator = self.shared()?;
                    let wait = async move { evaluator.await_value(value, depth + 1).await };
                    self.coroutine(Code::new(wait), depth)
                }
                (_, sent) => {
                    *generator.state.lock() = AsyncGeneratorState::Done;
                    let outcome = match sent {
                        Sent::Throw(reason) => Err(Rejection::new(reason)),
                        Sent::Next(_) | Sent::Return(_) => {
                            Ok(Self::iterator_answer(JsValue::Undefined, true))
                        }
                    };
                    self.answer_request(generator, outcome);
                    continue;
                }
            };
            body.generator = Some(Arc::clone(generator));
            let lift = self.lift_for(body.depth, depth);
            return self.run_coroutine(body, lift).await;
        }
    }

    /// Settles what the oldest request of an async generator gave the script.
    fn answer_request(&self, generator: &AsyncGenerator, outcome: Settled) {
        let answered = generator.requests.lock().pop_front();
        if let Some(request) = answered {
            self.settle(&request.answer, outcome);
        }
    }

    /// What an async generator does once its body has ended.
    pub(super) async fn end_async_generator(
        &self,
        generator: &Arc<AsyncGenerator>,
        ended: Result<JsValue, SandboxError>,
    ) -> Result<(), SandboxError> {
        *generator.state.lock() = AsyncGeneratorState::Done;
        let outcome = match ended {
            Ok(value) => Ok(Self::iterator_answer(value, true)),
            Err(SandboxError::GeneratorReturned) => {
                let value = generator.exchange.lock().returning.take();
                let value = value.unwrap_or(JsValue::Undefined);
                Ok(Self::iterator_answer(value, true))
            }
            Err(error) => Err(self.rejection(error)?),
        };
        self.answer_request(generator, outcome);
        self.serve_requests(generator, 1).await
    }

    /// `yield value`: hands the value to whoever asked the generator that
    /// runs, and gives what comes back.
    pub(super) async fn yield_value(
        &self,
        value: JsValue,
        depth: usize,
    ) -> Result<Sent, SandboxError> {
        let body = self.generators.lock().last().cloned();
        self.waits_at.store(depth, Relaxed);
        match body {
            Some(GeneratorBody::Sync(exchange)) => {
                exchange.lock().yielded = Some(value);
                let sent = || exchange.lock().sent.take();
                Ok(std::future::poll_fn(|_| sent().map_or(Poll::Pending, Poll::Ready)).await)
            }
            Some(GeneratorBody::Async(generator)) => {
                self.answer_request(&generator, Ok(Self::iterator_answer(value, false)));
                let asked = generator
                    .requests
                    .lock()
                    .front_mut()
                    .and_then(|request| request.sent.take());
                if let Some(sent) = asked {
                    return Ok(sent);
                }
                *generator.state.lock() = AsyncGeneratorState::Yielding;
                // Whoever waits for the generator holds it, not its body.
                let generator = Arc::downgrade(&generator);
                let sent = || generator.upgrade()?.exchange.lock().sent.take();
                Ok(std::future::poll_fn(|_| sent().map_or(Poll::Pending, Poll::Ready)).await)
            }
            None => Err(SandboxError::SyntaxError(
                "Unexpected strict mode reserved word".to_string(),
            )),
        }
    }

    /// What a `yield` gives the body for what its caller sent.
    pub(super) async fn received(&self, sent: Sent, depth: usize) -> Result<JsValue, SandboxError> {
        match sent {
            Sent::Next(value) => Ok(value),
            Sent::Throw(reason) => Err(self.throw_value(reason)),
            Sent::Return(value) => {
                let value = if self.is_async_body() {
                    self.await_value(value, depth + 1).await?
                } else {
                    value
                };
                Err(self.return_from_generator(value))
            }
        }
    }

    fn is_async_body(&self) -> bool {
        matches!(self.generators.lock().last(), Some(GeneratorBody::Async(_)))
    }

    /// Ends the body of the generator that runs with `value`, through its
    /// `finally` blocks.
    fn return_from_generator(&self, value: JsValue) -> SandboxError {
        match self.generators.lock().last() {
            Some(GeneratorBody::Sync(exchange)) => exchange.lock().returning = Some(value),
            Some(GeneratorBody::Async(generator)) => {
                generator.exchange.lock().returning = Some(value);
            }
            None => {}
        }
        SandboxError::GeneratorReturned
    }

    /// `yield* value`: hands on what `value` gives, and to it what comes
    /// back. Gives what it returned.
    pub(super) async fn yield_each(
        &self,
        value: JsValue,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        let is_async = self.is_async_body();
        let Some(mut iteration) = self.iteration(value.clone(), is_async, depth + 1).await? else {
            return Err(not_iterable_value(&value));
        };
        let awaits_items = is_async && !iteration.awaits_its_steps();
        let mut sent = Sent::Next(JsValue::Undefined);
        loop {
            let is_return = matches!(sent, Sent::Return(_));
            let mut given = self.send(&mut iteration, sent, is_async, depth + 1).await?;
            if awaits_items {
                given = match given {
                    Given::Yielded(item) => match self.await_value(item, depth + 1).await {
                        Ok(item) => Given::Yielded(item),
                        Err(error) => return Err(self.close_after(&iteration, error, depth).await),
                    },
                    Given::Returned(value) => {
                        Given::Returned(self.await_value(value, depth + 1).await?)
                    }
                };
            }
            match given {
                Given::Yielded(item) => sent = self.yield_value(item, depth + 1).await?,
                Given::Returned(value) if is_return => {
                    return Err(self.return_from_generator(value));
                }
                Given::Returned(value) => return Ok(value),
            }
        }
    }

    /// Hands `sent` to what a `yield*` goes through.
    async fn send(
        &self,
        iteration: &mut Iteration,
        sent: Sent,
        is_async: bool,
        depth: usize,
    ) -> Result<Given, SandboxError> {
        self.host.check_budget(1)?;
        let (iterator, next, awaits) = match iteration {
            Iteration::Generator(generator) => {
                return self.run_generator(generator, sent, depth + 1).await;
            }
            Iteration::AsyncGenerator(generator) => {
                let answer = self.ask_generator(generator, sent, depth + 1).await?;
                let step = self.await_value(answer, depth + 1).await?;
                return self.given(&step, depth).await;
            }
            Iteration::List(_) | Iteration::Array { .. } | Iteration::Iterator(_) => {
                return match sent {
                    Sent::Next(_) => Ok(match self.next_item(iteration, depth).await? {
                        Some(item) => Given::Yielded(item),
                        None => Given::Returned(JsValue::Undefined),
                    }),
                    Sent::Return(value) => Ok(Given::Returned(value)),
                    Sent::Throw(_) => Err(no_throw_method()),
                };
            }
            Iteration::Object { iterator, next } => (&*iterator, &*next, false),
            Iteration::AsyncObject { iterator, next } => (&*iterator, &*next, is_async),
        };
        let (method, given) = match sent {
            Sent::Next(value) => (next.clone(), value),
            Sent::Return(value) => {
                let method = self.optional_method(iterator, "return", depth).await?;
                match method {
                    Some(method) => (method, value),
                    None => return Ok(Given::Returned(value)),
                }
            }
            Sent::Throw(reason) => match self.optional_method(iterator, "throw", depth).await? {
                Some(method) => (method, reason),
                None => {
                    self.close(iteration, depth).await?;
                    return Err(no_throw_method());
                }
            },
        };
        let mut step = self
            .call_step(iterator, &method, vec![given], depth)
            .await?;
        if awaits {
            step = self.await_value(step, depth + 1).await?;
        }
        self.given(&step, depth).await
    }

    /// Reads the `{ value, done }` object of an iterator's answer.
    async fn given(&self, step: &JsValue, depth: usize) -> Result<Given, SandboxError> {
        let is_done = self.is_done(step, depth).await?;
        let value = self.get_property_async(step, "value", depth + 1).await?;
        Ok(if is_done {
            Given::Returned(value)
        } else {
            Given::Yielded(value)
        })
    }

    async fn is_done(&self, step: &JsValue, depth: usize) -> Result<bool, SandboxError> {
        if !step.is_object() {
            return Err(SandboxError::RuntimeError(format!(
                "TypeError: Iterator result {} is not an object",
                step.to_js_string()
            )));
        }
        let done = self.get_property_async(step, "done", depth + 1).await?;
        Ok(done.is_truthy())
    }

    /// A method an iterator does not have to have.
    async fn optional_method(
        &self,
        iterator: &JsValue,
        name: &str,
        depth: usize,
    ) -> Result<Option<JsValue>, SandboxError> {
        let method = self.get_property_async(iterator, name, depth + 1).await?;
        Ok(match method {
            JsValue::Undefined | JsValue::Null => None,
            method => Some(method),
        })
    }

    /// The `{ value, done }` object of an iterator's answer.
    pub(super) fn iterator_answer(value: JsValue, done: bool) -> JsValue {
        let mut answer = JsObjectData::new();
        answer.insert("value".to_string(), value);
        answer.insert("done".to_string(), JsValue::Bool(done));
        JsValue::object_data(answer)
    }
}

/// What `throw` on a `yield*` fails with that goes through an iterator with
/// no such method.
fn no_throw_method() -> SandboxError {
    SandboxError::RuntimeError(
        "TypeError: The iterator does not provide a 'throw' method".to_string(),
    )
}
