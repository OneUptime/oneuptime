//! Reads an Oracle database that a project named, in a process of its own.
//!
//! An Oracle server says of what type each column is, and sends a JSON value as a tree whose
//! parts name one another by their place. The driver (`oracledb`) follows those places by calling
//! itself, without a limit, before anybody sees the value: a server that sends one that goes on
//! without end, or in a circle, uses up the stack of the thread that reads it, which ends the
//! whole process. So the driver runs in a process started for the one connection, the server's
//! own binary with [`READ_ORACLE_FLAG`], and an answer that ends that process is an error of the
//! database it came from ([`OracleReader`]).
//!
//! The two speak in lines of JSON (`channel`) on the process's standard input and output. It gets
//! none of the server's settings, and ends when its standard input does.

mod channel;
mod session;

use channel::{Answer, Ask};
use ou_database_agent::rows::{Cell, Row};
use serde::{Deserialize, Serialize};
use session::Session;
use std::fmt;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::process::{Child, ChildStdout, Command, ExitCode, Stdio};
use std::time::Duration;

/// The argument that makes the server's binary read one Oracle database and nothing else.
pub const READ_ORACLE_FLAG: &str = "--read-oracle";

/// What the driver reads of its process's environment. The process gets nothing else of it.
const PASSED_ON: [&str; 4] = ["ORACLE_HOME", "ORA_SDTZ", "TNS_ADMIN", "TZ"];

/// The most a statement's rows may take on their way.
const MAX_ANSWER_BYTES: u64 = 256 * 1024 * 1024;

/// The most memory the process may use. A value may name its parts many times over, so it can
/// need far more than it took on its way.
#[cfg(unix)]
const MAX_MEMORY_BYTES: u64 = 1024 * 1024 * 1024;

const ENDED: &str = "The process that reads this Oracle database ended before it had answered. The database may have sent something that cannot be read.";

/// Where an Oracle database is, and as whom to read it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Login {
    /// The user.
    pub user: String,
    /// The user's password.
    pub password: String,
    /// `host:port/service` or a TNS descriptor.
    pub connect_string: String,
    /// How long the connection may take to come about.
    pub connect_timeout: Duration,
    /// How long the server may take for each answer.
    pub statement_timeout: Duration,
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Login")
            .field("user", &self.user)
            .field("connect_string", &self.connect_string)
            .finish_non_exhaustive()
    }
}

/// A value for one of a statement's places (`:1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Bind {
    /// A whole number.
    Int(i64),
    /// Text.
    Text(String),
}

/// A connection to an Oracle database, held by a process of its own. What it does blocks the
/// thread.
#[derive(Debug)]
pub struct OracleReader {
    /// With its standard input.
    process: Child,
    answers: BufReader<ChildStdout>,
}

impl OracleReader {
    /// Signs in, from a process of this program started with [`READ_ORACLE_FLAG`].
    pub fn connect(login: Login) -> Result<Self, String> {
        let program = std::env::current_exe().map_err(|error| not_started(&error))?;
        let mut command = Command::new(program);
        command.arg(READ_ORACLE_FLAG);
        Self::connect_through(command, login)
    }

    /// Signs in, from the process `command` starts.
    pub fn connect_through(mut command: Command, login: Login) -> Result<Self, String> {
        let passed_on =
            std::env::vars_os().filter(|(name, _)| PASSED_ON.iter().any(|on| name == on));
        let mut process = command
            .env_clear()
            .envs(passed_on)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| not_started(&error))?;
        let answers = process.stdout.take().ok_or(ENDED)?;
        let mut reader = Self {
            process,
            answers: BufReader::new(answers),
        };
        reader.ask(&Ask::Connect(login))?;
        Ok(reader)
    }

    /// The rows of `sql`, at most `max_rows`, read in a transaction that can change nothing. Their
    /// columns' names are in lower case.
    pub fn query(
        &mut self,
        sql: String,
        binds: Vec<Bind>,
        max_rows: usize,
    ) -> Result<Vec<Row>, String> {
        self.ask(&Ask::Query {
            sql,
            binds,
            max_rows,
        })
    }

    /// Signs off, and waits for the process to end.
    pub fn close(mut self) {
        // This closes its standard input first.
        let _ = self.process.wait();
    }

    /// The rows the process answers `ask` with.
    fn ask(&mut self, ask: &Ask) -> Result<Vec<Row>, String> {
        let asks = self.process.stdin.as_mut().ok_or(ENDED)?;
        channel::write(ask, asks).map_err(|_| ENDED)?;
        let mut rows = Vec::new();
        let mut room = MAX_ANSWER_BYTES;
        loop {
            match channel::read_answer(&mut self.answers, &mut room)? {
                Answer::Row(cells) => rows.push(Row {
                    cells: cells
                        .into_iter()
                        .map(|(name, cell)| (name, Cell::from(cell)))
                        .collect(),
                }),
                Answer::Done => return Ok(rows),
                Answer::Failed(why) => return Err(why),
            }
        }
    }
}

impl Drop for OracleReader {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn not_started(error: &io::Error) -> String {
    format!("The process that reads an Oracle database could not be started: {error}")
}

/// What the process started with [`READ_ORACLE_FLAG`] does, on its standard input and output.
pub fn read_oracle() -> ExitCode {
    #[cfg(unix)]
    limit_this_process();
    let answers = BufWriter::new(io::stdout().lock());
    match serve(io::stdin().lock(), answers, session::connect) {
        Ok(()) => ExitCode::SUCCESS,
        // The server is gone, and nobody is left to be told.
        Err(_) => ExitCode::FAILURE,
    }
}

/// Keeps a process that an answer brings to its end from taking the server's memory with it, and
/// from leaving its own, with a password in it, on the disk.
#[cfg(unix)]
fn limit_this_process() {
    use rustix::process::{setrlimit, Resource, Rlimit};

    for (resource, most) in [(Resource::Data, MAX_MEMORY_BYTES), (Resource::Core, 0)] {
        let limit = Rlimit {
            current: Some(most),
            maximum: Some(most),
        };
        // It is refused only where a lower limit holds already.
        let _ = setrlimit(resource, limit);
    }
}

/// Answers all of `asks`, and signs off after the last.
fn serve<S: Session>(
    asks: impl BufRead,
    mut answers: impl Write,
    connect: impl Fn(Login) -> Result<S, String>,
) -> io::Result<()> {
    let mut session = None;
    for ask in asks.lines() {
        let answered = match serde_json::from_str(&ask?)? {
            Ask::Connect(login) => connect(login).map(|opened| session = Some(opened)),
            Ask::Query {
                sql,
                binds,
                max_rows,
            } => match &session {
                Some(session) => answer_query(session, &sql, &binds, max_rows, &mut answers)?,
                None => Err("Nobody has signed in.".to_string()),
            },
        };
        let end = answered.map_or_else(Answer::Failed, |()| Answer::Done);
        channel::write(&end, &mut answers)?;
        answers.flush()?;
    }
    if let Some(session) = session {
        session.close();
    }
    Ok(())
}

/// Writes the rows of a statement, or says why there are none, or no more.
fn answer_query(
    session: &impl Session,
    sql: &str,
    binds: &[Bind],
    max_rows: usize,
    answers: &mut impl Write,
) -> io::Result<Result<(), String>> {
    if let Err(why) = session.begin_read_only() {
        return Ok(Err(why));
    }
    let read = match session.query(sql, binds) {
        Ok(rows) => {
            let mut read = Ok(());
            for row in rows.take(max_rows) {
                match row {
                    Ok(cells) => channel::write(&Answer::Row(sent(cells)), answers)?,
                    Err(why) => {
                        read = Err(why);
                        break;
                    }
                }
            }
            read
        }
        Err(why) => Err(why),
    };
    session.rollback();
    Ok(read)
}

fn sent(cells: Vec<(String, Cell)>) -> Vec<(String, channel::SentCell)> {
    let of = |(name, cell): (String, Cell)| (name.to_lowercase(), cell.into());
    cells.into_iter().map(of).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use session::Rows;
    use std::cell::{Cell as Counter, RefCell};
    use std::rc::Rc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A database that answers `select` with three rows, and what was done to it.
    #[derive(Clone, Default)]
    struct FakeSession {
        fails_to_begin: bool,
        did: Rc<RefCell<Vec<String>>>,
        read: Rc<Counter<usize>>,
    }

    impl FakeSession {
        fn note(&self, what: &str) {
            self.did.borrow_mut().push(what.to_string());
        }
    }

    impl Session for FakeSession {
        fn begin_read_only(&self) -> Result<(), String> {
            self.note("begin");
            if self.fails_to_begin {
                return Err("ORA-01453: SET TRANSACTION must be first".to_string());
            }
            Ok(())
        }

        fn query(&self, sql: &str, binds: &[Bind]) -> Result<Rows<'_>, String> {
            self.note(&format!("{sql} {binds:?}"));
            if sql == "refused" {
                return Err("ORA-00942: table or view does not exist".to_string());
            }
            let breaks_off = sql == "breaks off";
            Ok(Box::new((0..3).map(move |at| {
                self.read.set(self.read.get() + 1);
                if breaks_off && at == 1 {
                    return Err("ORA-03113: end-of-file on communication channel".to_string());
                }
                Ok(vec![("TABLE_NAME".to_string(), Cell::Int(at))])
            })))
        }

        fn rollback(&self) {
            self.note("rollback");
        }

        fn close(self) {
            self.note("close");
        }
    }

    fn login() -> Login {
        Login {
            user: "reader".to_string(),
            password: "secret".to_string(),
            connect_string: "127.0.0.1:1/ORCL".to_string(),
            connect_timeout: Duration::from_secs(10),
            statement_timeout: Duration::from_secs(10),
        }
    }

    fn query(sql: &str) -> Ask {
        Ask::Query {
            sql: sql.to_string(),
            binds: vec![Bind::Int(7), Bind::Text("a\nb".to_string())],
            max_rows: 2,
        }
    }

    /// What `session` answers to `asks`, each line of it.
    fn answers(
        session: &FakeSession,
        asks: &[Ask],
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let mut asked = Vec::new();
        for ask in asks {
            channel::write(ask, &mut asked)?;
        }
        let mut answered = Vec::new();
        serve(asked.as_slice(), &mut answered, |_| Ok(session.clone()))?;
        Ok(String::from_utf8(answered)?
            .lines()
            .map(String::from)
            .collect())
    }

    #[test]
    fn a_query_is_read_in_a_transaction_that_changes_nothing_and_up_to_its_limit() -> TestResult {
        let session = FakeSession::default();
        let answered = answers(&session, &[Ask::Connect(login()), query("select")])?;
        assert_eq!(
            answered,
            [
                r#""Done""#,
                r#"{"Row":[["table_name",{"Int":0}]]}"#,
                r#"{"Row":[["table_name",{"Int":1}]]}"#,
                r#""Done""#,
            ]
        );
        let select = r#"select [Int(7), Text("a\nb")]"#;
        assert_eq!(
            *session.did.borrow(),
            ["begin", select, "rollback", "close"]
        );
        assert_eq!(session.read.get(), 2);
        Ok(())
    }

    #[test]
    fn what_goes_wrong_is_answered_and_the_next_query_is_read() -> TestResult {
        let session = FakeSession::default();
        let asks = [
            Ask::Connect(login()),
            query("refused"),
            query("breaks off"),
            query("select"),
        ];
        let answered = answers(&session, &asks)?.join("\n");
        let refused = answered.find("ORA-00942").ok_or("not refused")?;
        let broken = answered.find("ORA-03113").ok_or("not broken off")?;
        assert!(
            refused < broken && answered.ends_with(r#""Done""#),
            "{answered}"
        );
        let did = session.did.borrow().join(" ");
        assert_eq!(did.matches("rollback").count(), 3, "{did}");
        Ok(())
    }

    #[test]
    fn a_query_whose_transaction_does_not_begin_is_not_run() -> TestResult {
        let session = FakeSession {
            fails_to_begin: true,
            ..FakeSession::default()
        };
        let answered = answers(&session, &[Ask::Connect(login()), query("select")])?;
        assert!(answered[1].contains("ORA-01453"), "{answered:?}");
        assert_eq!(*session.did.borrow(), ["begin", "close"]);
        Ok(())
    }

    #[test]
    fn a_query_before_anybody_signed_in_is_an_error() -> TestResult {
        let answered = answers(&FakeSession::default(), &[query("select")])?;
        assert!(answered[0].contains("Nobody has signed in"), "{answered:?}");
        Ok(())
    }

    #[test]
    fn a_login_shows_no_password() {
        let shown = format!("{:?}", login());
        assert!(
            shown.contains("reader") && !shown.contains("secret"),
            "{shown}"
        );
    }
}
