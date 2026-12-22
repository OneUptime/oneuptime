//! What the security scans learnt of each site from one scan to the next
//! (`SensitiveFileSiteMemoryStore.ts`): whether it answers a path it does not have with a 404 or
//! with its own page, and how large that page is - so a request for a file that holds secrets,
//! answered with what no record says, is judged by how the same site answers others. Kept a day
//! in the shared cache, per project and scan; a scan that cannot read it judges by what it
//! learns itself.

use ou_cache::CacheBackend;
use ou_security::log_parsers::sensitive_file_answers::{
    create_sensitive_file_memory, is_sensitive_file_memory_needed, judge_sensitive_file_answers,
    merge_sensitive_file_memory, read_sensitive_file_memory, write_sensitive_file_memory,
    SensitiveFileMemory, SENSITIVE_FILE_MEMORY_IN_HOURS,
};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::Value;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// `SENSITIVE_FILE_MEMORY_CACHE_NAMESPACE`.
const CACHE_NAMESPACE: &str = "security-sensitive-file-sites";

/// Whose memory it is (`SensitiveFileMemoryScan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveFileScan {
    /// The log scan's.
    Logs,
    /// The trace scan's.
    Traces,
}

impl SensitiveFileScan {
    fn as_str(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
        }
    }
}

/// One scan's memory of the sites it read.
pub struct SensitiveFileSites {
    cache: Arc<dyn CacheBackend>,
    key: String,
    memory: SensitiveFileMemory,
    is_read: bool,
}

impl fmt::Debug for SensitiveFileSites {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SensitiveFileSites")
            .field("key", &self.key)
            .field("memory", &self.memory)
            .field("is_read", &self.is_read)
            .finish_non_exhaustive()
    }
}

impl SensitiveFileSites {
    /// The memory of a project's scan at `now_ms`, read when it is first needed.
    pub fn for_scan(
        cache: Arc<dyn CacheBackend>,
        project_id: Uuid,
        scan: SensitiveFileScan,
        now_ms: i64,
    ) -> Self {
        Self {
            cache,
            key: format!("{CACHE_NAMESPACE}-{project_id}-{}", scan.as_str()),
            memory: create_sensitive_file_memory(now_ms),
            is_read: false,
        }
    }

    async fn read(&mut self) {
        self.is_read = true;
        match self.cache.get(&self.key).await {
            Ok(None) => {}
            Ok(Some(text)) => {
                let kept: Option<Value> = serde_json::from_str(&text).ok();
                let kept = read_sensitive_file_memory(kept.as_ref(), self.memory.now);
                merge_sensitive_file_memory(&mut self.memory, &kept);
            }
            Err(error) => {
                tracing::warn!(key = %self.key, error = %error, "SensitiveFileSiteMemoryStore: could not read what the scans before kept of the project's sites; each request is judged by its page and what this scan learns");
            }
        }
    }

    /// Each undecided answer decided by what its site answered others, one still undecided left
    /// out; and what these say of their sites remembered.
    pub async fn judge(&mut self, events: Vec<NormalizedEvent>) -> Vec<NormalizedEvent> {
        if !self.is_read && is_sensitive_file_memory_needed(&events) {
            self.read().await;
        }
        judge_sensitive_file_answers(events, Some(&mut self.memory))
    }

    /// Keeps what was learnt for the next scan, when anything was.
    pub async fn save(&mut self) {
        if !self.memory.is_changed {
            return;
        }
        if !self.is_read {
            self.read().await;
        }
        let ttl = Duration::from_secs(
            u64::try_from(SENSITIVE_FILE_MEMORY_IN_HOURS).unwrap_or(24) * 60 * 60,
        );
        let written = write_sensitive_file_memory(&self.memory).to_string();
        match self.cache.set(&self.key, written, ttl).await {
            Ok(()) => self.memory.is_changed = false,
            Err(error) => {
                tracing::warn!(key = %self.key, error = %error, "SensitiveFileSiteMemoryStore: could not keep what the scan learnt of the project's sites; the next judges each request by its page and what it keeps itself");
            }
        }
    }
}
