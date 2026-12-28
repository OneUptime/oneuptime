//! The sentences on failed checks that the Dashboard knows by heart and shows in the reader's
//! language, for a test that holds what the probe or the server writes against them.

use crate::dashboard_routes::first_literal;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Why a check failed, with the values that the probe found.
const CAUSES: &str = "packages/Common/Utils/Monitor/ProbeFailureCauses.ts";
/// What a failed request means: Error Details.
const MEANINGS: &str = "packages/Common/Utils/Monitor/RequestFailureDescriptions.ts";

/// The values that hold no space: the Dashboard finds what stands behind them by it.
const WORDS: [&str; 9] = [
    "host",
    "target",
    "code",
    "port",
    "count",
    "stratum",
    "kissCode",
    "monitorId",
    "version",
];

/// The sentences of the two lists by their names, `{{name}}` in the place of each value.
#[derive(Debug)]
pub struct FailureSentences {
    /// `ProbeFailureCause`. One that counts packets has its sentence for a single one under its
    /// name and `_one`.
    pub causes: BTreeMap<String, String>,
    /// `RequestFailureDescription`.
    pub meanings: BTreeMap<String, String>,
    /// What each code means that a time server sends instead of the time.
    pub kiss_codes: BTreeMap<String, String>,
}

impl FailureSentences {
    /// The lists of this repository's Dashboard.
    pub fn read() -> std::io::Result<Self> {
        let repository = repository();
        let causes = std::fs::read_to_string(repository.join(CAUSES))?;
        let meanings = std::fs::read_to_string(repository.join(MEANINGS))?;
        let mut lists = Self {
            causes: sentences(&causes, "export const PROBE_FAILURE_CAUSES"),
            meanings: sentences(&meanings, "export const REQUEST_FAILURE_DESCRIPTIONS"),
            kiss_codes: sentences(&causes, "export const NTP_KISS_CODE_MEANINGS"),
        };
        let packets = behind(&causes, "export const NTP_NO_REPLY_IGNORED_PACKETS");
        for (form, name) in [("other: ", ""), ("one: ", "_one")] {
            if let Some(sentence) = first_literal(behind(packets, form)) {
                let name = format!("NtpNoReplyIgnoredPackets{name}");
                lists.causes.insert(name, sentence.to_string());
            }
        }
        Ok(lists)
    }

    /// The cause `name` with `values` in their places. `None` when the list has no such cause,
    /// when it takes other values, or when the Dashboard could not find them again.
    pub fn cause(&self, name: &str, values: &[(&str, &str)]) -> Option<String> {
        let mut sentence = self.causes.get(name)?.clone();
        for (value_name, value) in values {
            let place = format!("{{{{{value_name}}}}}");
            let is_findable = !WORDS.contains(value_name) || !value.contains(char::is_whitespace);
            if value.is_empty() || !is_findable || !sentence.contains(&place) {
                return None;
            }
            sentence = sentence.replace(&place, value);
        }
        (!sentence.contains("{{")).then_some(sentence)
    }
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// What stands behind `mark` in `source`.
fn behind<'a>(source: &'a str, mark: &str) -> &'a str {
    source.split_once(mark).map_or("", |(_, rest)| rest)
}

/// The sentences of the table that begins with `declaration`: each `name: translationKey("...")`
/// and `[List.name]: translationKey("...")`.
fn sentences(source: &str, declaration: &str) -> BTreeMap<String, String> {
    let table = behind(source, declaration);
    let table = table.split("};").next().unwrap_or_default();
    let entries: Vec<&str> = table.split("translationKey(").collect();
    entries
        .windows(2)
        .filter_map(|entry| {
            let name = entry[0].trim_end().trim_end_matches([':', ']']);
            let name = name.rsplit(|c: char| !c.is_ascii_alphanumeric()).next()?;
            Some((name.to_string(), first_literal(entry[1])?.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sentences that nothing in Rust writes.
    const NOT_WRITTEN: [&str; 14] = [
        // Only read any more, in results from before: they name a release that was not the one.
        "ProbeTooOldForOneTimeCodesNamingRelease",
        "ProbeTooOldForRequestBodyNamingRelease",
        // Of a time server that names no stratum: each reply has one.
        "NtpNotSynchronized",
        // What Node's client says when it knows no more. This probe says what went wrong.
        "NetworkError",
        "NoResponse",
        "PortNetworkError",
        // Node's name for a connection that failed at each of a host's addresses. This probe names
        // the addresses and what each said.
        "AllConnectionAttemptsFailed",
        "AllConnectionAttemptsFailedWithAttempts",
        // The probe has other words for a traceroute that could not run (issue #18151).
        "TracerouteCouldNotRun",
        "ClauseCannotSendIPv6",
        "ClauseNoIPv6Route",
        "ClauseHasNoRoute",
        "ClauseMayHaveNoRoute",
        "ClauseCouldNotSendTraffic",
    ];

    /// The code of `crate_name` without its tests, a string that goes on in the next line in one.
    fn code_of(crate_name: &str) -> std::io::Result<String> {
        let mut code = String::new();
        let mut folders = vec![repository()
            .join("rust/crates")
            .join(crate_name)
            .join("src")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder)? {
                let path = entry?.path();
                let name = path.file_name().and_then(|name| name.to_str());
                let name = name.unwrap_or_default();
                if path.is_dir() && name != "tests" {
                    folders.push(path);
                } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                    let file = std::fs::read_to_string(&path)?;
                    let own = file.split("\n#[cfg(test)]\nmod tests {").next();
                    code.push_str(own.unwrap_or_default());
                }
            }
        }
        let mut lines = code.split("\\\n");
        let first = lines.next().unwrap_or_default().to_string();
        Ok(lines.fold(first, |code, line| code + line.trim_start()))
    }

    /// A sentence written in other words stays English for everybody.
    #[test]
    fn each_sentence_of_the_two_lists_is_written_word_for_word() -> std::io::Result<()> {
        let lists = FailureSentences::read()?;
        let sizes = [
            lists.causes.len(),
            lists.meanings.len(),
            lists.kiss_codes.len(),
        ];
        assert!(
            sizes[0] > 40 && sizes[1] > 35 && sizes[2] == 15,
            "{sizes:?}"
        );
        let code = code_of("ou-probe")? + &code_of("ou-monitor")?;
        let mut missing = Vec::new();
        for (name, sentence) in lists.causes.iter().chain(&lists.meanings) {
            let is_written = sentence
                .split("{{")
                .flat_map(|part| part.split("}}").last())
                .flat_map(|part| part.split(". "))
                .map(|part| part.trim_matches(|c: char| !c.is_alphanumeric()))
                .all(|words| code.contains(words));
            if !is_written && !NOT_WRITTEN.contains(&name.as_str()) {
                missing.push(name.as_str());
            }
        }
        assert!(missing.is_empty(), "written nowhere: {missing:?}");
        Ok(())
    }

    #[test]
    fn a_cause_takes_the_values_of_its_sentence_and_no_others() -> std::io::Result<()> {
        let lists = FailureSentences::read()?;
        let sentence = |name, values: &[(&str, &str)]| lists.cause(name, values);
        let (host, code) = (("host", "time.example.com"), ("code", "ENOTFOUND"));
        assert_eq!(
            sentence("NtpNameDidNotResolve", &[host, code]).as_deref(),
            Some("Could not resolve time.example.com (ENOTFOUND).")
        );
        for values in [
            &[host][..],
            &[host, code, ("port", "123")],
            &[("host", "two words"), code],
            &[host, ("code", "")],
        ] {
            assert_eq!(sentence("NtpNameDidNotResolve", values), None, "{values:?}");
        }
        assert_eq!(sentence("NoSuchCause", &[]), None);
        let one = sentence(
            "NtpNoReplyIgnoredPackets_one",
            &[("target", "a:1"), ("seconds", "5 seconds"), ("reply", "b")],
        );
        assert_eq!(
            one.as_deref(),
            Some("No NTP reply from a:1 within 5 seconds. The probe ignored a packet that did not answer its request: b.")
        );
        Ok(())
    }
}
