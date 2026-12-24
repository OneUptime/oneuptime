//! What a script may ask for, and what it is told.

use std::error::Error;
use wasmtime::{Caller, Linker, Memory};

/// How many parts a call has at most, as in `door.c`.
const MOST_PARTS: usize = 8;

/// Why a host ends a run. [`crate::Stopped::Host`] gives it back.
pub type Stop = Box<dyn Error + Send + Sync>;

/// The answer to a call of the prelude's `text`, `bytes` or `number`.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// A text, or the bytes of an array.
    Bytes(Vec<u8>),
    /// A number.
    Number(f64),
}

impl Answer {
    /// What a call gets that asks for nothing.
    pub fn nothing() -> Self {
        Self::Bytes(Vec::new())
    }
}

impl From<String> for Answer {
    fn from(text: String) -> Self {
        Self::Bytes(text.into_bytes())
    }
}

/// The class of the error a script gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalKind {
    /// `Error`
    Error,
    /// `TypeError`
    Type,
    /// `RangeError`
    Range,
    /// `SyntaxError`
    Syntax,
}

/// An error for the script, which it can catch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// Its class.
    pub kind: RefusalKind,
    /// Its message.
    pub message: String,
}

impl Refusal {
    /// A plain `Error`.
    pub fn new(message: impl Into<String>) -> Self {
        Self::of(RefusalKind::Error, message)
    }

    /// An error of a class.
    pub fn of(kind: RefusalKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// As the door writes it: a letter for its class, then its message.
    pub(crate) fn written(&self) -> Vec<u8> {
        let kind = match self.kind {
            RefusalKind::Error => 'E',
            RefusalKind::Type => 'T',
            RefusalKind::Range => 'R',
            RefusalKind::Syntax => 'S',
        };
        format!("{kind}{}", self.message).into_bytes()
    }
}

/// Why a call has no answer.
#[derive(Debug)]
pub enum Failure {
    /// The script gets an error.
    Refused(Refusal),
    /// The run ends.
    Stopped(Stop),
}

impl From<Refusal> for Failure {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

/// Who answers a script and says how long it goes on.
pub trait Host: Send {
    /// Answers the call `name` of the prelude, whose parts are texts in UTF-8 or bytes.
    fn call(&mut self, name: &str, parts: &[&[u8]]) -> Result<Answer, Failure>;

    /// The script's memory is about to take `bytes` more. An error ends the run.
    fn grow(&mut self, bytes: usize) -> Result<(), Stop>;

    /// Called every few milliseconds while the script computes. An error ends the run.
    fn tick(&mut self) -> Result<(), Stop>;
}

/// What stands beside a script's memory.
pub(crate) struct Inside {
    pub(crate) host: Box<dyn Host>,
    /// The answer that the script takes next.
    reply: Vec<u8>,
}

impl Inside {
    pub(crate) fn new(host: Box<dyn Host>) -> Self {
        Self {
            host,
            reply: Vec::new(),
        }
    }
}

/// A host that ended the run, on its way through `wasmtime`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct HostStop(pub(crate) Stop);

fn memory_of(caller: &mut Caller<'_, Inside>) -> wasmtime::Result<Memory> {
    caller
        .get_export("memory")
        .and_then(wasmtime::Extern::into_memory)
        .ok_or_else(|| wasmtime::Error::msg("the engine has no memory"))
}

/// The bytes that a pair of address and length, itself at `at`, names.
fn part(memory: &[u8], at: usize) -> Option<&[u8]> {
    let word = |at: usize| {
        let bytes = memory.get(at..at.checked_add(4)?)?;
        usize::try_from(u32::from_le_bytes(bytes.try_into().ok()?)).ok()
    };
    let (from, length) = (word(at)?, word(at.checked_add(4)?)?);
    memory.get(from..from.checked_add(length)?)
}

fn call(caller: &mut Caller<'_, Inside>, at: u32, count: u32) -> wasmtime::Result<i32> {
    let memory = memory_of(caller)?;
    let (memory, inside) = memory.data_and_store_mut(caller);
    let outside = || wasmtime::Error::msg("a call names memory that is not there");
    let (at, count) = (at as usize, (count as usize).min(MOST_PARTS));
    let mut parts = [&[][..]; MOST_PARTS];
    for (index, given) in parts.iter_mut().take(count).enumerate() {
        *given = part(memory, at.saturating_add(8 * index)).ok_or_else(outside)?;
    }
    let (name, parts) = parts[..count].split_first().ok_or_else(outside)?;
    let name = std::str::from_utf8(name).unwrap_or_default();
    let (reply, is_refused) = match inside.host.call(name, parts) {
        Ok(Answer::Bytes(bytes)) => (bytes, false),
        Ok(Answer::Number(number)) => (number.to_le_bytes().to_vec(), false),
        Err(Failure::Refused(refusal)) => (refusal.written(), true),
        Err(Failure::Stopped(stop)) => return Err(wasmtime::Error::new(HostStop(stop))),
    };
    let size = i32::try_from(reply.len())
        .map_err(|_| wasmtime::Error::msg("an answer is larger than the engine's memory"))?;
    inside.reply = reply;
    Ok(if is_refused { -1 - size } else { size })
}

/// The clocks: 0 is the time of day, everything else only counts on.
fn nanoseconds(clock: i32) -> u64 {
    use std::sync::LazyLock;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    let since = match clock {
        0 => SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
        _ => START.elapsed(),
    };
    u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
}

/// The answer to a call for something that is not there, such as a file (`EBADF`).
const NOT_THERE: i32 = 8;

/// Gives the engine its doors: two of ours, and the clock and the random numbers that the C library
/// under it asks for. Its files are not there.
pub(crate) fn add_to(linker: &mut Linker<Inside>) -> wasmtime::Result<()> {
    linker.func_wrap("ou", "call", |mut caller: Caller<'_, Inside>, at, count| {
        call(&mut caller, at, count)
    })?;
    linker.func_wrap("ou", "take", |mut caller: Caller<'_, Inside>, into: u32| {
        let memory = memory_of(&mut caller)?;
        let reply = std::mem::take(&mut caller.data_mut().reply);
        memory.write(&mut caller, into as usize, &reply)?;
        Ok(())
    })?;
    const WASI: &str = "wasi_snapshot_preview1";
    linker.func_wrap(
        WASI,
        "clock_time_get",
        |mut caller: Caller<'_, Inside>, clock: i32, _precision: i64, into: u32| {
            let memory = memory_of(&mut caller)?;
            memory.write(
                &mut caller,
                into as usize,
                &nanoseconds(clock).to_le_bytes(),
            )?;
            Ok(0)
        },
    )?;
    linker.func_wrap(
        WASI,
        "random_get",
        |mut caller: Caller<'_, Inside>, into: u32, length: u32| {
            let memory = memory_of(&mut caller)?;
            let (from, length) = (into as usize, length as usize);
            let wanted = memory
                .data_mut(&mut caller)
                .get_mut(from..from.saturating_add(length))
                .ok_or_else(|| wasmtime::Error::msg("random numbers for memory not there"))?;
            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, wanted);
            Ok(0)
        },
    )?;
    linker.func_wrap(WASI, "proc_exit", |code: i32| -> wasmtime::Result<()> {
        Err(wasmtime::Error::msg(format!(
            "the engine ended itself with {code}"
        )))
    })?;
    // The C library ends the engine when it cannot ask for its environment: it is an empty one.
    linker.func_wrap(WASI, "environ_get", |_: i32, _: i32| 0)?;
    linker.func_wrap(
        WASI,
        "environ_sizes_get",
        |mut caller: Caller<'_, Inside>, count: u32, bytes: u32| {
            let memory = memory_of(&mut caller)?;
            memory.write(&mut caller, count as usize, &[0; 4])?;
            memory.write(&mut caller, bytes as usize, &[0; 4])?;
            Ok(0)
        },
    )?;
    linker.func_wrap(WASI, "fd_close", |_: i32| NOT_THERE)?;
    linker.func_wrap(WASI, "fd_fdstat_get", |_: i32, _: i32| NOT_THERE)?;
    linker.func_wrap(WASI, "fd_seek", |_: i32, _: i64, _: i32, _: i32| NOT_THERE)?;
    linker.func_wrap(WASI, "fd_write", |_: i32, _: i32, _: i32, _: i32| NOT_THERE)?;
    linker.func_wrap(WASI, "poll_oneoff", |_: i32, _: i32, _: i32, _: i32| {
        NOT_THERE
    })?;
    Ok(())
}
