//! The iOS crashes an install reported lately, to pair a crash's two reports (#9923): Node's
//! `AppleCrashRegister.ts`.
//!
//! A crash log record is read for its signature ([`build_signature`]): which of the two
//! reporters sent it, the install it happened on, and what its report says
//! ([`crate::apple_crash_match`]).
//!
//! KSCrash's report of a crash and MetricKit's reach ingest in different requests, minutes to a
//! day apart, often to different workers: one install's recent crash reports are kept in the
//! server's cache, and each new report is compared with them under a short lock on that install
//! ([`pair_or_record`]), so two of its reports read at once by two workers still pair, and each
//! report pairs once. A report that repeats one is not recorded: nothing pairs with a duplicate.
//! Kept for twice the match window after the last report, as far as the cache that all projects
//! share has room for them. When the cache, its room or the lock cannot be had, nothing pairs: the
//! crash is counted as every crash was before, twice at worst, never lost.

use crate::apple_crash_match::{
    build_apple_crash_signature, find_apple_crash_partner, AppleCrashReporter, AppleCrashSignature,
    AppleCrashSignatureInput, MATCH_WINDOW_MS,
};
use crate::apple_crash_report::{parse_apple_crash_report, AppleCrashReport};
use crate::cache_room::CacheRoom;
use crate::exception::OccurrenceFingerprints;
use crate::mobile_app_telemetry::read_stored_app_install;
use crate::server_cache::server_cache;
use crate::stack_trace_parser::{mobile_app_fault_event_name, METRICKIT_CRASH_EVENT_NAME};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::ServerCache;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// The attribute MetricKit's crash names its signal in (`METRICKIT_SIGNAL_NAME`).
pub const METRICKIT_SIGNAL_NAME: &str = "metrickit.diagnostic.crash.exception.signal.name";

/// The attribute MetricKit's crash names its Mach exception in (`METRICKIT_MACH_EXCEPTION_NAME`).
pub const METRICKIT_MACH_EXCEPTION_NAME: &str =
    "metrickit.diagnostic.crash.exception.mach_exception.name";

/// The attribute MetricKit's crash names its Objective-C exception in (`METRICKIT_OBJC_NAME`).
pub const METRICKIT_OBJC_NAME: &str = "metrickit.diagnostic.crash.exception.objc.name";

/// KSCrash's crash event, which OpenTelemetry Android sent before 1.5 too.
const KSCRASH_EVENT_NAME: &str = "device.crash";

/// Which of the two reporters a crash's log record came from, or none when it is no iOS crash:
/// MetricKit names its own; KSCrash sends `device.crash`, which OpenTelemetry Android sent before
/// 1.5 too - KSCrash's is the one whose stack is an Apple crash report (Node's `getReporter`).
pub fn get_reporter(
    attributes: &BTreeMap<String, String>,
    report: Option<&AppleCrashReport>,
) -> Option<AppleCrashReporter> {
    match mobile_app_fault_event_name(attributes)? {
        METRICKIT_CRASH_EVENT_NAME => Some(AppleCrashReporter::MetricKit),
        KSCRASH_EVENT_NAME if report.is_some() => Some(AppleCrashReporter::KsCrash),
        _ => None,
    }
}

/// A crash log record's signature, or none when it cannot be paired: no iOS crash, no install,
/// no crashed thread to compare (Node's `buildSignature`). `attributes` are the record's as
/// stored, `stack_trace` and `exception_type` its exception's, and `time_ms` when it happened.
pub fn build_signature(
    attributes: &BTreeMap<String, String>,
    stack_trace: &str,
    exception_type: &str,
    time_ms: i64,
) -> Option<AppleCrashSignature> {
    let report = parse_apple_crash_report(stack_trace);
    let reporter = get_reporter(attributes, report.as_ref())?;
    let report = report?;
    let install = read_stored_app_install(attributes);
    if install.is_empty() {
        return None;
    }
    build_apple_crash_signature(AppleCrashSignatureInput {
        reporter,
        install,
        time_ms,
        report: &report,
        exception_type: Some(exception_type),
        signal_name: attributes.get(METRICKIT_SIGNAL_NAME).map(String::as_str),
        mach_exception_name: attributes
            .get(METRICKIT_MACH_EXCEPTION_NAME)
            .map(String::as_str),
        objc_exception_name: attributes.get(METRICKIT_OBJC_NAME).map(String::as_str),
    })
}

/// The register's namespace in the cache and the lock (`NAMESPACE`).
pub const APPLE_CRASH_REGISTER_NAMESPACE: &str = "apple-crash-register";

/// The most recent reports kept per install (`MAX_REGISTERED_CRASHES_PER_INSTALL`).
pub const MAX_REGISTERED_CRASHES_PER_INSTALL: usize = 64;

/// How long an install's reports are kept after the last one, in seconds: twice the match
/// window, so a report that arrives as late as its pair can be stamped still finds it
/// (`APPLE_CRASH_REGISTER_TTL_SECONDS`).
pub const APPLE_CRASH_REGISTER_TTL_SECONDS: u64 = (2 * MATCH_WINDOW_MS as u64).div_ceil(1000);

/// How long a report waits for another of its install's to be compared (`LOCK_TIMEOUT_MS`).
const LOCK_TIMEOUT: Duration = Duration::from_millis(5000);

/// What the reports of a project's installs take of the shared cache at most, some 30,000 of them.
const MAX_BYTES_PER_PROJECT: usize = 64 * 1024 * 1024;
/// What those of all projects take at most.
const MAX_BYTES: usize = 192 * 1024 * 1024;

/// The room the shared cache has for them.
static ROOM: LazyLock<CacheRoom> = LazyLock::new(|| {
    let kept_for = Duration::from_secs(APPLE_CRASH_REGISTER_TTL_SECONDS);
    CacheRoom::new(
        "iOS crash reports",
        MAX_BYTES_PER_PROJECT,
        MAX_BYTES,
        &[kept_for],
    )
});

/// An iOS crash report an install sent lately (Node's `RegisteredAppleCrash`), as the register
/// keeps it in the cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredAppleCrash {
    /// The occurrence (`ExceptionItemV3`) the report was stored as.
    pub occurrence_id: String,
    /// Its exception's fingerprints, for a repeat to be filed under: grouping v1's ...
    pub fingerprint: String,
    /// ... and the one a new exception is made under.
    pub fingerprint_v2: String,
    /// And the exceptions it may already belong to, tried in order. Not kept by a report
    /// recorded before them, whose repeat tries its v1 alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_candidates: Option<Vec<String>>,
    /// What the report says of its crash.
    pub signature: AppleCrashSignature,
    /// The occurrence that repeats it, once one has.
    pub paired_with: Option<String>,
    /// When it was recorded, in milliseconds since the epoch.
    pub recorded_at: i64,
}

impl RegisteredAppleCrash {
    /// The fingerprints a repeat of it is filed under: its exception's, never moved (a repeat
    /// moves no exception).
    pub fn fingerprints_of_repeat(&self, own: &OccurrenceFingerprints) -> OccurrenceFingerprints {
        OccurrenceFingerprints {
            primary_fingerprint: self.fingerprint_v2.clone(),
            fingerprint_v1: self.fingerprint.clone(),
            candidates: self
                .fingerprint_candidates
                .clone()
                .unwrap_or_else(|| vec![self.fingerprint.clone()]),
            rekeys: HashMap::new(),
            hashes: own.hashes.clone(),
        }
    }
}

/// An install's register in the cache, by project, resource and install (Node's `getKey`).
pub fn register_key(project_id: &str, primary_entity_id: &str, install: &str) -> String {
    format!("{project_id}:{primary_entity_id}:{install}")
}

/// The cache key Node's `GlobalCache` keeps `key` of the register under: `namespace-key`.
pub fn register_cache_key(key: &str) -> String {
    format!("{APPLE_CRASH_REGISTER_NAMESPACE}-{key}")
}

/// An install's kept reports, the ones too old to pair any more, and anything not a report,
/// left out (Node's `readEntries`).
pub fn read_entries(raw: Option<&str>, now_ms: i64) -> Vec<RegisteredAppleCrash> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(entries)) = serde_json::from_str::<serde_json::Value>(raw)
    else {
        return Vec::new();
    };
    let kept_for_ms = i64::try_from(APPLE_CRASH_REGISTER_TTL_SECONDS)
        .unwrap_or(i64::MAX)
        .saturating_mul(1000);
    entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<RegisteredAppleCrash>(entry).ok())
        .filter(|entry| now_ms - entry.recorded_at <= kept_for_ms)
        .collect()
}

/// The report the new one repeats - the same crash, from the other reporter - marked as paired,
/// or none, the new one then recorded for a later report to pair with (Node's `pairOrRecord`).
/// Compared under a short lock on the install, so two of its reports read at once by two
/// workers still pair, and each pairs once. When the cache or the lock cannot be had, nothing
/// pairs: the crash is counted as every crash was before, twice at worst, never lost.
pub async fn pair_or_record(
    project_id: &str,
    primary_entity_id: &str,
    signature: &AppleCrashSignature,
    occurrence: RegisteredAppleCrash,
    now_ms: i64,
) -> Option<RegisteredAppleCrash> {
    if signature.install.is_empty() {
        return None;
    }
    let cache = server_cache();
    let key = register_key(project_id, primary_entity_id, &signature.install);
    let semaphore = Semaphore::from_backend(cache.as_valkey());
    let mut request = LockRequest::new(APPLE_CRASH_REGISTER_NAMESPACE, key.clone());
    request.lock_timeout = Some(LOCK_TIMEOUT);
    request.acquire_timeout = Some(LOCK_TIMEOUT);
    let lock = match semaphore.lock(request).await {
        Ok(lock) => lock,
        Err(err) => {
            tracing::warn!(
                "Could not compare an iOS crash with its install's other reports; it is counted on its own: {err}"
            );
            return None;
        }
    };
    let room = (&*ROOM, project_id);
    let paired =
        pair_or_record_locked(cache.as_ref(), room, &key, signature, occurrence, now_ms).await;
    // The lock runs out on its own.
    let _ = semaphore.release(&lock).await;
    match paired {
        Ok(partner) => partner,
        Err(err) => {
            tracing::warn!(
                "Could not compare an iOS crash with its install's other reports; it is counted on its own: {err}"
            );
            None
        }
    }
}

/// As [`pair_or_record`], with the room there is for the reports of this project.
async fn pair_or_record_locked(
    cache: &dyn ServerCache,
    (room, project_id): (&CacheRoom, &str),
    key: &str,
    signature: &AppleCrashSignature,
    occurrence: RegisteredAppleCrash,
    now_ms: i64,
) -> Result<Option<RegisteredAppleCrash>, Box<dyn std::error::Error + Send + Sync>> {
    let cache_key = register_cache_key(key);
    let raw = cache.get(&cache_key).await?;
    let mut entries = read_entries(raw.as_deref(), now_ms);
    let partner = find_apple_crash_partner(
        signature,
        entries.iter_mut(),
        |entry| &entry.signature,
        |entry| {
            entry
                .paired_with
                .as_deref()
                .is_some_and(|id| !id.is_empty())
        },
    )
    .map(|partner| {
        partner.paired_with = Some(occurrence.occurrence_id.clone());
        partner.clone()
    });
    if partner.is_none() {
        entries.push(RegisteredAppleCrash {
            paired_with: None,
            recorded_at: now_ms,
            ..occurrence
        });
    }
    let kept = entries
        .len()
        .saturating_sub(MAX_REGISTERED_CRASHES_PER_INSTALL);
    let kept = serde_json::to_string(&entries[kept..])?;
    let has_room = room
        .time_for(project_id, &cache_key, &kept, Instant::now())
        .is_some();
    // That two are a pair is kept in any case, or the first would pair once more.
    if has_room || partner.is_some() {
        let kept_for = Duration::from_secs(APPLE_CRASH_REGISTER_TTL_SECONDS);
        cache.set(&cache_key, kept, kept_for).await?;
    }
    Ok(partner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apple_crash_match::AppleCrashSignatureFrame;

    const KSCRASH_REPORT: &str = "Incident Identifier: 9A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D\n\
        Process:         MyApp [4521]\n\
        \n\
        Exception Type:  EXC_BAD_ACCESS (SIGSEGV)\n\
        \n\
        Thread 0 Crashed:\n\
        0   MyApp                         \t0x0000000100042000 0x100004000 + 253952\n\
        1   UIKitCore                     \t0x00000001a3b4c5d8 0x1a3a00000 + 1361368\n\
        \n\
        Binary Images:\n\
        0x100004000 - 0x100167fff MyApp arm64  <70b89f2716343580a69557cdb41d7743> /private/var/containers/Bundle/Application/1C2D3E4F/MyApp.app/MyApp\n";

    fn attributes(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn the_reporter_is_named_by_the_crash_s_event() {
        let report = parse_apple_crash_report(KSCRASH_REPORT);
        assert!(report.is_some());
        assert_eq!(
            get_reporter(
                &attributes(&[("event.name", "metrickit.diagnostic.crash")]),
                None
            ),
            Some(AppleCrashReporter::MetricKit)
        );
        // 2.3.0 named it in its `name` attribute alone.
        assert_eq!(
            get_reporter(&attributes(&[("name", "metrickit.diagnostic.crash")]), None),
            Some(AppleCrashReporter::MetricKit)
        );
        assert_eq!(
            get_reporter(
                &attributes(&[("event.name", "device.crash")]),
                report.as_ref()
            ),
            Some(AppleCrashReporter::KsCrash)
        );
        // An Android crash before 1.5 is `device.crash` too, with no Apple report.
        assert_eq!(
            get_reporter(&attributes(&[("event.name", "device.crash")]), None),
            None
        );
        assert_eq!(
            get_reporter(&attributes(&[("event.name", "app.crash")]), report.as_ref()),
            None
        );
        assert_eq!(
            get_reporter(
                &attributes(&[("event.name", "metrickit.diagnostic.hang")]),
                report.as_ref()
            ),
            None
        );
    }

    #[test]
    fn a_crash_s_signature_needs_its_install() -> Result<(), String> {
        let crash = attributes(&[
            ("event.name", "device.crash"),
            ("resource.device.id", "8C1A0C4E-0E5B-4F3D-9F0A-2B6C7D8E9F10"),
        ]);
        let signature = build_signature(&crash, KSCRASH_REPORT, "EXC_BAD_ACCESS (SIGSEGV)", 42)
            .ok_or("no signature of a KSCrash report with an install")?;
        assert_eq!(signature.reporter, AppleCrashReporter::KsCrash);
        assert_eq!(signature.install, "8C1A0C4E-0E5B-4F3D-9F0A-2B6C7D8E9F10");
        assert_eq!(signature.time, 42);
        assert_eq!(signature.signal.as_deref(), Some("SIGSEGV"));
        assert_eq!(signature.frames.len(), 2);

        let no_install = attributes(&[("event.name", "device.crash")]);
        assert_eq!(
            build_signature(&no_install, KSCRASH_REPORT, "EXC_BAD_ACCESS", 42),
            None
        );
        // A stack that is no Apple report is no KSCrash report.
        assert_eq!(
            build_signature(
                &crash,
                "java.lang.IllegalStateException\n\tat a.b(C.java:1)",
                "",
                42
            ),
            None
        );
        Ok(())
    }

    #[test]
    fn metrickit_s_crash_is_read_by_its_own_names() -> Result<(), String> {
        let crash = attributes(&[
            ("name", "metrickit.diagnostic.crash"),
            ("resource.app.installation.id", "install-1"),
            (METRICKIT_SIGNAL_NAME, "SIGABRT"),
            (METRICKIT_MACH_EXCEPTION_NAME, "EXC_CRASH"),
            (METRICKIT_OBJC_NAME, "NSRangeException"),
        ]);
        let signature = build_signature(&crash, KSCRASH_REPORT, "EXC_BAD_ACCESS", 7)
            .ok_or("no signature of a MetricKit crash with an install")?;
        assert_eq!(signature.reporter, AppleCrashReporter::MetricKit);
        assert_eq!(signature.install, "install-1");
        assert_eq!(signature.signal.as_deref(), Some("SIGABRT"));
        assert_eq!(signature.mach_exception.as_deref(), Some("EXC_CRASH"));
        assert_eq!(
            signature.exception_name.as_deref(),
            Some("NSRangeException")
        );
        Ok(())
    }

    fn entry(id: &str, recorded_at: i64) -> RegisteredAppleCrash {
        RegisteredAppleCrash {
            occurrence_id: id.to_string(),
            fingerprint: "v1".to_string(),
            fingerprint_v2: "v4".to_string(),
            fingerprint_candidates: Some(vec!["v1".to_string(), "v4".to_string()]),
            signature: AppleCrashSignature {
                reporter: AppleCrashReporter::KsCrash,
                install: "install-1".to_string(),
                time: recorded_at,
                signal: Some("SIGSEGV".to_string()),
                mach_exception: None,
                exception_name: None,
                frames: Vec::new(),
            },
            paired_with: None,
            recorded_at,
        }
    }

    /// A report with no room is counted on its own, and so is its pair. What was kept before goes
    /// on pairing, each report once.
    #[tokio::test]
    async fn a_report_there_is_no_room_for_is_counted_on_its_own(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let cache = ou_cache::LocalCacheBackend::new(100);
        let kept_for = Duration::from_secs(APPLE_CRASH_REGISTER_TTL_SECONDS);
        // Room for one report of a project, which takes some 500 bytes.
        let room = CacheRoom::new("iOS crash reports", 800, 1_600, &[kept_for]);
        let report = |project: &'static str, install: &'static str, reporter, id: &str| {
            let mut reported = entry(id, 5);
            reported.signature = AppleCrashSignature {
                reporter,
                install: install.to_string(),
                frames: (1..=3)
                    .map(|offset| AppleCrashSignatureFrame {
                        binary: "MyApp".to_string(),
                        offset,
                        is_app: true,
                    })
                    .collect(),
                ..reported.signature
            };
            let (cache, room) = (&cache, &room);
            async move {
                let key = register_key(project, "app", install);
                let signature = reported.signature.clone();
                let pair =
                    pair_or_record_locked(cache, (room, project), &key, &signature, reported, 5)
                        .await?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                    pair.map(|pair| pair.occurrence_id),
                )
            }
        };
        use AppleCrashReporter::{KsCrash, MetricKit};
        let none = None::<String>;
        assert_eq!(report("shop", "phone", KsCrash, "first").await?, none);
        assert_eq!(report("shop", "tablet", KsCrash, "second").await?, none);
        assert_eq!(report("shop", "tablet", MetricKit, "its pair").await?, none);
        // Another project has its own room.
        assert_eq!(report("news", "phone", KsCrash, "third").await?, none);
        let pair = report("news", "phone", MetricKit, "its pair").await?;
        assert_eq!(pair.as_deref(), Some("third"));

        let pair = report("shop", "phone", MetricKit, "its pair").await?;
        assert_eq!(pair.as_deref(), Some("first"));
        assert_eq!(report("shop", "phone", MetricKit, "another").await?, none);
        Ok(())
    }

    #[test]
    fn what_the_register_holds_is_read_with_care() -> Result<(), Box<dyn std::error::Error>> {
        let now = 10_000_000_000;
        let kept_for = i64::try_from(APPLE_CRASH_REGISTER_TTL_SECONDS)? * 1000;
        let raw = serde_json::json!([
            entry("fresh", now - 1000),
            entry("old", now - kept_for - 1),
            {"occurrenceId": 7},
            "not a report",
        ])
        .to_string();
        let read = read_entries(Some(&raw), now);
        assert_eq!(
            read.iter()
                .map(|entry| entry.occurrence_id.as_str())
                .collect::<Vec<_>>(),
            ["fresh"]
        );
        assert!(read_entries(Some("{not json"), now).is_empty());
        assert!(read_entries(Some("{}"), now).is_empty());
        assert!(read_entries(None, now).is_empty());
        // Twice the match window, in seconds.
        assert_eq!(APPLE_CRASH_REGISTER_TTL_SECONDS, 187_200);
        assert_eq!(
            register_cache_key(&register_key("p", "e", "i")),
            "apple-crash-register-p:e:i"
        );
        Ok(())
    }

    #[test]
    fn a_repeat_is_filed_under_its_first_report_s_exception(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let own = crate::exception::compute_occurrence_fingerprints(
            "project",
            "entity",
            &crate::exception::ExceptionContent::default(),
            None,
            "secret",
        );
        // A report recorded before candidates were kept is repeated under its v1 alone.
        let first = RegisteredAppleCrash {
            fingerprint_candidates: None,
            ..entry("k1", 5)
        };
        let repeat = first.fingerprints_of_repeat(&own);
        assert_eq!(repeat.candidates, vec!["v1".to_string()]);
        assert_eq!(repeat.primary_fingerprint, "v4");
        assert_eq!(repeat.fingerprint_v1, "v1");
        assert!(repeat.rekeys.is_empty());
        let with_candidates = entry("k2", 5).fingerprints_of_repeat(&own);
        assert_eq!(
            with_candidates.candidates,
            vec!["v1".to_string(), "v4".to_string()]
        );
        // As Node kept it in the cache.
        let json = serde_json::to_value(entry("k3", 5))?;
        assert_eq!(json["occurrenceId"], "k3");
        assert_eq!(json["fingerprintV2"], "v4");
        assert_eq!(json["pairedWith"], serde_json::Value::Null);
        assert_eq!(json["recordedAt"], 5);
        assert_eq!(json["signature"]["reporter"], "kscrash");
        Ok(())
    }
}
