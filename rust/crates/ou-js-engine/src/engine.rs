//! The engine of a process: compiled once, with a memory in which the language and the prelude are
//! ready.

use crate::doors::{self, Answer, Failure, Host, Inside, Stop};
use crate::run::Exports;
use crate::ticker::{Ticker, Ticking};
use parking_lot::Mutex;
use std::sync::Arc;
use wasmtime::{Config, InstancePre, Linker, Module, Store};

const WASM: &[u8] = include_bytes!("../engine/engine.wasm");

/// One function: it gets the doors to the host, and answers what `door.c` calls.
macro_rules! prelude {
    ($($part:literal),*) => {
        concat!(
            "(function (text, bytes, number, asciiOrder) {'use strict';\n",
            $(include_str!(concat!("../engine/prelude/", $part, ".js")),)*
            "\nreturn { begin, settle, describe };\n})",
        )
    };
}

/// What a script finds beside the language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surroundings {
    /// Everything: requests, waiting, hashes, languages, addresses.
    All,
    /// All but `axios`, `http` and `https`.
    WithoutRequests,
}

impl Surroundings {
    /// The prelude, and what stands in the scope of the scripts themselves.
    fn texts(self) -> (&'static str, &'static str) {
        match self {
            Self::All => (
                prelude!("host", "axios", "crypto", "intl", "web"),
                include_str!("../engine/prelude/script.js"),
            ),
            Self::WithoutRequests => (prelude!("host", "crypto", "intl", "web"), ""),
        }
    }
}

/// The stack of the compiled C code, which `engine/build.sh` puts first in the memory. Nothing is on
/// it between two calls.
pub(crate) const C_STACK_BYTES: usize = 16 * 1024 * 1024;
/// What of it a script's calls may use before they fail with a `RangeError`: some 10,000 calls deep.
const SCRIPT_STACK_BYTES: i32 = 6 * 1024 * 1024;
/// What the compiled code uses of its thread's own stack at most. The thread must have more.
const NATIVE_STACK_BYTES: usize = 16 * 1024 * 1024;
/// The stack for a thread that runs scripts.
const THREAD_STACK_BYTES: usize = NATIVE_STACK_BYTES + 4 * 1024 * 1024;

/// How many threads compile the engine: more take more memory and hardly less time.
const COMPILING_THREADS: usize = 4;

/// The engine could not be made ready.
#[derive(Debug, Clone, thiserror::Error)]
#[error("The script engine could not be started: {0}")]
pub struct EngineError(String);

impl From<wasmtime::Error> for EngineError {
    fn from(error: wasmtime::Error) -> Self {
        Self(format!("{error:#}"))
    }
}

/// QuickJS, compiled for this machine. Every run gets a copy of its memory.
pub struct Engine {
    wasmtime: wasmtime::Engine,
    module: InstancePre<Inside>,
    /// The memory behind the stack, with the language and the prelude in it: for scripts with
    /// requests and for scripts without.
    prepared: [Vec<u8>; 2],
    ticker: Ticker,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("prepared", &self.prepared.each_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

/// The host while the prelude is read, which asks for nothing.
struct Nobody;

impl Host for Nobody {
    fn call(&mut self, name: &str, _parts: &[&[u8]]) -> Result<Answer, Failure> {
        Err(Failure::Stopped(
            format!("the prelude asked for {name}").into(),
        ))
    }

    fn grow(&mut self, _bytes: usize) -> Result<(), Stop> {
        Ok(())
    }

    fn tick(&mut self) -> Result<(), Stop> {
        Ok(())
    }
}

impl Engine {
    /// The stack that a thread needs to run a script: the engine recurses on it.
    pub const THREAD_STACK_BYTES: usize = THREAD_STACK_BYTES;

    /// The engine of this process, made at its first use. That takes some tenths of a second.
    pub fn shared() -> Result<Arc<Self>, EngineError> {
        static SHARED: Mutex<Option<Arc<Engine>>> = Mutex::new(None);
        let mut shared = SHARED.lock();
        if let Some(engine) = &*shared {
            return Ok(Arc::clone(engine));
        }
        let engine = Arc::new(Self::on_a_thread_of_its_own()?);
        *shared = Some(Arc::clone(&engine));
        Ok(engine)
    }

    fn on_a_thread_of_its_own() -> Result<Self, EngineError> {
        std::thread::Builder::new()
            .name("ou-js-compile".to_string())
            .stack_size(THREAD_STACK_BYTES)
            .spawn(Self::new)
            .map_err(|error| EngineError(error.to_string()))?
            .join()
            .unwrap_or_else(|_| Err(EngineError("its thread ended".to_string())))
    }

    fn new() -> Result<Self, EngineError> {
        let mut config = Config::new();
        config
            .epoch_interruption(true)
            .max_wasm_stack(NATIVE_STACK_BYTES)
            // No script runs on such a stack, but it may not be the smaller one.
            .async_stack_size(NATIVE_STACK_BYTES)
            // Every run copies its memory, and a Runner's step may not write the file, one in memory
            // though it is, from which wasmtime would map it.
            .memory_init_cow(false)
            // What a trap says of the engine's inside helps nobody who reads a log.
            .wasm_backtrace_max_frames(None)
            .generate_address_map(false);
        let wasmtime = wasmtime::Engine::new(&config)?;
        let module = rayon::ThreadPoolBuilder::new()
            .num_threads(COMPILING_THREADS)
            .build()
            .map_err(|error| EngineError(error.to_string()))?
            .install(|| Module::new(&wasmtime, WASM))?;
        let mut linker = Linker::new(&wasmtime);
        doors::add_to(&mut linker)?;
        let module = linker.instantiate_pre(&module)?;
        let ticker =
            Ticker::start(wasmtime.clone()).map_err(|error| EngineError(error.to_string()))?;
        let mut engine = Self {
            wasmtime,
            module,
            prepared: [Vec::new(), Vec::new()],
            ticker,
        };
        engine.prepared = [
            engine.prepare(Surroundings::All)?,
            engine.prepare(Surroundings::WithoutRequests)?,
        ];
        Ok(engine)
    }

    /// The memory of an instance in which the language and the prelude are ready.
    fn prepare(&self, surroundings: Surroundings) -> Result<Vec<u8>, EngineError> {
        let (prelude, in_scope) = surroundings.texts();
        let _ticking = self.tick();
        let mut store = self.store(Box::new(Nobody));
        let exports = Exports::of(&mut store, &self.module)?;
        if !exports.start(&mut store, prelude, in_scope, SCRIPT_STACK_BYTES)? {
            let words = exports.answer(&mut store)?;
            return Err(EngineError(words));
        }
        let memory = exports.memory.data(&store);
        Ok(memory.get(C_STACK_BYTES..).unwrap_or_default().to_vec())
    }

    pub(crate) fn store(&self, host: Box<dyn Host>) -> Store<Inside> {
        let mut store = Store::new(&self.wasmtime, Inside::new(host));
        store.limiter(|inside| inside);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|mut store| {
            store
                .data_mut()
                .host
                .tick()
                .map_err(|stop| wasmtime::Error::new(doors::HostStop(stop)))?;
            Ok(wasmtime::UpdateDeadline::Continue(1))
        });
        store
    }

    /// An instance that has the prepared memory.
    pub(crate) fn instance(
        &self,
        store: &mut Store<Inside>,
        surroundings: Surroundings,
    ) -> wasmtime::Result<Exports> {
        const PAGE_BYTES: usize = 64 * 1024;
        let [all, without_requests] = &self.prepared;
        let prepared = match surroundings {
            Surroundings::All => all,
            Surroundings::WithoutRequests => without_requests,
        };
        let exports = Exports::of(store, &self.module)?;
        let wanted = C_STACK_BYTES + prepared.len();
        let missing = wanted.saturating_sub(exports.memory.data_size(&*store));
        exports
            .memory
            .grow(&mut *store, missing.div_ceil(PAGE_BYTES) as u64)?;
        exports.memory.write(&mut *store, C_STACK_BYTES, prepared)?;
        Ok(exports)
    }

    pub(crate) fn tick(&self) -> Ticking {
        self.ticker.tick()
    }
}

impl wasmtime::ResourceLimiter for Inside {
    fn memory_growing(
        &mut self,
        now: usize,
        wanted: usize,
        _most: Option<usize>,
    ) -> wasmtime::Result<bool> {
        // The stack is there for every run, and hardly any of it is ever used.
        let bytes = wanted.max(C_STACK_BYTES) - now.max(C_STACK_BYTES);
        self.host
            .grow(bytes)
            .map_err(|stop| wasmtime::Error::new(doors::HostStop(stop)))?;
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _now: usize,
        _wanted: usize,
        _most: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(true)
    }
}
