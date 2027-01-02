//! Whether the CLI paints its output, decided as `packages/CLI` decides it: a message is
//! painted when `isColorDisabled` in `Core/OutputFormatter.ts` says nothing disables colour
//! and chalk 4, which paints it, has a colour level above 0. chalk takes that level from
//! supports-color 7.2.0 for standard output, which reads the command line, the environment
//! and whether standard output is a terminal; messages on standard error are painted at the
//! same level.

use crate::error::{chalk_foreground, BLUE, GREEN, YELLOW};
use crate::printable::printable;
use ou_config::EnvSource;

/// `printSuccess`'s line: green when output is painted.
pub fn success(message: &str, use_color: bool) -> String {
    paint(GREEN, message, use_color)
}

/// `printInfo`'s line: blue when output is painted.
pub fn info(message: &str, use_color: bool) -> String {
    paint(BLUE, message, use_color)
}

/// `printWarning`'s line: yellow when output is painted.
pub fn warning(message: &str, use_color: bool) -> String {
    paint(YELLOW, message, use_color)
}

fn paint(open: &str, message: &str, use_color: bool) -> String {
    // A message may name what somebody else named: a project, an incident, a state.
    let message = printable(message);
    if use_color {
        chalk_foreground(open, &message)
    } else {
        message.into_owned()
    }
}

/// Whether a message is painted: neither `NO_COLOR` (set to anything, even nothing) nor a
/// `--no-color` anywhere on the command line, even after `--`, turns colour off, and
/// supports-color finds a level above 0 for standard output.
pub fn color_enabled(args: &[String], env: &EnvSource, stdout_is_tty: bool) -> bool {
    env.get("NO_COLOR").is_none()
        && !args.iter().any(|arg| arg == "--no-color")
        && supports_color_level(args, env, stdout_is_tty) > 0
}

/// `FORCE_COLOR`, or a colour flag, as supports-color reads them: unset, or a number, which
/// `parseInt` may leave not a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForceColor {
    Unset,
    Level(i64),
    NotANumber,
}

/// supports-color 7.2.0's `supportsColor(haveStream, streamIsTTY)` for standard output: the
/// colour level chalk paints at (0 none, 1 the 16 colours, 2 256 colours, 3 true colour),
/// which `FORCE_COLOR` may set below 0. On Windows, supports-color gives 1 or more whatever
/// the release, so this gives 1 there.
pub fn supports_color_level(args: &[String], env: &EnvSource, stream_is_tty: bool) -> i64 {
    let mut force = if ["no-color", "no-colors", "color=false", "color=never"]
        .iter()
        .any(|flag| has_flag(args, flag))
    {
        ForceColor::Level(0)
    } else if ["color", "colors", "color=true", "color=always"]
        .iter()
        .any(|flag| has_flag(args, flag))
    {
        ForceColor::Level(1)
    } else {
        ForceColor::Unset
    };
    if let Some(value) = env.get("FORCE_COLOR") {
        force = match value {
            "true" => ForceColor::Level(1),
            "false" => ForceColor::Level(0),
            "" => ForceColor::Level(1),
            other => match parse_int(other) {
                Some(level) => ForceColor::Level(level.min(3)),
                None => ForceColor::NotANumber,
            },
        };
    }

    if force == ForceColor::Level(0) {
        return 0;
    }
    if ["color=16m", "color=full", "color=truecolor"]
        .iter()
        .any(|flag| has_flag(args, flag))
    {
        return 3;
    }
    if has_flag(args, "color=256") {
        return 2;
    }
    if !stream_is_tty && force == ForceColor::Unset {
        return 0;
    }
    // `forceColor || 0`: a level that is not a number counts as none.
    let min = match force {
        ForceColor::Level(level) => level,
        ForceColor::Unset | ForceColor::NotANumber => 0,
    };
    // An unset `TERM` reads as the text "undefined", which no pattern below matches.
    let term = env.get("TERM").unwrap_or("undefined");
    if term == "dumb" {
        return min;
    }
    terminal_level(env, term, min)
}

/// supports-color on Windows: 1 or more whatever the release.
#[cfg(windows)]
fn terminal_level(_env: &EnvSource, _term: &str, _min: i64) -> i64 {
    1
}

/// supports-color past `TERM=dumb`, elsewhere than on Windows: a CI service, TeamCity, the
/// terminal program and `TERM`, else `min`.
#[cfg(not(windows))]
fn terminal_level(env: &EnvSource, term: &str, min: i64) -> i64 {
    if env.get("CI").is_some() {
        let named_ci = [
            "TRAVIS",
            "CIRCLECI",
            "APPVEYOR",
            "GITLAB_CI",
            "GITHUB_ACTIONS",
            "BUILDKITE",
        ]
        .iter()
        .any(|name| env.get(name).is_some());
        return if named_ci || env.get("CI_NAME") == Some("codeship") {
            1
        } else {
            min
        };
    }
    if let Some(version) = env.get("TEAMCITY_VERSION") {
        return i64::from(teamcity_paints(version));
    }
    if env.get("COLORTERM") == Some("truecolor") {
        return 3;
    }
    if let Some(program) = env.get("TERM_PROGRAM") {
        match program {
            "iTerm.app" => {
                let major = env
                    .get("TERM_PROGRAM_VERSION")
                    .and_then(|version| parse_int(version.split('.').next().unwrap_or_default()));
                return if major.is_some_and(|major| major >= 3) {
                    3
                } else {
                    2
                };
            }
            "Apple_Terminal" => return 2,
            _ => {}
        }
    }
    let term_lower = term.to_ascii_lowercase();
    // `/-256(color)?$/i`
    if term_lower.ends_with("-256") || term_lower.ends_with("-256color") {
        return 2;
    }
    // `/^screen|^xterm|^vt100|^vt220|^rxvt|color|ansi|cygwin|linux/i`
    if ["screen", "xterm", "vt100", "vt220", "rxvt"]
        .iter()
        .any(|prefix| term_lower.starts_with(prefix))
        || ["color", "ansi", "cygwin", "linux"]
            .iter()
            .any(|word| term_lower.contains(word))
    {
        return 1;
    }
    if env.get("COLORTERM").is_some() {
        return 1;
    }
    min
}

/// has-flag 4: whether `--flag` is a word of the command line before any `--`.
fn has_flag(args: &[String], flag: &str) -> bool {
    let word = format!("--{flag}");
    let position = args.iter().position(|arg| *arg == word);
    let terminator = args.iter().position(|arg| arg == "--");
    match (position, terminator) {
        (Some(position), Some(terminator)) => position < terminator,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// `parseInt(text, 10)`: leading white space, a sign, then the digits up to the first that
/// is not one; `None` (`NaN`) without digits. Larger numbers are held at 1000, as only
/// whether one is above 3 matters.
fn parse_int(text: &str) -> Option<i64> {
    let text = ou_config::js::trim(text);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits: Vec<i64> = digits
        .chars()
        .map_while(|ch| ch.to_digit(10).map(i64::from))
        .collect();
    if digits.is_empty() {
        return None;
    }
    let value = digits
        .into_iter()
        .fold(0_i64, |value, digit| (value * 10 + digit).min(1000));
    Some(if negative { -value } else { value })
}

/// supports-color's `/^(9\.(0*[1-9]\d*)\.|\d{2,}\.)/` on `TEAMCITY_VERSION`: TeamCity 9.1
/// and later paint.
#[cfg(not(windows))]
fn teamcity_paints(version: &str) -> bool {
    let digits_at = |text: &str| text.chars().take_while(char::is_ascii_digit).count();
    if let Some(rest) = version.strip_prefix("9.") {
        let run = &rest[..digits_at(rest)];
        if run.chars().any(|ch| ch != '0') && rest[run.len()..].starts_with('.') {
            return true;
        }
    }
    let leading = digits_at(version);
    leading >= 2 && version[leading..].starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        std::iter::once("oneuptime")
            .chain(words.iter().copied())
            .map(str::to_string)
            .collect()
    }

    /// Levels supports-color 7.2.0 (`packages/CLI/node_modules/supports-color`) gave for
    /// standard output when run with each command line, environment and terminal.
    #[test]
    fn levels_are_the_levels_supports_color_gives() {
        type Case = (
            &'static [&'static str],
            &'static [(&'static str, &'static str)],
            bool,
            i64,
        );
        let cases: &[Case] = &[
            (&[], &[], true, 0),
            (&[], &[], false, 0),
            (&[], &[("TERM", "xterm-256color")], true, 2),
            (&[], &[("TERM", "xterm-256color")], false, 0),
            (&[], &[("TERM", "dumb")], true, 0),
            (&[], &[("TERM", "dumb"), ("FORCE_COLOR", "1")], false, 1),
            (&[], &[("FORCE_COLOR", "")], false, 1),
            (&[], &[("FORCE_COLOR", "0")], true, 0),
            (&[], &[("FORCE_COLOR", "false")], true, 0),
            (&[], &[("FORCE_COLOR", "true")], false, 1),
            (&[], &[("FORCE_COLOR", "2")], false, 2),
            (&[], &[("FORCE_COLOR", "7")], false, 3),
            (&[], &[("FORCE_COLOR", "abc")], false, 0),
            (&[], &[("FORCE_COLOR", "abc"), ("TERM", "xterm")], false, 1),
            (&[], &[("FORCE_COLOR", "-1")], false, -1),
            (&[], &[("FORCE_COLOR", "-1"), ("TERM", "xterm")], false, 1),
            (&[], &[("FORCE_COLOR", " 3x")], false, 3),
            (&[], &[("FORCE_COLOR", "-0")], true, 0),
            (&["--color"], &[], false, 1),
            (&["--colors"], &[], false, 1),
            (&["--color=true"], &[], false, 1),
            (&["--color=always"], &[], false, 1),
            (&["--no-color"], &[("TERM", "xterm")], true, 0),
            (&["--no-colors"], &[("TERM", "xterm")], true, 0),
            (&["--color=false"], &[("TERM", "xterm")], true, 0),
            (&["--color=never"], &[("TERM", "xterm")], true, 0),
            (&["--", "--color"], &[], false, 0),
            (&["--", "--no-color"], &[("TERM", "xterm")], true, 1),
            (&["--color", "--no-color"], &[], true, 0),
            (&["--color=256"], &[], false, 2),
            (&["--color=16m"], &[], false, 3),
            (&["--color=full"], &[], false, 3),
            (&["--color=truecolor"], &[], false, 3),
            (&["--no-color", "--color=256"], &[], false, 0),
            (&["--color=256"], &[("FORCE_COLOR", "0")], false, 0),
            (&["--no-color"], &[("FORCE_COLOR", "1")], false, 1),
            (&[], &[("CI", "1")], true, 0),
            (&[], &[("CI", "1"), ("GITHUB_ACTIONS", "true")], true, 1),
            (&[], &[("CI", "1"), ("CI_NAME", "codeship")], true, 1),
            (&[], &[("CI", "1"), ("TRAVIS", "")], true, 1),
            (&[], &[("CI", "1"), ("TERM", "xterm")], true, 0),
            (&[], &[("CI", ""), ("GITLAB_CI", "1")], false, 0),
            (
                &[],
                &[("CI", ""), ("GITLAB_CI", "1"), ("FORCE_COLOR", "2")],
                false,
                1,
            ),
            (&[], &[("TEAMCITY_VERSION", "9.1.2")], true, 1),
            (&[], &[("TEAMCITY_VERSION", "9.0.1")], true, 0),
            (&[], &[("TEAMCITY_VERSION", "9.00.1")], true, 0),
            (&[], &[("TEAMCITY_VERSION", "10.0")], true, 1),
            (&[], &[("TEAMCITY_VERSION", "8.1")], true, 0),
            (&[], &[("TEAMCITY_VERSION", "2017.1.5")], true, 1),
            (&[], &[("TEAMCITY_VERSION", "9.01.0")], true, 1),
            (&[], &[("TEAMCITY_VERSION", "1x.")], true, 0),
            (&[], &[("COLORTERM", "truecolor")], true, 3),
            (&[], &[("COLORTERM", "yes")], true, 1),
            (&[], &[("COLORTERM", "")], true, 1),
            (
                &[],
                &[
                    ("TERM_PROGRAM", "iTerm.app"),
                    ("TERM_PROGRAM_VERSION", "3.4.1"),
                ],
                true,
                3,
            ),
            (
                &[],
                &[
                    ("TERM_PROGRAM", "iTerm.app"),
                    ("TERM_PROGRAM_VERSION", "2.9"),
                ],
                true,
                2,
            ),
            (&[], &[("TERM_PROGRAM", "iTerm.app")], true, 2),
            (&[], &[("TERM_PROGRAM", "Apple_Terminal")], true, 2),
            (
                &[],
                &[("TERM_PROGRAM", "vscode"), ("TERM", "xterm-256color")],
                true,
                2,
            ),
            (&[], &[("TERM_PROGRAM", "vscode")], true, 0),
            (&[], &[("TERM", "screen")], true, 1),
            (&[], &[("TERM", "XTERM")], true, 1),
            (&[], &[("TERM", "rxvt-unicode")], true, 1),
            (&[], &[("TERM", "Eterm-color")], true, 1),
            (&[], &[("TERM", "cygwin")], true, 1),
            (&[], &[("TERM", "linux")], true, 1),
            (&[], &[("TERM", "vt100")], true, 1),
            (&[], &[("TERM", "vt220")], true, 1),
            (&[], &[("TERM", "konsole-256")], true, 2),
            (&[], &[("TERM", "konsole-256COLOR")], true, 2),
            (&[], &[("TERM", "ansi")], true, 1),
            (&[], &[("TERM", "foo")], true, 0),
            (&[], &[("TERM", "foo"), ("FORCE_COLOR", "2")], true, 2),
            (&[], &[("TERM", "foo"), ("FORCE_COLOR", "2")], false, 2),
        ];
        for (words, pairs, is_tty, level) in cases {
            let env = EnvSource::from_pairs(pairs.iter().copied());
            assert_eq!(
                supports_color_level(&argv(words), &env, *is_tty),
                *level,
                "{words:?} {pairs:?} tty={is_tty}"
            );
        }
    }

    #[test]
    fn colour_is_off_for_no_color_anywhere_and_on_only_above_level_zero() {
        let xterm = EnvSource::from_pairs([("TERM", "xterm")]);
        assert!(color_enabled(&argv(&["version"]), &xterm, true));
        // Not a terminal, a dumb one, or a level below 1.
        assert!(!color_enabled(&argv(&["version"]), &xterm, false));
        let dumb = EnvSource::from_pairs([("TERM", "dumb")]);
        assert!(!color_enabled(&argv(&["version"]), &dumb, true));
        let negative = EnvSource::from_pairs([("FORCE_COLOR", "-1")]);
        assert!(!color_enabled(&argv(&["version"]), &negative, false));
        // FORCE_COLOR paints a pipe, and --color=256 too.
        let forced = EnvSource::from_pairs([("FORCE_COLOR", "1")]);
        assert!(color_enabled(&argv(&["version"]), &forced, false));
        assert!(color_enabled(
            &argv(&["--color=256", "version"]),
            &EnvSource::new(),
            false
        ));
        // NO_COLOR, even empty, and --no-color, even after `--`, win over all of it.
        let no_color = EnvSource::from_pairs([("NO_COLOR", ""), ("FORCE_COLOR", "3")]);
        assert!(!color_enabled(&argv(&["version"]), &no_color, true));
        assert!(!color_enabled(
            &argv(&["version", "--", "--no-color"]),
            &forced,
            true
        ));
    }

    #[test]
    fn parse_int_reads_as_javascript_reads() {
        assert_eq!(parse_int("42abc"), Some(42));
        assert_eq!(parse_int("\u{a0}+7"), Some(7));
        assert_eq!(parse_int("-12"), Some(-12));
        assert_eq!(parse_int("99999999999999999999999"), Some(1000));
        assert_eq!(parse_int("x1"), None);
        assert_eq!(parse_int("-"), None);
    }
}
