//! Names-and-addresses recognizer, URL-aware text placement, recognition maps, and process-wide
//! lazy model loader with idle memory release (Node's `Model/EntityRecognizer.ts` and
//! `Model/NameAddressRecognizer.ts`).

use super::bert_onnx::{ModelBatch, ModelBatchResult, QuantizedBertNer};
use super::budget::ModelStoreBudget;
use super::decoder::{decode_entities, plan_chunks, softmax_rows, Chunk, LABELS};
use super::manifest::{
    check_model_files, model_directory, ModelFilesCheck, MODEL_LICENCE, MODEL_NAME,
    VOCABULARY_FILE_NAME,
};
use super::wordpiece::{WordPieceToken, WordPieceTokenizer};
use crate::field_classifier::ModelRecognitions;
use crate::recognized_entity::{reading_for_model, ModelReading, RecognizedEntity};
use std::collections::{HashMap, HashSet};
use std::fmt;
#[cfg(any(test, feature = "testkit"))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

/// Maximum length of one text read by the model, in UTF-16 code units (`MODEL_MAX_TEXT_LENGTH`).
pub const MODEL_MAX_TEXT_LENGTH: usize = 16_384;

/// Maximum packed pieces in one inference batch (`rows * width`).
pub const MAX_BATCH_TOKENS: usize = 1_024;

/// Maximum chunk rows packed into one inference batch.
pub const MAX_BATCH_ROWS: usize = 16;

/// How long a process waits before retrying a model that failed to load (15 minutes).
pub const RETRY_AFTER_DURATION: Duration = Duration::from_secs(15 * 60);

/// How long loaded weights stay in memory after the last batch before being released (10 minutes).
pub const IDLE_RELEASE_DURATION: Duration = Duration::from_secs(10 * 60);

/// Recognizer interface implemented by [`NameAddressRecognizer`], [`UnavailableRecognizer`], and
/// deterministic test fakes (`EntityRecognizer`).
pub trait EntityRecognizer: Send + Sync {
    /// Finds person names and street addresses in each text it finishes whole before `budget` runs
    /// out. A text read with nothing in it maps to an empty `Vec`; a text not read has no entry.
    fn recognize(
        &self,
        texts: &[String],
        budget: &ModelStoreBudget,
    ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String>;
}

/// Low-level batch runner executed by [`NameAddressRecognizer`].
pub trait ModelRunner: Send + Sync {
    fn run(&self, batch: ModelBatch) -> Result<ModelBatchResult, String>;
}

impl<F> ModelRunner for F
where
    F: Fn(ModelBatch) -> Result<ModelBatchResult, String> + Send + Sync,
{
    fn run(&self, batch: ModelBatch) -> Result<ModelBatchResult, String> {
        (self)(batch)
    }
}

/// Slices a prefix of `text` containing at most `max_utf16_units` UTF-16 code units, matching
/// JavaScript `text.slice(0, max_utf16_units)` without splitting UTF-8 code points.
fn slice_utf16_prefix(text: &str, max_utf16_units: usize) -> &str {
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_utf16_units {
            return &text[..byte_idx];
        }
        units += ch_units;
    }
    text
}

struct TextWork {
    text: String,
    bounded: String,
    tokens: Vec<WordPieceToken>,
    probabilities: Vec<f32>,
    chunks_left: usize,
}

struct ChunkWork {
    work_index: usize,
    chunk: Chunk,
}

/// Tokenizes, chunks, batches, runs the quantized BERT model, and decodes BIO tags into
/// [`RecognizedEntity`] spans (`NameAddressRecognizer`).
pub struct NameAddressRecognizer {
    tokenizer: Arc<WordPieceTokenizer>,
    runner: Arc<dyn ModelRunner>,
    now_ms: Arc<dyn Fn() -> f64 + Send + Sync>,
}

impl fmt::Debug for NameAddressRecognizer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NameAddressRecognizer")
            .field("tokenizer", &self.tokenizer)
            .finish_non_exhaustive()
    }
}

impl NameAddressRecognizer {
    /// Builds a recognizer backed by `tokenizer` and `runner` using a monotonic clock.
    pub fn new(tokenizer: Arc<WordPieceTokenizer>, runner: Arc<dyn ModelRunner>) -> Self {
        let epoch = Instant::now();
        Self::with_clock(
            tokenizer,
            runner,
            Arc::new(move || epoch.elapsed().as_secs_f64() * 1000.0),
        )
    }

    /// Builds a recognizer with an explicit millisecond clock (for deterministic budget tests).
    pub fn with_clock(
        tokenizer: Arc<WordPieceTokenizer>,
        runner: Arc<dyn ModelRunner>,
        now_ms: Arc<dyn Fn() -> f64 + Send + Sync>,
    ) -> Self {
        Self {
            tokenizer,
            runner,
            now_ms,
        }
    }

    fn width_of(item: &ChunkWork) -> usize {
        item.chunk.end - item.chunk.start + 2
    }

    fn build_batch(&self, works: &[TextWork], batch: &[&ChunkWork], width: usize) -> ModelBatch {
        let rows = batch.len();
        let pad = i64::from(self.tokenizer.pad_id);
        let cls = i64::from(self.tokenizer.cls_id);
        let sep = i64::from(self.tokenizer.sep_id);

        let mut input_ids = vec![pad; rows * width];
        let mut attention_mask = vec![0i64; rows * width];

        for (row, item) in batch.iter().enumerate() {
            let base = row * width;
            let Chunk { start, end, .. } = item.chunk;
            input_ids[base] = cls;
            attention_mask[base] = 1;
            let tokens = &works[item.work_index].tokens;
            for index in start..end {
                input_ids[base + 1 + index - start] = i64::from(tokens[index].id);
                attention_mask[base + 1 + index - start] = 1;
            }
            input_ids[base + 1 + end - start] = sep;
            attention_mask[base + 1 + end - start] = 1;
        }

        ModelBatch {
            input_ids,
            attention_mask,
            token_type_ids: vec![0i64; rows * width],
            rows,
            width,
        }
    }

    fn take_probabilities(
        works: &mut [TextWork],
        batch: &[&ChunkWork],
        width: usize,
        mut result: ModelBatchResult,
    ) -> Result<(), String> {
        let labels = LABELS.len();
        if result.labels != labels {
            return Err(format!(
                "The model gave {} labels for each piece; it has {labels}.",
                result.labels
            ));
        }

        softmax_rows(&mut result.logits, labels);

        for (row, item) in batch.iter().enumerate() {
            let Chunk {
                start,
                end,
                own_start,
                own_end,
            } = item.chunk;
            let work = &mut works[item.work_index];
            for index in start.max(own_start)..end.min(own_end) {
                let from = (row * width + 1 + index - start) * labels;
                let dst = index * labels;
                if let (Some(src_slice), Some(dst_slice)) = (
                    result.logits.get(from..from + labels),
                    work.probabilities.get_mut(dst..dst + labels),
                ) {
                    dst_slice.copy_from_slice(src_slice);
                }
            }
            work.chunks_left = work.chunks_left.saturating_sub(1);
        }

        Ok(())
    }
}

impl EntityRecognizer for NameAddressRecognizer {
    fn recognize(
        &self,
        texts: &[String],
        budget: &ModelStoreBudget,
    ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
        let mut found: HashMap<String, Vec<RecognizedEntity>> = HashMap::new();
        let mut works: Vec<TextWork> = Vec::new();
        let mut chunks: Vec<ChunkWork> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();

        for text in texts {
            if !seen.insert(text.as_str()) {
                continue;
            }
            let bounded = slice_utf16_prefix(text, MODEL_MAX_TEXT_LENGTH).to_string();
            let tokens = self.tokenizer.tokenize(&bounded);
            let planned = plan_chunks(&tokens);
            let work_index = works.len();
            let chunks_left = planned.len();
            works.push(TextWork {
                text: text.clone(),
                bounded,
                probabilities: vec![0.0f32; tokens.len() * LABELS.len()],
                tokens,
                chunks_left,
            });
            if planned.is_empty() {
                found.insert(text.clone(), Vec::new());
                continue;
            }
            for chunk in planned {
                chunks.push(ChunkWork { work_index, chunk });
            }
        }

        let mut next = 0usize;
        while next < chunks.len() {
            if !budget.can_spend() {
                break;
            }

            let mut batch: Vec<&ChunkWork> = vec![&chunks[next]];
            let mut width = Self::width_of(&chunks[next]);
            next += 1;

            while next < chunks.len() && batch.len() < MAX_BATCH_ROWS {
                let next_width = width.max(Self::width_of(&chunks[next]));
                if (batch.len() + 1) * next_width > MAX_BATCH_TOKENS {
                    break;
                }
                batch.push(&chunks[next]);
                width = next_width;
                next += 1;
            }

            let model_batch = self.build_batch(&works, &batch, width);
            let started = (self.now_ms)();
            let run_result = self.runner.run(model_batch);
            match run_result {
                Ok(result) => {
                    let charged = if result.elapsed_ms.is_finite() && result.elapsed_ms >= 0.0 {
                        result.elapsed_ms
                    } else {
                        (self.now_ms)() - started
                    };
                    budget.charge(charged);
                    Self::take_probabilities(&mut works, &batch, width, result)?;
                }
                Err(err) => {
                    budget.charge((self.now_ms)() - started);
                    return Err(err);
                }
            }
        }

        for work in &works {
            if work.chunks_left == 0 && !found.contains_key(&work.text) {
                found.insert(
                    work.text.clone(),
                    decode_entities(&work.bounded, &work.tokens, &work.probabilities),
                );
            }
        }

        budget.note_values(works.len(), found.len());
        Ok(found)
    }
}

/// Runs `recognizer` on URL-decoded readings of `texts` (`reading_for_model`) and maps every
/// detected span back onto UTF-16 offsets in the original written strings (`recognizeAsWritten`).
pub fn recognize_as_written(
    recognizer: &dyn EntityRecognizer,
    texts: &[String],
    budget: &ModelStoreBudget,
) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
    let mut readings: Vec<ModelReading> = Vec::with_capacity(texts.len());
    let mut to_read: Vec<String> = Vec::new();
    let mut asked: HashSet<String> = HashSet::new();

    for text in texts {
        let reading = reading_for_model(text);
        if asked.insert(reading.text.clone()) {
            to_read.push(reading.text.clone());
        }
        readings.push(reading);
    }

    let found = recognizer.recognize(&to_read, budget)?;
    let mut placed: HashMap<String, Vec<RecognizedEntity>> = HashMap::new();

    for (text, reading) in texts.iter().zip(readings.iter()) {
        let Some(entities) = found.get(&reading.text) else {
            continue;
        };
        let mapped = if reading.text == *text {
            entities.clone()
        } else {
            entities
                .iter()
                .map(|entity| RecognizedEntity {
                    data_type: entity.data_type,
                    start: reading.to_written(entity.start),
                    end: reading.to_written(entity.end),
                    score: entity.score,
                })
                .collect()
        };
        placed.insert(text.clone(), mapped);
    }

    Ok(placed)
}

/// Recognized entities keyed by text (`RecognitionMap`).
#[derive(Debug, Clone, Default)]
pub struct RecognitionMap {
    entities: HashMap<String, Vec<RecognizedEntity>>,
}

impl RecognitionMap {
    /// Wraps a recognized map.
    pub fn new(entities: HashMap<String, Vec<RecognizedEntity>>) -> Self {
        Self { entities }
    }

    /// Looks up recognized entities for `text`.
    pub fn get(&self, text: &str) -> Option<&[RecognizedEntity]> {
        self.entities.get(text).map(Vec::as_slice)
    }

    /// Whether the model found at least one entity across all texts it read.
    pub fn has_entities(&self) -> bool {
        self.entities.values().any(|list| !list.is_empty())
    }
}

impl ModelRecognitions for RecognitionMap {
    fn recognized_in(&self, text: &str) -> Option<&[RecognizedEntity]> {
        self.get(text)
    }
}

#[derive(Default)]
struct CollectingState {
    ordered: Vec<String>,
    seen: HashSet<String>,
}

/// Records every text that a first classification pass asks the model about
/// (`CollectingRecognitions`).
#[derive(Default)]
pub struct CollectingRecognitions {
    state: Mutex<CollectingState>,
}

impl fmt::Debug for CollectingRecognitions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ordered
            .len();
        f.debug_struct("CollectingRecognitions")
            .field("collected_count", &count)
            .finish()
    }
}

impl CollectingRecognitions {
    /// Creates an empty collector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Distinct texts asked for, in first-seen order.
    pub fn texts(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ordered
            .clone()
    }
}

impl ModelRecognitions for CollectingRecognitions {
    fn recognized_in(&self, text: &str) -> Option<&[RecognizedEntity]> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.seen.insert(text.to_string()) {
            state.ordered.push(text.to_string());
        }
        None
    }
}

/// Recognizer used when the model cannot run on this server or probe (`UnavailableRecognizer`).
#[derive(Debug, Clone)]
pub struct UnavailableRecognizer {
    reason: String,
}

impl UnavailableRecognizer {
    /// Creates an unavailable recognizer that records `reason` once free text is encountered.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl EntityRecognizer for UnavailableRecognizer {
    fn recognize(
        &self,
        texts: &[String],
        budget: &ModelStoreBudget,
    ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
        budget.note_unavailable(&self.reason, texts.len());
        Ok(HashMap::new())
    }
}

/// Result of resolving the process's names-and-addresses recognizer (`RecognizerAvailability`).
pub enum RecognizerAvailability {
    /// Ready recognizer instance.
    Available(Arc<dyn EntityRecognizer>),
    /// Reason the model could not run, in a sentence fragment a scan warning carries.
    Unavailable { reason: String },
}

impl fmt::Debug for RecognizerAvailability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Available(_) => f.write_str("RecognizerAvailability::Available(..)"),
            Self::Unavailable { reason } => f
                .debug_struct("RecognizerAvailability::Unavailable")
                .field("reason", reason)
                .finish(),
        }
    }
}

/// Options for loading the process-wide names-and-addresses recognizer (`LoadOptions`).
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    /// Directory containing the pinned model files (defaults to `DATA_SECURITY_MODEL_DIRECTORY`
    /// or `/usr/src/DataSecurityModel`).
    pub directory: Option<String>,
    /// Idle duration after which loaded ONNX weights are released from memory (defaults to 10m).
    pub idle_release: Option<Duration>,
}

struct EngineSlot {
    model: Option<Arc<QuantizedBertNer>>,
    last_used: Instant,
    reaper_running: bool,
    closed: bool,
}

struct ManagedModelRunner {
    directory: PathBuf,
    idle_release: Duration,
    slot: Mutex<EngineSlot>,
    wake: Condvar,
    /// Serializes inference batches on one core per process, matching Node's single worker thread
    /// so concurrent scans do not contend across cores and `elapsed_ms` reflects compute time.
    run_lock: Mutex<()>,
}

impl ManagedModelRunner {
    fn new(directory: PathBuf, idle_release: Duration) -> Result<Arc<Self>, String> {
        let runner = Arc::new(Self {
            directory,
            idle_release,
            slot: Mutex::new(EngineSlot {
                model: None,
                last_used: Instant::now(),
                reaper_running: false,
                closed: false,
            }),
            wake: Condvar::new(),
            run_lock: Mutex::new(()),
        });
        // Load immediately so a broken/unreadable model fails before a scan relies on it.
        let _ = runner.ensure_model()?;
        Ok(runner)
    }

    fn ensure_model(self: &Arc<Self>) -> Result<Arc<QuantizedBertNer>, String> {
        {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(model) = slot.model.as_ref().map(Arc::clone) {
                slot.last_used = Instant::now();
                return Ok(model);
            }
        }

        let loaded = Arc::new(QuantizedBertNer::load_from_dir(&self.directory)?);
        let should_spawn_reaper;
        {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if slot.closed {
                return Err("the model was closed".to_string());
            }
            if let Some(existing) = slot.model.as_ref().map(Arc::clone) {
                slot.last_used = Instant::now();
                return Ok(existing);
            }
            slot.model = Some(Arc::clone(&loaded));
            slot.last_used = Instant::now();
            should_spawn_reaper = !slot.reaper_running;
            if should_spawn_reaper {
                slot.reaper_running = true;
            }
        }

        if should_spawn_reaper {
            let weak: Weak<Self> = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("ou-ner-idle".to_string())
                .spawn(move || Self::reaper_loop(weak));
        }

        Ok(loaded)
    }

    fn reaper_loop(weak: Weak<Self>) {
        loop {
            let Some(runner) = weak.upgrade() else {
                return;
            };
            let mut slot = runner.slot.lock().unwrap_or_else(|e| e.into_inner());
            if slot.closed || slot.model.is_none() {
                slot.reaper_running = false;
                return;
            }
            let elapsed = slot.last_used.elapsed();
            if elapsed >= runner.idle_release {
                slot.model = None;
                slot.reaper_running = false;
                return;
            }
            let wait = runner.idle_release.saturating_sub(elapsed);
            let (guard, _) = runner
                .wake
                .wait_timeout(slot, wait)
                .unwrap_or_else(|e| e.into_inner());
            drop(guard);
        }
    }

    #[cfg(test)]
    fn is_running(&self) -> bool {
        self.slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .model
            .is_some()
    }

    fn close(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        slot.closed = true;
        slot.model = None;
        self.wake.notify_all();
    }
}

impl ModelRunner for Arc<ManagedModelRunner> {
    fn run(&self, batch: ModelBatch) -> Result<ModelBatchResult, String> {
        let _serial = self.run_lock.lock().unwrap_or_else(|e| e.into_inner());
        let model = self.ensure_model()?;
        let result = model.run_batch(&batch);
        {
            let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            slot.last_used = Instant::now();
        }
        result
    }
}

struct ProcessModelState {
    recognizer: Arc<dyn EntityRecognizer>,
    managed: Arc<ManagedModelRunner>,
}

struct ProcessModelFailure {
    reason: String,
    at: Instant,
}

#[derive(Default)]
struct GlobalModelCell {
    state: Option<ProcessModelState>,
    failure: Option<ProcessModelFailure>,
}

static GLOBAL_MODEL: LazyLock<Mutex<GlobalModelCell>> =
    LazyLock::new(|| Mutex::new(GlobalModelCell::default()));

/// Serializes first-time verification and ONNX weight loading across concurrent scans so only
/// one caller loads the ~97 MB model while peers wait and reuse the cached recognizer.
/// Always acquired before [`GLOBAL_MODEL`] whenever both locks are needed.
static LOADING: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// Loads a [`NameAddressRecognizer`] directly from `directory` (`vocab.txt`, `config.json`,
/// `model_quantized.onnx`) without pinned SHA-256 verification.
///
/// Intended for deterministic synthetic ONNX model tests; production code must use
/// [`get_name_address_recognizer`], which verifies every pinned file first.
#[cfg(any(test, feature = "testkit"))]
pub fn load_name_address_recognizer_unverified(
    directory: &Path,
    idle_release: Option<Duration>,
) -> Result<Arc<dyn EntityRecognizer>, String> {
    let vocab_path = directory.join(VOCABULARY_FILE_NAME);
    let vocab_text = std::fs::read_to_string(&vocab_path)
        .map_err(|e| format!("failed to read {}: {e}", vocab_path.display()))?;
    let tokenizer = Arc::new(WordPieceTokenizer::from_vocab_text(&vocab_text)?);
    let managed = ManagedModelRunner::new(
        directory.to_path_buf(),
        idle_release.unwrap_or(IDLE_RELEASE_DURATION),
    )?;
    Ok(Arc::new(NameAddressRecognizer::new(
        tokenizer,
        Arc::new(managed),
    )))
}

/// Returns the process-wide names-and-addresses recognizer, lazily verifying the pinned files and
/// loading on first use (`getNameAddressRecognizer`).
///
/// Failures are remembered for [`RETRY_AFTER_DURATION`] (15 minutes) so a server or probe without
/// the model does not re-check the filesystem on every scan.
pub fn get_name_address_recognizer(options: LoadOptions) -> RecognizerAvailability {
    get_name_address_recognizer_with(options, check_model_files)
}

fn cached_availability(cell: &GlobalModelCell) -> Option<RecognizerAvailability> {
    if let Some(state) = &cell.state {
        return Some(RecognizerAvailability::Available(Arc::clone(
            &state.recognizer,
        )));
    }
    if let Some(failure) = &cell.failure {
        if failure.at.elapsed() < RETRY_AFTER_DURATION {
            return Some(RecognizerAvailability::Unavailable {
                reason: failure.reason.clone(),
            });
        }
    }
    None
}

fn get_name_address_recognizer_with(
    options: LoadOptions,
    check_files: impl FnOnce(&str) -> ModelFilesCheck,
) -> RecognizerAvailability {
    {
        let cell = GLOBAL_MODEL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(avail) = cached_availability(&cell) {
            return avail;
        }
    }

    let _loading = LOADING.lock().unwrap_or_else(|e| e.into_inner());
    {
        let cell = GLOBAL_MODEL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(avail) = cached_availability(&cell) {
            return avail;
        }
    }

    let dir = options
        .directory
        .clone()
        .unwrap_or_else(|| model_directory(None));

    match check_files(&dir) {
        ModelFilesCheck::NotReady { reason } => {
            let mut cell = GLOBAL_MODEL.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(state) = &cell.state {
                return RecognizerAvailability::Available(Arc::clone(&state.recognizer));
            }
            cell.failure = Some(ProcessModelFailure {
                reason: reason.clone(),
                at: Instant::now(),
            });
            RecognizerAvailability::Unavailable { reason }
        }
        ModelFilesCheck::Ready { directory } => {
            let dir_path = PathBuf::from(&directory);
            let load_result = (|| -> Result<ProcessModelState, String> {
                let vocab_path = dir_path.join(VOCABULARY_FILE_NAME);
                let vocab_text = std::fs::read_to_string(&vocab_path)
                    .map_err(|e| format!("failed to read vocabulary: {e}"))?;
                let tokenizer = Arc::new(WordPieceTokenizer::from_vocab_text(&vocab_text)?);
                let managed = ManagedModelRunner::new(
                    dir_path,
                    options.idle_release.unwrap_or(IDLE_RELEASE_DURATION),
                )?;
                let recognizer: Arc<dyn EntityRecognizer> = Arc::new(NameAddressRecognizer::new(
                    tokenizer,
                    Arc::new(Arc::clone(&managed)),
                ));
                Ok(ProcessModelState {
                    recognizer,
                    managed,
                })
            })();

            let mut cell = GLOBAL_MODEL.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(state) = &cell.state {
                if let Ok(extra) = load_result {
                    extra.managed.close();
                }
                return RecognizerAvailability::Available(Arc::clone(&state.recognizer));
            }

            match load_result {
                Ok(loaded) => {
                    tracing::info!(
                        "DataSecurity: loaded the names-and-addresses model {MODEL_NAME} ({MODEL_LICENCE})."
                    );
                    let recognizer = Arc::clone(&loaded.recognizer);
                    cell.state = Some(loaded);
                    cell.failure = None;
                    RecognizerAvailability::Available(recognizer)
                }
                Err(err) => {
                    let snippet: String = err.chars().take(300).collect();
                    tracing::error!(
                        "DataSecurity: the names-and-addresses model could not start: {snippet}"
                    );
                    let reason = "the model could not start".to_string();
                    cell.failure = Some(ProcessModelFailure {
                        reason: reason.clone(),
                        at: Instant::now(),
                    });
                    RecognizerAvailability::Unavailable { reason }
                }
            }
        }
    }
}

/// Lets go of the model and of what was found out about it, as a process that starts.
#[cfg(test)]
pub(super) fn close_name_address_recognizer() {
    let _loading = LOADING.lock().unwrap_or_else(|e| e.into_inner());
    let previous = {
        let mut cell = GLOBAL_MODEL.lock().unwrap_or_else(|e| e.into_inner());
        cell.failure = None;
        cell.state.take()
    };
    if let Some(state) = previous {
        state.managed.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ner_model::bert_onnx::build_synthetic_test_model_files;
    use crate::ner_model::budget::ModelBudget;
    use crate::ner_model::manifest::{CONFIG_FILE_NAME, MODEL_FILE_NAME};
    use crate::recognized_entity::RecognizedDataType;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Barrier;

    static GLOBAL_MODEL_TEST_SERIAL: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    const VOCAB: &[&str] = &[
        "[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]", "Maria", "Gonzalez", "Calle", "Mayor", "14",
        ",", "Madrid", "approved", "x",
    ];

    const SENTENCE: &str = "Refund approved for Maria Gonzalez, 14 Calle Mayor, Madrid";

    fn label_of_piece(piece: &str) -> &'static str {
        match piece {
            "Maria" => "B-PER",
            "Gonzalez" => "I-PER",
            "Calle" => "B-LOC",
            "Mayor" => "I-LOC",
            "Madrid" => "B-LOC",
            _ => "O",
        }
    }

    struct FakeModelRunner {
        batches: Mutex<Vec<ModelBatch>>,
        clock_ms: Arc<AtomicU64>,
        ms_per_batch: u64,
        report_elapsed: Option<f64>,
        labels: usize,
    }

    impl FakeModelRunner {
        fn new(ms_per_batch: u64, report_elapsed: Option<f64>, labels: usize) -> Arc<Self> {
            Arc::new(Self {
                batches: Mutex::new(Vec::new()),
                clock_ms: Arc::new(AtomicU64::new(0)),
                ms_per_batch,
                report_elapsed,
                labels,
            })
        }

        fn batches(&self) -> Vec<ModelBatch> {
            self.batches
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    impl ModelRunner for FakeModelRunner {
        fn run(&self, batch: ModelBatch) -> Result<ModelBatchResult, String> {
            self.batches
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(batch.clone());
            self.clock_ms.fetch_add(self.ms_per_batch, Ordering::SeqCst);
            let mut logits = vec![0.0f32; batch.rows * batch.width * self.labels];
            for pos in 0..(batch.rows * batch.width) {
                let id = batch.input_ids[pos] as usize;
                let piece = VOCAB.get(id).copied().unwrap_or("[UNK]");
                let label = LABELS
                    .iter()
                    .position(|&l| l == label_of_piece(piece))
                    .unwrap_or(0);
                logits[pos * self.labels + label.min(self.labels - 1)] = 10.0;
            }
            Ok(ModelBatchResult {
                logits,
                labels: self.labels,
                elapsed_ms: self.report_elapsed.unwrap_or(self.ms_per_batch as f64),
            })
        }
    }

    fn recognizer_of(runner: Arc<FakeModelRunner>) -> Result<NameAddressRecognizer, String> {
        let tokenizer = Arc::new(WordPieceTokenizer::from_vocab_text(&VOCAB.join("\n"))?);
        let clock = Arc::clone(&runner.clock_ms);
        Ok(NameAddressRecognizer::with_clock(
            tokenizer,
            runner,
            Arc::new(move || clock.load(Ordering::SeqCst) as f64),
        ))
    }

    fn store_budget(limit_ms: f64) -> ModelStoreBudget {
        ModelBudget::new(1e9, limit_ms).for_store("s")
    }

    fn describe(text: &str, entities: Option<&Vec<RecognizedEntity>>) -> Vec<String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        entities
            .into_iter()
            .flatten()
            .map(|e| {
                format!(
                    "{}: {}",
                    e.data_type.id(),
                    String::from_utf16_lossy(&units[e.start..e.end])
                )
            })
            .collect()
    }

    #[test]
    fn finds_name_and_street_address_and_not_city() -> Result<(), String> {
        let runner = FakeModelRunner::new(100, None, LABELS.len());
        let found =
            recognizer_of(runner)?.recognize(&[SENTENCE.to_string()], &store_budget(1e9))?;
        assert_eq!(
            describe(SENTENCE, found.get(SENTENCE)),
            vec![
                "person-name: Maria Gonzalez",
                "postal-address: 14 Calle Mayor",
            ]
        );
        Ok(())
    }

    #[test]
    fn packs_cls_pieces_sep_pad_and_mask() -> Result<(), String> {
        let runner = FakeModelRunner::new(100, None, LABELS.len());
        let _ = recognizer_of(Arc::clone(&runner))?.recognize(
            &["Maria".to_string(), "Maria Gonzalez x".to_string()],
            &store_budget(1e9),
        )?;
        let batches = runner.batches();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].rows, 2);
        assert_eq!(batches[0].width, 5);
        assert_eq!(batches[0].input_ids, vec![2, 5, 3, 0, 0, 2, 5, 6, 13, 3]);
        assert_eq!(
            batches[0].attention_mask,
            vec![1, 1, 1, 0, 0, 1, 1, 1, 1, 1]
        );
        assert!(batches[0].token_type_ids.iter().all(|&id| id == 0));
        Ok(())
    }

    #[test]
    fn respects_max_batch_rows_and_tokens() -> Result<(), String> {
        let runner = FakeModelRunner::new(10, None, LABELS.len());
        let texts: Vec<String> = (0..120)
            .map(|i| format!("Maria {}{}", "x ".repeat(i % 40), i))
            .collect();
        let found = recognizer_of(Arc::clone(&runner))?.recognize(&texts, &store_budget(1e9))?;
        assert_eq!(found.len(), 120);
        let batches = runner.batches();
        assert!(batches.len() > 1);
        for batch in batches {
            assert!(batch.rows <= MAX_BATCH_ROWS);
            assert!(batch.rows * batch.width <= MAX_BATCH_TOKENS);
        }
        Ok(())
    }

    #[test]
    fn reads_long_text_in_overlapping_chunks() -> Result<(), String> {
        let runner = FakeModelRunner::new(10, None, LABELS.len());
        let text = format!(
            "{}Maria Gonzalez {}14 Calle Mayor",
            "x ".repeat(400),
            "x ".repeat(400)
        );
        let found = recognizer_of(Arc::clone(&runner))?
            .recognize(std::slice::from_ref(&text), &store_budget(1e9))?;
        assert_eq!(
            describe(&text, found.get(&text)),
            vec![
                "person-name: Maria Gonzalez",
                "postal-address: 14 Calle Mayor",
            ]
        );
        assert!(runner.batches().len() > 1);
        Ok(())
    }

    #[test]
    fn truncates_at_model_max_text_length() -> Result<(), String> {
        let runner = FakeModelRunner::new(10, None, LABELS.len());
        let text = format!("{}Maria Gonzalez", "x ".repeat(MODEL_MAX_TEXT_LENGTH));
        let found =
            recognizer_of(runner)?.recognize(std::slice::from_ref(&text), &store_budget(1e9))?;
        assert_eq!(found.get(&text), Some(&Vec::new()));
        Ok(())
    }

    #[test]
    fn deduplicates_and_handles_blank_texts() -> Result<(), String> {
        let runner = FakeModelRunner::new(10, None, LABELS.len());
        let budget = store_budget(1e9);
        let found = recognizer_of(Arc::clone(&runner))?.recognize(
            &["Maria".to_string(), "Maria".to_string(), " \n ".to_string()],
            &budget,
        )?;
        assert_eq!(runner.batches().len(), 1);
        assert_eq!(runner.batches()[0].rows, 1);
        assert_eq!(found.get(" \n "), Some(&Vec::new()));
        assert_eq!(budget.values_to_read(), 2);
        assert_eq!(budget.values_read(), 2);
        Ok(())
    }

    #[test]
    fn stops_before_batch_when_budget_runs_out_and_charges_elapsed_or_wall() -> Result<(), String> {
        let texts: Vec<String> = (0..40).map(|i| format!("Maria {i}")).collect();

        let tight = store_budget(150.0);
        let runner = FakeModelRunner::new(100, None, LABELS.len());
        let partly = recognizer_of(Arc::clone(&runner))?.recognize(&texts, &tight)?;
        assert_eq!(runner.batches().len(), 2);
        assert_eq!(partly.len(), 32);
        assert_eq!(tight.values_read(), 32);
        assert_eq!(tight.values_to_read(), 40);
        assert!(tight.warnings()[0].contains("32 of 40 free-text values"));

        // Charges elapsed_ms measured by model rather than wall clock wait.
        let fast_report = FakeModelRunner::new(900, Some(40.0), LABELS.len());
        let b = store_budget(1e9);
        let _ = recognizer_of(fast_report)?.recognize(&["Maria".to_string()], &b)?;
        assert_eq!(b.spent_ms(), 40.0);
        Ok(())
    }

    #[test]
    fn runner_error_charges_elapsed_time_and_refuses_wrong_label_count() -> Result<(), String> {
        let tokenizer = Arc::new(WordPieceTokenizer::from_vocab_text(&VOCAB.join("\n"))?);
        let tick = Arc::new(AtomicU64::new(0));
        let tick_clock = Arc::clone(&tick);
        let failing = NameAddressRecognizer::with_clock(
            tokenizer,
            Arc::new(|_: ModelBatch| Err("The model took too long on a batch.".to_string())),
            Arc::new(move || tick_clock.fetch_add(25, Ordering::SeqCst) as f64),
        );
        let budget = store_budget(1e9);
        let err = failing.recognize(&["Maria".to_string()], &budget);
        assert!(err.is_err());
        assert_eq!(budget.spent_ms(), 25.0);

        let wrong_labels = FakeModelRunner::new(10, None, 5);
        let err2 =
            recognizer_of(wrong_labels)?.recognize(&["Maria".to_string()], &store_budget(1e9));
        assert_eq!(
            err2,
            Err("The model gave 5 labels for each piece; it has 9.".to_string())
        );
        Ok(())
    }

    #[test]
    fn recognize_as_written_maps_percent_and_plus_encoded_urls_back() -> Result<(), String> {
        struct PhraseRecognizer;
        impl EntityRecognizer for PhraseRecognizer {
            fn recognize(
                &self,
                texts: &[String],
                budget: &ModelStoreBudget,
            ) -> Result<HashMap<String, Vec<RecognizedEntity>>, String> {
                let mut out = HashMap::new();
                for text in texts {
                    let units: Vec<u16> = text.encode_utf16().collect();
                    let mut ents = Vec::new();
                    for needle in ["José García", "Lars Eriksson", "Maria Gonzalez"] {
                        let n_units: Vec<u16> = needle.encode_utf16().collect();
                        if let Some(pos) = units.windows(n_units.len()).position(|w| w == n_units) {
                            ents.push(RecognizedEntity {
                                data_type: RecognizedDataType::PersonName,
                                start: pos,
                                end: pos + n_units.len(),
                                score: 0.95,
                            });
                        }
                    }
                    out.insert(text.clone(), ents);
                }
                budget.note_values(texts.len(), out.len());
                Ok(out)
            }
        }

        let b = store_budget(1e9);
        let encoded = "GET /profile?name=Jos%C3%A9%20Garc%C3%ADa&tab=2 200".to_string();
        let plus = "POST /contacts?full_name=Lars+Eriksson 201".to_string();
        let dup1 = "?to=Maria%20Gonzalez".to_string();
        let dup2 = "?to=Maria%2520Gonzalez".to_string();
        let found = recognize_as_written(
            &PhraseRecognizer,
            &[encoded.clone(), plus.clone(), dup1.clone(), dup2.clone()],
            &b,
        )?;
        assert_eq!(
            describe(&encoded, found.get(&encoded)),
            vec!["person-name: Jos%C3%A9%20Garc%C3%ADa"]
        );
        assert_eq!(
            describe(&plus, found.get(&plus)),
            vec!["person-name: Lars+Eriksson"]
        );
        assert_eq!(
            describe(&dup1, found.get(&dup1)),
            vec!["person-name: Maria%20Gonzalez"]
        );
        assert_eq!(
            describe(&dup2, found.get(&dup2)),
            vec!["person-name: Maria%2520Gonzalez"]
        );
        Ok(())
    }

    #[test]
    fn synthetic_unverified_loader_runs_and_releases_after_idle_timeout() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!(
            "ou-ner-synth-idle-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let vocab = [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]", "Maria", "Gonzalez", "14", "Calle",
            "Mayor",
        ];
        let (cfg, onnx, vocab_text) = build_synthetic_test_model_files(
            &vocab,
            &["Maria"],
            &["Gonzalez"],
            &["Calle"],
            &["Mayor"],
        );
        std::fs::write(dir.join(CONFIG_FILE_NAME), cfg).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(MODEL_FILE_NAME), onnx).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(VOCABULARY_FILE_NAME), vocab_text).map_err(|e| e.to_string())?;

        let managed = ManagedModelRunner::new(dir.clone(), Duration::from_millis(25))?;
        assert!(managed.is_running());

        let vocab_str =
            std::fs::read_to_string(dir.join(VOCABULARY_FILE_NAME)).map_err(|e| e.to_string())?;
        let recognizer = NameAddressRecognizer::new(
            Arc::new(WordPieceTokenizer::from_vocab_text(&vocab_str)?),
            Arc::new(Arc::clone(&managed)),
        );
        let text = "Maria Gonzalez at 14 Calle Mayor".to_string();
        let found = recognizer.recognize(std::slice::from_ref(&text), &store_budget(1e9))?;
        assert_eq!(
            describe(&text, found.get(&text)),
            vec![
                "person-name: Maria Gonzalez",
                "postal-address: 14 Calle Mayor",
            ]
        );

        // Wait for idle reaper to release weights, then verify next call transparently reloads.
        std::thread::sleep(Duration::from_millis(80));
        assert!(!managed.is_running());
        let found2 = recognizer.recognize(std::slice::from_ref(&text), &store_budget(1e9))?;
        assert!(managed.is_running());
        assert_eq!(found2.len(), 1);

        managed.close();
        assert!(!managed.is_running());
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn get_name_address_recognizer_caches_missing_and_rejects_unpinned() -> Result<(), String> {
        let _serial = GLOBAL_MODEL_TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        close_name_address_recognizer();
        let dir = std::env::temp_dir().join(format!(
            "ou-ner-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let dir_str = dir.to_string_lossy().to_string();

        match get_name_address_recognizer(LoadOptions {
            directory: Some(dir_str.clone()),
            idle_release: None,
        }) {
            RecognizerAvailability::Unavailable { reason } => {
                assert_eq!(reason, "the model's model_quantized.onnx is not installed");
            }
            RecognizerAvailability::Available(_) => {
                return Err("expected unavailable".to_string());
            }
        }
        // Cached failure avoids re-checking until retry window expires.
        std::fs::write(dir.join(MODEL_FILE_NAME), b"wrong").map_err(|e| e.to_string())?;
        match get_name_address_recognizer(LoadOptions {
            directory: Some(dir_str.clone()),
            idle_release: None,
        }) {
            RecognizerAvailability::Unavailable { reason } => {
                assert_eq!(reason, "the model's model_quantized.onnx is not installed");
            }
            RecognizerAvailability::Available(_) => {
                return Err("expected cached unavailable".to_string());
            }
        }

        // After reset, tampered file reports exact unpinned reason.
        close_name_address_recognizer();
        match get_name_address_recognizer(LoadOptions {
            directory: Some(dir_str),
            idle_release: None,
        }) {
            RecognizerAvailability::Unavailable { reason } => {
                assert_eq!(
                    reason,
                    "the model's model_quantized.onnx is not the pinned file"
                );
            }
            RecognizerAvailability::Available(_) => {
                return Err("expected unpinned unavailable".to_string());
            }
        }

        close_name_address_recognizer();

        // Ready directory with missing/corrupt vocab records "the model could not start".
        match get_name_address_recognizer_with(
            LoadOptions {
                directory: Some(dir.to_string_lossy().to_string()),
                idle_release: None,
            },
            |d| ModelFilesCheck::Ready {
                directory: d.to_string(),
            },
        ) {
            RecognizerAvailability::Unavailable { reason } => {
                assert_eq!(reason, "the model could not start");
            }
            RecognizerAvailability::Available(_) => {
                return Err("expected load failure for missing vocab".to_string());
            }
        }
        close_name_address_recognizer();

        // Ready directory with synthetic valid model loads, caches, and closes cleanly.
        let vocab = [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]", "Maria", "Gonzalez",
        ];
        let (cfg, onnx, vocab_text) =
            build_synthetic_test_model_files(&vocab, &["Maria"], &["Gonzalez"], &[], &[]);
        std::fs::write(dir.join(CONFIG_FILE_NAME), cfg).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(MODEL_FILE_NAME), onnx).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(VOCABULARY_FILE_NAME), vocab_text).map_err(|e| e.to_string())?;
        let dir_ready = dir.to_string_lossy().to_string();

        match get_name_address_recognizer_with(
            LoadOptions {
                directory: Some(dir_ready.clone()),
                idle_release: Some(Duration::from_secs(60)),
            },
            |d| ModelFilesCheck::Ready {
                directory: d.to_string(),
            },
        ) {
            RecognizerAvailability::Available(_) => {
                assert!(GLOBAL_MODEL
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .state
                    .as_ref()
                    .is_some_and(|state| state.managed.is_running()));
            }
            RecognizerAvailability::Unavailable { reason } => {
                return Err(format!("expected available recognizer, got {reason}"));
            }
        }
        // Second call returns cached recognizer without re-running check_files.
        match get_name_address_recognizer_with(
            LoadOptions {
                directory: Some(dir_ready),
                idle_release: None,
            },
            |_| ModelFilesCheck::NotReady {
                reason: "should not recheck".to_string(),
            },
        ) {
            RecognizerAvailability::Available(_) => {}
            RecognizerAvailability::Unavailable { reason } => {
                return Err(format!("expected cached recognizer, got {reason}"));
            }
        }

        close_name_address_recognizer();
        assert!(GLOBAL_MODEL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn concurrent_first_calls_load_the_model_only_once() -> Result<(), String> {
        let _serial = GLOBAL_MODEL_TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        close_name_address_recognizer();

        let dir = std::env::temp_dir().join(format!(
            "ou-ner-concurrent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let vocab = [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]", "Maria", "Gonzalez",
        ];
        let (cfg, onnx, vocab_text) =
            build_synthetic_test_model_files(&vocab, &["Maria"], &["Gonzalez"], &[], &[]);
        std::fs::write(dir.join(CONFIG_FILE_NAME), cfg).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(MODEL_FILE_NAME), onnx).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(VOCABULARY_FILE_NAME), vocab_text).map_err(|e| e.to_string())?;
        let dir_str = dir.to_string_lossy().to_string();

        const CALLERS: usize = 20;
        let barrier = Arc::new(Barrier::new(CALLERS));
        let check_calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(CALLERS);
        for _ in 0..CALLERS {
            let barrier = Arc::clone(&barrier);
            let check_calls = Arc::clone(&check_calls);
            let dir_str = dir_str.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                get_name_address_recognizer_with(
                    LoadOptions {
                        directory: Some(dir_str),
                        idle_release: Some(Duration::from_secs(60)),
                    },
                    |d| {
                        check_calls.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(25));
                        ModelFilesCheck::Ready {
                            directory: d.to_string(),
                        }
                    },
                )
            }));
        }

        let mut recognizers = Vec::with_capacity(CALLERS);
        for handle in handles {
            let avail = handle
                .join()
                .map_err(|_| "concurrent loader thread panicked".to_string())?;
            match avail {
                RecognizerAvailability::Available(rec) => recognizers.push(rec),
                RecognizerAvailability::Unavailable { reason } => {
                    return Err(format!("expected Available recognizer, got {reason}"));
                }
            }
        }
        assert_eq!(
            check_calls.load(Ordering::SeqCst),
            1,
            "20 concurrent cold-start calls must verify and load the model exactly once"
        );
        assert_eq!(recognizers.len(), CALLERS);
        for rec in &recognizers[1..] {
            assert!(
                Arc::ptr_eq(&recognizers[0], rec),
                "every concurrent caller must receive the same shared recognizer instance"
            );
        }

        // Concurrent cold-start failure also runs check_files once and caches the refusal.
        close_name_address_recognizer();
        let fail_barrier = Arc::new(Barrier::new(CALLERS));
        let fail_checks = Arc::new(AtomicUsize::new(0));
        let mut fail_handles = Vec::with_capacity(CALLERS);
        for _ in 0..CALLERS {
            let barrier = Arc::clone(&fail_barrier);
            let fail_checks = Arc::clone(&fail_checks);
            let dir_str = dir_str.clone();
            fail_handles.push(std::thread::spawn(move || {
                barrier.wait();
                get_name_address_recognizer_with(
                    LoadOptions {
                        directory: Some(dir_str),
                        idle_release: None,
                    },
                    |_| {
                        fail_checks.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(15));
                        ModelFilesCheck::NotReady {
                            reason: "model files missing".to_string(),
                        }
                    },
                )
            }));
        }
        for handle in fail_handles {
            let avail = handle
                .join()
                .map_err(|_| "concurrent failure thread panicked".to_string())?;
            match avail {
                RecognizerAvailability::Unavailable { reason } => {
                    assert_eq!(reason, "model files missing");
                }
                RecognizerAvailability::Available(_) => {
                    return Err("expected Unavailable recognizer".to_string());
                }
            }
        }
        assert_eq!(
            fail_checks.load(Ordering::SeqCst),
            1,
            "20 concurrent unavailable calls must check files exactly once"
        );

        close_name_address_recognizer();
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
