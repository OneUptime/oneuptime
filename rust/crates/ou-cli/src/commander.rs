//! The command line as commander 12.1 reads it for the Node CLI (`packages/CLI`), and the
//! words it refuses one with: `error: unknown option '--lmit'` and a guess at what was meant,
//! `error: missing required argument 'id'`, `error: option '--query <json>' argument missing`,
//! `error: required option '--group-by <fields>' not specified`. Each is printed as it is, on
//! standard error, and exits 1.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// What an option takes after its flag (`<value>`, `[value]`, `<values...>`, or nothing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takes {
    Nothing,
    Value,
    OptionalValue,
    Values,
}

/// An option, as commander's `new Option(flags)` reads its flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionSpec {
    /// The flags as written: `-o, --output <format>`.
    pub flags: String,
    short: Option<String>,
    long: Option<String>,
    takes: Takes,
    mandatory: bool,
    choices: Vec<String>,
    conflicts: Vec<String>,
}

impl OptionSpec {
    /// `-o, --output <format>`, `--all`, `--compose [folder]`, `--attribute <key=value...>`.
    pub fn new(flags: &str) -> Self {
        // `splitOptionFlags`: a short flag first when a second part follows that is no value.
        let mut parts = flags
            .split([' ', '|', ','])
            .filter(|part| !part.is_empty())
            .peekable();
        let first = parts.next().map(str::to_string);
        let (short, long) = match (first, parts.peek()) {
            (Some(first), Some(next)) if !next.starts_with(['[', '<']) => {
                (Some(first), parts.next().map(str::to_string))
            }
            (Some(first), _) if first.len() == 2 && !first.starts_with("--") => (Some(first), None),
            (first, _) => (None, first),
        };
        let variadic = flags.ends_with("...>") || flags.ends_with("...]");
        let takes = match (flags.contains('<'), flags.contains('['), variadic) {
            (true, _, true) => Takes::Values,
            (true, _, false) => Takes::Value,
            (false, true, _) => Takes::OptionalValue,
            (false, false, _) => Takes::Nothing,
        };
        Self {
            flags: flags.to_string(),
            short,
            long,
            takes,
            mandatory: false,
            choices: Vec::new(),
            conflicts: Vec::new(),
        }
    }

    /// An option a command must be given (`requiredOption`).
    pub fn mandatory(mut self) -> Self {
        self.mandatory = true;
        self
    }

    /// The values the option takes (`.choices([...])`).
    pub fn choices(mut self, choices: &[&str]) -> Self {
        self.choices = choices.iter().map(|choice| choice.to_string()).collect();
        self
    }

    /// The options, by long flag, it may not be given with (`.conflicts([...])`).
    pub fn conflicts(mut self, flags: &[&str]) -> Self {
        self.conflicts = flags.iter().map(|flag| flag.to_string()).collect();
        self
    }

    fn is(&self, arg: &str) -> bool {
        self.short.as_deref() == Some(arg) || self.long.as_deref() == Some(arg)
    }

    /// The flag its value is read by: the long one, or the short one alone.
    fn key(&self) -> &str {
        self.long
            .as_deref()
            .or(self.short.as_deref())
            .unwrap_or_default()
    }
}

/// A command's argument: `<id>`, `[name]`, `<paths...>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgSpec {
    name: String,
    required: bool,
    variadic: bool,
}

impl ArgSpec {
    pub fn new(spec: &str) -> Self {
        let inner = spec.trim_matches(['<', '>', '[', ']']);
        Self {
            name: inner.trim_end_matches("...").to_string(),
            required: spec.starts_with('<'),
            variadic: inner.ends_with("..."),
        }
    }

    /// Whether it takes every operand left (`<paths...>`).
    pub fn variadic(&self) -> bool {
        self.variadic
    }
}

/// A command that runs (one without subcommands): its options and arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandSpec {
    pub options: Vec<OptionSpec>,
    pub args: Vec<ArgSpec>,
}

impl CommandSpec {
    pub fn new(args: &[&str], options: &[&str]) -> Self {
        Self {
            options: options.iter().map(|flags| OptionSpec::new(flags)).collect(),
            args: args.iter().map(|spec| ArgSpec::new(spec)).collect(),
        }
    }

    pub fn with(mut self, option: OptionSpec) -> Self {
        self.options.push(option);
        self
    }

    /// The long flags commander offers as guesses: the options', and `--help`.
    pub fn long_flags(&self) -> Vec<String> {
        self.options
            .iter()
            .filter_map(|option| option.long.clone())
            .chain(["--help".to_string()])
            .collect()
    }
}

/// `maybeOption`: what commander reads as an option, `-` alone aside.
pub fn is_option_like(arg: &str) -> bool {
    arg.len() > 1 && arg.starts_with('-')
}

/// Whether `arg` asks for help, which commander answers before any other check.
pub fn is_help_flag(arg: &str) -> bool {
    arg == "-h" || arg == "--help"
}

/// What an option was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    /// The flag alone: a flag (`--force`), or an option that may go without its value
    /// (`--is-private [true|false]`) given without it.
    Flag,
    /// The value last given (`--limit 5 --limit 7` is 7).
    Text(String),
    /// Each value of an option that takes several, in order (`--account a b --account c`).
    Texts(Vec<String>),
}

/// What commander read for a command that runs: its operands, which may be more than its
/// arguments (commander lets the rest by), and each option given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    pub operands: Vec<String>,
    given: BTreeMap<String, Given>,
}

impl Parsed {
    /// What the option of this flag (its long one, or its short one alone) was given.
    pub fn given(&self, flag: &str) -> Option<&Given> {
        self.given.get(flag)
    }

    /// Whether the option of this flag was given.
    pub fn has(&self, flag: &str) -> bool {
        self.given.contains_key(flag)
    }

    /// The value the option of this flag was last given.
    pub fn text(&self, flag: &str) -> Option<&str> {
        match self.given.get(flag) {
            Some(Given::Text(value)) => Some(value),
            _ => None,
        }
    }

    /// The values given to the option of this flag, which takes several.
    pub fn texts(&self, flag: &str) -> &[String] {
        match self.given.get(flag) {
            Some(Given::Texts(values)) => values,
            _ => &[],
        }
    }
}

/// The command line, the root program's options taken out, as commander's root
/// `parseOptions` leaves it: the operands, up to the first option it does not know (or all
/// after a `--`), and the rest, from that option on, for the commands below to read.
pub fn split_operands(rest: &[String]) -> (Vec<String>, Vec<String>) {
    let mut operands = Vec::new();
    for (index, word) in rest.iter().enumerate() {
        if word == "--" {
            operands.extend(rest[index + 1..].iter().cloned());
            return (operands, Vec::new());
        }
        if is_option_like(word) {
            return (operands, rest[index..].to_vec());
        }
        operands.push(word.clone());
    }
    (operands, Vec::new())
}

/// Where a command of subcommands sends a command line, as commander's `_parseCommand`
/// runs one that has no options or action of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupReading {
    /// To its subcommand named first among the operands: this one of `subcommands`.
    Subcommand(usize),
    /// To its help, asked for (`help`, `-h` or `--help`).
    Help,
    /// To its help on standard error, exit 1: nothing follows the command.
    HelpOnError,
    /// Refused with these words.
    Refused(String),
}

/// Reads what follows a command of subcommands: `operands` and `unknown`, as the command
/// above it left them; `subcommands`, the names it knows; `guesses`, the long flags of it and
/// of the commands above it.
pub fn read_group(
    operands: &[String],
    unknown: &[String],
    subcommands: &[String],
    guesses: &[String],
) -> GroupReading {
    let named = operands
        .first()
        .and_then(|name| subcommands.iter().position(|known| known == name));
    if let Some(index) = named {
        return GroupReading::Subcommand(index);
    }
    match operands.first() {
        Some(name) if name == "help" => GroupReading::Help,
        None if unknown.is_empty() => GroupReading::HelpOnError,
        _ if unknown.iter().any(|arg| is_help_flag(arg)) => GroupReading::Help,
        Some(name) => GroupReading::Refused(unknown_command(
            name,
            &subcommands
                .iter()
                .cloned()
                .chain(["help".to_string()])
                .collect::<Vec<_>>(),
        )),
        None => GroupReading::Refused(unknown_option(&unknown[0], guesses)),
    }
}

/// What reading a command that runs came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// Its help, asked for.
    Help,
    /// Commander refuses the command line with these words.
    Refused(String),
    /// It runs with what was read.
    Runs(Parsed),
}

/// Reads what follows a command that runs, as commander's `parseOptions` and
/// `_parseCommand` do: the options in `unknown`, left to right (an option's missing or
/// refused value refused at once); then a help flag among what is left; then a mandatory
/// option not given; then two options given that conflict; then the first unknown option,
/// with a guess from `guesses` (the long flags of the command and of those above it); then a
/// missing argument.
pub fn read_command(
    operands: &[String],
    unknown: &[String],
    spec: &CommandSpec,
    guesses: &[String],
) -> Reading {
    let mut parsed = Parsed {
        operands: operands.to_vec(),
        given: BTreeMap::new(),
    };
    let mut left: Vec<String> = Vec::new();
    let mut variadic: Option<&OptionSpec> = None;
    let mut args: VecDeque<String> = unknown.iter().cloned().collect();
    let find = |flag: &str| spec.options.iter().find(|option| option.is(flag));
    while let Some(arg) = args.pop_front() {
        if arg == "--" {
            if left.is_empty() {
                parsed.operands.extend(args.drain(..));
            } else {
                left.push(arg);
                left.extend(args.drain(..));
            }
            break;
        }
        // A variadic option's values run up to the next option.
        if let Some(option) = variadic.filter(|_| !is_option_like(&arg)) {
            if let Err(words) = give(&mut parsed, option, Some(arg)) {
                return Reading::Refused(words);
            }
            continue;
        }
        variadic = None;
        let found = if is_option_like(&arg) {
            find(&arg)
        } else {
            None
        };
        if let Some(option) = found {
            let value = match option.takes {
                Takes::Value | Takes::Values => match args.pop_front() {
                    Some(value) => Some(value),
                    None => {
                        return Reading::Refused(format!(
                            "error: option '{}' argument missing",
                            option.flags
                        ))
                    }
                },
                Takes::OptionalValue if args.front().is_some_and(|next| !is_option_like(next)) => {
                    args.pop_front()
                }
                Takes::OptionalValue | Takes::Nothing => None,
            };
            if let Err(words) = give(&mut parsed, option, value) {
                return Reading::Refused(words);
            }
            variadic = (option.takes == Takes::Values).then_some(option);
            continue;
        }
        // `-ojson`, `-yf`: a short flag, then its value or more short flags.
        let mut chars = arg.chars();
        if arg.len() > 2 && chars.next() == Some('-') && chars.next() != Some('-') {
            let short_length = arg.len() - chars.as_str().len();
            if let Some(option) = find(&arg[..short_length]) {
                let joined = arg[short_length..].to_string();
                let value = if option.takes == Takes::Nothing {
                    args.push_front(format!("-{joined}"));
                    None
                } else {
                    Some(joined)
                };
                if let Err(words) = give(&mut parsed, option, value) {
                    return Reading::Refused(words);
                }
                continue;
            }
        }
        // `--limit=5`: a value after `=`, for an option that takes one.
        let inline = arg
            .split_once('=')
            .filter(|(flag, _)| flag.starts_with("--") && flag.len() > 2)
            .and_then(|(flag, value)| Some((find(flag)?, value.to_string())))
            .filter(|(option, _)| option.takes != Takes::Nothing);
        if let Some((option, value)) = inline {
            if let Err(words) = give(&mut parsed, option, Some(value)) {
                return Reading::Refused(words);
            }
            continue;
        }
        if left.is_empty() && !is_option_like(&arg) {
            parsed.operands.push(arg);
        } else {
            left.push(arg);
        }
    }
    if left.iter().any(|arg| is_help_flag(arg)) {
        return Reading::Help;
    }
    if let Some(option) = spec
        .options
        .iter()
        .find(|option| option.mandatory && !parsed.has(option.key()))
    {
        return Reading::Refused(format!(
            "error: required option '{}' not specified",
            option.flags
        ));
    }
    let given: Vec<&OptionSpec> = spec
        .options
        .iter()
        .filter(|option| parsed.has(option.key()))
        .collect();
    for option in &given {
        let conflicting = given.iter().find(|other| {
            other
                .long
                .as_ref()
                .is_some_and(|long| option.conflicts.contains(long))
        });
        if let Some(other) = conflicting {
            return Reading::Refused(format!(
                "error: option '{}' cannot be used with option '{}'",
                option.flags, other.flags
            ));
        }
    }
    if let Some(flag) = left.first() {
        return Reading::Refused(unknown_option(flag, guesses));
    }
    if let Some((_, arg)) = spec
        .args
        .iter()
        .enumerate()
        .find(|(index, arg)| arg.required && parsed.operands.get(*index).is_none())
    {
        return Reading::Refused(format!("error: missing required argument '{}'", arg.name));
    }
    Reading::Runs(parsed)
}

/// Gives `option` its value, as commander's option listener does: a value its choices leave
/// out is refused; a variadic option's values gather; any other value replaces the last.
fn give(parsed: &mut Parsed, option: &OptionSpec, value: Option<String>) -> Result<(), String> {
    let key = option.key().to_string();
    let Some(value) = value else {
        parsed.given.insert(key, Given::Flag);
        return Ok(());
    };
    if !option.choices.is_empty() && !option.choices.contains(&value) {
        return Err(format!(
            "error: option '{}' argument '{value}' is invalid. Allowed choices are {}.",
            option.flags,
            option.choices.join(", ")
        ));
    }
    if option.takes == Takes::Values {
        let mut values = parsed.texts(&key).to_vec();
        values.push(value);
        parsed.given.insert(key, Given::Texts(values));
    } else {
        parsed.given.insert(key, Given::Text(value));
    }
    Ok(())
}

/// `unknownOption`: the flag, and for a long one, a guess among `guesses`.
pub fn unknown_option(flag: &str, guesses: &[String]) -> String {
    let guess = if flag.starts_with("--") {
        suggest_similar(flag, guesses)
    } else {
        String::new()
    };
    format!("error: unknown option '{flag}'{guess}")
}

/// `unknownCommand`: the command, and a guess among `commands`.
pub fn unknown_command(name: &str, commands: &[String]) -> String {
    format!(
        "error: unknown command '{name}'{}",
        suggest_similar(name, commands)
    )
}

/// The most edits a guess may be away (`maxDistance`).
const MAX_DISTANCE: usize = 3;

/// The optimal string alignment distance between `a` and `b`, in UTF-16 code units, as
/// commander's `editDistance` counts it: past `MAX_DISTANCE` apart in length, the longer
/// length.
fn edit_distance(a: &[u16], b: &[u16]) -> usize {
    if a.len().abs_diff(b.len()) > MAX_DISTANCE {
        return a.len().max(b.len());
    }
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for j in 1..=b.len() {
        for i in 1..=a.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[a.len()][b.len()]
}

/// `suggestSimilar`: the candidates fewest edits away (at most three, and more alike than
/// not by 40%), as `\n(Did you mean x?)` or `\n(Did you mean one of x, y?)`; nothing when
/// none is. For an option (`--x`), its dashes are no part of the likeness.
pub fn suggest_similar(word: &str, candidates: &[String]) -> String {
    let searching_options = word.starts_with("--");
    let strip = |text: &str| -> Vec<u16> {
        let units: Vec<u16> = text.encode_utf16().collect();
        if searching_options {
            units.get(2..).unwrap_or_default().to_vec()
        } else {
            units
        }
    };
    let word_units = strip(word);
    let mut seen = BTreeSet::new();
    let mut similar: Vec<Vec<u16>> = Vec::new();
    let mut best = MAX_DISTANCE;
    for candidate in candidates {
        if !seen.insert(candidate.as_str()) {
            continue;
        }
        let units = strip(candidate);
        if units.len() <= 1 {
            continue;
        }
        let distance = edit_distance(&word_units, &units);
        let length = word_units.len().max(units.len());
        // `(length - distance) / length > 0.4`, in whole numbers.
        if (length.saturating_sub(distance)) * 5 <= length * 2 {
            continue;
        }
        if distance < best {
            best = distance;
            similar = vec![units];
        } else if distance == best {
            similar.push(units);
        }
    }
    let mut similar: Vec<String> = similar
        .iter()
        .map(|units| {
            let text = String::from_utf16_lossy(units);
            if searching_options {
                format!("--{text}")
            } else {
                text
            }
        })
        .collect();
    similar.sort();
    match similar.as_slice() {
        [] => String::new(),
        [one] => format!("\n(Did you mean {one}?)"),
        many => format!("\n(Did you mean one of {}?)", many.join(", ")),
    }
}
