//! A chain of Sentry's exceptions as the stack trace its platform prints, which is what an
//! exception's frames are read from and what groups it with the others of its kind.

use super::values::{list_of, string_of, text_of, whole_number};
use crate::otlp_fields::first_text;
use serde_json::Value;

/// The frames that are told of an exception, the newest.
const MAX_FRAMES: usize = 250;
const MAX_STACK_TRACE_BYTES: usize = 64 * 1024;
/// What stands for the lines that are cut off.
const TRUNCATED: &str = "\n...(truncated)";

const PYTHON_DIRECT_CAUSE: &str =
    "The above exception was the direct cause of the following exception:";
const PYTHON_DURING_HANDLING: &str =
    "During handling of the above exception, another exception occurred:";

/// How a platform prints a stack trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StackStyle {
    Python,
    /// JavaScript's, and that of the platforms without a style of their own.
    V8,
    Jvm,
    DotNet,
    Go,
    Ruby,
    Php,
}

/// A line of a stack.
struct Frame<'a> {
    function: &'a str,
    module: &'a str,
    file: &'a str,
    line: Option<u64>,
    column: Option<u64>,
    source: &'a str,
    is_native: bool,
}

/// An exception of a chain.
struct Exception<'a> {
    message: String,
    title: String,
    /// The oldest first.
    frames: Vec<Frame<'a>>,
    /// How the exception that follows came to it.
    leads_by: &'a str,
}

impl StackStyle {
    /// That of the event's platform, else of the first frame's that names one.
    pub(super) fn of(event: &Value, raised: &Value) -> Self {
        let mut platforms = [string_of(&event["platform"])]
            .into_iter()
            .chain(frames_of(raised).map(|frame| string_of(&frame["platform"])));
        let platform = platforms
            .find(|platform| !platform.is_empty())
            .unwrap_or("");
        match platform.to_lowercase().as_str() {
            "python" => Self::Python,
            "java" | "kotlin" | "scala" | "groovy" | "clojure" => Self::Jvm,
            "csharp" => Self::DotNet,
            "go" => Self::Go,
            "ruby" => Self::Ruby,
            "php" => Self::Php,
            _ => Self::V8,
        }
    }

    /// An exception's type with the module it is in, where the platform prints both: not for
    /// .NET, whose module is an assembly, nor for Ruby, whose type has it already.
    pub(super) fn type_of(self, exception: &Value) -> String {
        let name = string_of(&exception["type"]);
        let module = string_of(&exception["module"]);
        let is_printed = !name.is_empty()
            && !module.is_empty()
            && !matches!(self, Self::DotNet | Self::Ruby)
            && !matches!(
                module,
                "__main__" | "builtins" | "__builtin__" | "exceptions"
            )
            && !module.contains(|letter: char| letter.is_whitespace() || letter == ',')
            && !name
                .strip_prefix(module)
                .is_some_and(|rest| rest.starts_with('.'));
        if is_printed {
            format!("{module}.{name}")
        } else {
            name.to_string()
        }
    }

    /// The stack trace of a chain, whose last exception was raised. `is_panic` says that it ended
    /// the process.
    pub(super) fn stack_trace(self, chain: &[&Value], is_panic: bool) -> String {
        let chain = chain.iter().filter_map(|exception| {
            let message = text_of(&exception["value"]);
            let title = title_of(&self.type_of(exception), &message);
            let frames = frames_of(exception).filter_map(|frame| self.frame(frame));
            let frames: Vec<Frame<'_>> = frames.collect();
            let says_nothing = title.is_empty() && frames.is_empty();
            (!says_nothing).then(|| Exception {
                message,
                title: first_text([title.as_str(), "Error"]),
                frames,
                leads_by: string_of(&exception["mechanism"]["source"]),
            })
        });
        let chain: Vec<Exception<'_>> = chain.collect();
        let lines = if self == Self::Python {
            python_lines(&chain)
        } else {
            self.newest_first(&chain, is_panic)
        };
        joined(&lines)
    }

    /// A frame, `None` for one that names neither a file nor a function.
    fn frame(self, frame: &Value) -> Option<Frame<'_>> {
        let [function, file_name, path, package] =
            ["function", "filename", "abs_path", "package"].map(|name| string_of(&frame[name]));
        let function = if function == "?" { "" } else { function };
        // Java prints a file by its name alone.
        let files = match self {
            Self::Jvm => [file_name, path, ""],
            Self::V8 => [path, file_name, package],
            _ => [path, file_name, ""],
        };
        let file = files
            .into_iter()
            .find(|file| !file.is_empty())
            .unwrap_or("");
        let position = |name: &str| whole_number(&frame[name]).filter(|number| *number > 0);
        (!function.is_empty() || !file.is_empty()).then(|| Frame {
            function,
            module: string_of(&frame["module"]),
            file,
            line: position("lineno"),
            column: position("colno"),
            source: string_of(&frame["context_line"]),
            is_native: frame["native"] == true,
        })
    }

    /// The raised exception, then each cause of it, the newest frame first.
    fn newest_first(self, chain: &[Exception<'_>], is_panic: bool) -> Vec<String> {
        let mut lines = Vec::new();
        let mut caused: Option<&Exception<'_>> = None;
        for exception in chain.iter().rev() {
            match (self, caused) {
                (_, Some(_)) => lines.push(format!("Caused by: {}", exception.title)),
                (Self::Go, None) => {
                    lines.push(if is_panic {
                        let message = first_text([exception.message.as_str(), &exception.title]);
                        format!("panic: {message}")
                    } else {
                        exception.title.clone()
                    });
                    if !exception.frames.is_empty() {
                        lines.extend(["", "goroutine 1 [running]:"].map(String::from));
                    }
                }
                (_, None) => lines.push(exception.title.clone()),
            }
            let count = exception.frames.len();
            // Java leaves out what a cause has in common with what it caused.
            let in_common = match caused {
                Some(caused) if self == Self::Jvm => in_common(&exception.frames, &caused.frames),
                _ => 0,
            };
            let shown = (count - in_common).min(MAX_FRAMES);
            for (index, frame) in exception.frames.iter().rev().take(shown).enumerate() {
                self.write_frame(frame, index, &mut lines);
            }
            let left_out = count - shown;
            if left_out > 0 {
                lines.push(match self {
                    Self::Jvm => format!("\t... {left_out} more"),
                    Self::Go => "...additional frames elided...".to_string(),
                    Self::Ruby => format!("\t ... {left_out} levels..."),
                    Self::DotNet => format!("   ... {left_out} more frames"),
                    Self::Php => format!("... {left_out} more frames"),
                    Self::Python | Self::V8 => format!("    ... {left_out} more frames"),
                });
            }
            caused = Some(exception);
        }
        lines
    }

    fn write_frame(self, frame: &Frame<'_>, index: usize, lines: &mut Vec<String>) {
        let function = match frame.function {
            "" => "<unknown>",
            function => function,
        };
        let qualified = match frame.module {
            "" => function.to_string(),
            module => format!("{module}.{function}"),
        };
        let at_line = |file: &str| match frame.line {
            Some(line) => format!("{file}:{line}"),
            None => file.to_string(),
        };
        let line = match self {
            Self::Jvm => {
                let place = match frame.file {
                    _ if frame.is_native => "Native Method".to_string(),
                    "" => "Unknown Source".to_string(),
                    file => at_line(file),
                };
                format!("\tat {qualified}({place})")
            }
            Self::DotNet => {
                // Newer SDKs send a function's whole signature.
                let signature = if function.contains('(') {
                    function.to_string()
                } else {
                    format!("{qualified}()")
                };
                match (frame.file, frame.line) {
                    ("", _) | (_, None) => format!("   at {signature}"),
                    (file, Some(line)) => format!("   at {signature} in {file}:line {line}"),
                }
            }
            Self::Go => {
                lines.push(format!("{qualified}()"));
                if frame.file.is_empty() {
                    return;
                }
                format!("\t{}", at_line(frame.file))
            }
            Self::Ruby => {
                let place = at_line(match frame.file {
                    "" => "<unknown>",
                    file => file,
                });
                match frame.function {
                    "" => format!("\t{place}"),
                    function => format!("\t{place}:in '{function}'"),
                }
            }
            Self::Php => {
                let place = match (frame.file, frame.line) {
                    ("" | "[internal]", _) => "[internal function]".to_string(),
                    (file, Some(line)) => format!("{file}({line})"),
                    (file, None) => file.to_string(),
                };
                match frame.function {
                    "" => format!("#{index} {place}: {{main}}"),
                    function => format!("#{index} {place}: {function}()"),
                }
            }
            Self::Python | Self::V8 => {
                let place = match (frame.file, frame.line, frame.column) {
                    ("", _, _) => "<anonymous>".to_string(),
                    (file, Some(line), Some(column)) => format!("{file}:{line}:{column}"),
                    (file, _, _) => at_line(file),
                };
                match frame.function {
                    "" => format!("    at {place}"),
                    function => format!("    at {function} ({place})"),
                }
            }
        };
        lines.push(line);
    }
}

/// An exception's type and its message as every runtime writes them on one line.
pub(super) fn title_of(kind: &str, message: &str) -> String {
    match (kind, message) {
        (kind, "") => kind.to_string(),
        ("", message) => message.to_string(),
        (kind, message) => format!("{kind}: {message}"),
    }
}

/// The frames an exception came with, the oldest first.
pub(super) fn frames_of(exception: &Value) -> impl Iterator<Item = &Value> {
    let frames = list_of(&exception["stacktrace"]["frames"]).iter();
    frames.filter(|frame| frame.is_object())
}

/// The chain as Python prints it: the cause first, and in each the oldest frame first.
fn python_lines(chain: &[Exception<'_>]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cause: Option<&Exception<'_>> = None;
    for exception in chain {
        if let Some(cause) = cause {
            let joint = match cause.leads_by {
                "__context__" => PYTHON_DURING_HANDLING,
                _ => PYTHON_DIRECT_CAUSE,
            };
            lines.extend(["", joint, ""].map(String::from));
        }
        if !exception.frames.is_empty() {
            lines.push("Traceback (most recent call last):".to_string());
        }
        let left_out = exception.frames.len().saturating_sub(MAX_FRAMES);
        if left_out > 0 {
            lines.push(format!("  [{left_out} earlier frames not shown]"));
        }
        for frame in &exception.frames[left_out..] {
            let mut line = match frame.file {
                "" => "  File \"<unknown>\"".to_string(),
                file => format!("  File \"{file}\""),
            };
            if let Some(number) = frame.line {
                line.push_str(&format!(", line {number}"));
            }
            if !frame.function.is_empty() {
                line.push_str(&format!(", in {}", frame.function));
            }
            lines.push(line);
            if !frame.source.is_empty() {
                lines.push(format!("    {}", frame.source));
            }
        }
        lines.push(exception.title.clone());
        cause = Some(exception);
    }
    lines
}

/// How many frames, from the oldest on, two stacks have in common.
fn in_common(ours: &[Frame<'_>], theirs: &[Frame<'_>]) -> usize {
    let is_same = |(a, b): &(&Frame<'_>, &Frame<'_>)| {
        (a.function, a.module, a.file, a.line) == (b.function, b.module, b.file, b.line)
    };
    ours.iter().zip(theirs).take_while(is_same).count()
}

/// The lines in at most [`MAX_STACK_TRACE_BYTES`], cut off after a whole line.
fn joined(lines: &[String]) -> String {
    let mut text = String::new();
    for (index, line) in lines.iter().enumerate() {
        let is_last = index + 1 == lines.len();
        let separator = if index == 0 { "" } else { "\n" };
        let room = MAX_STACK_TRACE_BYTES - if is_last { 0 } else { TRUNCATED.len() };
        if text.len() + separator.len() + line.len() > room {
            if index == 0 {
                let end = line.floor_char_boundary(MAX_STACK_TRACE_BYTES - TRUNCATED.len());
                text.push_str(&line[..end]);
            }
            text.push_str(TRUNCATED);
            break;
        }
        text.push_str(separator);
        text.push_str(line);
    }
    text
}
