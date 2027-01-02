//! One iOS crash, two reports (#9923): Node's `AppleCrashMatch.ts`.
//!
//! An iOS app can register both of opentelemetry-swift's crash reporters: KSCrash, which writes
//! its report as the app dies and sends it on the next launch (`device.crash`, stamped with the
//! crash's own time and session), and MetricKit, which hands over Apple's diagnostic on a later
//! launch (`metrickit.diagnostic.crash`, stamped with the end of its reporting period: at or
//! after the crash, within a day). Read as two exceptions, one crash would count twice. So each
//! report of a crash is read for what both reporters say of it - its signature: the reporter,
//! the install, when, the signal, Mach exception and exception name, and the crashed thread's
//! frames - which says whether two reports are one crash ([`is_same_apple_crash`]). Two reports
//! are one crash only when everything both say agrees: a doubt leaves a crash counted twice,
//! never two crashes counted once.
//!
//! Pure, and never panics.

use crate::apple_crash_report::{is_apple_app_frame, AppleCrashReport, AppleCrashThread};
use crate::apple_symbols::is_js_space;
use crate::kept_names::{in_a_key, kept_name};
use crate::swift_demangle::js_trim;
use serde::{Deserialize, Serialize};

/// The attribute an iOS crash's occurrence says which reporter sent it under
/// (`APPLE_CRASH_REPORTER_ATTRIBUTE`).
pub const APPLE_CRASH_REPORTER_ATTRIBUTE: &str = "oneuptime.crash.reporter";

/// The attribute the second report of a crash names the occurrence of the first under, the same
/// id its `duplicateOf` column holds (`APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE`).
pub const APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE: &str = "oneuptime.crash.duplicate_of";

/// How far apart one crash's two reports are stamped, at most, in milliseconds
/// (`MATCH_WINDOW_MS`).
pub const MATCH_WINDOW_MS: i64 = 26 * 60 * 60 * 1000;

/// The most frames of a thread a signature keeps, from its innermost (`MAX_SIGNATURE_FRAMES`).
pub const MAX_SIGNATURE_FRAMES: usize = 128;

/// Which of opentelemetry-swift's two crash reporters sent a report (`AppleCrashReporter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AppleCrashReporter {
    /// KSCrash's report, sent as `device.crash` on the next launch.
    #[serde(rename = "kscrash")]
    KsCrash,
    /// MetricKit's diagnostic, `metrickit.diagnostic.crash`.
    #[serde(rename = "metrickit")]
    MetricKit,
}

impl AppleCrashReporter {
    /// How an occurrence names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::KsCrash => "kscrash",
            Self::MetricKit => "metrickit",
        }
    }
}

/// One frame of a signature's crashed thread (`AppleCrashSignatureFrame`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppleCrashSignatureFrame {
    /// The binary's name, as both reporters write it.
    pub binary: String,
    /// Bytes from its load address.
    pub offset: u64,
    /// Whether it is in the app's own code.
    pub is_app: bool,
}

/// What a report of an iOS crash says of it, for telling whether two reports are one crash
/// (`AppleCrashSignature`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppleCrashSignature {
    /// The reporter that sent it.
    pub reporter: AppleCrashReporter,
    /// The install it happened on; `""` for none, which never matches.
    pub install: String,
    /// When its record says it happened, in milliseconds since the epoch.
    pub time: i64,
    /// `SIGSEGV`; none where unknown.
    pub signal: Option<String>,
    /// `EXC_BAD_ACCESS`; none where unknown.
    pub mach_exception: Option<String>,
    /// `NSRangeException`; none where unknown.
    pub exception_name: Option<String>,
    /// The crashed thread's frames, the innermost first.
    pub frames: Vec<AppleCrashSignatureFrame>,
}

/// What an exception type says, as either reporter writes it (`readAppleExceptionType`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppleExceptionType {
    /// `EXC_BAD_ACCESS`.
    pub mach_exception: Option<String>,
    /// `SIGSEGV`.
    pub signal: Option<String>,
    /// `NSRangeException`.
    pub exception_name: Option<String>,
}

/// What an exception type says, as either reporter writes it: KSCrash's
/// `"EXC_BAD_ACCESS (SIGSEGV)"` or `"SIGABRT"`, MetricKit's `"EXC_BAD_ACCESS"` or `"SIGSEGV"`, or
/// an exception's name (`"NSRangeException"`) - Node's `readAppleExceptionType`.
pub fn read_apple_exception_type(exception_type: &str) -> AppleExceptionType {
    let value = js_trim(exception_type);
    if let Some((mach_exception, signal)) = mach_and_signal(value) {
        return AppleExceptionType {
            mach_exception: Some(mach_exception.to_string()),
            signal: signal.map(str::to_string),
            exception_name: None,
        };
    }
    if is_signal_name(value) {
        return AppleExceptionType {
            signal: Some(value.to_string()),
            ..AppleExceptionType::default()
        };
    }
    // KSCrash names a report it could not read "crash"; that names nothing.
    AppleExceptionType {
        exception_name: (!value.is_empty() && value != "crash").then(|| value.to_string()),
        ..AppleExceptionType::default()
    }
}

/// `^(EXC_[A-Z_]+)(?:\s+\((SIG[A-Z0-9]+)\))?$` (Node's `MACH_AND_SIGNAL`): the Mach exception,
/// and the signal written after it.
fn mach_and_signal(value: &str) -> Option<(&str, Option<&str>)> {
    let rest = value.strip_prefix("EXC_")?;
    let name_len = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_uppercase() || *byte == b'_')
        .count();
    if name_len == 0 {
        return None;
    }
    let mach_exception = &value[..4 + name_len];
    let after = &rest[name_len..];
    if after.is_empty() {
        return Some((mach_exception, None));
    }
    let spaced = after.trim_start_matches(is_js_space);
    if spaced.len() == after.len() {
        return None;
    }
    let signal = spaced.strip_prefix('(')?.strip_suffix(')')?;
    is_signal_name(signal).then_some((mach_exception, Some(signal)))
}

/// `^SIG[A-Z0-9]+$` (Node's `SIGNAL_ONLY`).
fn is_signal_name(value: &str) -> bool {
    value.strip_prefix("SIG").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    })
}

/// A value as Node's `text` reads it: trimmed, none when nothing is left.
fn text(value: Option<&str>) -> Option<String> {
    let trimmed = js_trim(value?);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// A report's own exception text, none when it is empty (Node's `||` over it).
fn named(value: Option<&String>) -> Option<String> {
    value.filter(|value| !value.is_empty()).cloned()
}

/// The crashed thread a signature is read from: the one the report marks as crashed (or hung).
/// A report whose crashed thread was cut off - KSCrash trims its report to 25 KB - has none, and
/// gets no signature, so it is never matched by another thread's frames.
fn crashed_thread(report: &AppleCrashReport) -> Option<&AppleCrashThread> {
    report.threads.iter().find(|thread| thread.is_attributed)
}

/// What a report of an iOS crash is read with (Node's `buildAppleCrashSignature` input).
#[derive(Debug, Clone, Copy)]
pub struct AppleCrashSignatureInput<'a> {
    /// The reporter that sent it.
    pub reporter: AppleCrashReporter,
    /// The install it happened on.
    pub install: &'a str,
    /// When its record says it happened, in milliseconds since the epoch.
    pub time_ms: i64,
    /// The report.
    pub report: &'a AppleCrashReport,
    /// The record's `exception.type`, as its reporter wrote it.
    pub exception_type: Option<&'a str>,
    /// MetricKit's own signal name, when the record is MetricKit's.
    pub signal_name: Option<&'a str>,
    /// MetricKit's own Mach exception name.
    pub mach_exception_name: Option<&'a str>,
    /// MetricKit's own Objective-C exception name.
    pub objc_exception_name: Option<&'a str>,
}

/// A report's signature, or none when it cannot be matched at all: no crashed thread with a
/// frame whose offset is known (Node's `buildAppleCrashSignature`). It is kept in the server's
/// cache, with so much of each name as is kept of any.
pub fn build_apple_crash_signature(
    input: AppleCrashSignatureInput<'_>,
) -> Option<AppleCrashSignature> {
    let thread = crashed_thread(input.report)?;
    let mut frames = Vec::new();
    for frame in thread.frames.iter().take(MAX_SIGNATURE_FRAMES) {
        // A frame with no known offset breaks the thread's order: stop.
        let Some(offset) = frame.offset else {
            break;
        };
        frames.push(AppleCrashSignatureFrame {
            binary: kept_name(&frame.binary_name).to_string(),
            offset,
            is_app: is_apple_app_frame(input.report, frame),
        });
    }
    if frames.is_empty() {
        return None;
    }
    let from_type = read_apple_exception_type(input.exception_type.unwrap_or_default());
    let signal = text(input.signal_name)
        .or(from_type.signal)
        .or_else(|| named(input.report.signal.as_ref()));
    let mach_exception = text(input.mach_exception_name)
        .or(from_type.mach_exception)
        .or_else(|| named(input.report.mach_exception.as_ref()));
    let exception_name = text(input.objc_exception_name).or(from_type.exception_name);
    let kept = |name: String| kept_name(&name).to_string();
    Some(AppleCrashSignature {
        reporter: input.reporter,
        install: in_a_key(js_trim(input.install)).into_owned(),
        time: input.time_ms,
        signal: signal.map(kept),
        mach_exception: mach_exception.map(kept),
        exception_name: exception_name.map(kept),
        frames,
    })
}

/// The fewest agreeing frames that make two reports of a crash in Apple's code
/// (`MIN_SYSTEM_ONLY_FRAMES`).
const MIN_SYSTEM_ONLY_FRAMES: usize = 3;

fn same_frame(a: &AppleCrashSignatureFrame, b: &AppleCrashSignatureFrame) -> bool {
    a.offset == b.offset && a.binary == b.binary
}

/// Both name one, and they differ.
fn disagree(a: Option<&str>, b: Option<&str>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a != b)
}

/// How many frames two threads share counted from their outermost frame - the longest run of
/// agreeing frames that ends at both threads' ends (Node's `countAgreeingOutermostFrames`).
pub fn count_agreeing_outermost_frames(
    a: &[AppleCrashSignatureFrame],
    b: &[AppleCrashSignatureFrame],
) -> usize {
    a.iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(a, b)| same_frame(a, b))
        .count()
}

/// Whether two reports are one crash (Node's `isSameAppleCrash`): from the two reporters, never
/// two of one; of the same install, which a report that names none never matches; within
/// [`MATCH_WINDOW_MS`] of each other; with the same signal, Mach exception and exception name
/// wherever both name one; and the crashed thread's frames agreeing from its outermost frame,
/// every frame of the app's own code on either side among those that agree. A crash in Apple's
/// code alone must agree frame for frame, on enough frames to mean it.
pub fn is_same_apple_crash(a: &AppleCrashSignature, b: &AppleCrashSignature) -> bool {
    if a.reporter == b.reporter {
        return false;
    }
    if a.install.is_empty() || a.install != b.install {
        return false;
    }
    if a.time.abs_diff(b.time) > MATCH_WINDOW_MS.unsigned_abs() {
        return false;
    }
    if disagree(a.signal.as_deref(), b.signal.as_deref())
        || disagree(a.mach_exception.as_deref(), b.mach_exception.as_deref())
        || disagree(a.exception_name.as_deref(), b.exception_name.as_deref())
    {
        return false;
    }
    let agreeing = count_agreeing_outermost_frames(&a.frames, &b.frames);
    if agreeing == 0 {
        return false;
    }
    // Every frame of the app's own code, on either side, must be among the agreeing ones - the
    // frames nearest the bug are where two crashes differ.
    let app_frames_agree = |frames: &[AppleCrashSignatureFrame]| {
        frames
            .iter()
            .enumerate()
            .all(|(index, frame)| !frame.is_app || index >= frames.len() - agreeing)
    };
    let has_app_frame =
        a.frames.iter().any(|frame| frame.is_app) || b.frames.iter().any(|frame| frame.is_app);
    if has_app_frame {
        return app_frames_agree(&a.frames) && app_frames_agree(&b.frames);
    }
    // Apple's code alone: the very same frames, enough of them to mean it.
    agreeing == a.frames.len() && agreeing == b.frames.len() && agreeing >= MIN_SYSTEM_ONLY_FRAMES
}

/// The report among `candidates` a new one repeats, or none: one that is the same crash
/// ([`is_same_apple_crash`]) and not yet paired, the nearest in time first - so a crash loop's
/// reports pair in the order they happened (Node's `findAppleCrashPartner`). `signature_of` and
/// `is_paired` read a candidate.
pub fn find_apple_crash_partner<'a, C>(
    signature: &AppleCrashSignature,
    candidates: impl IntoIterator<Item = &'a mut C>,
    signature_of: impl Fn(&C) -> &AppleCrashSignature,
    is_paired: impl Fn(&C) -> bool,
) -> Option<&'a mut C>
where
    C: 'a,
{
    let mut best: Option<&'a mut C> = None;
    let mut best_distance = u64::MAX;
    for candidate in candidates {
        if is_paired(candidate) || !is_same_apple_crash(signature, signature_of(candidate)) {
            continue;
        }
        let distance = signature_of(candidate).time.abs_diff(signature.time);
        if distance < best_distance {
            best_distance = distance;
            best = Some(candidate);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apple_crash_report::parse_apple_crash_report;

    fn kscrash(exception_type: &str, threads: &str) -> String {
        format!(
            "Incident Identifier: 9A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D\n\
             Process:         MyApp [4521]\n\
             Code Type:       ARM-64\n\
             \n\
             Exception Type:  {exception_type}\n\
             Triggered by Thread:  0\n\
             \n\
             {threads}\n\
             \n\
             Binary Images:\n\
             0x100004000 - 0x100167fff MyApp arm64  <70b89f2716343580a69557cdb41d7743> /private/var/containers/Bundle/Application/1C2D3E4F/MyApp.app/MyApp\n\
             0x1a3a00000 - 0x1a3b5ffff UIKitCore arm64e  <77a62f2e821230f384c1e8497440acf8> /System/Library/PrivateFrameworks/UIKitCore.framework/UIKitCore\n"
        )
    }

    const CRASHED: &str = "Thread 0 Crashed:\n\
        0   MyApp                         \t0x0000000100042000 0x100004000 + 253952\n\
        1   UIKitCore                     \t0x00000001a3b4c5d8 0x1a3a00000 + 1361368\n\
        2   MyApp                         \t0x0000000100008f40 0x100004000 + 20288";

    fn input<'a>(
        report: &'a AppleCrashReport,
        exception_type: &'a str,
    ) -> AppleCrashSignatureInput<'a> {
        AppleCrashSignatureInput {
            reporter: AppleCrashReporter::KsCrash,
            install: " 8C1A0C4E-0E5B-4F3D-9F0A-2B6C7D8E9F10 ",
            time_ms: 1_766_000_000_000,
            report,
            exception_type: Some(exception_type),
            signal_name: None,
            mach_exception_name: None,
            objc_exception_name: None,
        }
    }

    #[test]
    fn an_exception_type_says_what_either_reporter_writes() {
        let both = read_apple_exception_type(" EXC_BAD_ACCESS (SIGSEGV) ");
        assert_eq!(both.mach_exception.as_deref(), Some("EXC_BAD_ACCESS"));
        assert_eq!(both.signal.as_deref(), Some("SIGSEGV"));
        assert_eq!(both.exception_name, None);

        let mach = read_apple_exception_type("EXC_CRASH");
        assert_eq!(mach.mach_exception.as_deref(), Some("EXC_CRASH"));
        assert_eq!(mach.signal, None);

        let signal = read_apple_exception_type("SIGABRT");
        assert_eq!(signal.signal.as_deref(), Some("SIGABRT"));
        assert_eq!(signal.mach_exception, None);

        let name = read_apple_exception_type("NSRangeException");
        assert_eq!(name.exception_name.as_deref(), Some("NSRangeException"));
        // KSCrash's "crash" for a report it could not read names nothing, nor does nothing.
        assert_eq!(
            read_apple_exception_type("crash"),
            AppleExceptionType::default()
        );
        assert_eq!(
            read_apple_exception_type("  "),
            AppleExceptionType::default()
        );
        // What the pattern does not read whole is a name: no space before the signal, a signal
        // with lower-case letters, text after it.
        for odd in [
            "EXC_BAD_ACCESS(SIGSEGV)",
            "EXC_BAD_ACCESS (SIGsegv)",
            "EXC_BAD_ACCESS (SIGSEGV) at 0x10",
            "EXC_",
            "SIG",
        ] {
            assert_eq!(
                read_apple_exception_type(odd).exception_name.as_deref(),
                Some(odd),
                "{odd}"
            );
        }
    }

    #[test]
    fn a_signature_reads_the_crashed_thread_and_the_exception() -> Result<(), String> {
        let text = kscrash("EXC_BAD_ACCESS (SIGSEGV)", CRASHED);
        let report = parse_apple_crash_report(&text).ok_or("no report")?;
        let signature = build_apple_crash_signature(input(&report, "EXC_BAD_ACCESS (SIGSEGV)"))
            .ok_or("no signature")?;
        assert_eq!(signature.reporter, AppleCrashReporter::KsCrash);
        assert_eq!(signature.install, "8C1A0C4E-0E5B-4F3D-9F0A-2B6C7D8E9F10");
        assert_eq!(signature.time, 1_766_000_000_000);
        assert_eq!(signature.signal.as_deref(), Some("SIGSEGV"));
        assert_eq!(signature.mach_exception.as_deref(), Some("EXC_BAD_ACCESS"));
        assert_eq!(signature.exception_name, None);
        assert_eq!(
            signature.frames,
            vec![
                AppleCrashSignatureFrame {
                    binary: "MyApp".to_string(),
                    offset: 253_952,
                    is_app: true,
                },
                AppleCrashSignatureFrame {
                    binary: "UIKitCore".to_string(),
                    offset: 1_361_368,
                    is_app: false,
                },
                AppleCrashSignatureFrame {
                    binary: "MyApp".to_string(),
                    offset: 20288,
                    is_app: true,
                },
            ]
        );
        Ok(())
    }

    #[test]
    fn metrickit_s_own_names_come_first_then_the_type_then_the_report() -> Result<(), String> {
        let text = kscrash("EXC_BAD_ACCESS (SIGSEGV)", CRASHED);
        let report = parse_apple_crash_report(&text).ok_or("no report")?;
        let mut of_metrickit = input(&report, "NSInvalidArgumentException");
        of_metrickit.reporter = AppleCrashReporter::MetricKit;
        of_metrickit.signal_name = Some(" SIGABRT ");
        of_metrickit.mach_exception_name = Some("EXC_CRASH");
        of_metrickit.objc_exception_name = Some("NSRangeException");
        let signature = build_apple_crash_signature(of_metrickit).ok_or("no signature")?;
        assert_eq!(signature.reporter.as_str(), "metrickit");
        assert_eq!(signature.signal.as_deref(), Some("SIGABRT"));
        assert_eq!(signature.mach_exception.as_deref(), Some("EXC_CRASH"));
        assert_eq!(
            signature.exception_name.as_deref(),
            Some("NSRangeException")
        );

        // A type that names only an exception: the signal and Mach exception are the report's.
        let signature = build_apple_crash_signature(input(&report, "NSRangeException"))
            .ok_or("no signature")?;
        assert_eq!(signature.signal.as_deref(), Some("SIGSEGV"));
        assert_eq!(signature.mach_exception.as_deref(), Some("EXC_BAD_ACCESS"));
        assert_eq!(
            signature.exception_name.as_deref(),
            Some("NSRangeException")
        );
        Ok(())
    }

    #[test]
    fn a_report_with_no_crashed_thread_or_no_offset_has_no_signature() -> Result<(), String> {
        // Only a thread that did not crash: the crashed one was cut off.
        let text = kscrash(
            "EXC_BAD_ACCESS (SIGSEGV)",
            "Thread 1:\n0   MyApp                         \t0x0000000100042000 0x100004000 + 253952",
        );
        let report = parse_apple_crash_report(&text).ok_or("no report")?;
        assert_eq!(
            build_apple_crash_signature(input(&report, "EXC_BAD_ACCESS")),
            None
        );

        // A crashed thread whose innermost frame gives no offset - KSCrash's symbolicated style,
        // in a binary the report lists no image of: its order is broken there.
        let text = kscrash(
            "EXC_BAD_ACCESS (SIGSEGV)",
            "Thread 0 Crashed:\n\
             0   libsystem_kernel.dylib        \t0x00000001d1e2f3a4 __pthread_kill + 8\n\
             1   MyApp                         \t0x0000000100042000 0x100004000 + 253952",
        );
        let report = parse_apple_crash_report(&text).ok_or("no report")?;
        let thread = report
            .threads
            .iter()
            .find(|thread| thread.is_attributed)
            .ok_or("no crashed thread")?;
        assert_eq!(thread.frames[0].offset, None);
        assert_eq!(
            build_apple_crash_signature(input(&report, "EXC_BAD_ACCESS")),
            None
        );
        Ok(())
    }

    #[test]
    fn a_signature_keeps_at_most_its_innermost_frames() -> Result<(), String> {
        let mut lines = vec!["Thread 0 Crashed:".to_string()];
        for index in 0..(MAX_SIGNATURE_FRAMES + 10) {
            let offset = 20000 + index * 4;
            lines.push(format!(
                "{index:<4}MyApp                         \t0x{:016x} 0x100004000 + {offset}",
                0x1_0000_4000_usize + offset
            ));
        }
        let text = kscrash("SIGABRT", &lines.join("\n"));
        let report = parse_apple_crash_report(&text).ok_or("no report")?;
        let signature =
            build_apple_crash_signature(input(&report, "SIGABRT")).ok_or("no signature")?;
        assert_eq!(signature.frames.len(), MAX_SIGNATURE_FRAMES);
        assert_eq!(signature.frames[0].offset, 20000);
        Ok(())
    }

    /// A signature is kept in the cache that all projects share, whatever a sender calls things.
    #[test]
    fn a_signature_takes_as_much_room_as_a_real_one_however_long_its_names_are(
    ) -> Result<(), String> {
        let long = "n".repeat(100_000);
        let report = parse_apple_crash_report(&kscrash(
            "SIGABRT",
            &format!("Thread 0 Crashed:\n0   {long} \t0x0000000100042000 0x100004000 + 253952"),
        ))
        .ok_or("no report")?;
        let signature = build_apple_crash_signature(AppleCrashSignatureInput {
            install: &long,
            signal_name: Some(&long),
            mach_exception_name: Some(&long),
            objc_exception_name: Some(&long),
            ..input(&report, "SIGABRT")
        })
        .ok_or("no signature")?;
        let stored = serde_json::to_string(&signature).map_err(|error| error.to_string())?;
        assert!(stored.len() < 4_000, "{} bytes", stored.len());
        // Two installs are two, however long their ids are alike.
        let other = build_apple_crash_signature(AppleCrashSignatureInput {
            install: &format!("{long}2"),
            ..input(&report, "SIGABRT")
        })
        .ok_or("no signature")?;
        assert_ne!(signature.install, other.install);
        Ok(())
    }

    #[test]
    fn a_signature_is_stored_as_node_stored_it() -> Result<(), Box<dyn std::error::Error>> {
        let signature = AppleCrashSignature {
            reporter: AppleCrashReporter::MetricKit,
            install: "install".to_string(),
            time: 5,
            signal: Some("SIGSEGV".to_string()),
            mach_exception: None,
            exception_name: None,
            frames: vec![AppleCrashSignatureFrame {
                binary: "MyApp".to_string(),
                offset: 7,
                is_app: true,
            }],
        };
        let json = serde_json::to_value(&signature)?;
        assert_eq!(
            json,
            serde_json::json!({
                "reporter": "metrickit",
                "install": "install",
                "time": 5,
                "signal": "SIGSEGV",
                "machException": null,
                "exceptionName": null,
                "frames": [{"binary": "MyApp", "offset": 7, "isApp": true}],
            })
        );
        assert_eq!(
            serde_json::from_value::<AppleCrashSignature>(json)?,
            signature
        );
        Ok(())
    }

    /// The crashed main thread, the innermost first: the app's frames at the top, Apple's under
    /// them, `start` outermost.
    fn main_thread() -> Vec<AppleCrashSignatureFrame> {
        [
            ("MyApp", 229_796, true),
            ("MyApp", 188_420, true),
            ("UIKitCore", 1_361_368, false),
            ("UIKitCore", 1_352_100, false),
            ("GraphicsServices", 13_116, false),
            ("MyApp", 20_320, true),
            ("dyld", 86_428, false),
        ]
        .into_iter()
        .map(|(binary, offset, is_app)| AppleCrashSignatureFrame {
            binary: binary.to_string(),
            offset,
            is_app,
        })
        .collect()
    }

    const CRASHED_AT: i64 = 1_763_546_400_000;

    fn signature_of(
        reporter: AppleCrashReporter,
        frames: Vec<AppleCrashSignatureFrame>,
    ) -> AppleCrashSignature {
        AppleCrashSignature {
            reporter,
            install: "E621E1F8-C36C-495A-93FC-0C247A3E6E5F".to_string(),
            time: CRASHED_AT,
            signal: Some("SIGSEGV".to_string()),
            mach_exception: Some("EXC_BAD_ACCESS".to_string()),
            exception_name: None,
            frames,
        }
    }

    fn kscrash_signature() -> AppleCrashSignature {
        signature_of(AppleCrashReporter::KsCrash, main_thread())
    }

    /// MetricKit's report of the same crash, stamped at the end of its reporting period.
    fn metrickit_signature() -> AppleCrashSignature {
        AppleCrashSignature {
            time: CRASHED_AT + 20 * 60 * 60 * 1000,
            ..signature_of(AppleCrashReporter::MetricKit, main_thread())
        }
    }

    fn moved(
        frames: Vec<AppleCrashSignatureFrame>,
        index: usize,
        by: u64,
    ) -> Vec<AppleCrashSignatureFrame> {
        frames
            .into_iter()
            .enumerate()
            .map(|(at, frame)| AppleCrashSignatureFrame {
                offset: if at == index {
                    frame.offset + by
                } else {
                    frame.offset
                },
                ..frame
            })
            .collect()
    }

    #[test]
    fn one_crash_reported_by_both_reporters_is_one_crash_either_way_round() {
        assert!(is_same_apple_crash(
            &kscrash_signature(),
            &metrickit_signature()
        ));
        assert!(is_same_apple_crash(
            &metrickit_signature(),
            &kscrash_signature()
        ));
        // An uncaught exception: MetricKit's aborted thread holds the abort frames above the throw
        // site KSCrash kept; they agree from the outermost frame up.
        let mut aborted = main_thread();
        aborted.insert(
            0,
            AppleCrashSignatureFrame {
                binary: "libsystem_kernel.dylib".to_string(),
                offset: 34_320,
                is_app: false,
            },
        );
        let thrown = AppleCrashSignature {
            exception_name: Some("NSRangeException".to_string()),
            ..kscrash_signature()
        };
        // MetricKit of iOS 16 names no exception: it still pairs with KSCrash's named one.
        assert!(is_same_apple_crash(
            &thrown,
            &signature_of(AppleCrashReporter::MetricKit, aborted)
        ));
        assert_eq!(
            count_agreeing_outermost_frames(
                &kscrash_signature().frames,
                &metrickit_signature().frames
            ),
            7
        );
    }

    #[test]
    fn near_misses_are_two_crashes() {
        // The same reporter twice: a reporter never reports one crash twice.
        assert!(!is_same_apple_crash(
            &kscrash_signature(),
            &kscrash_signature()
        ));
        assert!(!is_same_apple_crash(
            &metrickit_signature(),
            &metrickit_signature()
        ));
        // Another install, or none.
        let elsewhere = AppleCrashSignature {
            install: "5B1F6D2E-0D5A-4A7B-9E3C-2F8B6A1D4C70".to_string(),
            ..metrickit_signature()
        };
        assert!(!is_same_apple_crash(&kscrash_signature(), &elsewhere));
        let nowhere = |signature: AppleCrashSignature| AppleCrashSignature {
            install: String::new(),
            ..signature
        };
        assert!(!is_same_apple_crash(
            &nowhere(kscrash_signature()),
            &nowhere(metrickit_signature())
        ));
        // Further apart than a day and two hours; at the window's very end, one.
        let at = |time| AppleCrashSignature {
            time,
            ..metrickit_signature()
        };
        assert!(!is_same_apple_crash(
            &kscrash_signature(),
            &at(CRASHED_AT + MATCH_WINDOW_MS + 1)
        ));
        assert!(is_same_apple_crash(
            &kscrash_signature(),
            &at(CRASHED_AT + MATCH_WINDOW_MS)
        ));
        // Another signal, Mach exception or exception name.
        let signal = AppleCrashSignature {
            signal: Some("SIGBUS".to_string()),
            ..metrickit_signature()
        };
        assert!(!is_same_apple_crash(&kscrash_signature(), &signal));
        let mach = AppleCrashSignature {
            mach_exception: Some("EXC_BREAKPOINT".to_string()),
            ..metrickit_signature()
        };
        assert!(!is_same_apple_crash(&kscrash_signature(), &mach));
        let named = |name: &str, signature: AppleCrashSignature| AppleCrashSignature {
            exception_name: Some(name.to_string()),
            ..signature
        };
        assert!(!is_same_apple_crash(
            &named("NSInvalidArgumentException", kscrash_signature()),
            &named("NSRangeException", metrickit_signature())
        ));
    }

    #[test]
    fn every_app_frame_on_either_side_must_agree() {
        // The same signal at another place in the app's code.
        let elsewhere = signature_of(AppleCrashReporter::MetricKit, moved(main_thread(), 1, 16));
        assert!(!is_same_apple_crash(&kscrash_signature(), &elsewhere));
        // The same code called from elsewhere: a frame under it differs.
        let called = signature_of(AppleCrashReporter::MetricKit, moved(main_thread(), 5, 4));
        assert!(!is_same_apple_crash(&kscrash_signature(), &called));
        // Another build of the app: every frame of its code moved.
        let next_build = main_thread()
            .into_iter()
            .map(|frame| AppleCrashSignatureFrame {
                offset: if frame.is_app {
                    frame.offset + 512
                } else {
                    frame.offset
                },
                ..frame
            })
            .collect();
        assert!(!is_same_apple_crash(
            &kscrash_signature(),
            &signature_of(AppleCrashReporter::MetricKit, next_build)
        ));
        // Nothing agrees from the outermost frame: none.
        assert_eq!(
            count_agreeing_outermost_frames(&main_thread(), &moved(main_thread(), 6, 8)),
            0
        );
    }

    #[test]
    fn a_crash_in_apple_s_code_alone_must_agree_frame_for_frame_on_enough_frames() {
        let system: Vec<AppleCrashSignatureFrame> = main_thread()
            .into_iter()
            .filter(|frame| !frame.is_app)
            .collect();
        let of = |reporter, frames| signature_of(reporter, frames);
        assert!(is_same_apple_crash(
            &of(AppleCrashReporter::KsCrash, system.clone()),
            &of(AppleCrashReporter::MetricKit, system.clone())
        ));
        // One frame more at the top: Apple's code alone, but not the same.
        let mut more = system.clone();
        more.insert(
            0,
            AppleCrashSignatureFrame {
                binary: "libsystem_kernel.dylib".to_string(),
                offset: 4_096,
                is_app: false,
            },
        );
        assert!(!is_same_apple_crash(
            &of(AppleCrashReporter::KsCrash, system.clone()),
            &of(AppleCrashReporter::MetricKit, more)
        ));
        // Two frames are not enough to mean it.
        let two = system[system.len() - 2..].to_vec();
        assert!(!is_same_apple_crash(
            &of(AppleCrashReporter::KsCrash, two.clone()),
            &of(AppleCrashReporter::MetricKit, two)
        ));
    }

    #[derive(Debug)]
    struct Entry {
        id: &'static str,
        signature: AppleCrashSignature,
        paired_with: Option<&'static str>,
    }

    fn entry(id: &'static str, signature: AppleCrashSignature) -> Entry {
        Entry {
            id,
            signature,
            paired_with: None,
        }
    }

    fn partner_of<'a>(
        signature: &AppleCrashSignature,
        entries: &'a mut [Entry],
    ) -> Option<&'a str> {
        find_apple_crash_partner(
            signature,
            entries.iter_mut(),
            |entry| &entry.signature,
            |entry| entry.paired_with.is_some(),
        )
        .map(|entry| entry.id)
    }

    #[test]
    fn each_report_pairs_once_the_nearest_in_time_first() {
        // A crash loop's reports pair in the order they happened.
        let at = |time| AppleCrashSignature {
            time,
            ..kscrash_signature()
        };
        let mut entries = [
            entry("k1", at(CRASHED_AT)),
            entry("k2", at(CRASHED_AT + 120_000)),
        ];
        let report = AppleCrashSignature {
            time: CRASHED_AT + 110_000,
            ..metrickit_signature()
        };
        assert_eq!(partner_of(&report, &mut entries), Some("k2"));
        // A report already paired is never paired again.
        let mut paired = [Entry {
            paired_with: Some("m1"),
            ..entry("k1", kscrash_signature())
        }];
        assert_eq!(partner_of(&metrickit_signature(), &mut paired), None);
        // Nothing that is the same crash is no partner.
        let elsewhere = AppleCrashSignature {
            install: "another".to_string(),
            ..kscrash_signature()
        };
        let mut others = [entry("k1", elsewhere), entry("m0", metrickit_signature())];
        assert_eq!(partner_of(&metrickit_signature(), &mut others), None);
    }
}
