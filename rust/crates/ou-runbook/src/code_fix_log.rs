//! The log a code-fix task writes to its page while it runs: each line goes to
//! `/api/ai-agent-task-log/create-log` as it is written, in order, so the task page shows
//! every step as it happens rather than nothing until the end (Node's
//! `packages/Runner/Utils/TaskLogger.ts` and `Utils/CodeFixTaskLog.ts`).

use crate::code_agent::CodeFixBackendClient;
use crate::governance::SecretRedactor;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// How long [`CodeFixTaskLogger::finish`] waits for the lines still on their way.
pub const TASK_LOG_FINISH_TIMEOUT: Duration = Duration::from_secs(30);

/// A log line's severity, as `create-log` takes it (Node's `LogSeverity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskLogSeverity {
    /// `Debug`.
    Debug,
    /// `Information`.
    Information,
    /// `Warning`.
    Warning,
    /// `Error`.
    Error,
}

impl TaskLogSeverity {
    /// The word `create-log` takes.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "Debug",
            Self::Information => "Information",
            Self::Warning => "Warning",
            Self::Error => "Error",
        }
    }
}

/// One line as it is sent.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskLogLine {
    /// Its severity.
    pub severity: TaskLogSeverity,
    /// The line as the page shows it: `[time] [SEVERITY] [context] message`.
    pub message: String,
    /// The workspace tool a tool line is about.
    pub tool_name: Option<String>,
    /// That tool's arguments.
    pub tool_arguments: Option<Value>,
    /// What that tool answered.
    pub tool_result: Option<String>,
}

/// Writes lines to a task's log. Cheap to clone; every clone writes to the same log, in
/// the order the lines are written. Each line is redacted before it leaves.
#[derive(Debug, Clone)]
pub struct CodeFixTaskLog {
    context: String,
    redactor: Arc<SecretRedactor>,
    tx: mpsc::UnboundedSender<OutgoingLine>,
}

/// What the log's channel carries (kept opaque outside this module).
#[derive(Debug)]
pub struct OutgoingLine(OutgoingInner);

#[derive(Debug)]
enum OutgoingInner {
    Line(TaskLogLine),
    Flush(oneshot::Sender<()>),
}

impl OutgoingLine {
    /// The line it carries, for a caller that reads the log itself; none for the log's own
    /// marks.
    pub fn line(&self) -> Option<&TaskLogLine> {
        match &self.0 {
            OutgoingInner::Line(line) => Some(line),
            OutgoingInner::Flush(_) => None,
        }
    }
}

impl CodeFixTaskLog {
    /// A log whose lines go to `tx` (for a caller that reads them itself, as a test does).
    pub fn to_channel(
        context: impl Into<String>,
        redactor: Arc<SecretRedactor>,
    ) -> (Self, mpsc::UnboundedReceiver<OutgoingLine>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Self {
                context: context.into(),
                redactor,
                tx,
            },
            rx,
        )
    }

    /// An `Information` line.
    pub fn info(&self, message: impl AsRef<str>) {
        self.write(TaskLogSeverity::Information, message.as_ref(), None);
    }

    /// A `Warning` line.
    pub fn warning(&self, message: impl AsRef<str>) {
        self.write(TaskLogSeverity::Warning, message.as_ref(), None);
    }

    /// An `Error` line.
    pub fn error(&self, message: impl AsRef<str>) {
        self.write(TaskLogSeverity::Error, message.as_ref(), None);
    }

    /// A `Debug` line.
    #[cfg(any(test, feature = "testkit"))]
    pub fn debug(&self, message: impl AsRef<str>) {
        self.write(TaskLogSeverity::Debug, message.as_ref(), None);
    }

    /// A line about one tool call, with the tool's name, arguments and answer
    /// (Node's `TaskLogger.toolCall`).
    pub fn tool_call(&self, tool_name: &str, message: &str, arguments: &Value, result: &str) {
        self.write(
            TaskLogSeverity::Information,
            message,
            Some((tool_name, arguments, result)),
        );
    }

    fn write(&self, severity: TaskLogSeverity, message: &str, tool: Option<(&str, &Value, &str)>) {
        let message = self.redactor.redact(message, &[]);
        let line = TaskLogLine {
            severity,
            message: format_line(severity, &self.context, &message),
            tool_name: tool.map(|(name, _, _)| name.to_string()),
            tool_arguments: tool.map(|(_, arguments, _)| self.redact_value(arguments)),
            tool_result: tool.map(|(_, _, result)| self.redactor.redact(result, &[])),
        };
        tracing::debug!(severity = severity.as_str(), message = %line.message, "code-fix task log");
        // A log whose sender has stopped (the task is over) drops the line.
        let _ = self.tx.send(OutgoingLine(OutgoingInner::Line(line)));
    }

    fn redact_value(&self, value: &Value) -> Value {
        let text = self.redactor.redact(&value.to_string(), &[]);
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }
}

/// `[time] [SEVERITY] [context] message`, as Node's `TaskLogger.formatMessage` writes a
/// line: the severity upper-cased and padded to seven characters.
pub fn format_line(severity: TaskLogSeverity, context: &str, message: &str) -> String {
    let time = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S");
    let severity = severity.as_str().to_uppercase();
    let context = if context.is_empty() {
        String::new()
    } else {
        format!("[{context}] ")
    };
    format!("[{time}] [{severity:<7}] {context}{message}")
}

/// Sends a task's log lines to OneUptime, one request per line, in the order written.
#[derive(Debug)]
pub struct CodeFixTaskLogger {
    log: CodeFixTaskLog,
    sender: tokio::task::JoinHandle<()>,
}

impl CodeFixTaskLogger {
    /// Starts sending the log of `task_id`; `context` names the handler in each line.
    pub fn start(
        client: CodeFixBackendClient,
        task_id: &str,
        context: &str,
        redactor: Arc<SecretRedactor>,
    ) -> Self {
        let (log, mut rx) = CodeFixTaskLog::to_channel(context, redactor);
        let task_id = task_id.to_string();
        let sender = tokio::spawn(async move {
            while let Some(OutgoingLine(item)) = rx.recv().await {
                match item {
                    OutgoingInner::Line(line) => {
                        if let Err(err) = client.create_log(&task_id, &line).await {
                            tracing::warn!(task_id = %task_id, error = %err, "could not send a code-fix task log line");
                        }
                    }
                    OutgoingInner::Flush(ack) => {
                        let _ = ack.send(());
                    }
                }
            }
        });
        Self { log, sender }
    }

    /// A handle that writes to this log.
    pub fn log(&self) -> CodeFixTaskLog {
        self.log.clone()
    }

    /// Waits until every line written so far has been sent (or
    /// [`TASK_LOG_FINISH_TIMEOUT`] passed), then stops sending.
    pub async fn finish(self) {
        let (ack_tx, ack_rx) = oneshot::channel();
        if self
            .log
            .tx
            .send(OutgoingLine(OutgoingInner::Flush(ack_tx)))
            .is_ok()
        {
            let _ = tokio::time::timeout(TASK_LOG_FINISH_TIMEOUT, ack_rx).await;
        }
        self.sender.abort();
    }
}

/// Reads the next line of a log made with [`CodeFixTaskLog::to_channel`] (a flush request
/// is answered and passed over).
#[cfg(any(test, feature = "testkit"))]
pub async fn next_line(rx: &mut mpsc::UnboundedReceiver<OutgoingLine>) -> Option<TaskLogLine> {
    while let Some(OutgoingLine(item)) = rx.recv().await {
        match item {
            OutgoingInner::Line(line) => return Some(line),
            OutgoingInner::Flush(ack) => {
                let _ = ack.send(());
            }
        }
    }
    None
}
