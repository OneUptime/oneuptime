//! The command line as commander 12 reads it for `packages/CLI` (`Program.ts`): the root
//! program takes its own options (`-V`, `--api-key`, `--url`, `--context`, `-o`, `--json`,
//! `-q`, `--no-color`) wherever they stand before `--`, even after a command's name, and
//! refuses a value `-o` does not offer as it reads it.

use crate::output::OutputFormat;
use std::collections::VecDeque;

/// The values `-o, --output <format>` offers (`OutputFormat` in `Types/CLITypes.ts`).
const OUTPUT_CHOICES: &[&str] = &["json", "table", "wide", "yaml"];

/// What the root program's options say.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RootOptions {
    /// `-V, --version`: print the version and stop, as soon as it is read.
    pub version: bool,
    /// `--api-key <key>`.
    pub api_key: Option<String>,
    /// `--url <url>`.
    pub url: Option<String>,
    /// `--context <name>`.
    pub context: Option<String>,
    /// `-o, --output <format>`: the last one given.
    pub output: Option<OutputFormat>,
    /// `--json`.
    pub json: bool,
    /// `-q, --quiet`.
    pub quiet: bool,
}

impl std::fmt::Debug for RootOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootOptions")
            .field("version", &self.version)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("url", &self.url)
            .field("context", &self.context)
            .field("output", &self.output)
            .field("json", &self.json)
            .field("quiet", &self.quiet)
            .finish()
    }
}

/// A command line read by the root program: its options, and the other words in their order,
/// for the command they name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootCommandLine {
    /// The root program's options.
    pub options: RootOptions,
    /// Every other word, from the command's name on; `--` and all after it as they are.
    pub rest: Vec<String>,
}

/// A root program option, as `Program.ts` declares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootOption {
    Version,
    ApiKey,
    Url,
    Context,
    Output,
    Json,
    Quiet,
    NoColor,
}

impl RootOption {
    /// commander's `_findOption`: the option a word names by its short or long flag.
    fn find(word: &str) -> Option<Self> {
        Some(match word {
            "-V" | "--version" => Self::Version,
            "--api-key" => Self::ApiKey,
            "--url" => Self::Url,
            "--context" => Self::Context,
            "-o" | "--output" => Self::Output,
            "--json" => Self::Json,
            "-q" | "--quiet" => Self::Quiet,
            "--no-color" => Self::NoColor,
            _ => return None,
        })
    }

    /// The option's flags as declared, which commander's errors quote.
    fn flags(self) -> &'static str {
        match self {
            Self::ApiKey => "--api-key <key>",
            Self::Url => "--url <url>",
            Self::Context => "--context <name>",
            _ => "-o, --output <format>",
        }
    }

    fn takes_value(self) -> bool {
        matches!(
            self,
            Self::ApiKey | Self::Url | Self::Context | Self::Output
        )
    }
}

impl RootOptions {
    /// A flag that takes no value.
    fn set_flag(&mut self, option: RootOption) {
        match option {
            RootOption::Json => self.json = true,
            RootOption::Quiet => self.quiet = true,
            // `--version` ends the reading before this; `--no-color` is read with the whole
            // command line (`crate::color`).
            _ => {}
        }
    }

    /// An option's value, refused as commander refuses a value its choices leave out.
    fn set_value(&mut self, option: RootOption, value: String) -> Result<(), String> {
        match option {
            RootOption::ApiKey => self.api_key = Some(value),
            RootOption::Url => self.url = Some(value),
            RootOption::Context => self.context = Some(value),
            _ => {
                self.output = Some(OutputFormat::parse(&value).ok_or_else(|| {
                    format!(
                        "error: option '{}' argument '{value}' is invalid. Allowed choices are {}.",
                        option.flags(),
                        OUTPUT_CHOICES.join(", ")
                    )
                })?);
            }
        }
        Ok(())
    }
}

/// Reads the root program's options out of `args` (the program's name first) as commander's
/// `parseOptions` reads them: a flag on its own (`-o json`), a short flag with its value or
/// more short flags joined to it (`-ojson`, `-qo json`), or a long flag and its value after
/// `=` (`--output=json`). A flag that needs a value takes the next word, whatever it is. The
/// error is commander's, whole: `error: …`.
pub fn read_root_options(args: &[String]) -> Result<RootCommandLine, String> {
    let mut line = RootCommandLine::default();
    let mut words: VecDeque<String> = args.iter().skip(1).cloned().collect();
    while let Some(word) = words.pop_front() {
        if word == "--" {
            line.rest.push(word);
            line.rest.extend(words.drain(..));
            break;
        }
        let (option, attached) = match split_option(&word) {
            Some(found) => found,
            None => {
                line.rest.push(word);
                continue;
            }
        };
        if option == RootOption::Version {
            // commander prints the version the moment it reads the flag.
            line.options.version = true;
            return Ok(line);
        }
        if option.takes_value() {
            let value = match attached {
                Some(value) => value,
                None => words.pop_front().ok_or_else(|| {
                    format!("error: option '{}' argument missing", option.flags())
                })?,
            };
            line.options.set_value(option, value)?;
        } else {
            line.options.set_flag(option);
            // `-qo json`: the flags joined to a short flag are read next, as `-o json`.
            if let Some(joined) = attached {
                words.push_front(format!("-{joined}"));
            }
        }
    }
    Ok(line)
}

/// The root option a word gives, and what is joined to it: the value of `-ojson` or
/// `--output=json`, or the short flags after `-q` in `-qo`.
fn split_option(word: &str) -> Option<(RootOption, Option<String>)> {
    if let Some(option) = RootOption::find(word) {
        return Some((option, None));
    }
    let mut chars = word.chars();
    if chars.next() != Some('-') {
        return None;
    }
    match chars.next() {
        Some('-') => {
            // `/^--[^=]+=/`, for an option that takes a value.
            let (name, value) = word.split_once('=')?;
            let option = RootOption::find(name).filter(|option| option.takes_value())?;
            Some((option, Some(value.to_string())))
        }
        Some(short) => {
            let option = RootOption::find(&format!("-{short}"))?;
            let joined = chars.as_str();
            (!joined.is_empty()).then(|| (option, Some(joined.to_string())))
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(words: &[&str]) -> Result<RootCommandLine, String> {
        let args: Vec<String> = std::iter::once("oneuptime")
            .chain(words.iter().copied())
            .map(str::to_string)
            .collect();
        read_root_options(&args)
    }

    fn rest(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn root_options_are_taken_wherever_they_stand_before_a_double_dash() -> TestResult {
        let line = read(&[
            "incident",
            "list",
            "--json",
            "-o",
            "wide",
            "--limit",
            "3",
            "-q",
            "--api-key=k",
            "--url",
            "https://x.example",
            "--context",
            "ctx",
            "--no-color",
        ])?;
        assert_eq!(
            line.options,
            RootOptions {
                version: false,
                api_key: Some("k".into()),
                url: Some("https://x.example".into()),
                context: Some("ctx".into()),
                output: Some(OutputFormat::Wide),
                json: true,
                quiet: true,
            }
        );
        assert_eq!(line.rest, rest(&["incident", "list", "--limit", "3"]));

        // The last -o wins, in any of its forms; after `--` nothing is read.
        let line = read(&["-ojson", "--output=yaml", "version", "--", "-o", "nope"])?;
        assert_eq!(line.options.output, Some(OutputFormat::Yaml));
        assert_eq!(line.rest, rest(&["version", "--", "-o", "nope"]));

        // Short flags joined together, and a value that looks like a flag.
        let line = read(&["-qo", "table", "--url", "-o"])?;
        assert!(line.options.quiet);
        assert_eq!(line.options.output, Some(OutputFormat::Table));
        assert_eq!(line.options.url.as_deref(), Some("-o"));

        // Words that only look like root options are the command's.
        let line = read(&["--jsonx", "--json=1", "-x", "-", "--=json", "--output-x=1"])?;
        assert_eq!(line.options, RootOptions::default());
        assert_eq!(
            line.rest,
            rest(&["--jsonx", "--json=1", "-x", "-", "--=json", "--output-x=1"])
        );
        Ok(())
    }

    #[test]
    fn version_stops_the_reading_at_once() -> TestResult {
        let line = read(&["--version", "-o", "nope"])?;
        assert!(line.options.version);
        assert!(read(&["-qV"])?.options.version);
        Ok(())
    }

    /// commander's own errors, as `buildProgram().parse` printed them.
    #[test]
    fn output_takes_only_its_choices_and_every_value_flag_needs_its_value() {
        let cases: &[(&[&str], &str)] = &[
            (
                &["-o=json", "version"],
                "error: option '-o, --output <format>' argument '=json' is invalid. Allowed choices are json, table, wide, yaml.",
            ),
            (
                &["-o", "yml", "version"],
                "error: option '-o, --output <format>' argument 'yml' is invalid. Allowed choices are json, table, wide, yaml.",
            ),
            (
                &["version", "--output=JSON"],
                "error: option '-o, --output <format>' argument 'JSON' is invalid. Allowed choices are json, table, wide, yaml.",
            ),
            (&["-o"], "error: option '-o, --output <format>' argument missing"),
            (&["whoami", "--api-key"], "error: option '--api-key <key>' argument missing"),
            (&["--url"], "error: option '--url <url>' argument missing"),
            (&["--context"], "error: option '--context <name>' argument missing"),
        ];
        for (words, error) in cases {
            assert_eq!(read(words), Err(error.to_string()), "{words:?}");
        }
    }

    #[test]
    fn root_options_redacts_api_key_in_debug() {
        let opts = RootOptions {
            api_key: Some("root-cli-secret-key".to_string()),
            url: Some("https://oneuptime.example.com".to_string()),
            ..RootOptions::default()
        };
        let dbg = format!("{opts:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("root-cli-secret-key"));
    }
}
