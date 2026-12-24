//! Messages that hold a secret: the code that proves whose a phone number is.
//!
//! Every member of a project reads its SMS, call and WhatsApp logs, so of such a message they
//! say only that it is not logged (Node's `isSensitive`). A provider that asks for the words of
//! a call once it is answered cannot get them from the log then: they are kept in the cache for
//! it (Node's `storePlivoAnswerXml`).

use ou_cache::{CacheBackend, CacheError};
use serde_json::Value;
use std::time::Duration;
use uuid::Uuid;

/// What a log holds in place of the text of such a message.
pub const MESSAGE_NOT_LOGGED: &str = "This message is sensitive and is not logged";
/// What the call log holds in place of the words of such a call.
pub const CALL_NOT_LOGGED: &str = "This call is sensitive and is not logged";

/// Longer than a phone rings.
const WORDS_KEPT_FOR: Duration = Duration::from_secs(10 * 60);

fn words_key(call_log_id: &str) -> String {
    format!("secret-call-words:{}", call_log_id.to_ascii_lowercase())
}

/// Keeps what the call of `call_log_id` says, as the log of another call would hold it.
pub async fn keep_call_words(
    cache: &dyn CacheBackend,
    call_log_id: Uuid,
    call_data: &Value,
) -> Result<(), CacheError> {
    let key = words_key(&call_log_id.to_string());
    cache.set(&key, call_data.to_string(), WORDS_KEPT_FOR).await
}

/// What [`keep_call_words`] kept of the call.
pub(crate) async fn kept_call_words(cache: &dyn CacheBackend, call_log_id: &str) -> Option<Value> {
    let kept = cache.get(&words_key(call_log_id)).await.ok().flatten()?;
    serde_json::from_str(&kept).ok()
}
