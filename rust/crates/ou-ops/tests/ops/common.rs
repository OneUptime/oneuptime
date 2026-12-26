//! What the tests share: a runner that runs nothing, a console that keeps
//! what is said, and a fake OneUptime to ask.

use std::cell::RefCell;
use std::io::Cursor;
use std::net::SocketAddr;

use ou_ops::console::Console;
use ou_ops::runner::{Command, Finished, Runner};

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Answers each command with the first answer whose prefix its shown form
/// starts with, and keeps every command it was asked to run.
#[derive(Debug, Default)]
pub struct FakeRunner {
    pub answers: Vec<(String, Finished)>,
    pub seen: RefCell<Vec<Command>>,
}

impl FakeRunner {
    pub fn new(answers: &[(&str, Finished)]) -> Self {
        Self {
            answers: answers
                .iter()
                .map(|(prefix, finished)| (prefix.to_string(), finished.clone()))
                .collect(),
            seen: RefCell::new(Vec::new()),
        }
    }

    pub fn shown(&self) -> Vec<String> {
        self.seen.borrow().iter().map(Command::shown).collect()
    }
}

impl Runner for FakeRunner {
    fn run(&self, command: &Command) -> Finished {
        self.seen.borrow_mut().push(command.clone());
        let shown = command.shown();
        self.answers
            .iter()
            .find(|(prefix, _)| shown.starts_with(prefix.as_str()))
            .map_or_else(
                || Finished::not_run("not-found"),
                |(_, finished)| finished.clone(),
            )
    }
}

/// What a console was told, and what it reads.
#[derive(Debug, Default)]
pub struct Terminal {
    pub out: Vec<u8>,
    pub err: Vec<u8>,
    pub input: Cursor<Vec<u8>>,
}

impl Terminal {
    pub fn answering(input: &str) -> Self {
        Self {
            input: Cursor::new(input.as_bytes().to_vec()),
            ..Self::default()
        }
    }

    pub fn console(&mut self) -> Console<'_> {
        Console::new(&mut self.out, &mut self.err, &mut self.input)
    }

    pub fn said(&self) -> String {
        String::from_utf8_lossy(&self.out).into_owned()
    }

    pub fn warned(&self) -> String {
        String::from_utf8_lossy(&self.err).into_owned()
    }
}

/// A placeholder config.example.env ships, made at run time.
pub fn placeholder() -> String {
    ["please", "change", "this"].join("-")
}

/// Serves `router` on 127.0.0.1; its address. The server stops with the test's runtime.
pub async fn serve(router: axum::Router) -> Result<SocketAddr, std::io::Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(address)
}

/// A port nothing listens on: one the system gave and took back.
pub async fn closed_port() -> Result<u16, std::io::Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    Ok(listener.local_addr()?.port())
}

/// A OneUptime whose every part answers, as ONEUPTIME_HTTP_PORT names it.
pub async fn oneuptime_that_answers() -> Result<String, std::io::Error> {
    let everything = axum::Router::new().fallback(|| async { "up" });
    Ok(serve(everything).await?.to_string())
}
