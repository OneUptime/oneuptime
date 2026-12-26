//! An iOS app's crash and hang stacks, symbolicated at ingest (#9922): Node's
//! `Common/Utils/Telemetry/AppleSymbolicate.ts` and
//! `Common/Server/Utils/Telemetry/AppleSymbolication.ts`.
//!
//! Ingest hands every mobile app fault's stack trace here before it is grouped: an Apple crash
//! report ([`crate::apple_crash_report`]) has each frame whose binary has an uploaded dSYM named
//! by its function, written as Apple's symbolicated reports write a frame beside its position:
//!
//! ```text
//! 0   MyApp   0x000000010003c1a4 0x100004000 + 229796 (CartViewController.checkout() + 120)
//! ```
//!
//! so the report still says where the frame was and reads by its function, and the exception
//! groups by function across releases. Anything else, and a report no dSYM resolves, is left as
//! it was.
//!
//! One app's crashes come from the same few builds, so each build's table is read once and kept
//! in memory, process-wide as Node kept it: up to [`CACHE_WEIGHT_LIMIT`] of them, the least
//! recently read dropped first, each for [`TABLE_TTL`]. A build with no dSYM is remembered as one
//! for [`MISSING_TTL`] only, so a dSYM uploaded after its build's first crash names the crashes
//! that follow within minutes. A build being read is read once for every ingest that asks for
//! it at the same time. Never fails: a read that fails leaves the stack as it was.

use crate::apple_crash_report::{
    is_apple_system_binary, parse_apple_crash_report, AppleCrashFrame, AppleCrashReport,
    ImagesOfFrames,
};
use crate::apple_symbols::{
    decode_apple_symbols, lookup_apple_symbol, normalize_apple_debug_id, AppleSymbolMatch,
    AppleSymbolTable,
};
use crate::long_readings::read_now;
use crate::swift_demangle::to_apple_symbol_display_name;
use async_trait::async_trait;
use futures::future::{BoxFuture, FutureExt, Shared};
use parking_lot::Mutex;
use sqlx::{PgPool, Row};
use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// How long a build's table is kept after it is read.
pub const TABLE_TTL: Duration = Duration::from_secs(30 * 60);
/// How long a build with no dSYM is remembered as one.
pub const MISSING_TTL: Duration = Duration::from_secs(2 * 60);
/// About how much memory the kept tables may take, in bytes.
pub const CACHE_WEIGHT_LIMIT: usize = 256 * 1024 * 1024;

/// About how many times as long as going over its text it takes to read the frames of a report, or
/// to name them.
pub(crate) const TIMES_OF_A_REPORT: usize = 100;

/// A report with its resolved frames written again (Node's `AppleSymbolicationResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbolicationResult {
    /// The report's text with the resolved frames written again.
    pub text: String,
    /// How many frames a dSYM resolved.
    pub resolved_frames: usize,
}

/// The binary UUIDs a report's frames could be resolved by, each once: the app's own binaries
/// and frameworks. Apple's are left out - no app's dSYMs hold them - so a crash asks for the few
/// builds of the app it was in (Node's `getAppleReportDebugIds`).
pub fn get_apple_report_debug_ids(report: &AppleCrashReport) -> Vec<String> {
    let images = ImagesOfFrames::new(&report.images);
    let mut debug_ids: Vec<String> = Vec::new();
    let mut asked: HashSet<usize> = HashSet::new();
    for frame in report.frames().filter(|frame| frame.offset.is_some()) {
        let Some(position) = images.position_of(frame) else {
            continue;
        };
        // Looked at once, for the first of its frames.
        let Some(image) = report
            .images
            .get(position)
            .filter(|_| asked.insert(position))
        else {
            continue;
        };
        let Some(debug_id) = image.debug_id.as_ref() else {
            continue;
        };
        if !is_apple_system_binary(&image.name, image.path.as_deref())
            && !debug_ids.contains(debug_id)
        {
            debug_ids.push(debug_id.clone());
        }
    }
    debug_ids
}

/// The function a frame is in (Node's `resolveAppleFrame`). Every frame but the innermost is a
/// return address: the instruction after a call, which is the next function's first when the
/// call was the last of its own, so it is looked up one byte earlier, as Apple's symbolicator
/// does; the offset into the function is the frame's own.
pub fn resolve_apple_frame(
    frame: &AppleCrashFrame,
    table: &AppleSymbolTable,
) -> Option<AppleSymbolMatch> {
    let offset = frame.offset?;
    let lookup_offset = if frame.index > 0 && offset > 0 {
        offset - 1
    } else {
        offset
    };
    let found = lookup_apple_symbol(table, lookup_offset)?;
    Some(AppleSymbolMatch {
        name: found.name,
        symbol_offset: found.symbol_offset + (offset - lookup_offset),
    })
}

/// JavaScript's `padEnd`, which counts UTF-16 code units.
fn pad_end(text: &str, width: usize) -> String {
    let units: usize = text.chars().map(char::len_utf16).sum();
    let mut padded = text.to_string();
    for _ in units..width {
        padded.push(' ');
    }
    padded
}

/// A frame written with the function it is in, beside its position (Node's
/// `formatSymbolicatedAppleFrame`).
pub fn format_symbolicated_apple_frame(
    frame: &AppleCrashFrame,
    function_name: &str,
    symbol_offset: u64,
) -> String {
    let offset = frame
        .offset
        .map_or_else(|| "null".to_string(), |offset| offset.to_string());
    let position = match (frame.address, frame.load_address) {
        (Some(address), Some(load_address)) => {
            format!("0x{address:016x} 0x{load_address:x} + {offset}")
        }
        _ => format!("{} + {offset}", frame.binary_name),
    };
    format!(
        "{}{} {position} ({function_name} + {symbol_offset})",
        pad_end(&frame.index.to_string(), 4),
        pad_end(&frame.binary_name, 30)
    )
}

/// The report with every frame a dSYM resolves named by its function (Node's
/// `symbolicateAppleReport`). A name is read as people read it (`display_name`: Swift's
/// demangled), and a name with no character left to show leaves its frame as it was.
pub fn symbolicate_apple_report<T: Borrow<AppleSymbolTable>>(
    report: &AppleCrashReport,
    tables: &HashMap<String, T>,
    display_name: fn(&str) -> String,
) -> AppleSymbolicationResult {
    let images = ImagesOfFrames::new(&report.images);
    let mut lines = report.lines.clone();
    let mut resolved_frames = 0;
    for frame in report.frames() {
        let table = images
            .position_of(frame)
            .and_then(|position| report.images.get(position))
            .and_then(|image| image.debug_id.as_ref())
            .and_then(|debug_id| tables.get(debug_id));
        let Some(table) = table else {
            continue;
        };
        let Some(found) = resolve_apple_frame(frame, table.borrow()) else {
            continue;
        };
        let shown = display_name(&found.name);
        let mut one_line = String::with_capacity(shown.len());
        let mut in_break = false;
        for c in shown.chars() {
            let line_break = matches!(c, '\r' | '\n');
            if !line_break {
                one_line.push(c);
            } else if !in_break {
                one_line.push(' ');
            }
            in_break = line_break;
        }
        let name = crate::swift_demangle::js_trim(&one_line);
        if name.is_empty() {
            continue;
        }
        if let Some(line) = lines.get_mut(frame.line_index) {
            *line = format_symbolicated_apple_frame(frame, name, found.symbol_offset);
            resolved_frames += 1;
        }
    }
    AppleSymbolicationResult {
        text: lines.join("\n"),
        resolved_frames,
    }
}

/// Where the builds' symbol tables are read from: the project's uploaded dSYMs.
#[async_trait]
pub trait AppleSymbolTableSource: Send + Sync {
    /// The tables of the builds named, by UUID: a build with no dSYM is absent.
    async fn symbol_tables(
        &self,
        project_id: &str,
        debug_ids: &[String],
    ) -> Result<HashMap<String, AppleSymbolTable>, String>;
}

/// The project's dSYMs in PostgreSQL's `"TelemetryDsym"` (Node's
/// `TelemetryDsymService.getSymbolTables`).
#[derive(Debug, Clone)]
pub struct PgAppleSymbolTables {
    pool: PgPool,
}

impl PgAppleSymbolTables {
    /// The tables on `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// The symbol tables of the builds a crash's frames name, by UUID; a UUID with no dSYM is not in
/// the map. The newest row of a UUID wins, as a racing double upload's newer row does in Node.
pub async fn read_symbol_tables(
    pool: &PgPool,
    project_id: &str,
    debug_ids: &[&str],
) -> Result<HashMap<String, AppleSymbolTable>, sqlx::Error> {
    let mut normalized: Vec<String> = Vec::new();
    for id in debug_ids {
        if let Some(norm) = normalize_apple_debug_id(id) {
            if !normalized.contains(&norm) {
                normalized.push(norm);
            }
        }
    }
    if normalized.is_empty() {
        return Ok(HashMap::new());
    }
    let limit = i64::try_from(normalized.len().saturating_mul(2)).unwrap_or(i64::MAX);
    let rows = sqlx::query(
        r#"SELECT "debugId" AS debug_id, "symbols" AS symbols
           FROM "TelemetryDsym"
           WHERE "projectId" = $1::uuid
             AND "debugId" = ANY($2)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&normalized)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut tables = HashMap::new();
    for row in rows {
        let raw_id: String = row.try_get("debug_id")?;
        let Some(debug_id) = normalize_apple_debug_id(&raw_id) else {
            continue;
        };
        if tables.contains_key(&debug_id) {
            continue;
        }
        let symbols: Option<String> = row.try_get("symbols")?;
        if let Some(table) = symbols.as_deref().and_then(decode_apple_symbols) {
            tables.insert(debug_id, table);
        }
    }
    Ok(tables)
}

#[async_trait]
impl AppleSymbolTableSource for PgAppleSymbolTables {
    async fn symbol_tables(
        &self,
        project_id: &str,
        debug_ids: &[String],
    ) -> Result<HashMap<String, AppleSymbolTable>, String> {
        let ids: Vec<&str> = debug_ids.iter().map(String::as_str).collect();
        read_symbol_tables(&self.pool, project_id, &ids)
            .await
            .map_err(|err| err.to_string())
    }
}

/// One kept build: its table (`None` for a build with no dSYM), until when, and its weight.
struct CachedTable {
    table: Option<Arc<AppleSymbolTable>>,
    expires_at: Instant,
    weight: usize,
    /// Its place in the read order: the smallest is dropped first.
    order: u64,
}

/// What a read gives every ingest that waits for it: the tables, shared.
type ReadTables = Arc<Result<HashMap<String, Arc<AppleSymbolTable>>, String>>;

/// A read under way, shared by every ingest that asks for one of its builds.
type SharedRead = Shared<BoxFuture<'static, ReadTables>>;

#[derive(Default)]
struct CacheState {
    tables: HashMap<String, CachedTable>,
    by_order: BTreeMap<u64, String>,
    next_order: u64,
    weight: usize,
    reading: HashMap<String, (u64, SharedRead)>,
    next_read: u64,
}

/// A table's rough size in memory: its offsets, and its names' characters.
fn weight_of(table: Option<&AppleSymbolTable>) -> usize {
    let Some(table) = table else {
        return 64;
    };
    let characters: usize = table
        .names
        .iter()
        .map(|name| name.chars().map(char::len_utf16).sum::<usize>())
        .sum();
    table
        .offsets
        .len()
        .saturating_mul(16)
        .saturating_add(characters.saturating_mul(2))
}

impl CacheState {
    fn forget(&mut self, key: &str) {
        if let Some(existing) = self.tables.remove(key) {
            self.weight = self.weight.saturating_sub(existing.weight);
            self.by_order.remove(&existing.order);
        }
    }

    fn remember(&mut self, key: &str, table: Option<Arc<AppleSymbolTable>>, now: Instant) {
        self.forget(key);
        let weight = weight_of(table.as_deref());
        // A table larger than the whole cache is read each time instead.
        if weight > CACHE_WEIGHT_LIMIT {
            return;
        }
        while self.weight + weight > CACHE_WEIGHT_LIMIT {
            let Some((_, oldest)) = self.by_order.pop_first() else {
                break;
            };
            if let Some(dropped) = self.tables.remove(&oldest) {
                self.weight = self.weight.saturating_sub(dropped.weight);
            }
        }
        let ttl = if table.is_some() {
            TABLE_TTL
        } else {
            MISSING_TTL
        };
        let order = self.next_order;
        self.next_order += 1;
        self.by_order.insert(order, key.to_string());
        self.tables.insert(
            key.to_string(),
            CachedTable {
                table,
                expires_at: now + ttl,
                weight,
                order,
            },
        );
        self.weight += weight;
    }

    /// A kept build still fresh, read again: the most recently read stays longest.
    fn fresh(&mut self, key: &str, now: Instant) -> Option<Option<Arc<AppleSymbolTable>>> {
        let order = self.next_order;
        let cached = self.tables.get_mut(key)?;
        if cached.expires_at <= now {
            return None;
        }
        self.by_order.remove(&cached.order);
        cached.order = order;
        self.by_order.insert(order, key.to_string());
        self.next_order += 1;
        Some(cached.table.clone())
    }
}

fn cache() -> &'static Mutex<CacheState> {
    static CACHE: OnceLock<Mutex<CacheState>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(CacheState::default()))
}

/// Forgets every kept table and every read under way (Node's `AppleSymbolication.clearCache`).
pub fn clear_cache() {
    *cache().lock() = CacheState::default();
}

fn key_of(project_id: &str, debug_id: &str) -> String {
    format!("{project_id}|{debug_id}")
}

/// Starts the read of the builds `debug_ids` names and marks them as being read, so an ingest
/// that asks for one of them while it is under way waits for it instead of reading the table
/// again (Node's `AppleSymbolication.readTables`).
///
/// The read runs as a task of its own, which keeps the tables it read and then takes its builds
/// out of the reads under way: whatever becomes of the ingest that started it, which may be
/// dropped before the read ends (its request cancelled), the read ends, its tables are kept and
/// the next ingest of a build it failed to read reads it again. A Node promise always reached
/// its `finally`; a Rust future that is dropped does not.
fn start_read(
    state: &mut CacheState,
    source: Arc<dyn AppleSymbolTableSource>,
    project_id: &str,
    debug_ids: Vec<String>,
) -> SharedRead {
    let number = state.next_read;
    state.next_read += 1;
    let keys: Vec<String> = debug_ids.iter().map(|id| key_of(project_id, id)).collect();
    let task_keys = keys.clone();
    let project = project_id.to_string();
    let work = async move {
        let outcome: Result<HashMap<String, Arc<AppleSymbolTable>>, String> = source
            .symbol_tables(&project, &debug_ids)
            .await
            .map(|tables| {
                tables
                    .into_iter()
                    .map(|(debug_id, table)| (debug_id, Arc::new(table)))
                    .collect()
            });
        let mut state = cache().lock();
        if let Ok(tables_read) = &outcome {
            let now = Instant::now();
            for (debug_id, key) in debug_ids.iter().zip(&task_keys) {
                state.remember(key, tables_read.get(debug_id).cloned(), now);
            }
        }
        // A read that failed is taken out too: the next ingest reads the table again. An entry
        // a later read put in its place is left alone.
        for key in &task_keys {
            if state
                .reading
                .get(key)
                .is_some_and(|(read, _)| *read == number)
            {
                state.reading.remove(key);
            }
        }
        Arc::new(outcome)
    };
    let read: SharedRead = match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            let task = runtime.spawn(work);
            async move {
                task.await.unwrap_or_else(|err| {
                    Arc::new(Err(format!(
                        "the read of the symbol tables did not finish: {err}"
                    )))
                })
            }
            .boxed()
            .shared()
        }
        // No runtime to run it on: it is read where it is awaited.
        Err(_) => work.boxed().shared(),
    };
    for key in keys {
        state.reading.insert(key, (number, read.clone()));
    }
    read
}

/// The tables of the builds named, by UUID: a build with no dSYM is absent (Node's
/// `AppleSymbolication.getTables`). A build another ingest is reading is waited for, not read
/// again; when that read fails, this fails with it, as it would have had it read the table
/// itself: every ingest of a wave reading the table again after a failed read would be the wave
/// of reads over again.
pub async fn get_tables(
    source: Arc<dyn AppleSymbolTableSource>,
    project_id: &str,
    debug_ids: &[String],
) -> Result<HashMap<String, Arc<AppleSymbolTable>>, String> {
    let mut tables: HashMap<String, Arc<AppleSymbolTable>> = HashMap::new();
    // Each build not kept, with the read it is waited for: this ingest's own, or another's.
    let mut awaited: Vec<(String, SharedRead)> = Vec::new();
    {
        let now = Instant::now();
        let mut state = cache().lock();
        let mut to_read: Vec<String> = Vec::new();
        for debug_id in debug_ids {
            let key = key_of(project_id, debug_id);
            if let Some(cached) = state.fresh(&key, now) {
                if let Some(table) = cached {
                    tables.insert(debug_id.clone(), table);
                }
                continue;
            }
            if let Some((_, read)) = state.reading.get(&key) {
                awaited.push((debug_id.clone(), read.clone()));
                continue;
            }
            to_read.push(debug_id.clone());
        }
        if !to_read.is_empty() {
            let read = start_read(&mut state, source, project_id, to_read.clone());
            awaited.extend(to_read.into_iter().map(|debug_id| (debug_id, read.clone())));
        }
    }

    for (debug_id, read) in awaited {
        let outcome = read.await;
        match outcome.as_ref() {
            Ok(tables_read) => {
                if let Some(table) = tables_read.get(&debug_id) {
                    tables.insert(debug_id, Arc::clone(table));
                }
            }
            Err(err) => return Err(err.clone()),
        }
    }

    Ok(tables)
}

/// A stack trace with every frame a dSYM resolves named by its function, or `None` when it is
/// no Apple crash report or no frame of it resolved (Node's
/// `AppleSymbolication.symbolicateStackTrace`). Never fails: a read that fails is logged and the
/// stack is kept as it was sent.
pub async fn symbolicate_stack_trace(
    source: Arc<dyn AppleSymbolTableSource>,
    project_id: &str,
    stack_trace: &str,
) -> Option<String> {
    let length = stack_trace.len();
    let report = read_now(TIMES_OF_A_REPORT, length, || {
        parse_apple_crash_report(stack_trace)
    })?;
    let debug_ids = get_apple_report_debug_ids(&report);
    if debug_ids.is_empty() {
        return None;
    }
    let tables = match get_tables(source, project_id, &debug_ids).await {
        Ok(tables) => tables,
        Err(err) => {
            tracing::warn!(
                "Could not symbolicate an iOS stack trace; it is kept as it was sent: {err}"
            );
            return None;
        }
    };
    if tables.is_empty() {
        return None;
    }
    let result = read_now(TIMES_OF_A_REPORT, length, || {
        symbolicate_apple_report(&report, &tables, to_apple_symbol_display_name)
    });
    (result.resolved_frames > 0).then_some(result.text)
}
