//! The iOS crashes an install reported lately, to pair a crash's two reports (#9923): Node's
//! `AppleCrashRegister.ts`.
//!
//! A crash log record is read for its signature ([`build_signature`]): which of the two
//! reporters sent it, the install it happened on, and what its report says
//! ([`crate::apple_crash_match`]).

use crate::apple_crash_match::{
    build_apple_crash_signature, AppleCrashReporter, AppleCrashSignature, AppleCrashSignatureInput,
};
use crate::apple_crash_report::{parse_apple_crash_report, AppleCrashReport};
use crate::mobile_app_telemetry::read_stored_app_install;
use crate::stack_trace_parser::{mobile_app_fault_event_name, METRICKIT_CRASH_EVENT_NAME};
use std::collections::BTreeMap;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
