//! The list of settings against the code that reads them: a switch, a number and a word of a few
//! are read as the Settings Reference says they are, wherever the server and its programs read
//! them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::settings_list::{setting_definition, SettingDefinition, SettingType};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Where the code reads a switch as it stands, and not by the rule of the list.
const READ_AS_IT_STANDS: [(&str, &str); 11] = [
    // A field of a request, which has the name of a setting.
    (
        "ou-notifications/src/email_settings/email_server.rs",
        "SMTP_IS_SECURE",
    ),
    // Handed to the rule of the list.
    (
        "ou-ai/src/telemetry.rs",
        "OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT",
    ),
    (
        "ou-telemetry/src/metric_rows.rs",
        "TELEMETRY_WAIT_FOR_ASYNC_INSERT",
    ),
    // Without a value it follows BILLING_ENABLED.
    (
        "ou-app/src/features/core_and_notifications.rs",
        "PUSH_NOTIFICATION_RELAY_SERVER_ENABLED",
    ),
    // Without a value the Admin Dashboard decides; a wrong one is said there too.
    (
        "ou-domain-core/src/server_config.rs",
        "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
    ),
    (
        "ou-model-hooks/src/global_config/validation.rs",
        "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
    ),
    (
        "ou-notifications/src/telephony_config/call_voice.rs",
        "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
    ),
    (
        "ou-notifications/src/email_settings/environment.rs",
        "GLOBAL_EMAIL_SMTP_REQUIRE_TLS",
    ),
    // Out of what was read by the rule already.
    (
        "ou-frontend-host/src/spa/env_and_assets.rs",
        "BILLING_ENABLED",
    ),
    ("ou-ingress/src/from_app.rs", "PROVISION_SSL"),
    ("ou-ingress/src/from_database.rs", "PROVISION_SSL"),
];

/// Where a setting means something else, or its default is said by another setting.
const OTHER_DEFAULTS: [(&str, &str); 3] = [
    // Without a value TELEMETRY_WAIT_FOR_ASYNC_INSERT decides.
    (
        "ou-db-ch/src/settings.rs",
        "TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT",
    ),
    (
        "ou-config/src/datastores.rs",
        "DATABASE_SSL_REJECT_UNAUTHORIZED",
    ),
    // Where the home server finds the app, and not the port of the ingress.
    ("oneuptime-home/src/main.rs", "APP_PORT"),
];

/// The code of the server and its programs, file by file, without comments and tests.
struct Code {
    files: Vec<(String, String)>,
    /// What each constant is, by its name.
    constants: BTreeMap<String, BTreeSet<String>>,
}

/// A place where the code calls something: its file, the file's code, and what it hands over.
struct Call<'a> {
    file: &'a str,
    text: &'a str,
    arguments: Vec<&'a str>,
}

fn rust_files(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            if !["target", "tests", "benches"].contains(&name.as_ref()) {
                rust_files(&path, found)?;
            }
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            found.push(path);
        }
    }
    Ok(())
}

/// `text` without the lines that are comments, and without the tests that end it.
fn without_comments_and_tests(text: &str) -> String {
    let tests = text.match_indices("#[cfg(test)]\nmod ").find(|(at, _)| {
        text[*at..]
            .lines()
            .nth(1)
            .is_some_and(|line| line.ends_with('{'))
    });
    let code = &text[..tests.map_or(text.len(), |(at, _)| at)];
    code.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The constants in `code`: the name of each, and what it is.
fn constants(code: &str) -> impl Iterator<Item = (&str, &str)> {
    code.split("const ").skip(1).filter_map(|rest| {
        let (name, rest) = rest.split_once(':')?;
        let (_, value) = rest.split_once('=')?;
        is_constant(name).then(|| (name, value.split(';').next().unwrap_or_default().trim()))
    })
}

fn is_constant(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_uppercase())
        && name
            .chars()
            .all(|one| one.is_ascii_uppercase() || one.is_ascii_digit() || one == '_')
}

/// What a call hands over, each by itself: `text` begins after its opening bracket.
fn arguments(text: &str) -> Vec<&str> {
    let (mut depth, mut start) = (0_u32, 0);
    let (mut is_in_text, mut is_escaped) = (false, false);
    let mut found = Vec::new();
    for (at, one) in text.char_indices() {
        if is_in_text {
            is_in_text = is_escaped || one != '"';
            is_escaped = one == '\\' && !is_escaped;
            continue;
        }
        match one {
            '"' => is_in_text = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth > 0 => depth -= 1,
            ')' | ']' | '}' | ',' if depth == 0 => {
                found.push(text[start..at].trim());
                start = at + 1;
                if one != ',' {
                    break;
                }
            }
            _ => {}
        }
    }
    found.retain(|argument| !argument.is_empty());
    found
}

impl Code {
    fn read() -> std::io::Result<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut files = Vec::new();
        let mut constants_of_all = BTreeMap::<String, BTreeSet<String>>::new();
        for folder in ["rust/crates", "rust/bins", "ee/Rust"] {
            let folder = root.join(folder);
            let mut found = Vec::new();
            if folder.is_dir() {
                rust_files(&folder, &mut found)?;
            }
            for path in found {
                let code = without_comments_and_tests(&fs::read_to_string(&path)?);
                for (name, value) in constants(&code) {
                    let known = constants_of_all.entry(name.to_string()).or_default();
                    known.insert(value.to_string());
                }
                let place = path.strip_prefix(&folder).unwrap_or(&path);
                files.push((place.to_string_lossy().into_owned(), code));
            }
        }
        Ok(Self {
            files,
            constants: constants_of_all,
        })
    }

    /// Each place that calls `function`, which ends in its opening bracket.
    fn calls<'a>(&'a self, function: &'a str) -> impl Iterator<Item = Call<'a>> {
        self.files.iter().flat_map(move |(file, text)| {
            text.match_indices(function).map(move |(at, _)| Call {
                file,
                text,
                arguments: arguments(&text[at + function.len()..]),
            })
        })
    }

    /// What the constant that `path` names is, as `text` uses it: the file's own, or else the
    /// only one of that name. The largest number there is says nothing.
    fn constant<'a>(&'a self, text: &'a str, path: &str) -> Option<&'a str> {
        let name = path.trim_start_matches('&').rsplit("::").next()?;
        if !is_constant(name) || path.ends_with("::MAX") || name == "MAX_SAFE_INTEGER" {
            return None;
        }
        let own = constants(text).find(|(constant, _)| *constant == name);
        own.map(|(_, value)| value).or_else(|| {
            let known = self.constants.get(name).filter(|known| known.len() == 1)?;
            known.first().map(String::as_str)
        })
    }

    /// The name that `argument` hands over, written out or as a constant; `None` for one that
    /// only the running server knows.
    fn name<'a>(&'a self, text: &'a str, argument: &'a str) -> Option<&'a str> {
        let written = match argument.starts_with('"') {
            true => argument,
            false => self.constant(text, argument)?,
        };
        written.strip_prefix('"')?.strip_suffix('"')
    }

    /// The setting that `argument` names, where the list has it.
    fn setting(&self, text: &str, argument: &str) -> Option<&'static SettingDefinition> {
        setting_definition(self.name(text, argument)?)
    }

    /// The number that `written` is, a length of time in milliseconds; `None` for one that only
    /// the running server knows.
    fn number(&self, text: &str, written: &str) -> Option<f64> {
        for (wrapped, times) in [
            ("Some(", 1.0),
            ("i64::try_from(", 1.0),
            ("i64::from(", 1.0),
            ("Duration::from_millis(", 1.0),
            ("Duration::from_secs(", 1_000.0),
        ] {
            if let Some(rest) = written.strip_prefix(wrapped) {
                return Some(self.number(text, arguments(rest).first()?)? * times);
            }
        }
        if let Some(time) = written.strip_suffix(".as_millis()") {
            return self.number(text, time);
        }
        if let Some(time) = written.strip_suffix(".as_secs()") {
            return Some(self.number(text, time)? / 1_000.0);
        }
        if written.contains(" * ") {
            let parts = written.split(" * ");
            return parts.map(|part| self.number(text, part)).product();
        }
        let digits = written.replace('_', "").parse().ok();
        digits.or_else(|| self.number(text, self.constant(text, written)?))
    }
}

#[test]
fn each_switch_is_read_as_the_list_says() -> TestResult {
    let code = Code::read()?;
    let (mut wrong, mut read) = (Vec::new(), BTreeSet::new());
    for call in code.calls(".parse_switch(") {
        let [name, default, exact, ..] = call.arguments[..] else {
            continue;
        };
        let Some(setting) = code.setting(call.text, name) else {
            continue;
        };
        let listed = setting.default_value.as_deref().unwrap_or("false");
        let is_other = OTHER_DEFAULTS.contains(&(call.file, &setting.name));
        if setting.kind != SettingType::Boolean
            || exact != setting.is_exact.to_string()
            || (default != listed && !is_other)
        {
            wrong.push(format!(
                "{}: {} is {default} by default (exactly as written: {exact}); the list says {listed} ({})",
                call.file, setting.name, setting.is_exact
            ));
        }
        read.insert(setting.name.as_str());
    }
    // The Runner's switches, which are off without a value.
    for call in code.calls(" read_switch(") {
        let Some(setting) = call
            .arguments
            .get(1)
            .and_then(|it| code.setting(call.text, it))
        else {
            continue;
        };
        let is_on = setting.default_value.as_deref() == Some("true");
        if setting.kind != SettingType::Boolean || setting.is_exact || is_on {
            wrong.push(format!("{}: {}", call.file, setting.name));
        }
        read.insert(setting.name.as_str());
    }
    // A name the list does not have is off, whatever it is set to.
    for call in code.calls("is_switch_on(") {
        let Some(name) = call
            .arguments
            .first()
            .and_then(|it| code.name(call.text, it))
        else {
            continue;
        };
        let listed = setting_definition(name);
        if !listed.is_some_and(|setting| setting.kind == SettingType::Boolean) {
            wrong.push(format!("{}: the list has no switch {name}", call.file));
        }
        read.insert(name);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(read.len() > 40, "only {} switches: {read:?}", read.len());
    Ok(())
}

/// `yes` and `1` are no value of a switch anywhere, and what is one place's on is every place's.
#[test]
fn no_switch_is_read_by_a_rule_of_its_own() -> TestResult {
    let code = Code::read()?;
    let mut found = BTreeSet::new();
    for function in [".get(", ".get_non_empty(", "env::var(", ".take("] {
        for call in code.calls(function) {
            let setting = call
                .arguments
                .first()
                .and_then(|it| code.setting(call.text, it));
            // What checks an installation from outside reads its files, and not its environment.
            if setting.is_some_and(|setting| setting.kind == SettingType::Boolean)
                && !call.file.starts_with("ou-ops/")
            {
                found.extend(setting.map(|setting| (call.file, setting.name.as_str())));
            }
        }
    }
    let known = BTreeSet::from(READ_AS_IT_STANDS);
    let other = found.symmetric_difference(&known).collect::<Vec<_>>();
    assert!(
        other.is_empty(),
        "read by a rule of its own, or no longer: {other:?}"
    );
    Ok(())
}

#[test]
fn each_number_is_read_with_the_default_and_the_bounds_of_the_list() -> TestResult {
    let code = Code::read()?;
    let (mut wrong, mut compared) = (Vec::new(), 0);
    let mut compare =
        |call: &Call<'_>, name: &str, what: &str, read: Option<f64>, listed: Option<f64>| {
            compared += 1;
            if read != listed {
                wrong.push(format!(
                    "{}: the {what} of {name} is {read:?}, and {listed:?} in the list",
                    call.file
                ));
            }
        };
    for call in code.calls(".parse_int(") {
        let [name, default, min, max, ..] = call.arguments[..] else {
            continue;
        };
        let Some(setting) = code.setting(call.text, name) else {
            continue;
        };
        let default = code.number(call.text, default);
        let listed = setting
            .default_value
            .as_deref()
            .and_then(|value| value.parse().ok());
        let is_other = OTHER_DEFAULTS.contains(&(call.file, &setting.name));
        if default.is_some() && listed.is_some() && !is_other {
            compare(&call, &setting.name, "default", default, listed);
        }
        let least = setting
            .min
            .map(|min| min + f64::from(u8::from(setting.is_min_excluded)));
        for (what, bound, listed) in [("least", min, least), ("most", max, setting.max)] {
            let read = code.number(call.text, bound);
            // A bound that only the running server knows says nothing here.
            if read.is_some() || bound == "None" {
                compare(&call, &setting.name, what, read, listed);
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(compared > 100, "only {compared} were compared");
    Ok(())
}

#[test]
fn each_word_of_a_few_is_one_of_the_lists() -> TestResult {
    let code = Code::read()?;
    let mut read = BTreeSet::new();
    for (function, is_exact) in [(".parse_enum(", false), (".parse_exact_choice(", true)] {
        for call in code.calls(function) {
            let [name, words, ..] = call.arguments[..] else {
                continue;
            };
            let setting = code.setting(call.text, name);
            let Some(setting) = setting.filter(|setting| setting.kind == SettingType::Enum) else {
                continue;
            };
            let words = words.trim_start_matches("&[");
            let words = arguments(words)
                .into_iter()
                .map(|word| word.trim_matches('"'));
            assert_eq!(
                words.collect::<Vec<_>>(),
                setting.values,
                "{}: {}",
                call.file,
                setting.name
            );
            assert_eq!(
                is_exact, setting.is_exact,
                "{}: {}",
                call.file, setting.name
            );
            read.insert(setting.name.as_str());
        }
    }
    assert!(read.contains("OTEL_TRACES_SAMPLER"), "{read:?}");
    Ok(())
}
