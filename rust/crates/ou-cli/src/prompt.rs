//! Questions the CLI asks at a terminal, as `packages/CLI/Utils/InteractivePrompt.ts` asked
//! them: written on standard error, so standard output keeps only the command's answer, and
//! read from standard input. A command asks only when both standard input and standard output
//! are terminals (`isInteractiveTerminal`); in a script it refuses instead and says how to do
//! without the question.
//!
//! [`TerminalPrompter`] asks the process's own terminal. Tests hand the runtime a [`Prompter`]
//! of their own.

#[cfg(any(test, feature = "testkit"))]
use std::collections::VecDeque;
use std::io::{BufRead, Read, Write};
use std::sync::Arc;
#[cfg(any(test, feature = "testkit"))]
use std::sync::Mutex;

/// What asks the person at the terminal.
pub trait Prompter: Send + Sync {
    /// `confirmAction`: `<message> [y/N] `; only `y` or `yes`, in any case, confirms.
    fn confirm(&self, message: &str) -> bool;
    /// `promptText`: `<prompt> [<default>]: `, the answer trimmed, the default for none.
    fn text(&self, prompt: &str, default: Option<&str>) -> String;
    /// `promptSecret`: `<prompt>: `, each character echoed as `*`; `Err("Input cancelled.")`
    /// on Ctrl-C, or on Ctrl-D before anything was typed.
    fn secret(&self, prompt: &str) -> Result<String, String>;
}

/// A [`Prompter`] the runtime can be cloned with.
#[derive(Clone)]
pub struct SharedPrompter(pub Arc<dyn Prompter>);

impl std::fmt::Debug for SharedPrompter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedPrompter(..)")
    }
}

impl Default for SharedPrompter {
    fn default() -> Self {
        Self(Arc::new(TerminalPrompter))
    }
}

/// The message a cancelled secret prompt fails with.
pub const INPUT_CANCELLED: &str = "Input cancelled.";

/// Asks on the process's own standard error and reads its standard input.
#[derive(Debug, Clone, Copy, Default)]
pub struct TerminalPrompter;

impl TerminalPrompter {
    fn write_prompt(text: &str) {
        let mut stderr = std::io::stderr().lock();
        let _ = stderr.write_all(text.as_bytes());
        let _ = stderr.flush();
    }

    /// One line of standard input, without its line break; nothing at its end.
    fn read_line() -> String {
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        line.trim_end_matches(['\r', '\n']).to_string()
    }
}

impl Prompter for TerminalPrompter {
    fn confirm(&self, message: &str) -> bool {
        Self::write_prompt(&format!("{message} [y/N] "));
        is_confirmation(&Self::read_line())
    }

    fn text(&self, prompt: &str, default: Option<&str>) -> String {
        Self::write_prompt(&text_prompt_label(prompt, default));
        text_answer(&Self::read_line(), default)
    }

    fn secret(&self, prompt: &str) -> Result<String, String> {
        Self::write_prompt(&format!("{prompt}: "));
        read_secret_from_terminal()
    }
}

/// A [`Prompter`] that answers from a list, as a person would type the answers, and keeps
/// the questions it was asked: for tests. An answer it runs out of is an empty line.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct ScriptedPrompter {
    answers: Mutex<VecDeque<String>>,
    asked: Mutex<Vec<String>>,
}

#[cfg(any(test, feature = "testkit"))]
impl ScriptedPrompter {
    /// A prompter that gives `answers`, in order.
    pub fn new(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::new(answers.iter().map(|a| (*a).to_string()).collect()),
            asked: Mutex::new(Vec::new()),
        })
    }

    /// The questions asked so far, as they were written on standard error.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().map(|a| a.clone()).unwrap_or_default()
    }

    fn ask(&self, question: String) -> String {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push(question);
        }
        self.answers
            .lock()
            .ok()
            .and_then(|mut answers| answers.pop_front())
            .unwrap_or_default()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl Prompter for ScriptedPrompter {
    fn confirm(&self, message: &str) -> bool {
        is_confirmation(&self.ask(format!("{message} [y/N] ")))
    }

    fn text(&self, prompt: &str, default: Option<&str>) -> String {
        text_answer(&self.ask(text_prompt_label(prompt, default)), default)
    }

    fn secret(&self, prompt: &str) -> Result<String, String> {
        let answer = self.ask(format!("{prompt}: "));
        let mut parser = SecretInputParser::new();
        match parser.feed(&answer) {
            (SecretAction::Cancel, _) => Err(INPUT_CANCELLED.to_string()),
            _ => Ok(parser.value().trim().to_string()),
        }
    }
}

/// Whether an answer to `confirmAction` confirms: `y` or `yes`, in any case, trimmed.
pub fn is_confirmation(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

/// `promptText`'s label: `<prompt> [<default>]: `, or `<prompt>: ` without a default.
pub fn text_prompt_label(prompt: &str, default: Option<&str>) -> String {
    match default.filter(|value| !value.is_empty()) {
        Some(value) => format!("{prompt} [{value}]: "),
        None => format!("{prompt}: "),
    }
}

/// `promptText`'s answer: the line trimmed, or the default when nothing is left of it.
pub fn text_answer(line: &str, default: Option<&str>) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        default.unwrap_or_default().to_string()
    } else {
        trimmed.to_string()
    }
}

/// What a chunk of typed input does to a secret prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretAction {
    /// More is to come.
    Continue,
    /// Enter (outside a bracketed paste), or Ctrl-D after something was typed.
    Submit,
    /// Ctrl-C, or Ctrl-D before anything was typed.
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Normal,
    Esc,
    Csi,
    Ss3,
    Osc,
    OscEsc,
}

/// `createSecretInputParser`: reads raw terminal input for a secret, dropping CSI sequences
/// (bracketed-paste markers, arrows, function keys), SS3 and OSC sequences and control
/// characters, even when a sequence is split across chunks.
#[derive(Debug, Clone)]
pub struct SecretInputParser {
    state: ParserState,
    csi_params: String,
    in_bracketed_paste: bool,
    chars: Vec<char>,
}

impl Default for SecretInputParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretInputParser {
    /// A parser with nothing typed yet.
    pub fn new() -> Self {
        Self {
            state: ParserState::Normal,
            csi_params: String::new(),
            in_bracketed_paste: false,
            chars: Vec::new(),
        }
    }

    /// What has been typed so far.
    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    /// Reads `chunk`: what it does, and what to echo for it (`*` per character kept,
    /// `\b \b` per character erased).
    pub fn feed(&mut self, chunk: &str) -> (SecretAction, String) {
        let mut echo = String::new();
        for ch in chunk.chars() {
            let code = u32::from(ch);
            match self.state {
                ParserState::Esc => {
                    self.state = match ch {
                        '[' => {
                            self.csi_params.clear();
                            ParserState::Csi
                        }
                        'O' => ParserState::Ss3,
                        ']' => ParserState::Osc,
                        // An unknown two-byte escape: dropped.
                        _ => ParserState::Normal,
                    };
                    continue;
                }
                ParserState::Csi => {
                    if (0x20..=0x3f).contains(&code) {
                        self.csi_params.push(ch);
                        continue;
                    }
                    if (0x40..=0x7e).contains(&code) && ch == '~' {
                        match self.csi_params.as_str() {
                            "200" => self.in_bracketed_paste = true,
                            "201" => self.in_bracketed_paste = false,
                            _ => {}
                        }
                    }
                    // A final byte ends the sequence; anything else is a malformed one.
                    self.csi_params.clear();
                    self.state = ParserState::Normal;
                    continue;
                }
                ParserState::Ss3 => {
                    self.state = ParserState::Normal;
                    continue;
                }
                ParserState::Osc => {
                    if ch == '\u{7}' {
                        self.state = ParserState::Normal;
                    } else if ch == '\u{1b}' {
                        self.state = ParserState::OscEsc;
                    }
                    continue;
                }
                ParserState::OscEsc => {
                    if ch == '\\' {
                        self.state = ParserState::Normal;
                    } else if ch != '\u{1b}' {
                        self.state = ParserState::Osc;
                    }
                    continue;
                }
                ParserState::Normal => {}
            }
            match ch {
                '\u{1b}' => self.state = ParserState::Esc,
                '\u{3}' => return (SecretAction::Cancel, echo),
                '\r' | '\n' => {
                    if !self.in_bracketed_paste {
                        return (SecretAction::Submit, echo);
                    }
                }
                '\u{4}' => {
                    let action = if self.chars.is_empty() {
                        SecretAction::Cancel
                    } else {
                        SecretAction::Submit
                    };
                    return (action, echo);
                }
                '\u{7f}' | '\u{8}' => {
                    if self.chars.pop().is_some() {
                        echo.push_str("\u{8} \u{8}");
                    }
                }
                '\u{15}' => {
                    for _ in 0..self.chars.len() {
                        echo.push_str("\u{8} \u{8}");
                    }
                    self.chars.clear();
                }
                _ if code < 0x20 || (0x7f..=0x9f).contains(&code) => {}
                _ => {
                    self.chars.push(ch);
                    echo.push('*');
                }
            }
        }
        (SecretAction::Continue, echo)
    }
}

/// `stripControlAndEscapeSequences`: a secret read as a line, without its line breaks, the
/// escape sequences and the control characters.
pub fn strip_control_and_escape_sequences(input: &str) -> String {
    let mut parser = SecretInputParser::new();
    parser.feed(&input.replace(['\r', '\n'], ""));
    parser.value()
}

/// Reads typed bytes with `next_chunk` until the parser submits or cancels, echoing to `echo`.
/// UTF-8 split across reads is joined before it is parsed.
pub fn read_secret_with(
    mut next_chunk: impl FnMut(&mut [u8]) -> std::io::Result<usize>,
    mut echo: impl FnMut(&str),
) -> Result<String, String> {
    let mut parser = SecretInputParser::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut buffer = [0_u8; 256];
    loop {
        let read = next_chunk(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            // End of input: what was typed, as Ctrl-D would.
            echo("\n");
            return if parser.chars.is_empty() {
                Err(INPUT_CANCELLED.to_string())
            } else {
                Ok(parser.value().trim().to_string())
            };
        }
        pending.extend_from_slice(&buffer[..read]);
        let text = match std::str::from_utf8(&pending) {
            Ok(text) => {
                let text = text.to_string();
                pending.clear();
                text
            }
            Err(error) if error.error_len().is_none() => {
                // The last character is not all here yet.
                let valid = error.valid_up_to();
                let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
                pending.drain(..valid);
                text
            }
            Err(_) => {
                let text = String::from_utf8_lossy(&pending).into_owned();
                pending.clear();
                text
            }
        };
        let (action, shown) = parser.feed(&text);
        if !shown.is_empty() {
            echo(&shown);
        }
        match action {
            SecretAction::Continue => {}
            SecretAction::Submit => {
                echo("\n");
                return Ok(parser.value().trim().to_string());
            }
            SecretAction::Cancel => {
                echo("\n");
                return Err(INPUT_CANCELLED.to_string());
            }
        }
    }
}

fn echo_on_stderr(text: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(text.as_bytes());
    let _ = stderr.flush();
}

/// Reads a secret from the terminal in raw mode, as `promptSecret` does, restoring the
/// terminal's mode afterwards; without raw mode, a line with its escapes taken out.
fn read_secret_from_terminal() -> Result<String, String> {
    if let Some(raw) = raw_mode::RawMode::enter() {
        let result = read_secret_with(
            |buffer| std::io::stdin().lock().read(buffer),
            echo_on_stderr,
        );
        drop(raw);
        return result;
    }
    let line = TerminalPrompter::read_line();
    Ok(strip_control_and_escape_sequences(&line).trim().to_string())
}

#[cfg(unix)]
mod raw_mode {
    use rustix::termios::{tcgetattr, tcsetattr, OptionalActions, Termios};

    /// The terminal in raw mode until dropped, when its mode before is put back.
    pub(super) struct RawMode {
        before: Termios,
    }

    impl RawMode {
        /// Raw mode on standard input, if it is a terminal that takes it.
        pub(super) fn enter() -> Option<Self> {
            let stdin = std::io::stdin();
            let before = tcgetattr(&stdin).ok()?;
            let mut raw = before.clone();
            raw.make_raw();
            tcsetattr(&stdin, OptionalActions::Now, &raw).ok()?;
            Some(Self { before })
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            let _ = tcsetattr(std::io::stdin(), OptionalActions::Now, &self.before);
        }
    }
}

#[cfg(windows)]
mod raw_mode {
    use winsafe::{co::CONSOLE, co::STD_HANDLE, HSTD};

    /// What a console does with a key before a program gets it: it waits for Enter, shows the key
    /// and ends the program on Ctrl-C.
    const COOKED: [CONSOLE; 3] = [
        CONSOLE::ENABLE_LINE_INPUT,
        CONSOLE::ENABLE_ECHO_INPUT,
        CONSOLE::ENABLE_PROCESSED_INPUT,
    ];

    /// The console in raw mode until dropped, when its mode before is put back.
    pub(super) struct RawMode {
        stdin: HSTD,
        before: CONSOLE,
    }

    impl RawMode {
        /// Raw mode on standard input, if it is a console.
        pub(super) fn enter() -> Option<Self> {
            // Its guard would close standard input for the whole program.
            let stdin = HSTD::GetStdHandle(STD_HANDLE::INPUT).ok()?.leak();
            let before = stdin.GetConsoleMode().ok()?;
            let raw = COOKED.into_iter().fold(before, |mode, flag| mode & !flag);
            stdin.SetConsoleMode(raw).ok()?;
            Some(Self { stdin, before })
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            let _ = self.stdin.SetConsoleMode(self.before);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `InteractivePrompt.test.ts`: bracketed paste markers are dropped, each character kept
    /// echoes `*`, and Enter submits.
    #[test]
    fn bracketed_paste_is_read_without_its_markers() {
        let mut parser = SecretInputParser::new();
        let (action, echo) = parser.feed("\u{1b}[200~sk-live-12345\u{1b}[201~");
        assert_eq!(action, SecretAction::Continue);
        assert_eq!(parser.value(), "sk-live-12345");
        assert_eq!(echo, "*".repeat("sk-live-12345".len()));
        assert_eq!(parser.feed("\r").0, SecretAction::Submit);
        assert_eq!(parser.value(), "sk-live-12345");
    }

    #[test]
    fn a_paste_split_across_chunks_keeps_its_line_breaks_out() {
        let mut parser = SecretInputParser::new();
        assert_eq!(parser.feed("\u{1b}[2").0, SecretAction::Continue);
        assert_eq!(parser.feed("00~my-secret-").0, SecretAction::Continue);
        assert_eq!(parser.feed("key-999\n\u{1b}[20").0, SecretAction::Continue);
        assert_eq!(parser.feed("1~").0, SecretAction::Continue);
        assert_eq!(parser.value(), "my-secret-key-999");
        assert_eq!(parser.feed("\r").0, SecretAction::Submit);
    }

    #[test]
    fn arrows_function_keys_ss3_osc_and_controls_are_dropped() {
        let mut parser = SecretInputParser::new();
        let (action, echo) = parser.feed(
            "ab\u{1b}[A\u{1b}[B\u{1b}[C\u{1b}[D\u{1b}[1;5C\u{1b}OP\u{1b}]0;title\u{7}\u{1}\u{2}\tcd",
        );
        assert_eq!(action, SecretAction::Continue);
        assert_eq!(parser.value(), "abcd");
        assert_eq!(echo, "****");
    }

    #[test]
    fn backspace_and_ctrl_u_erase_what_they_echo() {
        let mut parser = SecretInputParser::new();
        let (_, typed) = parser.feed("abcde\u{7f}\u{8}");
        assert_eq!(parser.value(), "abc");
        assert_eq!(typed, "*****\u{8} \u{8}\u{8} \u{8}");
        let (_, cleared) = parser.feed("\u{15}xy");
        assert_eq!(parser.value(), "xy");
        assert_eq!(cleared, "\u{8} \u{8}\u{8} \u{8}\u{8} \u{8}**");
    }

    #[test]
    fn ctrl_c_cancels_and_ctrl_d_submits_only_what_was_typed() {
        let mut parser = SecretInputParser::new();
        parser.feed("partial");
        assert_eq!(parser.feed("\u{3}").0, SecretAction::Cancel);
        assert_eq!(
            SecretInputParser::new().feed("\u{4}").0,
            SecretAction::Cancel
        );
        let mut parser = SecretInputParser::new();
        assert_eq!(parser.feed("k\u{4}").0, SecretAction::Submit);
    }

    #[test]
    fn a_line_is_stripped_of_escapes() {
        assert_eq!(
            strip_control_and_escape_sequences("\u{1b}[200~api-key-abc\u{1b}[201~\u{1b}[A"),
            "api-key-abc"
        );
    }

    /// `promptSecret in raw TTY mode`: a pasted key, a backspace and one more character,
    /// read in chunks, echoed masked.
    #[test]
    fn a_secret_is_read_from_chunks_and_echoed_masked() {
        let mut chunks: Vec<&[u8]> = vec![
            "\u{1b}[200~ou-secret-key-42\u{1b}[201~".as_bytes(),
            b"\x7f",
            b"9\r",
        ];
        chunks.reverse();
        let mut echoed = String::new();
        let secret = read_secret_with(
            |buffer| {
                let chunk = chunks.pop().unwrap_or_default();
                buffer[..chunk.len()].copy_from_slice(chunk);
                Ok(chunk.len())
            },
            |text| echoed.push_str(text),
        );
        assert_eq!(secret, Ok("ou-secret-key-49".to_string()));
        assert_eq!(
            echoed,
            format!("{}\u{8} \u{8}*\n", "*".repeat("ou-secret-key-42".len()))
        );
    }

    #[test]
    fn utf8_split_across_reads_is_joined() {
        let bytes = "ké\r".as_bytes().to_vec();
        let mut chunks: Vec<Vec<u8>> = vec![bytes[..2].to_vec(), bytes[2..].to_vec()];
        chunks.reverse();
        let secret = read_secret_with(
            |buffer| {
                let chunk = chunks.pop().unwrap_or_default();
                buffer[..chunk.len()].copy_from_slice(&chunk);
                Ok(chunk.len())
            },
            |_| {},
        );
        assert_eq!(secret, Ok("ké".to_string()));
    }

    #[test]
    fn ctrl_c_cancels_the_prompt() {
        let mut chunks: Vec<&[u8]> = vec![b"abc\x03"];
        let secret = read_secret_with(
            |buffer| {
                let chunk = chunks.pop().unwrap_or_default();
                buffer[..chunk.len()].copy_from_slice(chunk);
                Ok(chunk.len())
            },
            |_| {},
        );
        assert_eq!(secret, Err(INPUT_CANCELLED.to_string()));
    }

    #[test]
    fn confirmations_and_text_answers_are_read_as_node_reads_them() {
        for yes in ["y", "Y", " yes ", "YES"] {
            assert!(is_confirmation(yes), "{yes}");
        }
        for no in ["", "n", "no", "yep", "y es"] {
            assert!(!is_confirmation(no), "{no}");
        }
        assert_eq!(
            text_prompt_label("OneUptime instance URL", Some("https://oneuptime.com")),
            "OneUptime instance URL [https://oneuptime.com]: "
        );
        assert_eq!(text_prompt_label("API key", None), "API key: ");
        assert_eq!(
            text_answer("   ", Some("https://oneuptime.com")),
            "https://oneuptime.com"
        );
        assert_eq!(
            text_answer(" https://ou.example ", None),
            "https://ou.example"
        );
    }

    const TERMINAL_PROMPTER_CHILD_ENV: &str = "OU_CLI_TEST_TERMINAL_PROMPTER_CHILD";

    #[test]
    fn shared_scripted_parser_and_terminal_prompter_edge_cases(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Child subprocess branch exercising TerminalPrompter with piped stdin.
        if std::env::var_os(TERMINAL_PROMPTER_CHILD_ENV).is_some() {
            let p = TerminalPrompter;
            assert!(p.confirm("Proceed"));
            assert_eq!(p.text("Host", Some("default")), "custom-host");
            assert_eq!(p.secret("Token"), Ok("my-token".to_string()));
            echo_on_stderr("*");
            return Ok(());
        }

        // SharedPrompter Debug + Default
        assert_eq!(
            format!("{:?}", SharedPrompter::default()),
            "SharedPrompter(..)"
        );

        // ScriptedPrompter cancel + asked()
        let scripted = ScriptedPrompter::new(&["\u{3}", "y", ""]);
        assert_eq!(scripted.secret("API key"), Err(INPUT_CANCELLED.to_string()));
        assert!(scripted.confirm("Continue"));
        assert_eq!(scripted.text("URL", Some("https://x")), "https://x");
        assert_eq!(
            scripted.asked(),
            vec!["API key: ", "Continue [y/N] ", "URL [https://x]: "]
        );

        // SecretInputParser::default, unknown escape, unknown CSI tilde, OSC ST & stray ESC, backspace
        let mut parser = SecretInputParser::default();
        let (action, echo) = parser.feed("\x1bX\x1b[99~\x1b]0;title\x1b\\\x1b]0;a\x1bx\x07ab\x7f");
        assert_eq!(action, SecretAction::Continue);
        assert_eq!(echo, "**\u{8} \u{8}");
        assert_eq!(parser.value(), "a");

        // read_secret_with: EOF on empty -> Cancel, EOF after text -> Submit, invalid UTF-8 -> lossy
        let mut empty_echo = String::new();
        assert_eq!(
            read_secret_with(|_| Ok(0), |s| empty_echo.push_str(s)),
            Err(INPUT_CANCELLED.to_string())
        );
        assert_eq!(empty_echo, "\n");

        let mut eof_chunks: Vec<&[u8]> = vec![b"ok"];
        let mut eof_echo = String::new();
        assert_eq!(
            read_secret_with(
                |buf| {
                    let c = eof_chunks.pop().unwrap_or_default();
                    buf[..c.len()].copy_from_slice(c);
                    Ok(c.len())
                },
                |s| eof_echo.push_str(s),
            ),
            Ok("ok".to_string())
        );
        assert_eq!(eof_echo, "**\n");

        let mut bad_utf8: Vec<&[u8]> = vec![b"\xff\xfe\r"];
        let mut bad_echo = String::new();
        let bad = read_secret_with(
            |buf| {
                let c = bad_utf8.pop().unwrap_or_default();
                buf[..c.len()].copy_from_slice(c);
                Ok(c.len())
            },
            |s| bad_echo.push_str(s),
        )?;
        assert_eq!(bad, "\u{FFFD}\u{FFFD}");

        // Spawn self in a child process with piped stdin to cover TerminalPrompter & fallback secret read.
        let mut child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "prompt::tests::shared_scripted_parser_and_terminal_prompter_edge_cases",
            ])
            .env(TERMINAL_PROMPTER_CHILD_ENV, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(b"yes\ncustom-host\n\x1b[200~my-token\x1b[201~\n")?;
        }
        let output = child.wait_with_output()?;
        assert!(output.status.success(), "{output:?}");

        // On Unix, also exercise TerminalPrompter::secret on a real PTY so RawMode::enter()
        // and Drop restore termios cleanly and read_secret_from_terminal runs raw mode.
        #[cfg(unix)]
        {
            let exe = std::env::current_exe()?;
            let py = concat!(
                "import os, pty, select, subprocess, sys, time\n",
                "m, s = pty.openpty()\n",
                "env = os.environ.copy()\n",
                "env['OU_CLI_TEST_TERMINAL_PROMPTER_CHILD'] = '1'\n",
                "p = subprocess.Popen([sys.argv[1], '--exact', 'prompt::tests::shared_scripted_parser_and_terminal_prompter_edge_cases'], stdin=s, stdout=s, stderr=s, env=env)\n",
                "os.close(s)\n",
                "os.write(m, b'yes\\ncustom-host\\n')\n",
                "time.sleep(0.15)\n",
                "os.write(m, b'my-token\\r')\n",
                "while True:\n",
                "    r, _, _ = select.select([m], [], [], 2.0)\n",
                "    if not r:\n",
                "        break\n",
                "    try:\n",
                "        chunk = os.read(m, 4096)\n",
                "    except OSError:\n",
                "        break\n",
                "    if not chunk:\n",
                "        break\n",
                "os.close(m)\n",
                "sys.exit(p.wait(timeout=5))\n",
            );
            let pty_out = std::process::Command::new("python3")
                .args(["-c", py, exe.to_str().ok_or("utf8")?])
                .output()?;
            assert!(pty_out.status.success(), "{pty_out:?}");
        }
        Ok(())
    }
}
