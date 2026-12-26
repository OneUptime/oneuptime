//! The session against a server that speaks IRC, over a real socket: the cases of Node's
//! `Common/Tests/Server/Utils/IRC/IRCClient.test.ts`.

use std::net::Ipv4Addr;
use std::sync::Arc;

use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use parking_lot::Mutex;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::*;
use crate::irc::run_irc_send_message;
use crate::test_step_context::StepHarness;
use crate::types::WorkflowError;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the server says to a line of the client in place of its usual answer, `CONNECTED` standing
/// for the moment the client connects. `{nick}` is the client's nickname and `{last}` the last
/// parameter of its line; `<wait>` is a pause, and at `<hang up>` the server does.
type Script = dyn Fn(&str) -> Option<String> + Send + Sync;

/// A well-run network: it registers a client once it has NICK and USER (and CAP END, if the client
/// asked for the capabilities), says a JOIN back, takes every message in silence, answers PING and
/// hangs up on QUIT.
struct FakeServer {
    address: SocketAddr,
    heard: Arc<Mutex<Vec<String>>>,
}

#[derive(Default)]
struct IrcClient {
    nickname: String,
    has_user: bool,
    is_asking: bool,
}

impl IrcClient {
    fn usual_answer(&mut self, line: &str) -> String {
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        match command {
            "NICK" => self.nickname = rest.to_string(),
            "USER" => self.has_user = true,
            "CAP" if rest == "LS 302" => {
                return ":irc.test CAP * LS :multi-prefix sasl=PLAIN,EXTERNAL server-time".into();
            }
            "CAP" if rest.starts_with("REQ") => return ":irc.test CAP {nick} ACK :{last}".into(),
            "AUTHENTICATE" if rest == "PLAIN" => return "AUTHENTICATE +".into(),
            // The credentials end with a piece that is shorter than the rest.
            "AUTHENTICATE" if rest.len() == SASL_CHUNK_LENGTH => return String::new(),
            "AUTHENTICATE" => return ":irc.test 903 {nick} :SASL authentication successful".into(),
            "CAP" => self.is_asking = false,
            "JOIN" => {
                let channel = rest.split(' ').next().unwrap_or_default();
                return format!(
                    ":{{nick}}!~o@client.test JOIN {channel}\n\
                     :irc.test 332 {{nick}} {channel} :Where the work happens\n\
                     :irc.test 353 {{nick}} = {channel} :{{nick}} @alice bob\n\
                     :irc.test 366 {{nick}} {channel} :End of /NAMES list."
                );
            }
            "PING" => return ":irc.test PONG irc.test :{last}".into(),
            "QUIT" => return "ERROR :Closing Link: client.test (Quit: {last})\n<hang up>".into(),
            _ => return String::new(),
        }
        if !self.has_user || self.is_asking || self.nickname.is_empty() {
            return String::new();
        }
        ":irc.test 001 {nick} :Welcome to the test network {nick}\n\
         :irc.test 372 {nick} :- Be nice.\n\
         :irc.test 376 {nick} :End of /MOTD command."
            .into()
    }
}

impl FakeServer {
    async fn start(
        script: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let heard = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&heard);
        let script: Arc<Script> = Arc::new(script);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(talk(stream, Arc::clone(&script), Arc::clone(&kept)));
            }
        });
        Ok(Self { address, heard })
    }

    /// The lines clients sent, without the token of a PING.
    fn heard(&self) -> Vec<String> {
        let heard = self.heard.lock();
        let shown = heard
            .iter()
            .map(|line| match line.split_once("oneuptime-") {
                Some((before, _)) if line.starts_with("PING") => format!("{before}<token>"),
                _ => line.clone(),
            });
        shown.collect()
    }

    /// The messages clients sent to the channel.
    fn messages(&self) -> Vec<String> {
        let heard = self.heard.lock();
        let messages = heard
            .iter()
            .filter_map(|line| line.strip_prefix("PRIVMSG #ops :"));
        messages.map(str::to_string).collect()
    }
}

async fn talk(
    stream: TcpStream,
    script: Arc<Script>,
    heard: Arc<Mutex<Vec<String>>>,
) -> io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let mut client = IrcClient::default();
    let mut line = "CONNECTED".to_string();
    loop {
        let answer = script(&line).unwrap_or_else(|| client.usual_answer(&line));
        // A server that said what it can do waits for `CAP END` before it lets the client in.
        client.is_asking |= answer.contains(" CAP * LS ");
        let last = line.rsplit(" :").next().unwrap_or_default();
        let mut text = String::new();
        for said in answer.split('\n').filter(|said| !said.is_empty()) {
            match said {
                "<wait>" => {
                    write
                        .write_all(std::mem::take(&mut text).as_bytes())
                        .await?;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                "<hang up>" => return write.write_all(text.as_bytes()).await,
                said => {
                    text += &said
                        .replace("{nick}", &client.nickname)
                        .replace("{last}", last);
                    text += "\r\n";
                }
            }
        }
        write.write_all(text.as_bytes()).await?;
        let Some(next) = lines.next_line().await? else {
            return Ok(());
        };
        heard.lock().push(next.clone());
        line = next;
    }
}

/// Answers the lines that start with `start` with `answer`, and any other as usual.
fn answering(
    start: &'static str,
    answer: &'static str,
) -> impl Fn(&str) -> Option<String> + Send + Sync {
    move |line| line.starts_with(start).then(|| answer.to_string())
}

/// What a session is asked to deliver.
struct Ask {
    settings: IrcSettings,
    timeout: Duration,
    pace: Pace,
}

impl Ask {
    fn of(server: &FakeServer) -> Self {
        Self {
            settings: IrcSettings {
                host: "irc.test.invalid".to_string(),
                port: server.address.port(),
                use_tls: false,
                nickname: "OneUptime".to_string(),
                target: "#ops".to_string(),
                join_channel: true,
                channel_key: None,
                server_password: None,
                sasl: None,
                text: "Deploy finished".to_string(),
            },
            timeout: Duration::from_secs(20),
            pace: Pace {
                burst: 20,
                interval: Duration::from_millis(10),
                refusal_grace: Duration::ZERO,
            },
        }
    }

    /// What became of it, and the run's log.
    async fn deliver(&self, server: &FakeServer) -> (Result<(), String>, Vec<String>) {
        let mut logs = StepLog::default();
        let addresses = [server.address];
        let sent = deliver(
            &self.settings,
            &addresses,
            None,
            self.timeout,
            self.pace,
            &mut logs,
        );
        (sent.await.map(|_| ()), logs.to_vec())
    }
}

/// How a message ends that is sent to a server of `script`, `{server}` standing for its name.
async fn outcome(
    script: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    set: impl Fn(&mut Ask),
) -> io::Result<Result<(), String>> {
    let server = FakeServer::start(script).await?;
    let mut ask = Ask::of(&server);
    set(&mut ask);
    let name = format!("irc.test.invalid:{}", server.address.port());
    let (sent, _) = ask.deliver(&server).await;
    Ok(sent.map_err(|error| error.replace(&name, "{server}")))
}

fn failed(error: &str) -> Result<(), String> {
    Err(error.to_string())
}

fn sasl(ask: &mut Ask) {
    ask.settings.sasl = Some(("bot".to_string(), "correct horse".to_string()));
}

fn in_a_moment(ask: &mut Ask) {
    ask.timeout = Duration::from_millis(400);
}

fn listening_on(ask: &mut Ask) {
    ask.pace.refusal_grace = Duration::from_secs(1);
}

#[tokio::test]
async fn a_message_is_sent_confirmed_and_ended_with_a_quit() -> TestResult {
    let server = FakeServer::start(|_| None).await?;
    let mut ask = Ask::of(&server);
    ask.settings.text = "Incident #42 declared\nSeverity: Critical".to_string();
    let (sent, logs) = ask.deliver(&server).await;
    assert_eq!(sent, Ok(()));
    assert_eq!(
        server.heard(),
        [
            "NICK OneUptime",
            "USER oneuptime 0 * :OneUptime",
            "JOIN #ops",
            "PRIVMSG #ops :Incident #42 declared",
            "PRIVMSG #ops :Severity: Critical",
            "PING :<token>",
            "QUIT :Sent from OneUptime",
        ]
    );
    let port = server.address.port();
    assert_eq!(
        logs,
        [
            format!("Connecting to the IRC server irc.test.invalid:{port} without TLS."),
            "Registered with the IRC server as \"OneUptime\".".to_string(),
            "Joined #ops.".to_string(),
            "Sent 2 lines to #ops.".to_string(),
        ]
    );
    Ok(())
}

/// A long message of the day, the topic and the names of a big channel, from a server that takes a
/// moment before it reads on.
fn talkative(line: &str) -> Option<String> {
    let many = |line: &str| [line; 300].join("\n");
    if line.starts_with("USER") {
        let welcome = ":irc.test 001 {nick} :Welcome";
        let day = many(":irc.test 372 {nick} :- The message of the day is a long one.");
        return Some(format!("{welcome}\n{day}\n:irc.test 376 {{nick}} :End."));
    }
    line.starts_with("JOIN").then(|| {
        let topic = ":{nick}!~o@client.test JOIN #ops\n:irc.test 332 {nick} #ops :The work";
        let names = many(":irc.test 353 {nick} = #ops :alice bob carol dave erin frank grace");
        format!("{topic}\n{names}\n:irc.test 366 {{nick}} #ops :End.\n<wait>")
    })
}

#[tokio::test]
async fn every_line_arrives_at_a_server_that_says_a_lot() -> TestResult {
    for run in 0..50 {
        let server = FakeServer::start(talkative).await?;
        let mut ask = Ask::of(&server);
        let lines: Vec<String> = (1..=IRC_MAX_LINES)
            .map(|line| format!("line {line} of {IRC_MAX_LINES}"))
            .collect();
        ask.settings.text = lines.join("\n");
        let (sent, _) = ask.deliver(&server).await;
        assert_eq!(sent, Ok(()), "run {run}");
        assert_eq!(server.messages(), lines, "run {run}");
    }
    Ok(())
}

#[tokio::test]
async fn every_piece_of_a_long_line_fits_with_all_that_is_put_in_front_of_it() -> TestResult {
    let longest = "a-much-longer-bouncer-nickname";
    assert_eq!(longest.len(), 30);
    let words: Vec<String> = (0..300).map(|word| format!("word{word}")).collect();
    for (asked, given) in [
        ("OneUptime", "OneUptime"),
        (longest, longest),
        // The server's own choice, as a bouncer's.
        ("OneUptime", longest),
    ] {
        let welcome = format!(":irc.test 001 {given} :Welcome");
        let script = move |line: &str| line.starts_with("USER").then(|| welcome.clone());
        let server = FakeServer::start(script).await?;
        let mut ask = Ask::of(&server);
        ask.settings.nickname = asked.to_string();
        ask.settings.target = format!("#{}", "c".repeat(49));
        ask.settings.join_channel = false;
        ask.settings.text = words.join(" ");
        let (sent, _) = ask.deliver(&server).await;
        assert_eq!(sent, Ok(()), "{asked}, {given}");

        let heard = server.heard();
        let sent: Vec<&String> = heard
            .iter()
            .filter(|line| line.starts_with("PRIVMSG"))
            .collect();
        assert!(sent.len() > 5, "{asked}, {given}: {}", sent.len());
        // As the network passes it on, with the longest user and host name.
        let (user, host) = ("u".repeat(10), "h".repeat(63));
        let passed_on = |line: &str| format!(":{given}!{user}@{host} {line}\r\n").len();
        let command = format!("PRIVMSG {} :", ask.settings.target);
        let texts: Vec<&str> = sent
            .iter()
            .filter_map(|line| line.strip_prefix(&command))
            .collect();
        for (index, line) in sent.iter().enumerate() {
            assert!(passed_on(line) <= 512, "{asked}, {given}: {line}");
            // The next word did not fit any more.
            let next = texts.get(index + 1).and_then(|text| text.split(' ').next());
            if let Some(next) = next {
                assert!(passed_on(line) + 1 + next.len() > 512, "{asked}: {line}");
            }
        }
        assert_eq!(texts.join(" "), words.join(" "), "{asked}, {given}");
    }
    Ok(())
}

#[tokio::test]
async fn a_message_of_too_many_lines_is_cut_short_and_the_log_says_so() -> TestResult {
    let server = FakeServer::start(|_| None).await?;
    let mut ask = Ask::of(&server);
    let lines: Vec<String> = (1..=40).map(|line| format!("line {line}")).collect();
    ask.settings.text = lines.join("\n");
    let (sent, logs) = ask.deliver(&server).await;
    assert_eq!(sent, Ok(()));
    let messages = server.messages();
    assert_eq!(messages[..14], lines[..14]);
    assert_eq!(
        messages[14..],
        ["… (message cut short: it is longer than 15 IRC lines)"]
    );
    let told = [
        "Message Text is longer than 15 IRC lines. The first 14 are sent, and a last line says the message was cut short.",
        "Sent 15 lines to #ops.",
    ];
    assert_eq!(logs[logs.len() - 2..], told);
    Ok(())
}

/// The step as a workflow runs it, with this machine allowed.
async fn step(
    server: &FakeServer,
    text: &str,
) -> Result<(String, Value, Vec<String>), WorkflowError> {
    let settings = json!({
        "server": "127.0.0.1", "port": server.address.port(), "disable-tls": true,
        "channel": "#ops", "text": text
    });
    let settings = settings.as_object().cloned().unwrap_or_default();
    let policy = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let mut harness = StepHarness::new();
    let outcome = run_irc_send_message(&settings, &policy, None, &mut harness.context()).await?;
    let values = outcome.return_values.into();
    Ok((outcome.execute_port, values, harness.logs.to_vec()))
}

#[tokio::test]
async fn the_step_goes_on_by_success_only_when_the_whole_message_is_in_the_channel() -> TestResult {
    let server = FakeServer::start(talkative).await?;
    let text = "Incident #42 declared\nSeverity: Critical\nhttps://example.com/incidents/42";
    let (port, values, logs) = step(&server, text).await?;
    assert_eq!(port, "success", "{logs:?}");
    assert_eq!(values, json!({ "delivered": true, "linesSent": 3 }));
    assert_eq!(server.messages().join("\n"), text);

    // A line of the message is never a line of the session.
    let server = FakeServer::start(|_| None).await?;
    let text = "bad\r\nQUIT :now\rPRIVMSG alice :\u{1}VERSION\u{1}\n\u{2}fine\u{2}";
    let (port, values, logs) = step(&server, text).await?;
    assert_eq!(port, "success", "{logs:?}");
    assert_eq!(values, json!({ "delivered": true, "linesSent": 4 }));
    assert_eq!(
        server.messages(),
        [
            "bad",
            "QUIT :now",
            "PRIVMSG alice :VERSION",
            "\u{2}fine\u{2}"
        ]
    );
    let mut heard = server.heard();
    heard.retain(|line| line.starts_with("QUIT") || line.starts_with("PRIVMSG alice"));
    assert_eq!(heard, ["QUIT :Sent from OneUptime"]);

    let refusal = ":irc.test 404 {nick} #ops :Cannot send to channel";
    let server = FakeServer::start(answering("PRIVMSG", refusal)).await?;
    let (port, values, logs) = step(&server, text).await?;
    let reason = "Could not send to #ops: Cannot send to channel.";
    assert_eq!(port, "error");
    assert_eq!(values, json!({ "error": reason }));
    assert_eq!(logs.last().map(String::as_str), Some(reason));
    Ok(())
}

#[tokio::test]
async fn a_message_the_server_refuses_fails_with_its_reason() -> TestResult {
    for number in [
        "401", "403", "404", "407", "411", "412", "413", "415", "437", "442", "477", "482", "408",
    ] {
        let refusal = format!(":irc.test {number} {{nick}} #ops :Not in this channel");
        let refused = move |line: &str| line.starts_with("PRIVMSG").then(|| refusal.clone());
        let sent = outcome(refused, |_| {}).await?;
        assert_eq!(
            sent,
            failed("Could not send to #ops: Not in this channel."),
            "{number}"
        );
    }
    let not_sent = "FAIL PRIVMSG MESSAGE_REJECTED #ops :Message looks like spam";
    let colours = ":irc.test 408 {nick} #ops :No colors here. Not sent: \u{3}04,01red\u{3}";
    for (answer, joins, error) in [
        (not_sent, true, "Could not send to #ops: Message looks like spam."),
        (colours, true, "Could not send to #ops: No colors here. Not sent: red."),
        (
            ":irc.test 404 {nick} #ops :Cannot send to channel",
            false,
            "Could not send to #ops: Cannot send to channel. The channel may take messages from its members only: turn off Send Without Joining.",
        ),
    ] {
        let ask = move |ask: &mut Ask| ask.settings.join_channel = joins;
        assert_eq!(outcome(answering("PRIVMSG", answer), ask).await?, failed(error));
    }
    // Not about this channel, and no refusal at all.
    for answer in [
        ":irc.test 480 {nick} #elsewhere :Cannot join channel (+j)",
        ":irc.test 301 {nick} alice :Gone fishing",
        "PING :still-there",
    ] {
        let sent = outcome(answering("PRIVMSG", answer), |_| {}).await?;
        assert_eq!(sent, Ok(()), "{answer}");
    }
    Ok(())
}

#[tokio::test]
async fn the_first_refused_line_is_the_last_that_is_sent() -> TestResult {
    let refusal = ":irc.test 404 {nick} #ops :Cannot send to channel";
    let server = FakeServer::start(answering("PRIVMSG", refusal)).await?;
    let mut ask = Ask::of(&server);
    ask.settings.text = "one\ntwo\nthree".to_string();
    ask.pace.burst = 1;
    ask.pace.interval = Duration::from_secs(5);
    let (sent, _) = ask.deliver(&server).await;
    assert_eq!(
        sent,
        failed("Could not send to #ops: Cannot send to channel.")
    );
    assert_eq!(server.messages(), ["one"]);
    Ok(())
}

/// ZNC and soju answer a PING themselves, before the network has answered the lines before it.
#[tokio::test]
async fn a_refusal_a_moment_after_the_pong_still_fails_and_the_end_of_the_link_does_not(
) -> TestResult {
    let pong = ":irc.test PONG irc.test :{last}\n";
    let refusal = ":irc.test 404 {nick} #ops :Cannot send to channel";
    let closing = "ERROR :Closing Link: client.test (K-Lined: spam)\n<hang up>";
    let refused = failed("Could not send to #ops: Cannot send to channel.");
    for (after, end) in [
        (format!("<wait>\n{refusal}"), refused.clone()),
        (format!("{refusal}\n{closing}"), refused),
        (closing.to_string(), Ok(())),
        (format!("<wait>\n{closing}"), Ok(())),
        ("<hang up>".to_string(), Ok(())),
        ("HTTP/1.1 400 Bad Request".to_string(), Ok(())),
    ] {
        let answer = format!("{pong}{after}");
        let script = move |line: &str| line.starts_with("PING").then(|| answer.clone());
        assert_eq!(outcome(script, listening_on).await?, end, "{after}");
    }
    // Out of time while it listens: the message is in the channel all the same.
    let listens_long = |ask: &mut Ask| {
        in_a_moment(ask);
        ask.pace.refusal_grace = Duration::from_secs(60);
    };
    assert_eq!(outcome(|_| None, listens_long).await?, Ok(()));
    Ok(())
}

#[tokio::test]
async fn a_server_that_stays_after_the_quit_is_left_after_two_seconds() -> TestResult {
    let server = FakeServer::start(answering("QUIT", "")).await?;
    let ask = Ask::of(&server);
    let started = Instant::now();
    assert_eq!(ask.deliver(&server).await.0, Ok(()));
    let took = started.elapsed();
    assert!(took >= QUIT_GRACE && took < QUIT_GRACE * 4, "{took:?}");
    Ok(())
}

#[tokio::test]
async fn a_join_the_server_refuses_says_why() -> TestResult {
    for (answer, error) in [
        (
            ":irc.test 475 {nick} #ops :Cannot join channel (+k) - bad key",
            "Could not join #ops: Cannot join channel (+k) - bad key. Check Channel Key.",
        ),
        (
            ":irc.test 474 {nick} #ops :Cannot join channel (+b)",
            "Could not join #ops: Cannot join channel (+b).",
        ),
        // Solanum's own number for a channel that throttles joins.
        (
            ":irc.test 480 {nick} #ops :Throttle exceeded",
            "Could not join #ops: Throttle exceeded.",
        ),
        (
            ":irc.test FAIL JOIN CHANNEL_RENAMED #ops :This channel has moved",
            "Could not join #ops: This channel has moved.",
        ),
        // A channel the server puts everybody in is not the one that was asked for.
        (
            ":{nick}!~o@client.test JOIN #welcome\n:irc.test 473 {nick} #ops :Invite only",
            "Could not join #ops: Invite only.",
        ),
        (
            "<hang up>",
            "The IRC server {server} closed the connection while joining #ops.",
        ),
        (
            "ERROR :Closing Link: (Flood)",
            "The IRC server closed the connection: Closing Link: (Flood).",
        ),
    ] {
        let sent = outcome(answering("JOIN", answer), |_| {}).await?;
        assert_eq!(sent, failed(error), "{answer}");
    }
    let sent = outcome(answering("JOIN", ""), in_a_moment).await?;
    assert_eq!(sent, failed("Timed out after 1 second while joining #ops."));
    Ok(())
}

#[tokio::test]
async fn a_channels_key_and_the_servers_names_for_the_client_are_followed() -> TestResult {
    let renamed = ":OneUptime!~o@client.test NICK :Guest47\n\
        :guest47!~o@client.test JOIN #OPS\n:irc.test 366 Guest47 #ops :End.";
    let server = FakeServer::start(answering("JOIN", renamed)).await?;
    let mut ask = Ask::of(&server);
    ask.settings.channel_key = Some("hunter2".to_string());
    assert_eq!(ask.deliver(&server).await.0, Ok(()));
    assert!(server.heard().contains(&"JOIN #ops hunter2".to_string()));

    let cut = ":irc.test 001 OneUpt :Welcome OneUpt";
    let joined = ":OneUpt!~o@client.test JOIN #ops";
    let script = move |line: &str| match line.split(' ').next() {
        Some("USER") => Some(cut.to_string()),
        Some("JOIN") => Some(joined.to_string()),
        _ => None,
    };
    let server = FakeServer::start(script).await?;
    let (sent, logs) = Ask::of(&server).deliver(&server).await;
    assert_eq!(sent, Ok(()));
    assert_eq!(logs[1], "Registered with the IRC server as \"OneUpt\".");
    Ok(())
}

#[tokio::test]
async fn sasl_signs_in_before_the_server_lets_the_client_in() -> TestResult {
    let server = FakeServer::start(|_| None).await?;
    let mut ask = Ask::of(&server);
    sasl(&mut ask);
    ask.settings.server_password = Some("correct horse".to_string());
    let (sent, logs) = ask.deliver(&server).await;
    assert_eq!(sent, Ok(()));
    let credentials = base64::engine::general_purpose::STANDARD.encode("bot\0bot\0correct horse");
    assert_eq!(
        server.heard()[..9],
        [
            "CAP LS 302".to_string(),
            "PASS :correct horse".to_string(),
            "NICK OneUptime".to_string(),
            "USER oneuptime 0 * :OneUptime".to_string(),
            "CAP REQ :sasl".to_string(),
            "AUTHENTICATE PLAIN".to_string(),
            format!("AUTHENTICATE {credentials}"),
            "CAP END".to_string(),
            "JOIN #ops".to_string(),
        ]
    );
    assert_eq!(logs[1], "Signed in with SASL as \"bot\".");
    assert!(!logs.join("\n").contains("horse"));

    // The list can come over several lines, and need not name the mechanisms.
    let parts = ":irc.test CAP * LS * :away-notify\n:irc.test CAP * LS :sasl server-time";
    assert_eq!(outcome(answering("CAP LS", parts), sasl).await?, Ok(()));

    let no_sasl = "The IRC server {server} does not support SASL. Remove SASL Username and SASL Password, or use Server Password if the server takes one.";
    for (start, answer, error) in [
        ("CAP LS", ":irc.test 421 * CAP :Unknown command", no_sasl),
        ("USER", ":irc.test 001 {nick} :Welcome", no_sasl),
        (
            "CAP LS",
            ":irc.test CAP * LS :multi-prefix",
            "The IRC server {server} does not offer SASL. Remove SASL Username and SASL Password, or use Server Password if the server takes one.",
        ),
        (
            "CAP LS",
            ":irc.test CAP * LS :sasl=EXTERNAL,SCRAM-SHA-256",
            "The IRC server {server} does not offer SASL PLAIN, which is the sign-in this step uses. It offers EXTERNAL, SCRAM-SHA-256.",
        ),
        (
            "CAP REQ",
            ":irc.test CAP * NAK :sasl",
            "The IRC server {server} refused to start SASL.",
        ),
        (
            "AUTHENTICATE Y",
            ":irc.test 904 {nick} :SASL authentication failed",
            "SASL sign-in failed: SASL authentication failed. Check SASL Username and SASL Password.",
        ),
    ] {
        assert_eq!(outcome(answering(start, answer), sasl).await?, failed(error), "{answer}");
    }
    Ok(())
}

#[test]
fn sasl_credentials_go_in_pieces_of_400_bytes_and_an_exact_fit_ends_with_a_plus() -> TestResult {
    // The lengths of the pieces: 300 bytes are 400 characters of base64, and "+" follows them.
    for (username, password, lengths) in [
        ("bot", "secret".to_string(), vec![20]),
        ("tencharbot", "p".repeat(278), vec![400, 1]),
        ("oneuptimebot", "k".repeat(300), vec![400, 36]),
    ] {
        let lines = sasl_authenticate_lines(username, &password);
        let pieces: Vec<&str> = lines
            .iter()
            .filter_map(|line| line.strip_prefix("AUTHENTICATE "))
            .collect();
        let sent: Vec<usize> = pieces.iter().map(|piece| piece.len()).collect();
        assert_eq!(sent, lengths);
        let encoded: String = pieces.into_iter().filter(|piece| *piece != "+").collect();
        let credentials = base64::engine::general_purpose::STANDARD.decode(encoded)?;
        let expected = format!("{username}\0{username}\0{password}");
        assert_eq!(String::from_utf8(credentials)?, expected);
    }
    Ok(())
}

#[tokio::test]
async fn a_taken_nickname_gives_way_to_the_next_one() -> TestResult {
    let taken = |line: &str| {
        matches!(line, "NICK OneUptime" | "NICK OneUptime_")
            .then(|| ":irc.test 433 * OneUptime :Nickname is already in use.".to_string())
    };
    let server = FakeServer::start(taken).await?;
    let (sent, logs) = Ask::of(&server).deliver(&server).await;
    assert_eq!(sent, Ok(()));
    assert_eq!(
        logs[1..4],
        [
            "The nickname \"OneUptime\" is taken. Trying \"OneUptime_\".",
            "The nickname \"OneUptime_\" is taken. Trying \"OneUptime__\".",
            "Registered with the IRC server as \"OneUptime__\".",
        ]
    );

    // Refused as it is set, and refused only for what was added to it.
    let refused = ":irc.test 432 * x :Erroneous Nickname";
    let sent = outcome(answering("NICK", refused), |_| {}).await?;
    let error = "The IRC server refused the nickname \"OneUptime\": Erroneous Nickname. Set another Nickname.";
    assert_eq!(sent, failed(error));
    let only_nine = move |line: &str| match line.strip_prefix("NICK ") {
        Some("OneUptime") => Some(":irc.test 433 * OneUptime :In use.".to_string()),
        Some(longer) if longer.len() > 9 => Some(refused.to_string()),
        _ => None,
    };
    let server = FakeServer::start(only_nine).await?;
    assert_eq!(Ask::of(&server).deliver(&server).await.0, Ok(()));
    assert!(server.heard().contains(&"NICK OneUptim_".to_string()));

    let error = outcome(answering("NICK", ":irc.test 433 * x :In use."), |_| {}).await?;
    let error = error.err().unwrap_or_default();
    assert!(
        error.starts_with("Every nickname tried is taken or refused on this IRC server: OneUptime, OneUptime_, OneUptime__, OneUptime"),
        "{error}"
    );
    Ok(())
}

#[test]
fn the_nicknames_tried_are_nicknames_and_none_comes_twice() {
    for nickname in ["a", "ab", "Bot_", "OneUptime", &"x".repeat(30)] {
        let candidates = nickname_candidates(nickname);
        assert_eq!(candidates[0], nickname);
        for (index, candidate) in candidates.iter().enumerate() {
            assert_eq!(nickname_problem(candidate), None);
            assert!(!candidates[..index].contains(candidate), "{candidate}");
        }
    }
    let candidates = nickname_candidates("OneUptime");
    assert_eq!(candidates[1..3], ["OneUptime_", "OneUptime__"]);
    assert_eq!(candidates[4], "OneUptim_");
    assert_eq!(candidates[5].len(), "OneUptime".len());
}

#[tokio::test]
async fn a_server_that_does_not_let_the_client_in_says_why() -> TestResult {
    let password = |ask: &mut Ask| ask.settings.server_password = Some("wrong".to_string());
    let banned = ":irc.test 465 * :You are banned from this server- Abuse";
    let wrong = ":irc.test 464 * :Password incorrect";
    let sent = outcome(answering("USER", wrong), password).await?;
    let refused = "The IRC server refused the connection: Password incorrect.";
    assert_eq!(sent, failed(&format!("{refused} Check Server Password.")));
    for (answer, error) in [
        (
            wrong,
            format!("{refused} It needs a password: fill in Server Password."),
        ),
        (
            banned,
            "The IRC server refused the connection: You are banned from this server- Abuse."
                .to_string(),
        ),
        (
            "ERROR :Closing Link: 203.0.113.9 (K-Lined: Spam)\n<hang up>",
            "The IRC server closed the connection: Closing Link: 203.0.113.9 (K-Lined: Spam)."
                .to_string(),
        ),
        (
            "<hang up>",
            "The IRC server {server} closed the connection without a word. If the port takes TLS connections (6697 usually does), turn off Disable TLS."
                .to_string(),
        ),
    ] {
        let sent = outcome(answering("USER", answer), |_| {}).await?;
        assert_eq!(sent, failed(&error), "{answer}");
    }
    let sent = outcome(answering("USER", ""), in_a_moment).await?;
    let error = "Timed out after 1 second while registering with the IRC server {server}.";
    assert_eq!(sent, failed(error));

    // A server that wants a PING answered before it lets the client in.
    let cookie = |line: &str| match line {
        "USER oneuptime 0 * :OneUptime" => Some("PING :cookie-1234".to_string()),
        "PONG :cookie-1234" => Some(":irc.test 001 {nick} :Welcome".to_string()),
        _ => None,
    };
    assert_eq!(outcome(cookie, |_| {}).await?, Ok(()));
    Ok(())
}

#[tokio::test]
async fn a_server_that_answers_no_ping_leaves_it_open_whether_the_message_arrived() -> TestResult {
    let sent = outcome(answering("PING", ""), in_a_moment).await?;
    let error = "The IRC server {server} did not confirm the message within 1 second. It may have been delivered.";
    assert_eq!(sent, failed(error));
    Ok(())
}

#[tokio::test]
async fn what_is_not_an_irc_server_is_told_without_its_words() -> TestResult {
    let not_irc = "The server at {server} did not answer like an IRC server. Check IRC Server, Port and Disable TLS.";
    let long = format!(":irc.test NOTICE * :{}", "x".repeat(9_000));
    let flood = vec![format!(":irc.test NOTICE * :{}", "x".repeat(480)); 2_300].join("\n");
    let too_much = "The IRC server {server} sent more than OneUptime reads from one connection.";
    for (answer, error) in [
        ("HTTP/1.1 400 Bad Request\nContent-Length: 0", not_irc),
        ("SSH-2.0-OpenSSH_9.6p1", not_irc),
        ("-ERR unknown command 'NICK'", not_irc),
        ("PING :abc\rQUIT :injected", not_irc),
        (long.as_str(), not_irc),
        (flood.as_str(), too_much),
    ] {
        let answer = answer.to_string();
        let shown: String = answer.chars().take(60).collect();
        let script = move |line: &str| (line == "CONNECTED").then(|| answer.clone());
        assert_eq!(outcome(script, |_| {}).await?, failed(error), "{shown}");
    }
    Ok(())
}

#[tokio::test]
async fn only_the_addresses_it_was_given_are_dialled() -> TestResult {
    let server = FakeServer::start(|_| None).await?;
    let mut ask = Ask::of(&server);
    let port = ask.settings.port;
    let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let also_closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let (nobody, nor_here) = (closed.local_addr()?, also_closed.local_addr()?);
    drop((closed, also_closed));
    let mut logs = StepLog::default();
    let addresses = [nobody, server.address];
    let sent = deliver(
        &ask.settings,
        &addresses,
        None,
        ask.timeout,
        ask.pace,
        &mut logs,
    );
    assert_eq!(sent.await, Ok(1));

    let refused = format!("connect ECONNREFUSED {nobody}; connect ECONNREFUSED {nor_here}");
    let addresses = [nobody, nor_here];
    for (host, name) in [
        ("irc.test.invalid", format!("irc.test.invalid:{port}")),
        ("::1", format!("[::1]:{port}")),
    ] {
        ask.settings.host = host.to_string();
        let sent = deliver(
            &ask.settings,
            &addresses,
            None,
            ask.timeout,
            ask.pace,
            &mut logs,
        );
        let error = format!("Could not connect to the IRC server {name}: {refused}.");
        assert_eq!(sent.await, Err(error));
    }
    Ok(())
}

#[test]
fn a_line_is_read_as_irc_or_not_at_all() {
    let message = |source: &str, command: &str, params: &[&str]| {
        Some(Message {
            source: source.to_string(),
            command: command.to_string(),
            params: params.iter().map(|param| (*param).to_string()).collect(),
        })
    };
    for (line, read) in [
        ("PING :a b", message("", "PING", &["a b"])),
        (
            "privmsg #ops  hi :",
            message("", "PRIVMSG", &["#ops", "hi", ""]),
        ),
        (
            "@time=1 :alice!a@example.com  433 * x :In use: x",
            message("alice!a@example.com", "433", &["*", "x", "In use: x"]),
        ),
        ("", None),
        (":source-only", None),
        ("@tags-only", None),
        ("4333 x", None),
        ("PING2 x", None),
    ] {
        assert_eq!(Message::parse(line), read, "{line}");
    }
    for (source, nickname) in [
        ("alice!a@example.com", "alice"),
        ("alice@example.com", "alice"),
        ("irc.test", "irc.test"),
    ] {
        let message = Message::parse(&format!(":{source} PING x"));
        assert_eq!(message.as_ref().map(Message::nickname), Some(nickname));
    }
    assert!(is_same_name("#Ops[1]\\~", "#ops{1}|^"));
    assert!(!is_same_name("#ops", "#ops2"));
}

#[test]
fn a_servers_words_are_quoted_without_codes_and_cut_to_a_sentence() {
    for (text, quoted) in [
        (
            "\u{2}Cannot\u{2} join \u{3}04,01channel\u{f}\u{7} \u{3}12(+b)\u{3} \u{4}ff0000,00ff00now",
            "Cannot join channel (+b) now".to_string(),
        ),
        ("\u{3}4,then", ",then".to_string()),
        ("x".repeat(5_000).as_str(), format!("{}…", "x".repeat(200))),
        ("\u{3}", String::new()),
    ] {
        assert_eq!(quotable(text), quoted);
    }
    let message = Message::parse(":irc.test 404 OneUptime \u{3}");
    assert_eq!(
        message.map(|message| message.reply()),
        Some("reply 404".to_string())
    );
}
