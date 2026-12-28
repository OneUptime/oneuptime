//! Node's `AppleCrashReportLinearTime.test.ts`: the readers that stand for the patterns Node's
//! `AppleCrashReport.ts` once read a report's lines with give the patterns' answers, on many
//! thousands of drawn lines, and read a line as long as a report in time in line with its
//! length.
//!
//! The patterns are kept here as the reference, written with JavaScript's `\s`, `\S`, `.` and
//! `\d`, and read by a backtracking engine, as JavaScript read them. A frame line is held to the
//! whole of Node's `readAppleFrameLine` as it read the line with them.

use super::*;
use crate::apple_symbols::normalize_apple_debug_id;
use fancy_regex::Regex;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What JavaScript's `\s` matches, as the inside of a character class.
const JS_SPACE: &str =
    "\t\n\u{b}\u{c}\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

/// A JavaScript pattern, read as JavaScript reads its `\s`, `\S`, `.` and `\d`.
fn js(pattern: &str) -> Result<Regex, Box<fancy_regex::Error>> {
    let pattern = pattern
        .replace('.', "[^\n\r\u{2028}\u{2029}]")
        .replace("\\s", &format!("[{JS_SPACE}]"))
        .replace("\\S", &format!("[^{JS_SPACE}]"))
        .replace("\\d", "[0-9]");
    Regex::new(&pattern).map_err(Box::new)
}

/// The patterns Node read a report's lines with.
struct Patterns {
    kscrash_image: Regex,
    drawn_image: Regex,
    side_by_side: Regex,
    frame_start: Regex,
    address_token: Regex,
    load_plus_offset: Regex,
    symbol_plus_offset: Regex,
    name_and_offset: Regex,
}

fn patterns() -> Result<Patterns, Box<fancy_regex::Error>> {
    Ok(Patterns {
        kscrash_image: js(
            r"^0x([0-9a-fA-F]{1,16})\s+-\s+0x([0-9a-fA-F]{1,16})\s+(.+?)\s+(\S+)\s+<([0-9a-fA-F-]{32,36})>\s*(.*)$",
        )?,
        drawn_image: js(r"^(.+?)\s+<([0-9a-fA-F-]{32,36})>$")?,
        side_by_side: js(r"^(.*?)\s+\((.+) \+ (\d{1,20})\)$")?,
        frame_start: js(r"^(\d{1,5})\s+(\S.*)$")?,
        address_token: js(r"\s0x([0-9a-fA-F]{1,16})(?=\s|$)")?,
        load_plus_offset: js(r"^0x([0-9a-fA-F]{1,16}) \+ (\d{1,20})$")?,
        symbol_plus_offset: js(r"^(.+) \+ (\d{1,20})$")?,
        name_and_offset: js(r"^(.*\S) \+ (\d{1,20})$")?,
    })
}

/// A match's groups, an unmatched one empty, as `match()` gives them.
fn groups_of(regex: &Regex, text: &str) -> Result<Option<Vec<String>>, Box<fancy_regex::Error>> {
    Ok(regex.captures(text).map_err(Box::new)?.map(|found| {
        (0..found.len())
            .map(|at| {
                found
                    .get(at)
                    .map_or_else(String::new, |group| group.as_str().to_string())
            })
            .collect()
    }))
}

fn group(groups: &[String], at: usize) -> &str {
    groups.get(at).map_or("", String::as_str)
}

/// An image line, as Node's module read it with the patterns (`imageAsThePatternsReadIt`).
fn image_as_the_patterns_read_it(
    patterns: &Patterns,
    line: &str,
) -> Result<Option<AppleBinaryImage>, Box<fancy_regex::Error>> {
    let trimmed = js_trim(line);
    if let Some(found) = groups_of(&patterns.kscrash_image, trimmed)? {
        let path = js_trim(group(&found, 6));
        return Ok(Some(AppleBinaryImage {
            name: js_trim(group(&found, 3)).to_string(),
            debug_id: normalize_apple_debug_id(group(&found, 5)),
            load_address: read_hex(group(&found, 1)),
            path: (!path.is_empty()).then(|| path.to_string()),
            architecture: Some(group(&found, 4).to_string()),
        }));
    }
    Ok(
        groups_of(&patterns.drawn_image, trimmed)?.map(|found| AppleBinaryImage {
            name: js_trim(group(&found, 1)).to_string(),
            debug_id: normalize_apple_debug_id(group(&found, 2)),
            load_address: None,
            path: None,
            architecture: None,
        }),
    )
}

/// A position's symbol written beside it, as the pattern read it: before, symbol, offset.
fn side_by_side_as_the_pattern_read_it(
    patterns: &Patterns,
    text: &str,
) -> Result<Option<(String, String, String)>, Box<fancy_regex::Error>> {
    Ok(groups_of(&patterns.side_by_side, text)?.map(|found| {
        (
            group(&found, 1).to_string(),
            group(&found, 2).to_string(),
            group(&found, 3).to_string(),
        )
    }))
}

fn side_by_side_as_read(text: &str) -> Option<(String, String, String)> {
    let chars: Vec<char> = text.chars().collect();
    read_side_by_side_symbol(&chars).map(|found| (found.before, found.symbol, found.offset))
}

/// A frame line, as Node's `readAppleFrameLine` read it with the patterns, its binary's name
/// read twice over as Node read it: trimmed again on each side of each white space.
fn frame_as_the_patterns_read_it(
    patterns: &Patterns,
    line: &str,
    line_index: usize,
) -> Result<Option<AppleCrashFrame>, Box<fancy_regex::Error>> {
    let Some(start) = groups_of(&patterns.frame_start, js_trim(line))? else {
        return Ok(None);
    };
    let Some(index) = read_decimal(group(&start, 1)) else {
        return Ok(None);
    };
    let mut rest = group(&start, 2).to_string();
    let mut symbol = None;
    let mut symbol_offset = None;
    let side_by_side = side_by_side_as_the_pattern_read_it(patterns, &rest)?;
    let mut frame = AppleCrashFrame {
        index,
        binary_name: String::new(),
        offset: None,
        address: None,
        load_address: None,
        symbol: None,
        symbol_offset: None,
        line_index,
    };

    let spaced = format!(" {rest}");
    let address_match = patterns
        .address_token
        .captures(&spaced)
        .map_err(Box::new)?
        .and_then(|found| Some((found.get(0)?, found.get(1)?.as_str().to_string())));
    if let Some((whole, digits)) = address_match {
        let binary_name = js_trim(&spaced[..whole.start()]).to_string();
        let address = read_hex(&digits);
        let mut position = js_trim(&spaced[whole.end()..]).to_string();
        let Some(address) = address.filter(|_| !binary_name.is_empty()) else {
            return Ok(None);
        };
        if let Some((before, named, offset)) =
            side_by_side_as_the_pattern_read_it(patterns, &position)?
        {
            position = js_trim(&before).to_string();
            symbol = read_symbol(&named);
            symbol_offset = symbol.as_ref().and_then(|_| read_decimal(&offset));
        }
        frame.binary_name = binary_name;
        frame.address = Some(address);
        if let Some(found) = groups_of(&patterns.load_plus_offset, &position)? {
            frame.load_address = read_hex(group(&found, 1));
            frame.offset = read_decimal(group(&found, 2));
        } else {
            let Some(found) = groups_of(&patterns.symbol_plus_offset, &position)? else {
                return Ok(None);
            };
            symbol = read_symbol(group(&found, 1));
            symbol_offset = symbol.as_ref().and_then(|_| read_decimal(group(&found, 2)));
        }
        frame.symbol = symbol;
        frame.symbol_offset = symbol_offset;
        return Ok(Some(frame));
    }

    if let Some((before, named, offset)) = side_by_side {
        rest = js_trim(&before).to_string();
        symbol = read_symbol(&named);
        symbol_offset = symbol.as_ref().and_then(|_| read_decimal(&offset));
    }
    let Some(found) = groups_of(&patterns.name_and_offset, &rest)? else {
        return Ok(None);
    };
    let Some(offset) = read_decimal(group(&found, 2)) else {
        return Ok(None);
    };
    let doubled: Vec<char> = group(&found, 1).chars().collect();
    for index in 1..doubled.len() {
        if !is_ws(doubled[index]) {
            continue;
        }
        let left = js_trim(&string_of(&doubled[..index])).to_string();
        let right = js_trim(&string_of(&doubled[index..])).to_string();
        if !left.is_empty() && left == right {
            frame.binary_name = left;
            frame.offset = Some(offset);
            frame.symbol = symbol;
            frame.symbol_offset = symbol_offset;
            return Ok(Some(frame));
        }
    }
    Ok(None)
}

/// `count` texts of up to `longest` pieces of the alphabet, the same on every run (Node's
/// `generatedTexts`): a text's length first, then each of its pieces.
fn generated_texts(count: usize, seed: u64, alphabet: &[&str], longest: usize) -> Vec<String> {
    let mut random = StdRng::seed_from_u64(seed);
    (0..count)
        .map(|_| {
            let length = random.gen_range(0..=longest);
            (0..length)
                .map(|_| alphabet[random.gen_range(0..alphabet.len())])
                .collect()
        })
        .collect()
}

const UUID: &str = "70B89F27-1634-3580-A695-57CDB41D7743";
const UUID_32: &str = "70b89f2716343580a69557cdb41d7743";
const UUID_37: &str = "70B89F27-1634-3580-A695-57CDB41D77430";
const LINE_SEPARATOR: &str = "\u{2028}";

fn image_pieces() -> Vec<String> {
    [
        " ",
        "  ",
        "\t",
        "\u{a0}",
        LINE_SEPARATOR,
        "\r",
        "MyApp",
        "My",
        "App",
        "arm64",
        "x86_64",
        "<",
        ">",
        "-",
        "0x1",
        "0x102a20000",
        "/private/var/containers/Bundle/Application/X/MyApp.app/MyApp",
        "(",
        "+",
    ]
    .iter()
    .map(|piece| (*piece).to_string())
    .chain([
        format!("<{UUID}>"),
        format!("<{UUID_32}>"),
        format!("<{UUID_37}>"),
        format!("<{UUID}"),
        format!("{UUID}>"),
        // A binary's architecture and UUID, as KSCrash writes them after its name.
        format!(" arm64  <{UUID}> "),
        format!("\tarm64\t<{UUID_32}>"),
        format!(" arm64 <{UUID}>{LINE_SEPARATOR}"),
        format!("MyApp arm64 <{UUID}>"),
    ])
    .collect()
}

/// How a drawn line starts: KSCrash's addresses, written well or not, or nothing.
const IMAGE_PREFIXES: &[&str] = &[
    "",
    "0x1 - 0x2 ",
    "0x102a20000 - 0x102b0ffff ",
    "0x1\t- 0x2\t",
    "0x1 - 0x2\u{2028}  ",
    "0x12345678901234567 - 0x2 ",
    "0x1 -0x2 ",
];

const SIDE_BY_SIDE_PIECES: &[&str] = &[
    " ",
    "\t",
    LINE_SEPARATOR,
    "\r",
    "(",
    ")",
    "main",
    " + ",
    "52",
    "123456789012345678901",
    "0x102a20000",
    "+",
    "x",
    "(main + 52)",
    " (main + 52)",
    "\u{2028}(",
    "-[UIApplication sendEvent:]",
];

const SIDE_BY_SIDE_ENDINGS: &[&str] = &[
    "",
    " + 52)",
    " (main + 52)",
    " (x + 123456789012345678901)",
    " (a\u{2028}b + 7)",
];

/// The pieces frame lines are drawn from: what KSCrash and MetricKit write, and what breaks it.
const FRAME_PIECES: &[&str] = &[
    " ",
    "  ",
    "\t",
    LINE_SEPARATOR,
    "\r",
    "MyApp",
    "My App",
    "UIKitCore",
    "0x0000000102a4c5d8",
    "0x102a20000",
    "0x12345678901234567",
    "0x",
    " + ",
    "+",
    "181720",
    "52",
    "123456789012345678901",
    "(",
    ")",
    "(main + 52)",
    " (main + 52)",
    "(null)",
    "<redacted>",
    "-[UIApplication sendEvent:]",
    "MyApp + 6948",
    "x",
];

/// The slots of a frame line: what KSCrash and MetricKit write in each, and what breaks it.
struct Slot {
    written: &'static [&'static str],
    broken: &'static [&'static str],
}

const FRAME_NUMBER: Slot = Slot {
    written: &["0", "12", "99999"],
    broken: &["123456", "", "x"],
};
const FRAME_GAP: Slot = Slot {
    written: &["   ", " ", "\t", "  \t"],
    broken: &["", LINE_SEPARATOR, "\r"],
};
const FRAME_BINARY: Slot = Slot {
    written: &[
        "MyApp",
        "My App",
        "UIKitCore",
        "libsystem_kernel.dylib",
        "(null)",
        "0x1",
    ],
    broken: &[""],
};
const FRAME_ADDRESS: Slot = Slot {
    written: &["0x0000000102a4c5d8", "0x102a4c5d8"],
    broken: &["0x12345678901234567", "0x", "0xZZ", ""],
};
const FRAME_POSITION: Slot = Slot {
    written: &[
        "0x102a20000 + 181720",
        "main + 52",
        "-[UIApplication sendEvent:] + 120",
        "$s5MyApp4CartV3addyyAA4ItemVF + 8",
        "(null) + 4",
        "<redacted> + 8",
        "MyApp + 6948",
        "UIKitCore + 1",
        "My App + 2",
        "x + 1 + 2",
    ],
    broken: &[
        "0x102a20000 +181720",
        "0x102a20000 + 123456789012345678901",
        "",
    ],
};
/// What follows a binary's name the second time, in a frame drawn with no address.
const FRAME_OFFSET: Slot = Slot {
    written: &[" + 6948", " + 0"],
    broken: &[" +6948", " + 123456789012345678901", ""],
};
const FRAME_SYMBOL: Slot = Slot {
    written: &[
        "",
        " (main + 52)",
        " ((null) + 2)",
        " (<redacted> + 2)",
        "\t(-[A b] + 3)",
    ],
    broken: &[
        " (a\u{2028}b + 7)",
        "(main + 52)",
        " (main + 52",
        " (x + 123456789012345678901)",
    ],
};

/// What a slot holds, at random: what is written there most of the time, else what breaks it.
fn fill(random: &mut StdRng, slot: &Slot) -> &'static str {
    let pieces = if random.gen_range(0..100) < 85 {
        slot.written
    } else {
        slot.broken
    };
    pick(random, pieces)
}

/// `count` frame lines, the same on every run: each a frame by its address, or one drawn with
/// none and its binary named twice over (once in five another binary the second time), and one
/// line in three with a piece of `FRAME_PIECES` put in anywhere.
fn drawn_frame_lines(count: usize, seed: u64) -> Vec<String> {
    let mut random = StdRng::seed_from_u64(seed);
    let mut lines = Vec::with_capacity(count);
    for at in 0..count {
        let number = fill(&mut random, &FRAME_NUMBER);
        let gap = fill(&mut random, &FRAME_GAP);
        let binary = fill(&mut random, &FRAME_BINARY);
        let mut line = if at % 2 == 0 {
            let before_address = fill(&mut random, &FRAME_GAP);
            let address = fill(&mut random, &FRAME_ADDRESS);
            let before_position = fill(&mut random, &FRAME_GAP);
            let position = fill(&mut random, &FRAME_POSITION);
            let symbol = fill(&mut random, &FRAME_SYMBOL);
            format!(
                "{number}{gap}{binary}{before_address}{address}{before_position}{position}{symbol}"
            )
        } else {
            let between = fill(&mut random, &FRAME_GAP);
            let again = if at % 5 == 1 {
                fill(&mut random, &FRAME_BINARY)
            } else {
                binary
            };
            let offset = fill(&mut random, &FRAME_OFFSET);
            let symbol = fill(&mut random, &FRAME_SYMBOL);
            format!("{number}{gap}{binary}{between}{again}{offset}{symbol}")
        };
        if at % 3 == 1 {
            let piece = pick(&mut random, FRAME_PIECES);
            let boundaries: Vec<usize> = line
                .char_indices()
                .map(|(index, _)| index)
                .chain([line.len()])
                .collect();
            let index = boundaries[random.gen_range(0..boundaries.len())];
            line.insert_str(index, piece);
        }
        lines.push(line);
    }
    lines
}

/// One of a slot's pieces, at random.
fn pick(random: &mut StdRng, pieces: &[&'static str]) -> &'static str {
    pieces[random.gen_range(0..pieces.len())]
}

#[test]
fn an_image_line_is_read_as_the_patterns_read_it_on_a_hundred_thousand_drawn_lines() -> TestResult {
    let patterns = patterns()?;
    let pieces = image_pieces();
    let pieces: Vec<&str> = pieces.iter().map(String::as_str).collect();
    let mut differences: Vec<String> = Vec::new();
    let (mut kscrash, mut drawn) = (0, 0);
    for (index, prefix) in IMAGE_PREFIXES.iter().enumerate() {
        for text in generated_texts(15_000, 9922 + index as u64, &pieces, 9) {
            let line = format!("{prefix}{text}");
            let expected = image_as_the_patterns_read_it(&patterns, &line)?;
            match &expected {
                Some(image) if image.architecture.is_some() => kscrash += 1,
                Some(_) => drawn += 1,
                None => {}
            }
            if read_apple_image_line(&line) != expected {
                differences.push(format!("{line:?}"));
            }
        }
    }
    assert_eq!(
        differences.iter().take(20).collect::<Vec<_>>(),
        Vec::<&String>::new()
    );
    // Both kinds are among them, many times over.
    assert!(kscrash > 3000, "{kscrash}");
    assert!(drawn > 3000, "{drawn}");
    Ok(())
}

#[test]
fn what_the_image_patterns_refused_the_readers_refuse() -> TestResult {
    let patterns = patterns()?;
    for line in [
        // A UUID of 37 characters, or with no closing bracket.
        format!("MyApp <{UUID_37}>"),
        format!("0x1 - 0x2 MyApp arm64 <{UUID}"),
        // A line separator in the path, or in the name.
        format!("0x1 - 0x2 MyApp arm64 <{UUID}> /a{LINE_SEPARATOR}b"),
        format!("My{LINE_SEPARATOR}App <{UUID}>"),
        // No white space before the UUID.
        format!("MyApp<{UUID}>"),
        String::new(),
    ] {
        assert_eq!(
            read_apple_image_line(&line),
            image_as_the_patterns_read_it(&patterns, &line)?,
            "{line:?}"
        );
        assert_eq!(read_apple_image_line(&line), None, "{line:?}");
    }
    // An address of seventeen digits is no KSCrash line: it is read as drawn, with no load
    // address.
    let too_long = format!("0x12345678901234567 - 0x2 MyApp arm64 <{UUID}>");
    assert_eq!(
        read_apple_image_line(&too_long),
        image_as_the_patterns_read_it(&patterns, &too_long)?
    );
    assert_eq!(
        read_apple_image_line(&too_long).map(|image| image.name),
        Some("0x12345678901234567 - 0x2 MyApp arm64".to_string())
    );
    // A KSCrash line with no name keeps the empty name the pattern gave it.
    let no_name = format!("0x1 - 0x2   arm64 <{UUID}> /usr/lib/dyld");
    assert_eq!(
        read_apple_image_line(&no_name),
        image_as_the_patterns_read_it(&patterns, &no_name)?
    );
    assert_eq!(
        read_apple_image_line(&no_name).map(|image| (image.name, image.architecture)),
        Some((String::new(), Some("arm64".to_string())))
    );
    Ok(())
}

#[test]
fn a_symbol_beside_its_position_is_read_as_the_pattern_read_it_on_a_hundred_thousand_drawn_positions(
) -> TestResult {
    let patterns = patterns()?;
    let mut differences: Vec<String> = Vec::new();
    let mut read = 0;
    for (index, ending) in SIDE_BY_SIDE_ENDINGS.iter().enumerate() {
        for text in generated_texts(20_000, 9923 + index as u64, SIDE_BY_SIDE_PIECES, 9) {
            let position = format!("{text}{ending}");
            let expected = side_by_side_as_the_pattern_read_it(&patterns, &position)?;
            if expected.is_some() {
                read += 1;
            }
            if side_by_side_as_read(&position) != expected {
                differences.push(format!("{position:?}"));
            }
        }
    }
    assert_eq!(
        differences.iter().take(20).collect::<Vec<_>>(),
        Vec::<&String>::new()
    );
    assert!(read > 20_000, "{read}");
    // The first "(" white space leads to opens the symbol.
    assert_eq!(
        side_by_side_as_read("a (b (c + 1)"),
        Some(("a".to_string(), "b (c".to_string(), "1".to_string()))
    );
    assert_eq!(side_by_side_as_read("0x102a20000 + 181720"), None);
    assert_eq!(
        side_by_side_as_read("x (main + 123456789012345678901)"),
        None
    );
    Ok(())
}

#[test]
fn a_frame_line_is_read_as_the_patterns_read_it_on_sixty_thousand_drawn_lines() -> TestResult {
    let patterns = patterns()?;
    let mut differences: Vec<String> = Vec::new();
    let (mut frames, mut with_address, mut with_symbol) = (0, 0, 0);
    for seed in 0..3 {
        for line in drawn_frame_lines(20_000, 9924 + seed) {
            let expected = frame_as_the_patterns_read_it(&patterns, &line, 5)?;
            if let Some(frame) = &expected {
                frames += 1;
                if frame.address.is_some() {
                    with_address += 1;
                }
                if frame.symbol.is_some() {
                    with_symbol += 1;
                }
            }
            if read_apple_frame_line(&line, 5) != expected {
                differences.push(format!("{line:?}"));
            }
        }
    }
    assert_eq!(
        differences.iter().take(20).collect::<Vec<_>>(),
        Vec::<&String>::new()
    );
    // Frames of every kind are among them, many times over: by address, by name twice over,
    // with a symbol.
    assert!(
        with_address > 3000 && frames - with_address > 3000 && with_symbol > 3000,
        "{frames} {with_address} {with_symbol}"
    );
    Ok(())
}

const LENGTH: usize = 400_000;

fn repeat(unit: &str, length: usize) -> String {
    unit.repeat(length.div_ceil(unit.chars().count()))
        .chars()
        .take(length)
        .collect()
}

/// How long the work takes: the fastest of up to three attempts, as Node's `fastestRun` counted
/// it.
fn time_of(run: impl Fn()) -> Duration {
    let mut fastest = Duration::MAX;
    for _ in 0..3 {
        let started = Instant::now();
        run();
        fastest = fastest.min(started.elapsed());
        if fastest < LIMIT {
            break;
        }
    }
    fastest
}

const LIMIT: Duration = Duration::from_secs(2);

fn slow_image_lines() -> Vec<String> {
    vec![
        // Two long runs of white space and no UUID after them.
        format!(
            "0x1 - 0x2 a{}b{}c",
            repeat(" ", LENGTH / 2),
            repeat(" ", LENGTH / 2)
        ),
        // A long run of white space before a line separator after the UUID.
        format!(
            "0x1 - 0x2 MyApp arm64 <{UUID}>{}y{LINE_SEPARATOR}x",
            repeat("\t", LENGTH)
        ),
        // A UUID after every word, and a line separator at the end.
        format!(
            "0x1 - 0x2 {}{LINE_SEPARATOR}x",
            repeat(&format!("a <{UUID}> "), LENGTH)
        ),
        // A drawn line with two long runs and no UUID.
        format!("a{}b{}c>", repeat(" ", LENGTH / 2), repeat(" ", LENGTH / 2)),
        // A run of UUID characters.
        format!("a <{}>", repeat("a", LENGTH)),
    ]
}

fn slow_positions() -> Vec<String> {
    vec![
        // Two long runs of white space and no symbol.
        format!("a{}b{}c", repeat(" ", LENGTH / 2), repeat(" ", LENGTH / 2)),
        // A long run of white space before every word, and an offset at the end.
        format!("{} + 1)", repeat("a ", LENGTH)),
        // An opening parenthesis after every space, and a line separator in the symbol.
        format!("{}{LINE_SEPARATOR} + 1)", repeat(" (x", LENGTH)),
        // A line separator before them all.
        format!("{LINE_SEPARATOR}x{} + 1)", repeat(" (x", LENGTH)),
    ]
}

#[test]
fn a_long_line_is_read_quickly() {
    for line in slow_image_lines() {
        assert!(
            time_of(|| {
                let _ = read_apple_image_line(&line);
            }) < LIMIT
        );
        // A whole report with the line among its images: read, its frames all the same.
        let report = [
            "Thread 0 Crashed:",
            "0   MyApp\t0x0000000102a4c5d8 0x102a20000 + 181720",
            "",
            "Binary Images:",
            &line,
        ]
        .join("\n");
        assert!(
            time_of(|| {
                let _ = parse_apple_crash_report(&report);
            }) < LIMIT
        );
        assert_eq!(
            parse_apple_crash_report(&report)
                .and_then(|parsed| parsed.threads.first().map(|thread| thread.frames.len())),
            Some(1)
        );
    }
    for position in slow_positions() {
        assert!(
            time_of(|| {
                let _ = side_by_side_as_read(&position);
            }) < LIMIT
        );
        assert!(
            time_of(|| {
                let _ = read_apple_frame_line(&format!("0   MyApp   {position}"), 0);
            }) < LIMIT
        );
    }
}

#[test]
fn a_binary_named_twice_over_a_long_run_apart_is_read_quickly() {
    // Two long names that differ at their ends, a long run of white space between them: the
    // run splits the line the same way at each of its characters, and is asked once.
    let third = LENGTH / 3;
    let different = format!(
        "0   {}{}{}y + 1",
        repeat("x", third),
        repeat(" ", third),
        repeat("x", third - 1)
    );
    assert!(
        time_of(|| {
            let _ = read_apple_frame_line(&different, 0);
        }) < LIMIT
    );
    assert_eq!(read_apple_frame_line(&different, 0), None);
    // The same name twice over is read whole.
    let same = format!(
        "0   {}{}{} + 7",
        repeat("x", third),
        repeat(" ", third),
        repeat("x", third)
    );
    assert!(
        time_of(|| {
            let _ = read_apple_frame_line(&same, 0);
        }) < LIMIT
    );
    assert_eq!(
        read_apple_frame_line(&same, 0).map(|frame| (frame.binary_name.len(), frame.offset)),
        Some((third, Some(7)))
    );
}
