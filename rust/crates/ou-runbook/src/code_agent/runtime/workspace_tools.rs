//! Workspace file/command tool runtime for `InHouseCodeAgent`.

use super::*;

/// What a tool did.
pub(super) struct Done {
    /// What the model reads of it.
    output: String,
    /// What the task's log says of it (`narration`).
    narration: String,
}

/// Runs the model's tool calls inside the workspace, behind `CodeAgentWorkspaceGuard` and
/// `RunnerSandboxDriver`, taking the arguments Node's tools take (`code_agent_tools`).
#[derive(Debug)]
pub struct WorkspaceToolRuntime {
    pub(super) copy: WorkingCopy,
    pub(super) guard: CodeAgentWorkspaceGuard,
    pub(super) sandbox: RunnerSandboxDriver,
    pub(super) redactor: Arc<SecretRedactor>,
    saved_outputs: SavedOutputs,
    /// What the last call did, as the task's log says it.
    narration: String,
    pub(super) plan: Vec<PlanStep>,
    pub(super) asked_question: Option<String>,
    pub(super) changed_files: HashSet<String>,
    pub(super) command_artifacts: HashSet<String>,
    pub(super) read_files: HashSet<String>,
    pub(super) command_max_seconds: u64,
    pub(super) run_deadline: Option<Instant>,
}

impl WorkspaceToolRuntime {
    /// The tools of the repository in `copy`; refused when its folder is no workspace.
    pub fn new(
        copy: WorkingCopy,
        sandbox: RunnerSandboxDriver,
        redactor: Arc<SecretRedactor>,
    ) -> Result<Self, CodeAgentError> {
        Ok(Self {
            guard: CodeAgentWorkspaceGuard::new(copy.path())?,
            copy,
            sandbox,
            redactor,
            saved_outputs: SavedOutputs::default(),
            narration: String::new(),
            plan: Vec::new(),
            asked_question: None,
            changed_files: HashSet::new(),
            command_artifacts: HashSet::new(),
            read_files: HashSet::new(),
            command_max_seconds: command_max_seconds(None, None),
            run_deadline: None,
        })
    }

    /// The longest a command the model runs may take: the project's Time Limit per
    /// Command, 10 minutes unless set here. A command gets 120 seconds of it, or less,
    /// unless it asks for longer (`timeout_seconds`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_command_timeout(mut self, timeout: Duration) -> Self {
        self.command_max_seconds = timeout.as_secs().max(1);
        self
    }

    /// Sets the longest a command may run, and when the run's time is up (a command never
    /// runs past it).
    pub fn set_command_limits(&mut self, max_seconds: u64, run_deadline: Option<Instant>) {
        self.command_max_seconds = max_seconds.max(1);
        self.run_deadline = run_deadline;
    }

    /// Returns any question posed via `ask_question`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn asked_question(&self) -> Option<&str> {
        self.asked_question.as_deref()
    }

    /// The plan the model keeps with `update_plan`.
    pub fn plan(&self) -> &[PlanStep] {
        &self.plan
    }

    /// Returns workspace-relative paths modified by file write/edit/delete/move tools.
    pub fn changed_files(&self) -> &HashSet<String> {
        &self.changed_files
    }

    /// Every changed or new path of the workspace, as git lists them; none where it is no
    /// git repository.
    pub(super) async fn dirty_paths(&self) -> Option<Vec<String>> {
        match git_changed_files(&self.copy, &self.redactor).await {
            Ok(paths) => Some(paths),
            Err(error) => {
                tracing::debug!("Could not list the workspace's changes: {error}");
                None
            }
        }
    }

    /// The files this run changed (Node's `getModifiedFiles`), and how many more a command
    /// produced: everything dirty in the tree, less what a command left behind that the
    /// model never wrote itself - an install's output and build artifacts, which are no part
    /// of the change. Anything the model changed with the file tools is kept, even if a
    /// command touched it afterwards. Where the workspace is no git repository, what the file
    /// tools changed.
    pub async fn modified_files(&self) -> (Vec<String>, usize) {
        let Some(dirty) = self.dirty_paths().await else {
            let mut written: Vec<String> = self.changed_files.iter().cloned().collect();
            written.sort();
            return (written, 0);
        };
        let (mut modified, artifacts): (Vec<String>, Vec<String>) =
            dirty.into_iter().partition(|path| {
                self.changed_files.contains(path) || !self.command_artifacts.contains(path)
            });
        modified.sort();
        (modified, artifacts.len())
    }

    /// What the last call did, as the task's log says it: "read src/app.ts:1-40".
    pub fn narration(&self) -> &str {
        &self.narration
    }

    /// Executes one workspace tool call and returns `(output, is_error)`.
    pub fn execute_tool<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
        allows_ask_question: bool,
        repro: &'a mut ReproductionStateMachine,
    ) -> BoxedFuture<'a, (String, bool)> {
        Box::pin(self.run_tool(name, args, allows_ask_question, repro))
    }

    pub(super) async fn run_tool(
        &mut self,
        name: &str,
        args: &Value,
        allows_ask_question: bool,
        repro: &mut ReproductionStateMachine,
    ) -> (String, bool) {
        let res = match name {
            "read_file" => self.tool_read_file(args),
            "write_file" => self.tool_write_file(args, repro),
            "edit_file" => self.tool_edit_file(args, repro),
            "delete_file" => self.tool_delete_file(args, repro),
            "move_file" => self.tool_move_file(args, repro),
            "list_directory" | "find_files" | "search_files" => self.tool_files(name, args).await,
            "git" => self.tool_git(args).await,
            "read_tool_output" => self.tool_read_tool_output(args),
            "update_plan" => self.tool_update_plan(args),
            "ask_question" => {
                if !allows_ask_question {
                    Err(CodeAgentError::WorkspaceRefused(
                        "ask_question is not enabled for this task type".to_string(),
                    ))
                } else {
                    self.tool_ask_question(args)
                }
            }
            "run_command" => self.tool_run_command(args, repro).await,
            other => Err(CodeAgentError::WorkspaceRefused(format!(
                "unknown workspace tool `{other}`"
            ))),
        };

        match res {
            Ok(done) => {
                self.narration = done.narration;
                // Only shell command output is redacted: workspace file tools (read_file,
                // search_files, etc.) must pass source code to the model verbatim so edits
                // never write "[redacted]" into the customer's repository.
                let output = if name == "run_command" {
                    self.redactor.redact(&done.output, &[])
                } else {
                    done.output
                };
                // These two show a window, which keeps to its size by itself and says where it
                // ends. Shortened as well, it would lose its middle.
                if matches!(name, "read_file" | "read_tool_output") {
                    return (output, false);
                }
                // As Node: a long output shows its start and its end; the whole of it is
                // kept for read_tool_output.
                match shorten_tool_output(&self.saved_outputs.next_id(), &output) {
                    Some(shown) => {
                        let label = narration::label(&self.redactor, name, args);
                        self.saved_outputs.keep(label, output);
                        (shown, false)
                    }
                    None => (output, false),
                }
            }
            Err(err) => {
                self.narration = narration::failed(&self.redactor, name, args, &err);
                (self.redactor.redact(&err.to_string(), &[]), true)
            }
        }
    }

    pub(super) fn tool_read_file(&mut self, args: &Value) -> Result<Done, CodeAgentError> {
        let path = req_str(args, "path")?;
        let target = self.guard.resolve_for_read(path)?;
        let rel = target.relative_path.to_string_lossy().into_owned();
        refuse_unreadable("read_file", &rel, &target.absolute_path)?;
        let bytes = fs::read(&target.absolute_path)
            .map_err(|error| file_error("read_file", &rel, error))?;
        if is_binary(&bytes) {
            return Err(
                CodeAgentError::WorkspaceRefused(format!("{path} is not a text file."))
                    .narrated(format!("read_file {rel} failed: a binary file")),
            );
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut window = read_file_window(&rel, &text, args)?;
        if matches!(text, Cow::Owned(_)) {
            window.text.push_str(&format!(
                "\n[{rel} is not UTF-8 text: what could not be read is shown as \u{FFFD}. Neither edit_file nor write_file changes it; say in your summary what should change in it.]"
            ));
        }
        let narration = match window.lines {
            Some((first, last)) => format!("read {rel}:{first}-{last}"),
            None => format!("read {rel}"),
        };
        self.read_files.insert(rel);
        Ok(Done {
            output: window.text,
            narration,
        })
    }

    fn tool_read_tool_output(&self, args: &Value) -> Result<Done, CodeAgentError> {
        let shown = read_tool_output(&self.saved_outputs, args)?;
        let id = req_str(args, "output_id")?.trim();
        let read = match shown.lines {
            Some((first, last)) => format!("read {id}:{first}-{last}"),
            None => format!(
                "searched {id} for {}",
                narration::pattern(&self.redactor, args)
            ),
        };
        let of = self.saved_outputs.label(id);
        Ok(Done {
            output: shown.text,
            narration: match of {
                Some(label) => format!("{read} ({label})"),
                None => read,
            },
        })
    }

    pub(super) fn tool_write_file(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<Done, CodeAgentError> {
        let path = req_str(args, "path")?;
        let content = req_str(args, "content").map_err(|error| {
            error.narrated(format!("refused write_file {path}: no content argument"))
        })?;
        let length = content.chars().count();
        if length > MAX_WRITE_FILE_CHARS {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "write_file exceeds max length of {MAX_WRITE_FILE_CHARS} chars"
            ))
            .narrated(format!(
                "refused write_file {path}: {length} chars exceeds the limit"
            )));
        }
        let target = self.guard.resolve_for_write(path)?;
        let rel = target.relative_path.to_string_lossy().into_owned();
        refuse_unreadable("write_file", &rel, &target.absolute_path)?;
        let unwritten = |error| file_error("write_file", &rel, error);
        if target.absolute_path.is_file() {
            let existing = fs::read(&target.absolute_path).map_err(unwritten)?;
            text_to_change(&rel, existing, "write_file", "writing it anew")?;
            if !self.read_files.contains(&rel) && !self.changed_files.contains(&rel) {
                return Err(CodeAgentError::WorkspaceRefused(format!(
                    "{rel} already exists, and you have not read it in this task. write_file replaces a whole file: read it first with read_file, and change it with edit_file, which replaces only the text you name."
                ))
                .narrated(format!("refused write_file {rel}: not read in this task")));
            }
        }
        // A file written is never the root, so it has a parent.
        fs::create_dir_all(target.absolute_path.parent().unwrap_or(self.guard.root()))
            .map_err(unwritten)?;
        fs::write(&target.absolute_path, content).map_err(unwritten)?;
        self.changed_files.insert(rel.clone());
        self.read_files.insert(rel.clone());
        repro.record_write(&rel);
        Ok(Done {
            output: format!("wrote {rel} ({} bytes)", content.len()),
            narration: format!("wrote {rel} ({length} chars)"),
        })
    }

    pub(super) fn tool_edit_file(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<Done, CodeAgentError> {
        let path = req_str(args, "path")?;
        let target = self.guard.resolve_for_write(path)?;
        let rel = target.relative_path.to_string_lossy().into_owned();
        refuse_unreadable("edit_file", &rel, &target.absolute_path)?;
        let unchanged = |error| file_error("edit_file", &rel, error);
        let existing = match fs::read(&target.absolute_path) {
            Ok(existing) => existing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(CodeAgentError::WorkspaceRefused(format!(
                    "{rel} does not exist; create it with write_file."
                ))
                .narrated(format!("edit_file {rel} failed: no such file")))
            }
            Err(error) => return Err(unchanged(error)),
        };
        let existing = text_to_change(&rel, existing, "edit_file", "an edit")?;
        let updated = apply_edits(&rel, &existing, args)?;
        fs::write(&target.absolute_path, &updated.text).map_err(unchanged)?;
        self.changed_files.insert(rel.clone());
        self.read_files.insert(rel.clone());
        repro.record_write(&rel);
        let places = plural(updated.replacements as u64, "replacement", "replacements");
        Ok(Done {
            output: describe_edit(&rel, &existing, &updated.text),
            narration: format!("edited {rel} ({places})"),
        })
    }

    pub(super) fn tool_delete_file(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<Done, CodeAgentError> {
        let path = req_str(args, "path")?;
        let target = self.guard.resolve_entry(path)?;
        let rel = target.relative_path.to_string_lossy().into_owned();
        fs::remove_file(&target.absolute_path)
            .map_err(|error| file_error("delete_file", &rel, error))?;
        self.changed_files.insert(rel.clone());
        repro.record_delete(&rel);
        let deleted = format!("deleted {rel}");
        Ok(Done {
            output: deleted.clone(),
            narration: deleted,
        })
    }

    pub(super) fn tool_move_file(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<Done, CodeAgentError> {
        let from = req_str(args, "from")?;
        let to = req_str(args, "to")?;
        let src = self.guard.resolve_entry(from)?;
        let dst = self.guard.resolve_entry(to)?;
        let src_rel = src.relative_path.to_string_lossy().into_owned();
        let dst_rel = dst.relative_path.to_string_lossy().into_owned();
        if fs::symlink_metadata(&dst.absolute_path).is_ok() {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "{dst_rel} already exists. Delete it first, or move the file somewhere else."
            ))
            .narrated(format!("refused move_file {src_rel}: {dst_rel} exists")));
        }
        let unmoved = |error| file_error("move_file", &src_rel, error);
        // An entry moved to is never the root, so it has a parent.
        fs::create_dir_all(dst.absolute_path.parent().unwrap_or(self.guard.root()))
            .map_err(unmoved)?;
        fs::rename(&src.absolute_path, &dst.absolute_path).map_err(unmoved)?;
        repro.record_move(&src_rel, &dst_rel);
        let done = Done {
            output: format!("moved {src_rel} -> {dst_rel}"),
            narration: format!("moved {src_rel} to {dst_rel}"),
        };
        self.changed_files.insert(src_rel);
        self.changed_files.insert(dst_rel);
        Ok(done)
    }

    /// The tools that go through the repository's files.
    async fn tool_files(&self, name: &str, args: &Value) -> Result<Done, CodeAgentError> {
        if name == "list_directory" {
            let output = list_directory(&self.copy, &self.guard, &self.redactor, args).await?;
            let folder = optional_str(args, "path").unwrap_or(".");
            return Ok(Done {
                output,
                narration: format!("listed {}", narration::below_root(&self.guard, folder)),
            });
        }
        let files = repository_files(&self.copy, &self.redactor).await?;
        let (output, searched) = if name == "find_files" {
            (find_files(&self.guard, &files, args)?, "file names")
        } else {
            (search_files(&self.guard, &files, args)?, "files")
        };
        let pattern = narration::pattern(&self.redactor, args);
        Ok(Done {
            output,
            narration: format!("searched {searched} for {pattern}"),
        })
    }

    pub(super) async fn tool_git(&self, args: &Value) -> Result<Done, CodeAgentError> {
        let (command, untracked) = git_command(&self.guard, args)?;
        let narration = narration::ran_git(&self.guard, args);
        let mut out = self.show_git(&narration, &command).await?;
        if let Some(list) = untracked {
            let new_files = self.show_git(&narration, &list).await?;
            if !new_files.is_empty() {
                out.push_str(&format!(
                    "\n\nNew files (git diff does not show them; read them with read_file):\n{new_files}"
                ));
            }
        }
        if out.trim().is_empty() {
            out = "(git showed nothing.)".to_string();
        }
        Ok(Done {
            output: out,
            narration,
        })
    }

    /// What the git command of `args`, which only reads, shows; `ran` is what the log says of it.
    async fn show_git(&self, ran: &str, args: &[String]) -> Result<String, CodeAgentError> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let shown = self
            .copy
            .read(&args, GIT_DEFAULT_TIMEOUT, MAX_SANDBOX_COMMAND_OUTPUT_BYTES)
            .await;
        if shown.timed_out {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "git was stopped after {}. Narrow it with path, or fewer commits.",
                describe_command_timeout(GIT_DEFAULT_TIMEOUT)
            ))
            .narrated(format!("{ran} (timed out)")));
        }
        if shown.exit_code != Some(0) && !shown.is_cut {
            return Err(
                CodeAgentError::WorkspaceRefused(format!("git failed: {}", shown.stderr))
                    .narrated(format!("{ran} (failed)")),
            );
        }
        let mut out = String::from_utf8_lossy(&shown.stdout)
            .trim_end()
            .to_string();
        if shown.is_cut {
            out.push_str("\n[The output went past what is kept and was stopped; narrow it with path, stat or fewer commits.]");
        }
        Ok(out)
    }

    pub(super) fn tool_update_plan(&mut self, args: &Value) -> Result<Done, CodeAgentError> {
        self.plan = parse_plan(args)?;
        Ok(Done {
            output: format!("Plan updated:\n{}", render_plan(&self.plan)),
            narration: narration::updated_plan(&self.redactor, &self.plan),
        })
    }

    pub(super) fn tool_ask_question(&mut self, args: &Value) -> Result<Done, CodeAgentError> {
        let q = req_str(args, "question")?;
        let trimmed: String = q.trim().chars().take(4_000).collect();
        if trimmed.is_empty() {
            return Err(CodeAgentError::WorkspaceRefused(
                "question must not be empty".to_string(),
            ));
        }
        self.asked_question = Some(trimmed.clone());
        Ok(Done {
            narration: narration::asked(&self.redactor, &trimmed),
            output: format!("question recorded: {trimmed}"),
        })
    }

    pub(super) async fn tool_run_command(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<Done, CodeAgentError> {
        let command = req_str(args, "command")?;
        CodeAgentWorkspaceGuard::check_shell_command(command)?;

        // As Node: 120 seconds unless `timeout_seconds` asks for longer, up to the
        // project's Time Limit per Command, and never past the run's own time.
        let max_seconds = self.command_max_seconds;
        let mut timeout = Duration::from_secs(requested_command_timeout_seconds(
            args.get("timeout_seconds"),
            max_seconds,
        ));
        let mut held_to_time_left = false;
        if let Some(deadline) = self.run_deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left < timeout {
                timeout = left.max(Duration::from_secs(1));
                held_to_time_left = true;
            }
        }

        // What this command creates is the command's, not the agent's, so build output is
        // not taken for part of the change.
        let dirty_before: HashSet<String> = self
            .dirty_paths()
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
        let ran = self
            .sandbox
            .execute(
                self.guard.root(),
                command,
                &runner_environment(),
                timeout,
                &self.redactor,
            )
            .await;
        for path in self.dirty_paths().await.unwrap_or_default() {
            if !dirty_before.contains(&path) {
                self.command_artifacts.insert(path);
            }
        }
        let res = ran?;

        repro.record_command(
            &self.guard,
            CommandRun {
                command,
                exit_code: res.exit_code,
                timed_out: res.timed_out,
                output: &res.output,
            },
        );

        // As Node answers: a command's exit code, or its running out of time, is a result
        // the model reads with the output, not a failure of the tool.
        let (header, ended) = if res.timed_out {
            (
                describe_command_timed_out(timeout, max_seconds, held_to_time_left),
                "timed out".to_string(),
            )
        } else {
            let code = res
                .exit_code
                .map_or_else(|| "unknown".to_string(), |code| code.to_string());
            (format!("Exit code: {code}"), format!("exit {code}"))
        };
        Ok(Done {
            output: format!("{header}\n{}", res.output.trim())
                .trim()
                .to_string(),
            narration: narration::ran_command(&self.redactor, args, &ended),
        })
    }
}

/// A command's time limit as the model reads it, as Node's `describeAgentCommandTimeout`
/// writes it: "2 minutes", "90 seconds", "1 second".
pub fn describe_command_timeout(timeout: Duration) -> String {
    let seconds = timeout.as_secs_f64().round() as u64;
    let (count, unit) = if seconds >= 60 && seconds.is_multiple_of(60) {
        (seconds / 60, "minute")
    } else {
        (seconds, "second")
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// The tool the model asks the person something with.
pub(super) const ASK_QUESTION_TOOL_NAME: &str = "ask_question";

/// The longest question kept (Node's `MAX_QUESTION_LENGTH`).
pub(super) const MAX_QUESTION_LENGTH: usize = 4_000;

/// The question the model asks the person in `calls`, if it asks one (Node's
/// `readQuestion`).
pub(super) fn read_question(calls: &[LlmToolCall]) -> Option<String> {
    calls
        .iter()
        .filter(|call| call.name == ASK_QUESTION_TOOL_NAME)
        .filter_map(|call| call.arguments.get("question").and_then(Value::as_str))
        .map(str::trim)
        .find(|question| !question.is_empty())
        .map(|question| question.chars().take(MAX_QUESTION_LENGTH).collect())
}

/// Whether `bytes`, a file's, are no text (Node's `isBinary`).
fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8_000).any(|byte| *byte == 0)
}

/// The text of `path`, a file that `tool` is about to change. What read_file could not show of a
/// file in another encoding would be lost, so only UTF-8 text is changed.
fn text_to_change(
    path: &str,
    bytes: Vec<u8>,
    tool: &str,
    change: &str,
) -> Result<String, CodeAgentError> {
    if is_binary(&bytes) {
        return Err(CodeAgentError::WorkspaceRefused(format!(
            "{path} is a binary file; {tool} changes text files only."
        ))
        .narrated(format!("{tool} {path} failed: a binary file")));
    }
    String::from_utf8(bytes).map_err(|_| {
        CodeAgentError::WorkspaceRefused(format!(
            "{path} is not UTF-8 text, so {change} would change bytes you were never shown. Leave it as it is, or say in your summary what should change in it."
        ))
        .narrated(format!("{tool} {path} failed: not UTF-8"))
    })
}

/// A workspace file operation that failed, as the model is told of it.
pub(in crate::code_agent) fn io_error(error: std::io::Error) -> CodeAgentError {
    CodeAgentError::Io(error.to_string())
}

/// The same of what `tool` tried with `path`, which the task's log names.
fn file_error(tool: &str, path: &str, error: std::io::Error) -> CodeAgentError {
    let why = match error.kind() {
        std::io::ErrorKind::NotFound => "no such file".to_string(),
        std::io::ErrorKind::IsADirectory => "a directory".to_string(),
        _ => error.to_string(),
    };
    io_error(error).narrated(format!("{tool} {path} failed: {why}"))
}

pub(super) fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CodeAgentError> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| CodeAgentError::WorkspaceRefused(format!("missing string argument `{key}`")))
}

/// Hands `visitor` each file under `dir`, by its path below `root`. `.git`, a symlink, a
/// special file, a directory that cannot be read and an entry gone before it is looked
/// at are all passed over.
pub(crate) fn walk_files_in_workspace(root: &Path, dir: &Path, visitor: &mut dyn FnMut(&Path)) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(".git")
        {
            continue;
        }
        let path = entry.path();
        match fs::symlink_metadata(&path).map(|meta| meta.file_type()) {
            Ok(kind) if kind.is_dir() => walk_files_in_workspace(root, &path, visitor),
            Ok(kind) if kind.is_file() => visitor(path.strip_prefix(root).unwrap_or(&path)),
            _ => {}
        }
    }
}
