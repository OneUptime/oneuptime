//! A workflow's message as lines IRC can carry (`Common/Server/Utils/IRC/IRCMessageText.ts`).
//!
//! IRC has no message of several lines, and no long one: a line is at most 512 bytes with its
//! CRLF, and the network's server puts `:nickname!user@host ` in front before it passes it on. So
//! each line of the message goes out as a message of its own, and a long one in pieces that still
//! fit with all that in front of them. There are at most [`IRC_MAX_LINES`]: a server disconnects a
//! client that sends too much at once.
//!
//! The text can be anything a trigger carried, such as the megabytes of a screenshot on one line.
//! It is read a character at a time, and no further than the lines that can be sent.

/// The most lines one step sends (`IRC_MAX_LINES`).
pub(crate) const IRC_MAX_LINES: usize = 15;

/// A whole line, with its CRLF (RFC 1459, 2.3).
const LINE_MAX_BYTES: usize = 512;

/// What the network's server puts in front of a line, besides the nickname: `:`, `!`, a user name
/// of at most 10 bytes, `@`, a host name of at most 63, and a space.
const SOURCE_MAX_BYTES: usize = 1 + 1 + 10 + 1 + 63 + 1;

/// The least a line holds, whatever nickname the server gives the session.
const LEAST_ROOM: usize = 64;

/// The control characters with a meaning in IRC, which go out as typed: bold, colour, hex colour,
/// reset, monospace, reverse, italic, strikethrough and underline. All others are left out, among
/// them the one that makes a text a request to the reader's client.
const FORMATTING_CODES: [char; 9] = [
    '\u{2}', '\u{3}', '\u{4}', '\u{f}', '\u{11}', '\u{16}', '\u{1d}', '\u{1e}', '\u{1f}',
];

/// A message as it goes out.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PreparedText {
    pub(crate) lines: Vec<String>,
    /// Some of the message did not fit, and the last line says so.
    pub(crate) is_cut_short: bool,
}

/// The most bytes of text that one line to `channel`, sent as `nickname`, brings there whole.
pub(crate) fn room_for_text(nickname: &str, channel: &str) -> usize {
    let command = format!("PRIVMSG {channel} :\r\n");
    LINE_MAX_BYTES
        .saturating_sub(SOURCE_MAX_BYTES + nickname.len() + command.len())
        .max(LEAST_ROOM)
}

/// White space, or a control or formatting character.
fn shows_nothing(character: char) -> bool {
    character.is_control() || character.is_whitespace() || character == '\u{feff}'
}

/// Whether there is anything to see in `text`, and so a line of it to send.
pub(crate) fn has_visible_text(text: &str) -> bool {
    !text.chars().all(shows_nothing)
}

/// The lines of `text`, each of at most `room` bytes. A CRLF, a CR and an LF end a line, and one
/// that shows nothing is left out: IRC refuses an empty message.
pub(crate) fn prepare(text: &str, room: usize) -> PreparedText {
    let mut lines = Vec::new();
    for line in text.split(['\r', '\n']) {
        if has_visible_text(line) {
            add_pieces(line, room, &mut lines);
        }
        if lines.len() > IRC_MAX_LINES {
            lines.truncate(IRC_MAX_LINES - 1);
            lines.push(format!(
                "… (message cut short: it is longer than {IRC_MAX_LINES} IRC lines)"
            ));
            return PreparedText {
                lines,
                is_cut_short: true,
            };
        }
    }
    PreparedText {
        lines,
        is_cut_short: false,
    }
}

/// Adds `line` in pieces of at most `room` bytes, until there are more lines than can be sent. A
/// piece ends between two words where that leaves it at least half full, and otherwise at the
/// limit, between two characters. The white space at a cut is left out.
fn add_pieces(line: &str, room: usize, lines: &mut Vec<String>) {
    let mut piece = String::new();
    // What a piece does not start with. The first starts as it was typed.
    let mut left_out: fn(char) -> bool = |_| false;
    for character in line.chars() {
        let character = if character == '\t' { ' ' } else { character };
        if character.is_control() && !FORMATTING_CODES.contains(&character) {
            continue;
        }
        if piece.len() + character.len_utf8() > room {
            // A run that fills a piece and shows nothing is passed over, codes and all.
            left_out = if has_visible_text(&piece) {
                char::is_whitespace
            } else {
                shows_nothing
            };
            let last_space = piece.rfind(' ').filter(|space| space * 2 >= room);
            let end = match last_space {
                Some(space) if character != ' ' => space,
                _ => piece.len(),
            };
            let rest = piece.split_off(end);
            add_piece(piece.trim_end(), lines);
            if lines.len() > IRC_MAX_LINES {
                return;
            }
            piece = rest.trim_start().to_string();
        }
        if piece.is_empty() && left_out(character) {
            continue;
        }
        piece.push(character);
    }
    add_piece(&piece, lines);
}

fn add_piece(piece: &str, lines: &mut Vec<String>) {
    if has_visible_text(piece) {
        lines.push(piece.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: usize = 400;

    /// The lines of a message that fits.
    fn lines_of(text: &str) -> Vec<String> {
        let prepared = prepare(text, ROOM);
        assert!(!prepared.is_cut_short, "{:?}", prepared.lines);
        prepared.lines
    }

    #[test]
    fn a_line_has_the_room_that_the_nickname_and_the_channel_leave_it() {
        assert_eq!(room_for_text("OneUptime", "#ops"), 410);
        let channel = format!("#{}", "c".repeat(49));
        assert_eq!(room_for_text("OneUptime", &channel), 364);
        assert_eq!(room_for_text(&"n".repeat(30), &channel), 343);
        // In bytes, as the server counts them.
        assert_eq!(room_for_text("OneUptime", "#部署"), 407);
        assert_eq!(room_for_text(&"n".repeat(2_000), "#ops"), 64);
    }

    #[test]
    fn each_line_of_the_message_is_a_line_and_blank_ones_are_left_out() {
        for (text, lines) in [
            (
                "Incident declared\nSeverity: Critical",
                vec!["Incident declared", "Severity: Critical"],
            ),
            (
                "one\r\ntwo\rthree\nfour",
                vec!["one", "two", "three", "four"],
            ),
            ("\n\none\n   \n\t\ntwo\n\n", vec!["one", "two"]),
            ("  indented   text  ", vec!["  indented   text  "]),
            ("\u{2}\u{2}\n\u{f} \u{1f}\nreal", vec!["real"]),
            ("\u{a0}\u{3000}\u{2003}\u{feff}\nreal", vec!["real"]),
            ("", vec![]),
            ("\r\n \t \u{1}\0\r\n", vec![]),
        ] {
            assert_eq!(lines_of(text), lines, "{text:?}");
            assert_eq!(has_visible_text(text), !lines.is_empty(), "{text:?}");
        }
    }

    #[test]
    fn of_the_control_characters_only_the_formatting_codes_go_out() {
        let formatting = "\u{2}\u{3}\u{4}\u{f}\u{11}\u{16}\u{1d}\u{1e}\u{1f}";
        for character in ('\0'..='\u{9f}').filter(|character| character.is_control()) {
            let sent = match character {
                '\n' | '\r' => vec!["a".to_string(), "b".to_string()],
                '\t' => vec!["a b".to_string()],
                code if formatting.contains(code) => vec![format!("a{code}b")],
                _ => vec!["ab".to_string()],
            };
            let text = format!("a{character}b");
            assert_eq!(lines_of(&text), sent, "{character:?}");
        }
        let formatted = "\u{2}bold\u{2} \u{3}04,01red\u{3} \u{1d}italic\u{1d} \u{1f}under\u{1f} \
             \u{11}mono\u{11} \u{16}reverse\u{16} \u{1e}strike\u{1e} \u{4}ff0000hex\u{f}";
        assert_eq!(lines_of(formatted), [formatted]);
        assert_eq!(lines_of("Déjà vu: 部署完了 🚀"), ["Déjà vu: 部署完了 🚀"]);
    }

    #[test]
    fn a_long_line_is_cut_between_words_and_loses_nothing() {
        let words: Vec<String> = (0..300).map(|word| format!("word{word}")).collect();
        for separator in [" ", "\t", "    "] {
            let lines = lines_of(&words.join(separator));
            assert!(lines.len() > 1);
            let sent: Vec<&str> = lines
                .iter()
                .flat_map(|line| line.split_whitespace())
                .collect();
            assert_eq!(sent, words);
            for (line, next) in lines.iter().zip(lines.iter().skip(1)) {
                assert!(line.len() <= ROOM, "{line}");
                assert_eq!(line.trim(), line);
                // The next word did not fit any more.
                let next_word = next.split(' ').next().unwrap_or_default();
                let separator = separator.replace('\t', " ");
                assert!(line.len() + separator.len() + next_word.len() > ROOM);
            }
        }
        // A word that ends at the limit is not moved to the next piece.
        let text = format!("{} {} tail", "a".repeat(250), "b".repeat(149));
        assert_eq!(lines_of(&text), [&text[..ROOM], "tail"]);
    }

    #[test]
    fn a_line_without_a_space_near_its_end_is_cut_at_the_limit() {
        let lines = lines_of(&"x".repeat(1_000));
        assert_eq!(
            lines.iter().map(String::len).collect::<Vec<_>>(),
            [400, 400, 200]
        );
        let text = format!("ab {}", "x".repeat(600));
        assert_eq!(lines_of(&text), [&text[..ROOM], &text[ROOM..]]);
        for character in ["é", "部", "🚀"] {
            let text = character.repeat(700);
            let lines = lines_of(&text);
            assert_eq!(lines.concat(), text);
            for line in &lines {
                assert!(line.len() <= ROOM);
            }
            assert!(lines[0].len() + character.len() > ROOM);
        }
    }

    #[test]
    fn a_message_of_too_many_lines_says_that_it_was_cut_short() {
        let numbered = |count: usize| -> Vec<String> {
            (1..=count).map(|line| format!("line {line}")).collect()
        };
        assert_eq!(lines_of(&numbered(15).join("\n")), numbered(15));
        assert_eq!(
            lines_of(&format!("{}\n\n   \n", "line\n".repeat(15))).len(),
            15
        );

        let notice = "… (message cut short: it is longer than 15 IRC lines)".to_string();
        assert!(notice.len() <= LEAST_ROOM);
        let mut lines = numbered(14);
        lines.push(notice.clone());
        let cut_short = PreparedText {
            lines,
            is_cut_short: true,
        };
        assert_eq!(prepare(&numbered(40).join("\n"), ROOM), cut_short);

        // The pieces of a long line count too, and what is behind them is not read.
        let screenshot = format!("data:image/png;base64,{}", "iVBORw0KGgo".repeat(400_000));
        let prepared = prepare(&screenshot, ROOM);
        assert!(prepared.is_cut_short);
        assert_eq!(prepared.lines.len(), 15);
        assert_eq!(prepared.lines.last(), Some(&notice));
    }

    #[test]
    fn a_long_run_that_shows_nothing_takes_no_line() {
        let run = 1_000_000;
        let text = format!("start{}end", " ".repeat(run));
        assert_eq!(lines_of(&text), ["start", "end"]);
        for blank in ["\u{2}", "\u{a0}", "\u{3000}", "\u{1b}", " \u{2}"] {
            let text = format!("{}IMPORTANT\nend", blank.repeat(run));
            assert_eq!(lines_of(&text), ["IMPORTANT", "end"], "{blank:?}");
        }
        assert_eq!(lines_of(&" \n".repeat(run)), Vec::<String>::new());
    }
}
