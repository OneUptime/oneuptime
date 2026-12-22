//! Local quantized ONNX names-and-addresses NER model (`openmasq/ner-multilingual`).
//!
//! Pure-Rust, `#![forbid(unsafe_code)]`, zero network I/O: verifies the pinned manifest files on
//! disk, tokenizes text with WordPiece, runs the quantized 6-layer BERT token-classification
//! graph, decodes BIO tags into person names and street addresses, and enforces per-scan and
//! per-store CPU time budgets with round-robin turn tracking.

pub mod bert_onnx;
pub mod budget;
pub mod decoder;
pub mod manifest;
pub mod onnx_proto;
pub mod recognizer;
pub mod rereads;
pub mod scan;
pub mod turns;
pub mod wordpiece;

pub use bert_onnx::{
    build_synthetic_test_model_files, ModelBatch, ModelBatchResult, QuantizedBertNer,
};
pub use budget::{
    describe_duration, BudgetScope, ModelBudget, ModelStoreBudget, RanOutBy,
    CONTENT_SCAN_MODEL_TIME_IN_MS, REREAD_MODEL_TIME_IN_MS, TELEMETRY_SCAN_MODEL_TIME_IN_MS,
    TELEMETRY_STORE_MODEL_TIME_IN_MS,
};
pub use decoder::{decode_entities, plan_chunks, softmax_rows, Chunk, LABELS};
pub use manifest::{
    check_model_files, model_directory, sha256_file, ModelFilesCheck, PinnedModelFile,
    CONFIG_FILE_NAME, DEFAULT_MODEL_DIRECTORY, MODEL_DIRECTORY_VARIABLE, MODEL_FILE_NAME,
    MODEL_LICENCE, MODEL_NAME, PINNED_MODEL_FILES, VOCABULARY_FILE_NAME,
};
pub use recognizer::{
    close_name_address_recognizer, get_name_address_recognizer, is_name_address_model_running,
    load_name_address_recognizer_unverified, recognize_as_written, CollectingRecognitions,
    EntityRecognizer, LoadOptions, ModelRunner, NameAddressRecognizer, RecognitionMap,
    RecognizerAvailability, UnavailableRecognizer, IDLE_RELEASE_DURATION, MAX_BATCH_ROWS,
    MAX_BATCH_TOKENS, MODEL_MAX_TEXT_LENGTH, RETRY_AFTER_DURATION,
};
pub use rereads::{ModelRereads, REREAD_STORE_KEY};
pub use scan::{
    classify_content_with_model, create_model_scan_context, create_model_scan_context_with,
    get_model_warnings, recognize_fields, recognize_texts, FieldForModel, ModelPlace,
    ModelScanContext, CONTENT_STORE_KEY,
};
pub use turns::{
    read_model_resume_at, rotate_for_model, with_model_resume_at, ModelTurnEnd, ModelTurnTracker,
    MODEL_TURN_STATE_KEY,
};
pub use wordpiece::{WordPieceToken, WordPieceTokenizer};
