//! What the script can do with an iterator or a generator it has: `next` and
//! its siblings, and the methods that make a new one (`map`, `filter`, …).

use super::iteration::Given;
use super::*;
use crate::js::ast::Param;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// A method of all iterators, written in JavaScript.
#[derive(Debug)]
struct Helper {
    params: Arc<Vec<Param>>,
    body: Arc<Vec<Stmt>>,
    /// Whether it gives a new iterator, whose items are made one at a time.
    is_generator: bool,
    /// Whether its argument has to be a function, and not a number of items.
    takes_function: bool,
}

/// `Iterator.prototype` of ECMAScript 2025.
static HELPERS: LazyLock<BTreeMap<&'static str, Helper>> = LazyLock::new(|| {
    let lazy = [
        (
            "map",
            "give",
            "let index = 0; for (const item of this) yield give(item, index++);",
        ),
        (
            "filter",
            "keep",
            "let index = 0; for (const item of this) if (keep(item, index++)) yield item;",
        ),
        (
            "flatMap",
            "give",
            "let index = 0; for (const item of this) yield* give(item, index++);",
        ),
        (
            "take",
            "left",
            "if (left <= 0) return void this.return?.();
             for (const item of this) { yield item; if (--left <= 0) break; }",
        ),
        (
            "drop",
            "left",
            "for (const item of this) if (left-- <= 0) yield item;",
        ),
    ];
    let at_once = [
        (
            "forEach",
            "call",
            "let index = 0; for (const item of this) call(item, index++);",
        ),
        (
            "some",
            "test",
            "let index = 0; for (const item of this) if (test(item, index++)) return true;
             return false;",
        ),
        (
            "every",
            "test",
            "let index = 0; for (const item of this) if (!test(item, index++)) return false;
             return true;",
        ),
        (
            "find",
            "test",
            "let index = 0; for (const item of this) if (test(item, index++)) return item;",
        ),
        (
            "reduce",
            "combine, ...start",
            "let index = 0; let total = start[0]; let isEmpty = start.length === 0;
             for (const item of this) {
               total = isEmpty ? item : combine(total, item, index);
               isEmpty = false;
               index++;
             }
             if (isEmpty) throw new TypeError('Reduce of a done iterator with no initial value');
             return total;",
        ),
        ("toArray", "", "return [...this];"),
    ];
    let helper = |is_generator: bool| {
        move |(name, params, body): (&'static str, &str, &str)| {
            let parse = if is_generator {
                parse_generator_body
            } else {
                parse_body
            };
            let helper = Helper {
                params: Arc::new(parse_param_list_str(params).unwrap_or_default()),
                body: Arc::new(parse(body).unwrap_or_default()),
                is_generator,
                takes_function: !matches!(name, "take" | "drop" | "toArray"),
            };
            (name, helper)
        }
    };
    lazy.into_iter()
        .map(helper(true))
        .chain(at_once.into_iter().map(helper(false)))
        .collect()
});

/// The name of the built-in method that `key`, the key of a symbol, finds on
/// `target` (`list[Symbol.iterator]` is its `values`).
pub(super) fn method_of_symbol(target: &JsValue, key: &str) -> Option<&'static str> {
    let symbol = JsSymbol::well_known_name(key)?;
    Some(match (symbol, target) {
        (
            "iterator",
            JsValue::Array(_)
            | JsValue::Bytes(_)
            | JsValue::Native(NativeHandle::TypedArray(_) | NativeHandle::Set(_)),
        ) => "values",
        ("iterator", JsValue::Native(NativeHandle::Map(_))) => "entries",
        (
            "iterator",
            JsValue::String(_)
            | JsValue::Native(NativeHandle::Iterator(_) | NativeHandle::Generator(_)),
        ) => "[Symbol.iterator]",
        ("asyncIterator", JsValue::Native(NativeHandle::AsyncGenerator(_))) => {
            "[Symbol.asyncIterator]"
        }
        _ => return None,
    })
}

/// Whether an iterator or a generator has a method `name`.
pub(super) fn is_iterator_method(handle: &NativeHandle, name: &str) -> bool {
    match (handle, name) {
        (NativeHandle::Iterator(_) | NativeHandle::Generator(_), "[Symbol.iterator]")
        | (NativeHandle::AsyncGenerator(_), "[Symbol.asyncIterator]")
        | (NativeHandle::Iterator(_), "next")
        | (
            NativeHandle::Generator(_) | NativeHandle::AsyncGenerator(_),
            "next" | "return" | "throw",
        ) => true,
        (NativeHandle::Iterator(_) | NativeHandle::Generator(_), _) => HELPERS.contains_key(name),
        _ => false,
    }
}

impl Evaluator {
    /// An iterator over a list of bytes or numbers, whose length never changes.
    pub(super) fn iterator_of_items(
        &self,
        list: JsValue,
        part: Part,
    ) -> Result<JsValue, SandboxError> {
        let items = self.iterated(list)?.unwrap_or_default();
        let array = SharedCell::new_array(JsArrayData::new(items));
        Ok(ListIterator::over_array(&array, part).into_value())
    }

    /// Calls a method of an iterator or a generator.
    pub(super) async fn call_iterator_method(
        &self,
        handle: &NativeHandle,
        method: &str,
        args: Vec<JsValue>,
        depth: usize,
        callee: Callee<'_>,
    ) -> Result<JsValue, SandboxError> {
        if matches!(method, "[Symbol.iterator]" | "[Symbol.asyncIterator]") {
            return Ok(JsValue::Native(handle.clone()));
        }
        if let (Some(helper), NativeHandle::Iterator(_) | NativeHandle::Generator(_)) =
            (HELPERS.get(method), handle)
        {
            return self.call_helper(handle, method, helper, args, depth).await;
        }
        if let (NativeHandle::Iterator(iterator), "next") = (handle, method) {
            let item = iterator.lock().next();
            let done = item.is_none();
            let item = item.unwrap_or(JsValue::Undefined);
            return Ok(Self::iterator_answer(item, done));
        }
        let given = args.into_iter().next().unwrap_or(JsValue::Undefined);
        let sent = match method {
            "next" => Sent::Next(given),
            "return" => Sent::Return(given),
            "throw" => Sent::Throw(given),
            _ => return Err(callee.not_a_function()),
        };
        match handle {
            NativeHandle::AsyncGenerator(generator) => {
                self.ask_generator(generator, sent, depth + 1).await
            }
            NativeHandle::Generator(generator) => {
                let given = self.run_generator(generator, sent, depth + 1).await?;
                Ok(match given {
                    Given::Yielded(value) => Self::iterator_answer(value, false),
                    Given::Returned(value) => Self::iterator_answer(value, true),
                })
            }
            _ => Err(callee.not_a_function()),
        }
    }

    async fn call_helper(
        &self,
        handle: &NativeHandle,
        name: &str,
        helper: &Helper,
        mut args: Vec<JsValue>,
        depth: usize,
    ) -> Result<JsValue, SandboxError> {
        if args.is_empty() {
            args.push(JsValue::Undefined);
        }
        if let Some(first) = args.first_mut() {
            if helper.takes_function && !first.is_function() {
                return Err(SandboxError::RuntimeError(format!(
                    "TypeError: {} is not a function",
                    first.to_js_string()
                )));
            }
            if helper.is_generator && !helper.takes_function {
                let count = first.to_number();
                if count.is_nan() || count < 0.0 {
                    return Err(SandboxError::RuntimeError(format!(
                        "RangeError: {} must be positive",
                        first.to_js_string()
                    )));
                }
                *first = JsValue::Number(count.trunc());
            }
        }
        let closure = EnvFrame::root();
        EnvFrame::define(
            &closure,
            "TypeError".to_string(),
            JsValue::Native(NativeHandle::BuiltinFn(Builtin::Error("TypeError"))),
        )?;
        let mut function = JsFunction::of_the_engine(
            name,
            Arc::clone(&helper.params),
            Arc::clone(&helper.body),
            closure,
        );
        function.is_generator = helper.is_generator;
        let this = JsValue::Native(handle.clone());
        self.call_user_fn(&Arc::new(function), this, args, depth + 1)
            .await
    }
}
