//! Blob offload and ClickHouse persistence for session replay chunks.

use super::*;
use ou_config::EnvSource;
use ou_telemetry::replay_footage::ReplayChunk;
use std::borrow::Cow;

// ============================================================================
// 2. `ou-blob` Chunk Offload & Real ClickHouse Persistence Storage
// ============================================================================

/// Stored representation of a session replay chunk row (either `ou-blob` offloaded
/// or legacy inline ClickHouse base64 payload).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredChunkRecord {
    /// Owning project ID.
    pub project_id: String,
    /// Session ID.
    pub session_id: String,
    /// Tab ID.
    pub tab_id: String,
    /// Zero-based chunk index.
    pub chunk_index: u32,
    /// Payload encoding (`"gzip"` or `"identity"`).
    pub payload_encoding: String,
    /// Payload byte length.
    pub payload_bytes: usize,
    /// `ou-blob` object key (`session-replay/{projectId}/{sessionId}/{tabId}/{chunkIndex}`) when offloaded.
    pub blob_key: Option<String>,
    /// Legacy inline ClickHouse base64 payload (empty when offloaded to `ou-blob`).
    pub legacy_payload_base64: Option<String>,
}

/// Encodes a single `ou-blob` key segment so user-controlled IDs (`sessionId`,
/// `tabId`) cannot inject sub-keys via `/`, trigger `InvalidKey` errors via `.` /
/// `..` / `\` / control characters, or collide across inputs, while leaving
/// standard IDs verbatim.
pub fn sanitize_session_replay_blob_segment(segment: &str) -> String {
    let unsafe_segment = segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.starts_with("_enc_")
        || segment
            .bytes()
            .any(|b| matches!(b, b'/' | b'\\' | 0x00..=0x1f | 0x7f));
    if !unsafe_segment {
        return segment.to_string();
    }
    format!("_enc_{}", hex::encode(segment.as_bytes()))
}

/// Computes the canonical tab-scoped `ou-blob` key for a session replay chunk.
pub fn session_replay_blob_key(
    project_id: &str,
    session_id: &str,
    tab_id: &str,
    chunk_index: u32,
) -> String {
    let project = sanitize_session_replay_blob_segment(project_id);
    let session = sanitize_session_replay_blob_segment(session_id);
    let tab = sanitize_session_replay_blob_segment(tab_id);
    format!("session-replay/{project}/{session}/{tab}/{chunk_index}")
}

/// Policy and request parameters for [`SessionReplayChunkStorage::store_frame_inner`].
pub(super) struct StoreFrameOptions<'a> {
    pub(super) project_id: &'a str,
    pub(super) rum_application_id: &'a str,
    pub(super) retention_days: i64,
    pub(super) masking_mode: &'a str,
    pub(super) capture_user_identity: bool,
    pub(super) sample_percentage: f64,
    pub(super) encryption_secret: &'a str,
    pub(super) country_code: &'a str,
    pub(super) rules: &'a Arc<Vec<CompiledScrubRule>>,
}

/// Inputs for [`SessionReplayChunkStorage::build_and_update_provisional_header`].
pub(super) struct ProvisionalHeaderInput<'a> {
    pub(super) project_id: &'a str,
    pub(super) rum_application_id: &'a str,
    pub(super) scrubbed_tags: Option<&'a BTreeMap<String, String>>,
    pub(super) capture_user_identity: bool,
    pub(super) sample_percentage: f64,
    pub(super) encryption_secret: &'a str,
    pub(super) country_code: &'a str,
    pub(super) env: &'a SessionReplayChunkEnvelope,
    pub(super) chunk_url: &'a str,
    pub(super) chunk_routes: &'a [String],
    pub(super) session_start_dt: DateTime<Utc>,
    pub(super) client_reported_dt: DateTime<Utc>,
    pub(super) clock_skew_ms: i64,
    pub(super) created_at_str: &'a str,
    pub(super) retention_str: &'a str,
    pub(super) version: u64,
}

/// Whether the chunk shows something of the visit.
fn has_footage(env: &SessionReplayChunkEnvelope) -> bool {
    let length_ms = env
        .chunk_end_offset_ms
        .saturating_sub(env.chunk_start_offset_ms);
    ReplayChunk {
        event_count: i64::from(env.event_count),
        recorder_kind: &env.recorder_kind,
        is_final: env.is_final,
        has_full_snapshot: env.has_full_snapshot,
        length_ms: i64::try_from(length_ms).unwrap_or(i64::MAX),
    }
    .has_footage()
}

/// Charge parameters for [`SessionReplayChunkStorage::consume_chunk_limits`].
pub(super) struct ChunkLimitCharge<'a> {
    pub(super) project_id: &'a str,
    pub(super) policy: &'a SessionReplayGatePolicy,
    pub(super) chunk_count: i64,
    pub(super) bytes: i64,
    pub(super) max_daily_bytes: i64,
    pub(super) now: DateTime<Utc>,
}

/// Manages session replay chunk persistence: scrubs and writes real ClickHouse
/// `RumSessionChunkV1` + `RumSessionV1` rows, offloads large raw payloads to
/// tab-scoped `ou-blob` keys, and maintains bounded per-session carry, form-field
/// memory, and per-project rate/budget counters.
#[derive(Clone)]
pub struct SessionReplayChunkStorage {
    pub(super) blob_store: BlobStore,
    pub(super) ingest_buffer: Arc<dyn IngestBuffer>,
    pub(super) offload_threshold_bytes: usize,
    pub(super) offload_all_chunks: bool,
    pub(super) max_chunks_per_minute: i64,
    pub(super) memo: Arc<Mutex<SessionReplayRuntimeMemo>>,
}

impl std::fmt::Debug for SessionReplayChunkStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionReplayChunkStorage")
            .field("blob_store", &self.blob_store)
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .field("offload_threshold_bytes", &self.offload_threshold_bytes)
            .field("offload_all_chunks", &self.offload_all_chunks)
            .field("max_chunks_per_minute", &self.max_chunks_per_minute)
            .finish()
    }
}

impl SessionReplayChunkStorage {
    /// Where the rows of every table the recorders fill are written.
    pub(crate) fn ingest_buffer(&self) -> &dyn IngestBuffer {
        self.ingest_buffer.as_ref()
    }

    /// Reads `SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE` from `env`,
    /// defaulting to [`MAX_SESSION_REPLAY_CHUNKS_PER_PROJECT_PER_MINUTE`].
    pub fn max_chunks_per_minute_from_env(env: &EnvSource) -> i64 {
        let mut warnings = Vec::new();
        env.parse_int(
            "SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE",
            MAX_SESSION_REPLAY_CHUNKS_PER_PROJECT_PER_MINUTE,
            Some(1),
            None,
            &mut warnings,
        )
    }

    /// Creates a `SessionReplayChunkStorage` offloading chunks `> 64 KiB` (or all
    /// chunks when `offload_all_chunks` is true), reading settings from `env`.
    pub fn from_env(
        blob_store: BlobStore,
        ingest_buffer: Arc<dyn IngestBuffer>,
        offload_all_chunks: bool,
        env: &EnvSource,
    ) -> Self {
        Self {
            blob_store,
            ingest_buffer,
            offload_threshold_bytes: BLOB_OFFLOAD_THRESHOLD_BYTES,
            offload_all_chunks,
            max_chunks_per_minute: Self::max_chunks_per_minute_from_env(env),
            memo: Arc::new(Mutex::new(SessionReplayRuntimeMemo::default())),
        }
    }

    /// Creates a `SessionReplayChunkStorage` offloading chunks `> 64 KiB` (or all
    /// chunks when `offload_all_chunks` is true).
    pub fn new(
        blob_store: BlobStore,
        ingest_buffer: Arc<dyn IngestBuffer>,
        offload_all_chunks: bool,
    ) -> Self {
        let env = EnvSource::from_process_env().unwrap_or_default();
        Self::from_env(blob_store, ingest_buffer, offload_all_chunks, &env)
    }

    /// Sets a custom byte threshold for `ou-blob` offload.
    pub fn with_threshold(mut self, threshold_bytes: usize) -> Self {
        self.offload_threshold_bytes = threshold_bytes;
        self
    }

    /// Overrides the per-project per-minute chunk cap (defaults to `20_000`).
    pub fn with_max_chunks_per_minute(mut self, max_chunks: i64) -> Self {
        self.max_chunks_per_minute = max_chunks.max(1);
        self
    }

    /// Stores a parsed frame using default fallback policy (7-day retention,
    /// `MaskSensitiveInputsOnly`). Prefer [`Self::store_frame_with_policy`] on
    /// the authenticated HTTP ingest path.
    pub async fn store_frame(
        &self,
        project_id: &str,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<StoredChunkRecord, String> {
        let empty_rules = Arc::new(Vec::new());
        self.store_frame_inner(
            &StoreFrameOptions {
                project_id,
                rum_application_id: &frame.envelope.app_identifier,
                retention_days: FALLBACK_RETENTION_DAYS,
                masking_mode: "MaskSensitiveInputsOnly",
                capture_user_identity: true,
                sample_percentage: 100.0,
                encryption_secret: "",
                country_code: "",
                rules: &empty_rules,
            },
            frame,
        )
        .await?
        .ok_or_else(|| "chunk dropped".to_string())
    }

    /// Stores a parsed frame using the resolved `RumApplication` policy:
    /// decompresses gzip payloads, scrubs URLs and sensitive form inputs,
    /// offloads large frames to tab-scoped `ou-blob` keys, and writes both the
    /// real `RumSessionChunkV1` row and provisional `RumSessionV1` header row
    /// with valid `retentionDate` and `primaryEntityId`. The header's
    /// `countryCode` is `country_code` where the application captures the
    /// visitor's country (`captureGeo`), else empty.
    pub async fn store_frame_with_policy(
        &self,
        project_id: &str,
        policy: &SessionReplayGatePolicy,
        encryption_secret: &str,
        country_code: &str,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<StoredChunkRecord, String> {
        self.store_frame_scrubbed(
            project_id,
            policy,
            encryption_secret,
            country_code,
            &Arc::new(Vec::new()),
            frame,
        )
        .await?
        .ok_or_else(|| "chunk dropped".to_string())
    }

    /// [`Self::store_frame_with_policy`], with the project's log scrub rules for the
    /// application, `rules` ([`replay_scrub_rules`]), run over the recording before anything of
    /// it is kept (`SessionReplayScrubService`): every text a person may have written, a value
    /// under a key that looks secret, and the session's tags. A chunk the rules could not read
    /// whole - past the walk's depth or node ceiling, or no event array at all - is dropped,
    /// `None`, rather than stored with part of it never read.
    pub async fn store_frame_scrubbed(
        &self,
        project_id: &str,
        policy: &SessionReplayGatePolicy,
        encryption_secret: &str,
        country_code: &str,
        rules: &Arc<Vec<CompiledScrubRule>>,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<Option<StoredChunkRecord>, String> {
        let country_code = if policy.capture_geo { country_code } else { "" };
        self.store_frame_inner(
            &StoreFrameOptions {
                project_id,
                rum_application_id: &policy.rum_application_id,
                retention_days: policy.retention_in_days,
                masking_mode: policy.masking_mode,
                capture_user_identity: policy.capture_user_identity,
                sample_percentage: policy.sample_percentage,
                encryption_secret,
                country_code,
                rules,
            },
            frame,
        )
        .await
    }

    pub(super) async fn store_frame_inner(
        &self,
        opts: &StoreFrameOptions<'_>,
        frame: &ParsedSessionReplayFrame,
    ) -> Result<Option<StoredChunkRecord>, String> {
        let StoreFrameOptions {
            project_id,
            rum_application_id,
            retention_days,
            masking_mode,
            capture_user_identity,
            sample_percentage,
            encryption_secret,
            country_code,
            rules,
        } = *opts;
        let env = &frame.envelope;
        let now = Utc::now();
        let scrub = ReplayScrubRules {
            rules: rules.as_slice(),
            project_id,
            rum_application_id,
            secret: encryption_secret,
        };

        // 1. Reuse bytes already decompressed by `SessionReplayEnvelopeParser::parse`
        //    (avoiding double decompression), falling back to bounded gunzip only when
        //    a caller constructs `ParsedSessionReplayFrame` directly without parsing.
        let raw_bytes: Cow<'_, [u8]> = if let Some(ref decoded) = frame.decompressed_payload {
            Cow::Borrowed(decoded.as_slice())
        } else if env.payload_encoding == "gzip" && !frame.payload.is_empty() {
            Cow::Owned(
                gunzip_bounded(&frame.payload, MAX_SESSION_REPLAY_DECOMPRESSED_BYTES)
                    .map_err(|e| format!("chunk gunzip failed: {e}"))?,
            )
        } else {
            Cow::Borrowed(frame.payload.as_slice())
        };

        let form_key = format!("{project_id}:{}", env.session_id);
        let scrubbed_payload_text: String = match js_json::from_slice::<Value>(&raw_bytes) {
            Ok(Value::Array(mut events)) => {
                {
                    let mut guard = self.memo.lock();
                    let sensitive = guard.form_fields.get_or_insert_default(form_key.clone());
                    scrub_rrweb_events(&mut events, masking_mode, sensitive);
                }
                if !rules.is_empty()
                    && !self
                        .scrub_with_rules(&mut events, rules, scrub, &form_key)
                        .await
                {
                    tracing::warn!(
                        project_id,
                        session_id = %env.session_id,
                        chunk_index = env.chunk_index,
                        "Dropped a session replay chunk: the project's scrub rules could not read all of it."
                    );
                    return Ok(None);
                }
                serde_json::to_string(&events)
                    .map_err(|e| format!("chunk payload serialization failed: {e}"))?
            }
            // A chunk that is no event array cannot be read by the rules, so it is dropped
            // rather than stored as it came (`payload-undecodable`, `payload-not-an-event-array`).
            Ok(_) | Err(_) if !rules.is_empty() => {
                tracing::warn!(
                    project_id,
                    session_id = %env.session_id,
                    chunk_index = env.chunk_index,
                    "Dropped a session replay chunk that is no event array the project's scrub rules can read."
                );
                return Ok(None);
            }
            Ok(other) => other.to_string(),
            Err(_) => String::from_utf8(raw_bytes.as_ref().to_vec())
                .unwrap_or_else(|_| BASE64_STD.encode(raw_bytes.as_ref())),
        };

        // 2. Tab-scoped ou-blob offload when over threshold or offload_all_chunks: ALWAYS
        // write ONLY scrubbed/masked bytes (`scrubbed_payload_text`), even when custom
        // `rules` are empty, so raw wire PII (password inputs, credit cards, masked DOM
        // text) is NEVER persisted to `ou-blob` (#16364).
        let should_offload =
            self.offload_all_chunks || frame.payload.len() > self.offload_threshold_bytes;
        let kept_payload = scrubbed_payload_text.as_bytes().to_vec();
        let (blob_key, legacy_payload_base64) = if should_offload {
            let key =
                session_replay_blob_key(project_id, &env.session_id, &env.tab_id, env.chunk_index);
            self.blob_store
                .put(&key, Bytes::from(kept_payload))
                .await
                .map_err(|e| format!("blob offload failed: {e}"))?;
            (Some(key), None)
        } else {
            (None, Some(BASE64_STD.encode(&kept_payload)))
        };

        // 3. Compute server-clamped timestamps and valid retentionDate (never 1970).
        let now_ms = now.timestamp_millis();
        let client_start_ms = i64::try_from(env.session_start_unix_ms).unwrap_or(0);
        let effective_start_ms = if client_start_ms <= 0
            || client_start_ms > now_ms + MAX_SESSION_START_FUTURE_MS
            || client_start_ms < now_ms - MAX_SESSION_START_AGE_MS
        {
            now_ms
        } else {
            client_start_ms
        };
        let session_start_dt =
            DateTime::<Utc>::from_timestamp_millis(effective_start_ms).unwrap_or(now);
        let client_reported_dt = if client_start_ms > 0 {
            DateTime::<Utc>::from_timestamp_millis(client_start_ms).unwrap_or(session_start_dt)
        } else {
            session_start_dt
        };
        let clock_skew_ms = if env.client_send_unix_ms > 0 {
            i64::try_from(env.client_send_unix_ms)
                .unwrap_or(now_ms)
                .saturating_sub(now_ms)
        } else {
            0
        };
        let chunk_start_ms = i64::try_from(env.chunk_start_offset_ms).unwrap_or(0);
        let chunk_end_ms = i64::try_from(env.chunk_end_offset_ms).unwrap_or(chunk_start_ms);
        let chunk_start_dt = later(
            session_start_dt,
            ChronoDuration::try_milliseconds(chunk_start_ms),
        );
        let chunk_end_dt = later(
            session_start_dt,
            ChronoDuration::try_milliseconds(chunk_end_ms),
        );
        let retention_days_clamped = retention_days.clamp(1, 365);
        let retention_dt = now + ChronoDuration::days(retention_days_clamped);
        let version = u64::try_from(now_ms.max(1)).unwrap_or(1);

        let chunk_url = scrub_replay_url(&env.url);
        let mut chunk_routes: Vec<String> = Vec::new();
        for route in &env.routes {
            let scrubbed = scrub_replay_url(route);
            if !scrubbed.is_empty() && chunk_routes.last().map(String::as_str) != Some(&scrubbed) {
                chunk_routes.push(scrubbed);
            }
        }
        if !chunk_url.is_empty() && chunk_routes.last().map(String::as_str) != Some(&chunk_url) {
            chunk_routes.push(chunk_url.clone());
        }

        let created_at_str = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let retention_str = retention_dt.format("%Y-%m-%d %H:%M:%S").to_string();
        let session_start_str = session_start_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let chunk_start_str = chunk_start_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let chunk_end_str = chunk_end_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();

        // 4. Write the REAL RumSessionChunkV1 row matching schema.sql column-for-column.
        let mut cm = Map::new();
        cm.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        cm.insert("createdAt".into(), json!(created_at_str));
        cm.insert("projectId".into(), json!(project_id));
        cm.insert("sessionId".into(), json!(env.session_id));
        cm.insert("tabId".into(), json!(env.tab_id));
        cm.insert(
            "chunkIndex".into(),
            json!(i32::try_from(env.chunk_index).unwrap_or(i32::MAX)),
        );
        cm.insert("version".into(), json!(version));
        cm.insert("rumApplicationId".into(), json!(rum_application_id));
        cm.insert("primaryEntityId".into(), json!(rum_application_id));
        cm.insert("primaryEntityType".into(), json!("RealUserMonitor"));
        cm.insert("sessionStartTime".into(), json!(session_start_str));
        cm.insert(
            "chunkStartOffsetMs".into(),
            json!(i32::try_from(env.chunk_start_offset_ms).unwrap_or(i32::MAX)),
        );
        cm.insert(
            "chunkEndOffsetMs".into(),
            json!(i32::try_from(env.chunk_end_offset_ms).unwrap_or(i32::MAX)),
        );
        cm.insert("chunkStartTime".into(), json!(chunk_start_str));
        cm.insert("chunkEndTime".into(), json!(chunk_end_str));
        cm.insert(
            "eventCount".into(),
            json!(i32::try_from(env.event_count).unwrap_or(i32::MAX)),
        );
        cm.insert("hasFullSnapshot".into(), json!(env.has_full_snapshot));
        cm.insert("isFinal".into(), json!(env.is_final));
        cm.insert("isPinnedCopy".into(), json!(false));
        cm.insert("snapshotPartIndex".into(), json!(env.snapshot_part_index));
        cm.insert("snapshotPartTotal".into(), json!(env.snapshot_part_total));
        cm.insert("recorderKind".into(), json!(env.recorder_kind));
        cm.insert("payloadEncoding".into(), json!("identity"));
        cm.insert("schemaVersion".into(), json!(env.schema_version.min(255)));
        cm.insert("payload".into(), json!(scrubbed_payload_text));
        cm.insert("payloadBytes".into(), json!(env.payload_bytes as u64));
        cm.insert("errorCount".into(), json!(env.signals.error_count));
        cm.insert("rageClickCount".into(), json!(env.signals.rage_click_count));
        cm.insert("deadClickCount".into(), json!(env.signals.dead_click_count));
        cm.insert(
            "errorClickCount".into(),
            json!(env.signals.error_click_count),
        );
        cm.insert(
            "refreshRageCount".into(),
            json!(env.signals.refresh_rage_count),
        );
        cm.insert("routeCount".into(), json!(env.signals.route_count));
        cm.insert("clickCount".into(), json!(env.signals.click_count));
        cm.insert(
            "customEventCount".into(),
            json!(env.signals.custom_event_count),
        );
        cm.insert(
            "customSignalCount".into(),
            json!(env.signals.custom_signal_count),
        );
        cm.insert(
            "customSignalFrustrationCount".into(),
            json!(env.signals.custom_signal_frustration_count),
        );
        cm.insert("url".into(), json!(chunk_url));
        cm.insert("routes".into(), json!(chunk_routes));
        cm.insert(
            "customSignalNames".into(),
            json!(env.signals.custom_signal_names),
        );
        cm.insert("retentionDate".into(), json!(retention_str));
        let chunk_row = Value::Object(cm);
        write_ch_rows(
            self.ingest_buffer.as_ref(),
            "RumSessionChunkV1",
            &[chunk_row],
        )
        .await
        .map_err(|e| format!("chunk metadata write failed: {e}"))?;

        // 5. Update monotonic SessionHeaderCarry and write provisional RumSessionV1 header row.
        // The session's tags as the project's rules leave them, before they reach the carry
        // or a row (#11458).
        let scrubbed_tags = env
            .meta
            .as_ref()
            .map(|meta| scrub_replay_tags(&meta.tags, scrub));
        let header_row = self.build_and_update_provisional_header(&ProvisionalHeaderInput {
            project_id,
            rum_application_id,
            scrubbed_tags: scrubbed_tags.as_ref(),
            capture_user_identity,
            sample_percentage,
            encryption_secret,
            country_code,
            env,
            chunk_url: &chunk_url,
            chunk_routes: &chunk_routes,
            session_start_dt,
            client_reported_dt,
            clock_skew_ms,
            created_at_str: &created_at_str,
            retention_str: &retention_str,
            version,
        });
        write_ch_rows(self.ingest_buffer.as_ref(), "RumSessionV1", &[header_row])
            .await
            .map_err(|e| format!("session header write failed: {e}"))?;

        Ok(Some(StoredChunkRecord {
            project_id: project_id.to_string(),
            session_id: env.session_id.clone(),
            tab_id: env.tab_id.clone(),
            chunk_index: env.chunk_index,
            payload_encoding: "identity".to_string(),
            payload_bytes: env.payload_bytes,
            blob_key,
            legacy_payload_base64,
        }))
    }

    /// Runs the project's rules over `events` off the request's thread, with the session's form
    /// fields (#11563): whether the walk read the whole chunk.
    pub(super) async fn scrub_with_rules(
        &self,
        events: &mut Vec<Value>,
        rules: &Arc<Vec<CompiledScrubRule>>,
        scrub: ReplayScrubRules<'_>,
        form_key: &str,
    ) -> bool {
        let mut fields = self
            .memo
            .lock()
            .rule_form_fields
            .remove(form_key)
            .unwrap_or_default();
        let rules = Arc::clone(rules);
        let project_id = scrub.project_id.to_string();
        let rum_application_id = scrub.rum_application_id.to_string();
        let secret = scrub.secret.to_string();
        let mut owned = std::mem::take(events);
        let walked = tokio::task::spawn_blocking(move || {
            let rules = ReplayScrubRules {
                rules: &rules,
                project_id: &project_id,
                rum_application_id: &rum_application_id,
                secret: &secret,
            };
            let result = scrub_replay_events(&mut owned, rules, &mut fields);
            (owned, fields, result)
        })
        .await;
        let Ok((walked_events, fields, result)) = walked else {
            return false;
        };
        *events = walked_events;
        let mut guard = self.memo.lock();
        guard.rule_form_fields.insert(form_key.to_string(), fields);
        result.is_complete
    }

    pub(super) fn build_and_update_provisional_header(
        &self,
        input: &ProvisionalHeaderInput<'_>,
    ) -> Value {
        let ProvisionalHeaderInput {
            project_id,
            rum_application_id,
            scrubbed_tags,
            capture_user_identity,
            sample_percentage,
            encryption_secret,
            country_code,
            env,
            chunk_url,
            chunk_routes,
            session_start_dt,
            client_reported_dt,
            clock_skew_ms,
            created_at_str,
            retention_str,
            version,
        } = *input;
        let carry_key = format!("{project_id}:{rum_application_id}:{}", env.session_id);
        let carry = {
            let mut guard = self.memo.lock();
            let c = guard.carries.get_or_insert_default(carry_key);
            if c.session_start.is_none() {
                c.session_start = Some(session_start_dt);
            }
            c.chunk_count = c.chunk_count.saturating_add(1);
            c.max_chunk_index = c
                .max_chunk_index
                .max(i32::try_from(env.chunk_index).unwrap_or(i32::MAX));
            c.event_count = c.event_count.saturating_add(i64::from(env.event_count));
            c.payload_bytes = c
                .payload_bytes
                .saturating_add(i64::try_from(env.payload_bytes).unwrap_or(0));
            c.error_count = c.error_count.saturating_add(env.signals.error_count);
            c.rage_click_count = c
                .rage_click_count
                .saturating_add(env.signals.rage_click_count);
            c.dead_click_count = c
                .dead_click_count
                .saturating_add(env.signals.dead_click_count);
            c.error_click_count = c
                .error_click_count
                .saturating_add(env.signals.error_click_count);
            c.refresh_rage_count = c
                .refresh_rage_count
                .saturating_add(env.signals.refresh_rage_count);
            c.click_count = c.click_count.saturating_add(env.signals.click_count);
            c.custom_event_count = c
                .custom_event_count
                .saturating_add(env.signals.custom_event_count);
            c.custom_signal_count = c
                .custom_signal_count
                .saturating_add(env.signals.custom_signal_count);
            c.custom_signal_frustration_count = c
                .custom_signal_frustration_count
                .saturating_add(env.signals.custom_signal_frustration_count);
            for name in &env.signals.custom_signal_names {
                if c.custom_signal_names.len() < MAX_CUSTOM_SIGNAL_NAMES
                    && !c.custom_signal_names.contains(name)
                {
                    c.custom_signal_names.push(name.clone());
                }
            }
            c.chunk_end_offset_ms = c.chunk_end_offset_ms.max(env.chunk_end_offset_ms);
            if has_footage(env) {
                c.footage_end_offset_ms = c.footage_end_offset_ms.max(env.chunk_end_offset_ms);
            }
            for route in chunk_routes {
                if c.routes.len() < PROVISIONAL_HEADER_MAX_ROUTES && !c.routes.contains(route) {
                    c.routes.push(route.clone());
                }
            }
            // Not their sum: a chunk can arrive twice, and Product Analytics keeps the highest
            // number any header of the session ever had.
            c.page_count = c.page_count.max(env.signals.route_count);
            for tid in &env.trace_ids {
                if c.trace_ids.len() < PROVISIONAL_HEADER_MAX_TRACE_IDS
                    && !c.trace_ids.contains(tid)
                {
                    c.trace_ids.push(tid.clone());
                }
            }
            for notice in &env.fidelity_notices {
                if c.fidelity_notices.len() < 32 && !c.fidelity_notices.contains(notice) {
                    c.fidelity_notices.push(notice.clone());
                }
            }
            if env.has_full_snapshot {
                let idx = i32::try_from(env.chunk_index).unwrap_or(i32::MAX);
                if !c.full_snapshot_chunk_indexes.contains(&idx) {
                    c.full_snapshot_chunk_indexes.push(idx);
                    c.full_snapshot_chunk_indexes.sort_unstable();
                }
            }
            if !env.capabilities.is_empty() {
                c.capabilities = env.capabilities.clone();
            }
            if !chunk_url.is_empty() {
                c.exit_url = chunk_url.to_string();
            }
            if c.trigger_reason.is_empty()
                || (c.trigger_reason == "sampled" && env.trigger_reason != "sampled")
            {
                c.trigger_reason = env.trigger_reason.clone();
            }

            if let Some(ref meta) = env.meta {
                if c.entry_url.is_empty() && !meta.entry_url.is_empty() {
                    c.entry_url = scrub_replay_url(&meta.entry_url);
                }
                if !meta.browser_name.is_empty() {
                    c.browser_name = meta.browser_name.clone();
                }
                if !meta.browser_version.is_empty() {
                    c.browser_version = meta.browser_version.clone();
                }
                if !meta.os_name.is_empty() {
                    c.os_name = meta.os_name.clone();
                }
                if !meta.device_type.is_empty() {
                    c.device_type = meta.device_type.clone();
                }
                if meta.viewport_width > 0 {
                    c.viewport_width = meta.viewport_width;
                }
                if meta.viewport_height > 0 {
                    c.viewport_height = meta.viewport_height;
                }
                if let Some(ref ver) = meta.app_version {
                    c.app_version = ver.clone();
                }
                if let Some(ref vid) = meta.visitor_id {
                    c.visitor_id = vid.clone();
                }
                if !meta.tags.is_empty() {
                    c.tags = scrubbed_tags.cloned().unwrap_or_else(|| meta.tags.clone());
                }
                if capture_user_identity {
                    if let Some(ref user_ref) = meta.identified_user_ref {
                        if is_usable_user_ref(user_ref) {
                            let key =
                                derive_identified_user_key(encryption_secret, project_id, user_ref);
                            let label: String =
                                user_ref.trim().chars().take(MAX_USER_REF_LEN).collect();
                            let same_person = c.identified_user_key == key;
                            c.identified_user_key = key;
                            c.identified_user_label = label;
                            if !meta.identified_user_traits.is_empty() {
                                c.identified_user_traits = meta.identified_user_traits.clone();
                            } else if !same_person {
                                c.identified_user_traits.clear();
                            }
                        }
                    } else if !meta.identified_user_traits.is_empty()
                        && !c.identified_user_key.is_empty()
                    {
                        c.identified_user_traits = meta.identified_user_traits.clone();
                    }
                }
            }
            if c.entry_url.is_empty() {
                c.entry_url = c
                    .routes
                    .first()
                    .cloned()
                    .unwrap_or_else(|| chunk_url.to_string());
            }
            if c.exit_url.is_empty() {
                c.exit_url = c.entry_url.clone();
            }
            c.clone()
        };

        let start_dt = carry.session_start.unwrap_or(session_start_dt);
        let recorded_ms = i64::try_from(carry.chunk_end_offset_ms).unwrap_or(0);
        let end_dt = later(start_dt, ChronoDuration::try_milliseconds(recorded_ms));
        // Up to the footage, which is the least the finished header will say: a chunk that only
        // closes the recording can come long after the visitor left.
        let duration_ms = i64::try_from(carry.footage_end_offset_ms).unwrap_or(0);
        let mut attributes = Map::new();
        if !carry.capabilities.is_empty() {
            if let Ok(caps_json) = serde_json::to_string(&carry.capabilities) {
                attributes.insert(
                    "recorder.capabilities".to_string(),
                    Value::String(caps_json),
                );
            }
        }
        let attribute_keys: Vec<String> = attributes.keys().cloned().collect();

        let mut hm = Map::new();
        hm.insert("_id".into(), json!(Uuid::new_v4().to_string()));
        hm.insert("createdAt".into(), json!(created_at_str));
        hm.insert("projectId".into(), json!(project_id));
        hm.insert("rumApplicationId".into(), json!(rum_application_id));
        hm.insert("primaryEntityId".into(), json!(rum_application_id));
        hm.insert("primaryEntityType".into(), json!("RealUserMonitor"));
        hm.insert(
            "startTime".into(),
            json!(start_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string()),
        );
        hm.insert("sessionId".into(), json!(env.session_id));
        hm.insert("version".into(), json!(version));
        hm.insert("isFinalized".into(), json!(false));
        hm.insert("sealedReason".into(), json!(""));
        hm.insert(
            "endTime".into(),
            json!(end_dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string()),
        );
        hm.insert(
            "clientReportedStartTime".into(),
            json!(client_reported_dt
                .format("%Y-%m-%d %H:%M:%S%.9f")
                .to_string()),
        );
        hm.insert("durationMs".into(), json!(duration_ms));
        hm.insert("chunkCount".into(), json!(carry.chunk_count));
        hm.insert("maxChunkIndex".into(), json!(carry.max_chunk_index));
        hm.insert("missingChunkCount".into(), json!(0));
        hm.insert("eventCount".into(), json!(carry.event_count));
        hm.insert("payloadBytes".into(), json!(carry.payload_bytes));
        hm.insert("viewportWidth".into(), json!(carry.viewport_width));
        hm.insert("viewportHeight".into(), json!(carry.viewport_height));
        hm.insert("clockSkewMs".into(), json!(clock_skew_ms));
        hm.insert("firstErrorOffsetMs".into(), json!(0));
        hm.insert("activeMs".into(), json!(0));
        hm.insert("errorCount".into(), json!(carry.error_count));
        hm.insert("rageClickCount".into(), json!(carry.rage_click_count));
        hm.insert("deadClickCount".into(), json!(carry.dead_click_count));
        hm.insert("errorClickCount".into(), json!(carry.error_click_count));
        hm.insert("refreshRageCount".into(), json!(carry.refresh_rage_count));
        hm.insert("pageCount".into(), json!(carry.page_count));
        hm.insert("clickCount".into(), json!(carry.click_count));
        hm.insert("customEventCount".into(), json!(carry.custom_event_count));
        hm.insert("customSignalCount".into(), json!(carry.custom_signal_count));
        hm.insert(
            "customSignalFrustrationCount".into(),
            json!(carry.custom_signal_frustration_count),
        );
        hm.insert("hasError".into(), json!(carry.error_count > 0));
        hm.insert("triggerReason".into(), json!(carry.trigger_reason));
        hm.insert(
            "samplePercentageAtCapture".into(),
            json!(sample_percentage.clamp(0.0, 100.0)),
        );
        hm.insert("entryUrl".into(), json!(carry.entry_url));
        hm.insert("exitUrl".into(), json!(carry.exit_url));
        hm.insert("routes".into(), json!(carry.routes));
        hm.insert("customSignalNames".into(), json!(carry.custom_signal_names));
        hm.insert("browserName".into(), json!(carry.browser_name));
        hm.insert("browserVersion".into(), json!(carry.browser_version));
        hm.insert("osName".into(), json!(carry.os_name));
        hm.insert("deviceType".into(), json!(carry.device_type));
        hm.insert("maskingMode".into(), json!(env.masking_mode));
        hm.insert("consentState".into(), json!(env.consent_state));
        hm.insert("recorderKind".into(), json!(env.recorder_kind));
        hm.insert("recorderVersion".into(), json!(env.recorder_version));
        hm.insert("rrwebVersion".into(), json!(env.rrweb_version));
        hm.insert("appVersion".into(), json!(carry.app_version));
        hm.insert("countryCode".into(), json!(country_code));
        hm.insert("identifiedUserKey".into(), json!(carry.identified_user_key));
        hm.insert(
            "identifiedUserLabel".into(),
            json!(carry.identified_user_label),
        );
        hm.insert(
            "identifiedUserTraits".into(),
            json!(carry.identified_user_traits),
        );
        hm.insert("visitorId".into(), json!(carry.visitor_id));
        hm.insert("tags".into(), json!(carry.tags));
        hm.insert("traceIds".into(), json!(carry.trace_ids));
        hm.insert("exceptionFingerprints".into(), json!(Vec::<String>::new()));
        hm.insert("fidelityNotices".into(), json!(carry.fidelity_notices));
        hm.insert(
            "fullSnapshotChunkIndexes".into(),
            json!(carry.full_snapshot_chunk_indexes),
        );
        hm.insert("schemaVersion".into(), json!(env.schema_version.min(255)));
        hm.insert("wireVersion".into(), json!(env.v.min(255)));
        hm.insert("isLegalHold".into(), json!(false));
        hm.insert("isPinnedCopy".into(), json!(false));
        hm.insert("attributes".into(), Value::Object(attributes));
        hm.insert("attributeKeys".into(), json!(attribute_keys));
        hm.insert("entityKeys".into(), json!(Vec::<String>::new()));
        hm.insert("retentionDate".into(), json!(retention_str));
        Value::Object(hm)
    }

    /// Charges a request to its project's chunks this minute and bytes today,
    /// and to its application's bytes this month where it has a budget of its
    /// own (`SessionReplayRateLimiter.consumeChunk`), before anything is
    /// stored: the answer to one a limit refuses. Without the counters no
    /// limit can be kept, so the recorder is told to try again.
    pub(super) async fn consume_chunk_limits(
        &self,
        valkey: Option<&dyn ReplayValkey>,
        charge: &ChunkLimitCharge<'_>,
    ) -> Result<(), GateDecision> {
        let ChunkLimitCharge {
            project_id,
            policy,
            chunk_count,
            bytes,
            max_daily_bytes,
            now,
        } = *charge;
        let mut counters = vec![
            ReplayCounter {
                key: format!(
                    "{CHUNK_RATE_KEY_PREFIX}{project_id}:{}",
                    now.timestamp().div_euclid(60)
                ),
                amount: chunk_count,
                seconds: CHUNK_RATE_TTL_SECONDS,
                most: self.max_chunks_per_minute,
                is_budget: false,
            },
            ReplayCounter {
                key: daily_project_byte_key(project_id, now),
                amount: bytes,
                seconds: DAILY_BYTE_BUDGET_TTL_SECONDS,
                most: max_daily_bytes,
                is_budget: true,
            },
        ];
        if let Some(monthly_gb) = policy.monthly_budget_in_gb.filter(|gb| *gb > 0.0) {
            counters.push(ReplayCounter {
                key: monthly_application_byte_key(project_id, &policy.rum_application_id, now),
                amount: bytes,
                seconds: MONTHLY_BYTE_BUDGET_TTL_SECONDS,
                most: (monthly_gb * 1024.0 * 1024.0 * 1024.0).floor() as i64,
                is_budget: true,
            });
        }
        let throttled = |outcome, reason, seconds| GateDecision {
            outcome,
            directive: "throttle",
            config_epoch: policy.config_epoch,
            retry_after_seconds: Some(seconds),
            reason,
            policy: Some(Arc::new(policy.clone())),
            policy_refusal: None,
        };
        let charged = match valkey {
            Some(valkey) => valkey.charge(&counters).await,
            None => Err(ChargeError {
                place: 0,
                error: "there is no Valkey".to_string(),
            }),
        };
        match charged {
            Ok(None) => Ok(()),
            Ok(Some(0)) => {
                // The rest of the minute, and a few seconds more, not the same
                // for all: every recorder would come back on the minute.
                let rest = u64::try_from(60 - now.timestamp().rem_euclid(60)).unwrap_or(60);
                let spread = rand::random::<u64>() % 15;
                Err(throttled(
                    GateOutcome::RateLimited,
                    "rate-limited",
                    rest + spread,
                ))
            }
            Ok(Some(place)) => Err(GateDecision::stop(
                if place == 1 {
                    BUDGET_EXHAUSTED_DISABLED_REASON
                } else {
                    "app-monthly-budget-exhausted"
                },
                Some(Arc::new(policy.clone())),
            )),
            Err(err) => {
                tracing::warn!(
                    "SessionReplayRateLimiter: could not charge the replay counters of project {project_id}: {err}"
                );
                Err(throttled(
                    GateOutcome::StorageUnavailable,
                    if err.place == 0 {
                        "rate-counter-unavailable"
                    } else {
                        "budget-counter-unavailable"
                    },
                    30,
                ))
            }
        }
    }

    /// Reads chunk payload bytes transparently from `ou-blob`, falling back to
    /// legacy inline ClickHouse base64 payloads if `blob_key` is absent or missing.
    pub async fn read_chunk_payload(
        &self,
        record: &StoredChunkRecord,
    ) -> Result<Vec<u8>, BlobError> {
        if let Some(ref key) = record.blob_key {
            if !key.is_empty() {
                match self.blob_store.get(key).await {
                    Ok(bytes) => return Ok(bytes.to_vec()),
                    Err(BlobError::NotFound(_)) if record.legacy_payload_base64.is_some() => {}
                    Err(err) => return Err(err),
                }
            }
        }

        if let Some(ref b64) = record.legacy_payload_base64 {
            let decoded = BASE64_STD
                .decode(b64.trim())
                .map_err(|e| BlobError::Storage(format!("invalid legacy base64 payload: {e}")))?;
            return Ok(decoded);
        }

        Err(BlobError::NotFound(session_replay_blob_key(
            &record.project_id,
            &record.session_id,
            &record.tab_id,
            record.chunk_index,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::MemoryIngestBuffer;
    use crate::replay_policy::{
        frustration_signals_config, normalize_frustration_settings, SessionReplayPageRules,
    };
    use crate::replay_valkey::{ChargeError, ReplayCounter, ReplayValkey, ValkeyError};
    use async_trait::async_trait;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use ou_blob::{BlobBackendConfig, BlobStore};
    use std::io::Write as _;
    use std::sync::Mutex as StdMutex;

    #[derive(Debug)]
    struct StubReplayValkey {
        charge_result: StdMutex<Result<Option<usize>, ChargeError>>,
    }

    impl StubReplayValkey {
        fn new(res: Result<Option<usize>, ChargeError>) -> Self {
            Self {
                charge_result: StdMutex::new(res),
            }
        }
    }

    #[async_trait]
    impl ReplayValkey for StubReplayValkey {
        async fn get(&self, _key: &str) -> Result<Option<String>, ValkeyError> {
            Ok(None)
        }
        async fn set_if_absent(
            &self,
            _key: &str,
            _value: &str,
            _seconds: u64,
        ) -> Result<bool, ValkeyError> {
            Ok(true)
        }
        async fn delete(&self, _key: &str) -> Result<u64, ValkeyError> {
            Ok(0)
        }
        async fn is_member(&self, _key: &str, _member: &str) -> Result<bool, ValkeyError> {
            Ok(false)
        }
        async fn charge(&self, _counters: &[ReplayCounter]) -> Result<Option<usize>, ChargeError> {
            let guard = self.charge_result.lock().map_err(|_| ChargeError {
                place: 0,
                error: "poisoned".to_string(),
            })?;
            match &*guard {
                Ok(v) => Ok(*v),
                Err(e) => Err(ChargeError {
                    place: e.place,
                    error: e.error.clone(),
                }),
            }
        }
        async fn increment(&self, _key: &str, by: i64, _seconds: u64) -> Result<i64, ValkeyError> {
            Ok(by)
        }
        async fn add_members(
            &self,
            _key: &str,
            members: &[String],
            _seconds: u64,
        ) -> Result<Vec<bool>, ValkeyError> {
            Ok(vec![true; members.len()])
        }
    }

    fn base_policy() -> SessionReplayGatePolicy {
        SessionReplayGatePolicy {
            project_id: "p1".to_string(),
            rum_application_id: "app-1".to_string(),
            allowed_origins: Vec::new(),
            masking_mode: "MaskSensitiveInputsOnly",
            consent_mode: "NotRequired",
            capture_trigger: "Always",
            sample_percentage: 100.0,
            mask_selectors: Vec::new(),
            block_selectors: Vec::new(),
            page_rules: SessionReplayPageRules {
                record_only: Vec::new(),
                never_record: Vec::new(),
            },
            readable_event_property_keys: Vec::new(),
            record_canvas: false,
            capture_user_identity: true,
            capture_geo: false,
            retention_in_days: 7,
            monthly_budget_in_gb: Some(2.0),
            ignore_error_patterns: Vec::new(),
            trace_propagation_origins: Vec::new(),
            same_origin_trace_propagation: false,
            lcp_budget_ms: 0.0,
            long_task_budget_ms: 0.0,
            slow_request_budget_ms: 0.0,
            frustration_signals: frustration_signals_config(&normalize_frustration_settings(None)),
            custom_signal_ids: BTreeMap::new(),
            is_product_analytics_enabled: false,
            product_analytics_user_property_keys: Vec::new(),
            config_epoch: 3,
        }
    }

    #[tokio::test]
    async fn consume_chunk_limits_and_chunk_payload_paths() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let blob = BlobStore::from_config(&BlobBackendConfig::LocalFs {
            root_dir: dir.path().to_path_buf(),
        })?;
        let storage = SessionReplayChunkStorage::new(
            blob.clone(),
            Arc::new(MemoryIngestBuffer::default()),
            false,
        )
        .with_threshold(1024)
        .with_max_chunks_per_minute(100);
        let policy = base_policy();
        let now = Utc::now();
        let charge = ChunkLimitCharge {
            project_id: "p1",
            policy: &policy,
            chunk_count: 1,
            bytes: 512,
            max_daily_bytes: 10_000,
            now,
        };

        // No Valkey -> StorageUnavailable
        let err_none = storage.consume_chunk_limits(None, &charge).await;
        assert!(matches!(
            err_none,
            Err(GateDecision {
                outcome: GateOutcome::StorageUnavailable,
                reason: "rate-counter-unavailable",
                ..
            })
        ));

        // Allowed
        let ok_vk = StubReplayValkey::new(Ok(None));
        assert!(storage
            .consume_chunk_limits(Some(&ok_vk), &charge)
            .await
            .is_ok());

        // Rate limited (place 0)
        let rl_vk = StubReplayValkey::new(Ok(Some(0)));
        assert!(matches!(
            storage.consume_chunk_limits(Some(&rl_vk), &charge).await,
            Err(GateDecision {
                outcome: GateOutcome::RateLimited,
                reason: "rate-limited",
                ..
            })
        ));

        // Daily budget exhausted (place 1)
        let daily_vk = StubReplayValkey::new(Ok(Some(1)));
        assert!(matches!(
            storage.consume_chunk_limits(Some(&daily_vk), &charge).await,
            Err(GateDecision {
                reason: BUDGET_EXHAUSTED_DISABLED_REASON,
                ..
            })
        ));

        // Monthly app budget exhausted (place 2)
        let monthly_vk = StubReplayValkey::new(Ok(Some(2)));
        assert!(matches!(
            storage
                .consume_chunk_limits(Some(&monthly_vk), &charge)
                .await,
            Err(GateDecision {
                reason: "app-monthly-budget-exhausted",
                ..
            })
        ));

        // Budget counter error (place 1)
        let err_vk = StubReplayValkey::new(Err(ChargeError {
            place: 1,
            error: "valkey down".to_string(),
        }));
        assert!(matches!(
            storage.consume_chunk_limits(Some(&err_vk), &charge).await,
            Err(GateDecision {
                outcome: GateOutcome::StorageUnavailable,
                reason: "budget-counter-unavailable",
                ..
            })
        ));

        // read_chunk_payload: blob present, blob missing -> legacy base64, invalid base64, neither -> NotFound
        let key = session_replay_blob_key("p1", "s1", "t1", 0);
        blob.put(&key, Bytes::from_static(b"hello-blob")).await?;
        let rec_blob = StoredChunkRecord {
            project_id: "p1".to_string(),
            session_id: "s1".to_string(),
            tab_id: "t1".to_string(),
            chunk_index: 0,
            payload_encoding: "identity".to_string(),
            payload_bytes: 10,
            blob_key: Some(key),
            legacy_payload_base64: None,
        };
        assert_eq!(storage.read_chunk_payload(&rec_blob).await?, b"hello-blob");

        let rec_fallback = StoredChunkRecord {
            blob_key: Some("session-replay/missing/key".to_string()),
            legacy_payload_base64: Some(BASE64_STD.encode(b"legacy-bytes")),
            ..rec_blob.clone()
        };
        assert_eq!(
            storage.read_chunk_payload(&rec_fallback).await?,
            b"legacy-bytes"
        );

        let rec_bad_b64 = StoredChunkRecord {
            blob_key: None,
            legacy_payload_base64: Some("!!!not-base64!!!".to_string()),
            ..rec_blob.clone()
        };
        assert!(storage.read_chunk_payload(&rec_bad_b64).await.is_err());

        let rec_empty = StoredChunkRecord {
            blob_key: None,
            legacy_payload_base64: None,
            ..rec_blob
        };
        assert!(matches!(
            storage.read_chunk_payload(&rec_empty).await,
            Err(BlobError::NotFound(_))
        ));

        // build_and_update_provisional_header user identity switching, trait clearing, and capabilities
        let mut env = SessionReplayChunkEnvelope {
            v: 1,
            schema_version: 1,
            app_identifier: "app-1".to_string(),
            session_id: "sess-id-switch".to_string(),
            tab_id: "tab-1".to_string(),
            chunk_index: 0,
            session_start_unix_ms: u64::try_from(now.timestamp_millis()).unwrap_or(0),
            client_send_unix_ms: u64::try_from(now.timestamp_millis()).unwrap_or(0),
            chunk_start_offset_ms: 0,
            chunk_end_offset_ms: 500,
            event_count: 1,
            has_full_snapshot: true,
            is_final: false,
            url: "https://example.com/start".to_string(),
            routes: vec!["/start".to_string()],
            trigger_reason: "sampled".to_string(),
            payload_encoding: "identity".to_string(),
            payload_bytes: 2,
            masking_mode: "MaskSensitiveInputsOnly".to_string(),
            consent_state: "NotRequired".to_string(),
            recorder_kind: "rrweb".to_string(),
            recorder_version: "1.0.0".to_string(),
            rrweb_version: "2.0.0".to_string(),
            snapshot_part_index: 0,
            snapshot_part_total: 0,
            capabilities: vec!["canvas".to_string()],
            trace_ids: vec!["trace-1".to_string()],
            fidelity_notices: vec!["notice-1".to_string()],
            signals: SessionReplaySignalCounts::default(),
            meta: Some(SessionReplayChunkMeta {
                entry_url: "https://example.com/entry?token=secret".to_string(),
                browser_name: "Chrome".to_string(),
                browser_version: "120".to_string(),
                os_name: "Linux".to_string(),
                device_type: "desktop".to_string(),
                viewport_width: 1440,
                viewport_height: 900,
                app_version: Some("2.1.0".to_string()),
                visitor_id: Some("vis-1".to_string()),
                tags: BTreeMap::from([("env".to_string(), "prod".to_string())]),
                identified_user_ref: Some("alice@example.com".to_string()),
                identified_user_traits: BTreeMap::from([("plan".to_string(), "pro".to_string())]),
            }),
        };
        let h1 = storage.build_and_update_provisional_header(&ProvisionalHeaderInput {
            project_id: "p1",
            rum_application_id: "app-1",
            scrubbed_tags: None,
            capture_user_identity: true,
            sample_percentage: 100.0,
            encryption_secret: "sec",
            country_code: "US",
            env: &env,
            chunk_url: "https://example.com/start",
            chunk_routes: &["/start".to_string()],
            session_start_dt: now,
            client_reported_dt: now,
            clock_skew_ms: 0,
            created_at_str: "2026-05-01 00:00:00",
            retention_str: "2026-05-08 00:00:00",
            version: 1,
        });
        assert_eq!(
            h1.get("identifiedUserLabel"),
            Some(&json!("alice@example.com"))
        );
        assert!(h1
            .get("attributes")
            .and_then(|a| a.get("recorder.capabilities"))
            .is_some());

        // Same user updates traits without repeating ref
        if let Some(ref mut meta) = env.meta {
            meta.identified_user_ref = None;
            meta.identified_user_traits =
                BTreeMap::from([("tier".to_string(), "gold".to_string())]);
        }
        let h2 = storage.build_and_update_provisional_header(&ProvisionalHeaderInput {
            project_id: "p1",
            rum_application_id: "app-1",
            scrubbed_tags: None,
            capture_user_identity: true,
            sample_percentage: 100.0,
            encryption_secret: "sec",
            country_code: "US",
            env: &env,
            chunk_url: "https://example.com/next",
            chunk_routes: &[],
            session_start_dt: now,
            client_reported_dt: now,
            clock_skew_ms: 0,
            created_at_str: "2026-05-01 00:00:00",
            retention_str: "2026-05-08 00:00:00",
            version: 2,
        });
        assert_eq!(
            h2.get("identifiedUserTraits"),
            Some(&json!({"tier": "gold"}))
        );

        // Switching to a different user with empty traits clears prior user's traits
        if let Some(ref mut meta) = env.meta {
            meta.identified_user_ref = Some("bob@example.com".to_string());
            meta.identified_user_traits.clear();
        }
        let h3 = storage.build_and_update_provisional_header(&ProvisionalHeaderInput {
            project_id: "p1",
            rum_application_id: "app-1",
            scrubbed_tags: None,
            capture_user_identity: true,
            sample_percentage: 100.0,
            encryption_secret: "sec",
            country_code: "US",
            env: &env,
            chunk_url: "https://example.com/bob",
            chunk_routes: &[],
            session_start_dt: now,
            client_reported_dt: now,
            clock_skew_ms: 0,
            created_at_str: "2026-05-01 00:00:00",
            retention_str: "2026-05-08 00:00:00",
            version: 3,
        });
        assert_eq!(
            h3.get("identifiedUserLabel"),
            Some(&json!("bob@example.com"))
        );
        assert_eq!(h3.get("identifiedUserTraits"), Some(&json!({})));
        Ok(())
    }

    /// Regression test for #16364 (`R2-T6-03`): even when custom `rules` are empty
    /// (the default for most projects!), `SessionReplayChunkStorage` MUST write ONLY
    /// rrweb-scrubbed/masked bytes to `ou-blob` (never raw unmasked wire PII), for
    /// both uncompressed and gzipped >64 KiB payloads, and must sanitize unsafe
    /// `sessionId`/`tabId` key segments so `/` or `..` cannot inject sub-keys or fail.
    #[tokio::test]
    async fn blob_offload_always_scrubs_rrweb_pii_even_with_empty_custom_rules(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
        let buffer = Arc::new(MemoryIngestBuffer::default());
        let storage = SessionReplayChunkStorage::new(blob.clone(), buffer.clone(), false);
        let policy = base_policy();
        let now = Utc::now();

        let padding = "x".repeat(BLOB_OFFLOAD_THRESHOLD_BYTES + 4096);
        let events = json!([
            {
                "type": 2,
                "timestamp": 1777629600000i64,
                "data": {
                    "node": {
                        "id": 1,
                        "type": 2,
                        "tagName": "form",
                        "childNodes": [
                            {
                                "id": 10,
                                "type": 2,
                                "tagName": "input",
                                "attributes": {
                                    "type": "password",
                                    "value": "SuperSecretPassw0rd!"
                                }
                            },
                            {
                                "id": 11,
                                "type": 3,
                                "textContent": padding
                            }
                        ]
                    }
                }
            },
            {
                "type": 3,
                "timestamp": 1777629601000i64,
                "data": {
                    "source": 5,
                    "id": 10,
                    "text": "TypedPasswordSecret99!"
                }
            }
        ]);
        let raw_json = serde_json::to_vec(&events)?;
        assert!(raw_json.len() > BLOB_OFFLOAD_THRESHOLD_BYTES);

        let make_frame = |session_id: &str, tab_id: &str, encoding: &str, payload: Vec<u8>| {
            ParsedSessionReplayFrame {
                envelope: SessionReplayChunkEnvelope {
                    v: 1,
                    schema_version: 1,
                    app_identifier: "app-1".to_string(),
                    session_id: session_id.to_string(),
                    tab_id: tab_id.to_string(),
                    chunk_index: 0,
                    session_start_unix_ms: u64::try_from(now.timestamp_millis()).unwrap_or(0),
                    client_send_unix_ms: u64::try_from(now.timestamp_millis()).unwrap_or(0),
                    chunk_start_offset_ms: 0,
                    chunk_end_offset_ms: 1000,
                    event_count: 2,
                    has_full_snapshot: true,
                    is_final: false,
                    url: "https://app.example/login".to_string(),
                    routes: vec!["/login".to_string()],
                    trigger_reason: "sampled".to_string(),
                    payload_encoding: encoding.to_string(),
                    payload_bytes: payload.len(),
                    masking_mode: "MaskSensitiveInputsOnly".to_string(),
                    consent_state: "NotRequired".to_string(),
                    recorder_kind: "rrweb".to_string(),
                    recorder_version: "1.0.0".to_string(),
                    rrweb_version: "2.0.0".to_string(),
                    snapshot_part_index: 0,
                    snapshot_part_total: 0,
                    capabilities: Vec::new(),
                    trace_ids: Vec::new(),
                    fidelity_notices: Vec::new(),
                    signals: SessionReplaySignalCounts::default(),
                    meta: None,
                },
                payload,
                decompressed_payload: None,
            }
        };

        // 1. Uncompressed >64 KiB frame with EMPTY custom rules -> offloaded blob MUST be masked!
        let rec_plain = storage
            .store_frame_with_policy(
                "p1",
                &policy,
                "secret",
                "",
                &make_frame("sess-plain", "tab-1", "identity", raw_json.clone()),
            )
            .await?;
        let key_plain = rec_plain
            .blob_key
            .as_deref()
            .ok_or("expected blob offload")?;
        let stored_plain = String::from_utf8(blob.get(key_plain).await?.to_vec())?;
        assert!(
            !stored_plain.contains("SuperSecretPassw0rd!"),
            "raw password leaked to ou-blob: {stored_plain:.200}"
        );
        assert!(
            !stored_plain.contains("TypedPasswordSecret99!"),
            "typed password leaked to ou-blob: {stored_plain:.200}"
        );
        assert!(stored_plain.contains("****"));

        // 2. Gzipped frame forced to offload with EMPTY custom rules -> offloaded blob MUST be
        //    decompressed + masked UTF-8 JSON (never raw gzipped wire bytes with unmasked PII!).
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&raw_json)?;
        let gz_bytes = gz.finish()?;
        //    So is a page with a text that was cut in an emoji, as JavaScript writes it.
        let cut = String::from_utf8(raw_json)?.replacen("xx", r"\ud83d", 1);
        let storage_all = SessionReplayChunkStorage::new(blob.clone(), buffer.clone(), true);
        for frame in [
            make_frame("sess-gz", "tab-1", "gzip", gz_bytes),
            make_frame("sess-cut", "tab-1", "identity", cut.into_bytes()),
        ] {
            let stored = storage_all
                .store_frame_with_policy("p1", &policy, "secret", "", &frame)
                .await?;
            let key = stored.blob_key.as_deref().ok_or("expected blob offload")?;
            let stored = String::from_utf8(blob.get(key).await?.to_vec())?;
            assert!(!stored.contains("SuperSecretPassw0rd!"));
            assert!(!stored.contains("TypedPasswordSecret99!"));
            assert!(stored.contains("****"));
        }

        // 3. Unsafe sessionId/tabId segments (`..`, `/`, `\`) are sanitized cleanly so
        //    they cannot inject sub-keys or trigger `InvalidKey` 503 errors.
        let rec_unsafe = storage_all
            .store_frame_with_policy(
                "p1",
                &policy,
                "secret",
                "",
                &make_frame("../evil/sub", "..\\tab", "identity", b"[]".to_vec()),
            )
            .await?;
        let key_unsafe = rec_unsafe
            .blob_key
            .as_deref()
            .ok_or("expected sanitized blob key")?;
        assert!(key_unsafe.starts_with("session-replay/p1/_enc_"));
        assert_eq!(key_unsafe.split('/').count(), 5);
        assert_eq!(blob.get(key_unsafe).await?.as_ref(), b"[]");
        Ok(())
    }

    #[tokio::test]
    async fn lru_eviction_preserves_active_session_masking_and_single_pass_32mib_cap_enforced(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. BoundedLruMap evicts only oldest idle entries (never global clear).
        let mut lru: BoundedLruMap<HashSet<i64>> = BoundedLruMap::with_capacity(10);
        for i in 0..10 {
            lru.get_or_insert_default(format!("sess-{i}")).insert(i);
        }
        // Touch sess-0 so it becomes most-recently-used while sess-1 is now oldest.
        assert!(lru.get_or_insert_default("sess-0".to_string()).contains(&0));
        // Inserting sess-10 triggers 10% eviction (1 entry -> sess-1), NOT sess-0!
        lru.get_or_insert_default("sess-10".to_string()).insert(10);
        assert!(lru.contains_key("sess-0"));
        assert!(!lru.contains_key("sess-1"));
        assert!(lru.contains_key("sess-10"));
        assert_eq!(lru.len(), 10);

        // 2. End-to-end storage LRU: active session retains sensitive DOM input masking
        //    after MAX_IN_PROCESS_SESSIONS (2,000) other sessions arrive.
        let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
        let buffer = Arc::new(MemoryIngestBuffer::default());
        let storage = SessionReplayChunkStorage::new(blob.clone(), buffer.clone(), true);
        let policy = base_policy();
        let now = Utc::now();
        let make_frame =
            |session_id: &str, chunk_index: u32, payload: Vec<u8>| ParsedSessionReplayFrame {
                envelope: SessionReplayChunkEnvelope {
                    v: 1,
                    schema_version: 1,
                    app_identifier: "app-1".to_string(),
                    session_id: session_id.to_string(),
                    tab_id: "tab-1".to_string(),
                    chunk_index,
                    session_start_unix_ms: u64::try_from(now.timestamp_millis()).unwrap_or(0),
                    client_send_unix_ms: u64::try_from(now.timestamp_millis()).unwrap_or(0),
                    chunk_start_offset_ms: 0,
                    chunk_end_offset_ms: 1000,
                    event_count: 1,
                    has_full_snapshot: chunk_index == 0,
                    is_final: false,
                    url: "https://app.example/login".to_string(),
                    routes: vec!["/login".to_string()],
                    trigger_reason: "sampled".to_string(),
                    payload_encoding: "identity".to_string(),
                    payload_bytes: payload.len(),
                    masking_mode: "MaskSensitiveInputsOnly".to_string(),
                    consent_state: "NotRequired".to_string(),
                    recorder_kind: "dom".to_string(),
                    recorder_version: "1.0.0".to_string(),
                    rrweb_version: "2.0.0".to_string(),
                    snapshot_part_index: 0,
                    snapshot_part_total: 0,
                    capabilities: Vec::new(),
                    trace_ids: Vec::new(),
                    fidelity_notices: Vec::new(),
                    signals: SessionReplaySignalCounts::default(),
                    meta: None,
                },
                payload,
                decompressed_payload: None,
            };

        // Pre-fill 1,999 idle sessions, then ingest chunk 0 for our active session (with password input id=10).
        {
            let mut guard = storage.memo.lock();
            for i in 0..(MAX_IN_PROCESS_SESSIONS - 1) {
                guard
                    .form_fields
                    .get_or_insert_default(format!("p1:idle-{i}"))
                    .insert(99);
            }
        }
        let snapshot = serde_json::to_vec(&json!([
            {
                "type": 2,
                "timestamp": 1777629600000i64,
                "data": {
                    "node": {
                        "type": 2,
                        "tagName": "input",
                        "id": 10,
                        "attributes": { "type": "password", "value": "InitialSecret!" }
                    }
                }
            }
        ]))?;
        storage
            .store_frame_with_policy(
                "p1",
                &policy,
                "secret",
                "",
                &make_frame("sess-active", 0, snapshot),
            )
            .await?;

        // Push 5 more sessions over the 2,000 cap -> triggers 10% eviction of oldest idle sessions,
        // NOT our active session!
        for i in 0..5 {
            storage
                .store_frame_with_policy(
                    "p1",
                    &policy,
                    "secret",
                    "",
                    &make_frame(&format!("sess-new-{i}"), 0, b"[]".to_vec()),
                )
                .await?;
        }
        // Incremental input mutation (type=3, source=5) for id=10 on sess-active MUST still be masked!
        let mutation = serde_json::to_vec(&json!([
            {
                "type": 3,
                "timestamp": 1777629605000i64,
                "data": { "source": 5, "id": 10, "text": "TypedAfterEvictionSecret!" }
            }
        ]))?;
        let rec = storage
            .store_frame_with_policy(
                "p1",
                &policy,
                "secret",
                "",
                &make_frame("sess-active", 1, mutation),
            )
            .await?;
        let key = rec.blob_key.as_deref().ok_or("expected blob key")?;
        let stored = String::from_utf8(blob.get(key).await?.to_vec())?;
        assert!(
            !stored.contains("TypedAfterEvictionSecret!"),
            "active session lost password masking after LRU eviction: {stored}"
        );
        assert!(stored.contains("****"));

        // 3. Multi-frame aggregate > 32 MiB decompressed cap rejected with PayloadTooLarge (413),
        //    and single-pass decompression populates `decompressed_payload` without re-gunzipping.
        let seven_mib = vec![b'a'; 7 * 1024 * 1024];
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&seven_mib)?;
        let gz_7mib = gz.finish()?;
        assert!(gz_7mib.len() < 64 * 1024);

        let build_stream =
            |count: usize, payload: &[u8]| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
                let mut body = Vec::new();
                for idx in 0..count {
                    let header = serde_json::to_vec(&json!({
                        "v": 1,
                        "appIdentifier": "app-1",
                        "sessionId": "sess-bomb",
                        "tabId": "tab-1",
                        "chunkIndex": idx,
                        "payloadEncoding": "gzip",
                        "payloadBytes": payload.len()
                    }))?;
                    body.extend_from_slice(&header);
                    body.push(b'\n');
                    body.extend_from_slice(payload);
                }
                Ok(body)
            };

        // 5 * 7 MiB = 35 MiB > 32 MiB -> PayloadTooLarge (HTTP 413), even though each frame < 8 MiB!
        let over_budget_body = build_stream(5, &gz_7mib)?;
        let err = SessionReplayEnvelopeParser::parse(&over_budget_body, "app-1")
            .err()
            .ok_or("expected 32 MiB aggregate cap error")?;
        assert_eq!(err.error, SessionReplayEnvelopeError::PayloadTooLarge);
        assert_eq!(err.error.status_code(), StatusCode::PAYLOAD_TOO_LARGE);

        // Single-pass decompression: parse gzipped frame, corrupt raw `payload`, and prove
        // `store_frame_with_policy` succeeds using cached `decompressed_payload` without re-gunzipping!
        let mut small_gz = GzEncoder::new(Vec::new(), Compression::fast());
        small_gz.write_all(br#"[{"type":4,"timestamp":1777629600000,"data":{}}]"#)?;
        let small_gz_bytes = small_gz.finish()?;
        let ok_body = build_stream(1, &small_gz_bytes)?;
        let mut parsed = SessionReplayEnvelopeParser::parse(&ok_body, "app-1")
            .map_err(|e| format!("unexpected parse err: {e:?}"))?;
        assert!(parsed.frames[0].decompressed_payload.is_some());
        parsed.frames[0].payload = b"not-valid-gzip-proving-no-second-gunzip".to_vec();
        let rec_single_pass = storage
            .store_frame_with_policy("p1", &policy, "secret", "", &parsed.frames[0])
            .await?;
        let key_sp = rec_single_pass
            .blob_key
            .as_deref()
            .ok_or("expected blob key")?;
        let stored_sp = String::from_utf8(blob.get(key_sp).await?.to_vec())?;
        assert!(stored_sp.contains("\"type\":4"));

        Ok(())
    }

    #[test]
    fn max_chunks_per_minute_reads_isolated_env_source() -> Result<(), Box<dyn std::error::Error>> {
        let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
        let buffer = Arc::new(MemoryIngestBuffer::default());
        let default_storage = SessionReplayChunkStorage::from_env(
            blob.clone(),
            buffer.clone(),
            false,
            &EnvSource::new(),
        );
        assert_eq!(
            default_storage.max_chunks_per_minute,
            MAX_SESSION_REPLAY_CHUNKS_PER_PROJECT_PER_MINUTE
        );
        let custom_env =
            EnvSource::from_pairs([("SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE", "4321")]);
        let custom_storage =
            SessionReplayChunkStorage::from_env(blob.clone(), buffer.clone(), false, &custom_env);
        assert_eq!(custom_storage.max_chunks_per_minute, 4321);
        for invalid in ["0", "-5", "abc"] {
            let bad = EnvSource::from_pairs([(
                "SESSION_REPLAY_MAX_CHUNKS_PER_PROJECT_PER_MINUTE",
                invalid,
            )]);
            assert_eq!(
                SessionReplayChunkStorage::max_chunks_per_minute_from_env(&bad),
                MAX_SESSION_REPLAY_CHUNKS_PER_PROJECT_PER_MINUTE
            );
        }
        Ok(())
    }
}
