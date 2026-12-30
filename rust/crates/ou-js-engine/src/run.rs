//! One script, from its start to its end.

use crate::doors::{Host, HostStop, Inside, Refusal, Stop};
use crate::engine::{Engine, Surroundings};
use crate::ticker::Ticking;
use wasmtime::{InstancePre, Memory, Store, Trap, TypedFunc};

/// Ticks of the clock that no short call lasts.
const NOT_SOON: u64 = 1_000;

/// Where a script stands when the engine gives control back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// It waits for an answer: [`Run::settle`] has it go on.
    Waits,
    /// It returned a value, here as `JSON.stringify` writes it.
    Returned(String),
    /// It returned nothing, or what JSON cannot write.
    ReturnedNothing,
    /// It failed with these words.
    Failed(String),
    /// It is no JavaScript.
    DoesNotParse {
        /// Why, without the name of the error.
        message: String,
        /// The line of its text, from 1.
        line: u32,
        /// The place in that line, from 1, in UTF-16 units.
        column: u32,
    },
    /// It took all the steps it may take.
    OutOfSteps,
}

/// Why a run ended before its script did.
#[derive(Debug, thiserror::Error)]
pub enum Stopped {
    /// Its host ended it.
    #[error("{0}")]
    Host(Stop),
    /// A function of the engine took all the stack for what the script gave it. A script's own calls
    /// end in an error before that.
    #[error("Maximum call stack size exceeded")]
    TooDeep,
    /// The engine could not go on, which says nothing of the script.
    #[error("The script engine stopped: {0}")]
    Engine(String),
}

impl From<wasmtime::Error> for Stopped {
    fn from(error: wasmtime::Error) -> Self {
        if let Some(Trap::StackOverflow) = error.downcast_ref::<Trap>() {
            return Self::TooDeep;
        }
        match error.downcast::<HostStop>() {
            Ok(HostStop(stop)) => Self::Host(stop),
            Err(error) => Self::Engine(format!("{error:#}")),
        }
    }
}

/// What `door.c` exports.
pub(crate) struct Exports {
    pub(crate) memory: Memory,
    room: TypedFunc<u32, u32>,
    start: TypedFunc<(u32, u32, u32, u32, i32), i32>,
    seed: TypedFunc<(u32, u32), ()>,
    steps: TypedFunc<i64, ()>,
    steps_taken: TypedFunc<(), i64>,
    run: TypedFunc<(u32, u32, u32, u32), i32>,
    settle: TypedFunc<(i32, i32, u32, u32), i32>,
    answer: TypedFunc<(), u32>,
    answer_length: TypedFunc<(), u32>,
    line: TypedFunc<(), u32>,
    column: TypedFunc<(), u32>,
}

impl Exports {
    pub(crate) fn of(
        store: &mut Store<Inside>,
        module: &InstancePre<Inside>,
    ) -> wasmtime::Result<Self> {
        let instance = module.instantiate(&mut *store)?;
        let memory = instance
            .get_memory(&mut *store, "memory")
            .ok_or_else(|| wasmtime::Error::msg("the engine has no memory"))?;
        let exports = Self {
            memory,
            room: instance.get_typed_func(&mut *store, "ou_room")?,
            start: instance.get_typed_func(&mut *store, "ou_start")?,
            seed: instance.get_typed_func(&mut *store, "ou_seed")?,
            steps: instance.get_typed_func(&mut *store, "ou_steps")?,
            steps_taken: instance.get_typed_func(&mut *store, "ou_steps_taken")?,
            run: instance.get_typed_func(&mut *store, "ou_run")?,
            settle: instance.get_typed_func(&mut *store, "ou_settle")?,
            answer: instance.get_typed_func(&mut *store, "ou_answer")?,
            answer_length: instance.get_typed_func(&mut *store, "ou_answer_length")?,
            line: instance.get_typed_func(&mut *store, "ou_line")?,
            column: instance.get_typed_func(&mut *store, "ou_column")?,
        };
        instance
            .get_typed_func::<(), ()>(&mut *store, "_initialize")?
            .call(store, ())?;
        Ok(exports)
    }

    /// Reads the prelude. False when it failed; [`Self::answer`] has the words then.
    pub(crate) fn start(
        &self,
        store: &mut Store<Inside>,
        prelude: &str,
        in_scope: &str,
        stack_bytes: i32,
    ) -> wasmtime::Result<bool> {
        let (prelude, length) = self.give(store, prelude.as_bytes())?;
        let (in_scope, in_scope_length) = self.give(store, in_scope.as_bytes())?;
        let given = (prelude, length, in_scope, in_scope_length, stack_bytes);
        Ok(self.start.call(store, given)? == 0)
    }

    /// Puts bytes into the script's memory, with a zero behind them.
    fn give(&self, store: &mut Store<Inside>, bytes: &[u8]) -> wasmtime::Result<(u32, u32)> {
        let length = u32::try_from(bytes.len())?;
        let room = self.room.call(&mut *store, length.saturating_add(1))?;
        if room == 0 {
            return Err(wasmtime::Error::msg("the engine has no room"));
        }
        let at = room as usize;
        self.memory.write(&mut *store, at, bytes)?;
        self.memory.write(&mut *store, at + bytes.len(), &[0])?;
        Ok((room, length))
    }

    /// The last words of the engine: a value or an error.
    pub(crate) fn answer(&self, store: &mut Store<Inside>) -> wasmtime::Result<String> {
        let from = self.answer.call(&mut *store, ())? as usize;
        let length = self.answer_length.call(&mut *store, ())? as usize;
        let bytes = self
            .memory
            .data(&*store)
            .get(from..from.saturating_add(length))
            .unwrap_or_default();
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// A script that runs, on the thread of whoever calls: it needs
/// [`Engine::THREAD_STACK_BYTES`] of stack.
pub struct Run {
    store: Store<Inside>,
    exports: Exports,
    _ticking: Ticking,
}

impl std::fmt::Debug for Run {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Run").finish_non_exhaustive()
    }
}

impl Run {
    /// Makes a memory for a script that may take so many `steps`: a call is one, and a turn of a loop
    /// one or two.
    pub fn new(
        engine: &Engine,
        host: Box<dyn Host>,
        surroundings: Surroundings,
        steps: u64,
    ) -> Result<Self, Stopped> {
        let ticking = engine.tick();
        let mut store = engine.store(host);
        let exports = engine.instance(&mut store, surroundings)?;
        exports
            .seed
            .call(&mut store, (rand::random(), rand::random()))?;
        let steps = i64::try_from(steps).unwrap_or(i64::MAX);
        exports.steps.call(&mut store, steps)?;
        Ok(Self {
            store,
            exports,
            _ticking: ticking,
        })
    }

    /// Starts `code`, the body of an async function, with `args`, a text in JSON.
    pub fn start(&mut self, code: &str, args: &str) -> Result<Step, Stopped> {
        let (code, length) = self.exports.give(&mut self.store, code.as_bytes())?;
        let (args, args_length) = self.exports.give(&mut self.store, args.as_bytes())?;
        let given = (code, length, args, args_length);
        let state = self.exports.run.call(&mut self.store, given)?;
        self.step(state)
    }

    /// Goes on with the answer to the call that waits by the number `id`.
    pub fn settle(&mut self, id: i32, answer: Result<&str, &Refusal>) -> Result<Step, Stopped> {
        let (has_failed, bytes) = match answer {
            Ok(text) => (0, text.as_bytes().to_vec()),
            Err(refusal) => (1, refusal.written()),
        };
        let (text, length) = self.exports.give(&mut self.store, &bytes)?;
        let given = (id, has_failed, text, length);
        let state = self.exports.settle.call(&mut self.store, given)?;
        self.step(state)
    }

    fn step(&mut self, state: i32) -> Result<Step, Stopped> {
        Ok(match state {
            0 => Step::Waits,
            1 => Step::Returned(self.exports.answer(&mut self.store)?),
            2 => Step::Failed(self.exports.answer(&mut self.store)?),
            3 => Step::ReturnedNothing,
            4 => {
                let message = self.exports.answer(&mut self.store)?;
                Step::DoesNotParse {
                    message: message.trim_start_matches("SyntaxError: ").to_string(),
                    line: self.exports.line.call(&mut self.store, ())?,
                    column: self.exports.column.call(&mut self.store, ())?,
                }
            }
            5 => Step::OutOfSteps,
            _ => return Err(Stopped::Engine(format!("unknown state {state}"))),
        })
    }

    /// How many steps it took until now, or until its host ended it.
    pub fn steps_taken(&mut self) -> Result<u64, Stopped> {
        // The host would end this call too.
        self.store.set_epoch_deadline(NOT_SOON);
        let taken = self.exports.steps_taken.call(&mut self.store, ());
        self.store.set_epoch_deadline(1);
        Ok(u64::try_from(taken?).unwrap_or_default())
    }
}
