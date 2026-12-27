//! Where one message ends and the next begins on a TCP connection that carries syslog. RFC 6587
//! describes two ways to say so, and a sender uses either without telling which. So each message is
//! read by how it starts:
//!
//! - A count, a space and a priority (`83 <34>1 2026-...`): the message is that many bytes, and may
//!   hold line feeds.
//! - Anything else: the message runs to a line feed, or to the NUL that some senders use instead.

use super::MAX_SYSLOG_RAW_LENGTH;

/// The longest message a sender may announce (`10 MiB`). A connection that announces a longer one
/// is closed.
pub(super) const MAX_SYSLOG_OCTET_FRAME_LENGTH: usize = 10 * 1024 * 1024;
/// How many digits the length of such a message has at most.
const MAX_COUNT_DIGITS: usize = MAX_SYSLOG_OCTET_FRAME_LENGTH.ilog10() as usize + 1;

/// Cuts the bytes of a connection into messages, wherever the network cut them. Of a message longer
/// than [`MAX_SYSLOG_RAW_LENGTH`] it gives the first bytes and passes over the others, so it holds
/// no more than one message and what was read last.
#[derive(Debug, Default)]
pub(super) struct SyslogStreamFramer {
    /// The bytes of a message whose end has not come yet.
    pending: Vec<u8>,
    /// How many of them are known to hold no end of a line, so that a message that comes in small
    /// pieces is searched once.
    searched: usize,
    to_pass_over: PassOver,
    broken: bool,
}

/// What is left to come of a message whose first bytes were given already.
#[derive(Debug, Default)]
enum PassOver {
    #[default]
    Nothing,
    Bytes(usize),
    RestOfTheLine,
}

/// What the start of a message says of its length.
enum Count {
    /// Nothing: the message runs to the end of its line.
    None,
    /// It may still become a count.
    Unfinished,
    /// The message is `length` bytes, from `start` on.
    Of { start: usize, length: usize },
}

impl SyslogStreamFramer {
    /// Whether a message was announced that is longer than any can be. Nothing more is read then.
    pub(super) fn is_broken(&self) -> bool {
        self.broken
    }

    /// Takes the next bytes of the connection and gives the messages that they complete, in order.
    pub(super) fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut messages = Vec::new();
        if self.broken {
            return messages;
        }
        let mut bytes = std::mem::take(&mut self.pending);
        bytes.extend_from_slice(chunk);
        let mut at = 0;
        while let Some(used) = self.step(&bytes[at..], &mut messages) {
            at += used;
        }
        if !self.broken {
            bytes.drain(..at);
            self.pending = bytes;
        }
        messages
    }

    /// The sender has closed the connection. A last line that it did not end is a message all the
    /// same; one whose length was given, and that was cut short, is not.
    pub(super) fn end(self) -> Option<String> {
        let is_a_line =
            !self.pending.is_empty() && matches!(read_count(&self.pending), Count::None);
        is_a_line.then(|| text_of(&self.pending))
    }

    /// Reads what `rest` starts with, and says how many bytes that was. Nothing when more have to
    /// come first.
    fn step(&mut self, rest: &[u8], messages: &mut Vec<String>) -> Option<usize> {
        let first = rest.first()?;
        match self.to_pass_over {
            PassOver::Bytes(left) => {
                let passed = left.min(rest.len());
                self.to_pass_over = match left - passed {
                    0 => PassOver::Nothing,
                    left => PassOver::Bytes(left),
                };
                return Some(passed);
            }
            PassOver::RestOfTheLine => {
                let end = rest.iter().position(ends_a_line);
                if end.is_some() {
                    self.to_pass_over = PassOver::Nothing;
                }
                return Some(end.unwrap_or(rest.len()));
            }
            PassOver::Nothing => {}
        }
        // What ended the message before, or padding.
        if ends_a_line(first) || *first == b'\r' {
            return Some(1);
        }
        match read_count(rest) {
            Count::None => self.take_line(rest, messages),
            Count::Unfinished => None,
            Count::Of { length, .. } if length > MAX_SYSLOG_OCTET_FRAME_LENGTH => {
                self.broken = true;
                None
            }
            Count::Of { start, length } => {
                let end = start + length.min(MAX_SYSLOG_RAW_LENGTH);
                messages.push(text_of(rest.get(start..end)?));
                if length > MAX_SYSLOG_RAW_LENGTH {
                    self.to_pass_over = PassOver::Bytes(length - MAX_SYSLOG_RAW_LENGTH);
                }
                Some(end)
            }
        }
    }

    fn take_line(&mut self, rest: &[u8], messages: &mut Vec<String>) -> Option<usize> {
        let end = rest[self.searched..].iter().position(ends_a_line);
        let length = match end {
            Some(end) => self.searched + end,
            None if rest.len() > MAX_SYSLOG_RAW_LENGTH => {
                self.to_pass_over = PassOver::RestOfTheLine;
                rest.len()
            }
            None => {
                self.searched = rest.len();
                return None;
            }
        };
        self.searched = 0;
        messages.push(text_of(&rest[..length.min(MAX_SYSLOG_RAW_LENGTH)]));
        Some(length)
    }
}

fn ends_a_line(byte: &u8) -> bool {
    matches!(byte, b'\n' | 0)
}

/// A message is only counted when its priority follows the count. A number that is longer than any
/// length, or that starts with 0, is the start of a line of text too.
fn read_count(message: &[u8]) -> Count {
    let digits = message
        .iter()
        .take(MAX_COUNT_DIGITS + 1)
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 || digits > MAX_COUNT_DIGITS || message.starts_with(b"0") {
        return Count::None;
    }
    let (count, rest) = message.split_at(digits);
    match rest {
        [] | [b' '] => Count::Unfinished,
        [b' ', b'<', ..] => Count::Of {
            start: digits + 1,
            length: count
                .iter()
                .fold(0, |length, digit| length * 10 + usize::from(digit - b'0')),
        },
        _ => Count::None,
    }
}

/// Bytes that are no UTF-8 cost only themselves.
fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK_DOWN: &str = "<187>Oct 13 10:11:09 core-sw1 45: %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down";
    const LINK_UP: &str = "<189>Oct 13 10:11:10 core-sw1 46: %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to up";
    const RFC5424: &str = r#"<165>1 2026-10-13T10:11:09.003Z host app 4711 ID47 [meta sequenceId="9"] An application event"#;

    /// The messages of a connection that sends `pieces` and is closed.
    fn framed<'a>(pieces: impl IntoIterator<Item = &'a [u8]>) -> Vec<String> {
        let mut framer = SyslogStreamFramer::default();
        let mut messages: Vec<String> = pieces
            .into_iter()
            .flat_map(|piece| framer.push(piece))
            .collect();
        messages.extend(framer.end());
        messages
    }

    /// `stream` holds these messages whether it comes whole, byte by byte, or cut in two anywhere.
    fn assert_holds(stream: &str, expected: &[&str]) {
        let stream = stream.as_bytes();
        assert_eq!(framed([stream]), expected);
        assert_eq!(framed(stream.chunks(1)), expected, "byte by byte");
        for cut in 0..=stream.len() {
            let (first, second) = stream.split_at(cut);
            assert_eq!(framed([first, second]), expected, "cut at {cut}");
        }
    }

    fn counted(message: &str) -> String {
        format!("{} {message}", message.len())
    }

    #[test]
    fn a_line_ends_with_a_line_feed_a_nul_or_the_connection() {
        assert_holds(&format!("{LINK_DOWN}\n"), &[LINK_DOWN]);
        assert_holds(
            &format!("{LINK_DOWN}\n{LINK_UP}\n{RFC5424}\n"),
            &[LINK_DOWN, LINK_UP, RFC5424],
        );
        assert_holds(&format!("{LINK_DOWN}\0{LINK_UP}\0"), &[LINK_DOWN, LINK_UP]);
        assert_holds(&format!("{LINK_DOWN}\n{LINK_UP}"), &[LINK_DOWN, LINK_UP]);
        // The carriage return stays on its line. Who reads the line takes it off.
        assert_holds(
            &format!("{LINK_DOWN}\r\n{LINK_UP}\r\n"),
            &[&format!("{LINK_DOWN}\r"), &format!("{LINK_UP}\r")],
        );
        assert_holds(
            &format!("\n\n{LINK_DOWN}\n\r\n\n{LINK_UP}\n\n"),
            &[LINK_DOWN, LINK_UP],
        );
        // RouterOS sends CEF over TCP without a priority.
        let cef = "Oct  2 17:36:35 MikroTik CEF:0|MikroTik|hAP ax^2|7.25beta5|10|system,error|High|msg=login failure";
        assert_holds(&format!("{cef}\n{cef}\n"), &[cef, cef]);
        let text = "<134>Oct 13 10:11:09 sw1 app: température élevée - 温度が高い - 🔥";
        assert_holds(&format!("{text}\n{text}\n"), &[text, text]);
        assert_holds("", &[]);
        assert_holds("\n\0\r\n", &[]);
    }

    #[test]
    fn a_number_is_a_length_only_before_a_priority() {
        for line in [
            "2026 Oct 13 10:11:12 nexus1 %ETHPORT-5-IF_DOWN_LINK_FAILURE: Interface Ethernet1/1 is down",
            "12 angry men",
            "123",
            "999999999 <34>too many digits to be a length",
            "99999999999999999999999 <34>nor a number that this server can hold",
            "0 <34>a length does not start with 0",
            "12<34>no space",
            "12  <34>two spaces",
        ] {
            assert_holds(&format!("{line}\n{LINK_DOWN}\n"), &[line, LINK_DOWN]);
        }
        // A byte that is no UTF-8 is replaced, and only that.
        assert_eq!(
            framed([b"1\xff x\n<13>next\n".as_slice()]),
            ["1\u{fffd} x", "<13>next"]
        );
    }

    #[test]
    fn a_counted_message_is_as_long_as_it_says() {
        assert_holds(&counted(RFC5424), &[RFC5424]);
        assert_holds(
            &[RFC5424, LINK_DOWN, LINK_UP].map(counted).concat(),
            &[RFC5424, LINK_DOWN, LINK_UP],
        );
        let lines = "<11>1 2026-10-13T10:11:09Z host app - - - Traceback:\n  line 1\n  line 2";
        assert_holds(
            &[lines, LINK_DOWN].map(counted).concat(),
            &[lines, LINK_DOWN],
        );
        // The length counts bytes, not characters.
        let text = "<134>1 - host app - - - température 温度 🔥";
        assert_holds(&[text, text].map(counted).concat(), &[text, text]);
        // Some senders add a line feed.
        assert_holds(
            &format!("{}\n{}\n", counted(RFC5424), counted(LINK_DOWN)),
            &[RFC5424, LINK_DOWN],
        );
        // Each message is read by how it starts.
        assert_holds(
            &format!(
                "{LINK_DOWN}\n{}{LINK_UP}\n{}",
                counted(RFC5424),
                counted(LINK_DOWN)
            ),
            &[LINK_DOWN, RFC5424, LINK_UP, LINK_DOWN],
        );
    }

    #[test]
    fn a_counted_message_that_the_connection_cuts_short_is_none() {
        let first = counted(RFC5424);
        let stream = first.clone() + &counted(LINK_DOWN);
        for cut in first.len()..stream.len() {
            assert_eq!(framed([&stream.as_bytes()[..cut]]), [RFC5424], "{cut}");
        }
    }

    #[test]
    fn of_a_longer_message_the_first_bytes_are_taken_and_the_next_is_read_from_its_start() {
        let longest = format!("<13>{}", "x".repeat(MAX_SYSLOG_RAW_LENGTH - 4));
        let longer = longest.clone() + &"y".repeat(5_000);
        for message in [&longest, &longer] {
            for stream in [
                counted(message) + &counted(LINK_DOWN),
                format!("{message}\n{LINK_DOWN}\n"),
                format!("{message}\0{LINK_DOWN}"),
            ] {
                let stream = stream.as_bytes();
                for size in [1, 4_096, 65_537, stream.len()] {
                    let messages = framed(stream.chunks(size));
                    assert!(
                        messages == [longest.as_str(), LINK_DOWN],
                        "{} messages in pieces of {size}",
                        messages.len()
                    );
                }
            }
        }
    }

    #[test]
    fn a_line_that_does_not_end_is_one_message_and_is_not_held() {
        let mut framer = SyslogStreamFramer::default();
        let given: Vec<usize> = (0..100)
            .flat_map(|_| framer.push(&[b'x'; 8_192]))
            .map(|message| message.len())
            .collect();
        assert_eq!(given, [MAX_SYSLOG_RAW_LENGTH]);
        assert!(framer.pending.is_empty());
        assert_eq!(framer.push(b"xx\n<13>next\n"), ["<13>next"]);
    }

    #[test]
    fn a_length_that_no_message_has_breaks_the_connection_off() {
        let mut framer = SyslogStreamFramer::default();
        let too_long = MAX_SYSLOG_OCTET_FRAME_LENGTH + 1;
        let stream = format!("{LINK_DOWN}\n{}{too_long} <34>x", counted(RFC5424));
        assert_eq!(framer.push(stream.as_bytes()), [LINK_DOWN, RFC5424]);
        assert!(framer.is_broken());
        assert!(framer.push(b"<14>after it\n").is_empty());
        assert_eq!(framer.end(), None);
    }

    #[test]
    fn only_the_unfinished_message_is_held() {
        let mut framer = SyslogStreamFramer::default();
        let stream = format!("{LINK_DOWN}\n{}<13>the start of", counted(RFC5424));
        assert_eq!(framer.push(stream.as_bytes()), [LINK_DOWN, RFC5424]);
        assert_eq!(framer.pending, b"<13>the start of");
        assert!(framer.push(b"").is_empty());
        assert_eq!(framer.push(b" a third\n"), ["<13>the start of a third"]);
        assert!(framer.pending.is_empty());
    }
}
