//! The reproduction once the change is built and tested: what a repair or the agent changed
//! since the test failed and passed is checked with runs of the test itself.

use super::{runner_environment, InHouseCodeAgent};
use crate::code_agent::reproduction::{
    check_tests, code_files, phase, CommandRun, Reproduction, SKIPPED_REASON,
};
use crate::code_agent::sandbox::{CodeAgentWorkspaceGuard, SandboxExecutionResult};
use crate::code_agent::verification::VerificationOutcome;
use crate::code_agent::{CodeAgentError, CodeAgentRunOutcome, CodeFixTaskContext};
use crate::code_fix_git::GIT_DEFAULT_TIMEOUT;
use crate::runner_git::{GitOutput, WorkingCopy, MAX_GIT_OUTPUT_BYTES};
use ou_code_host::reproduction::{BaseCodeCheck, FixReproductionEvidence, FixReproductionStatus};
use std::fs::{self, OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

/// How long the test, or the build before it, may run here.
const TEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// What a file holds, and its permissions; none where there is no file.
type Content = Option<(Vec<u8>, Permissions)>;

/// A file of the change, with what it is on the base code.
struct ChangedFile {
    path: String,
    changed: Content,
    base: Content,
}

impl InHouseCodeAgent {
    /// What is known of the reproduction now that the change of `outcome` was built, tested
    /// and repaired as `verification` says (`finalizeAfterVerification`); none for a task that
    /// has none to show. An error means that the change could not be put back after a look at
    /// the base code, and must not be committed.
    pub async fn finish_reproduction(
        &self,
        ctx: &CodeFixTaskContext,
        copy: &WorkingCopy,
        outcome: &CodeAgentRunOutcome,
        verification: &VerificationOutcome,
    ) -> Result<Option<FixReproductionEvidence>, CodeAgentError> {
        let shows_it = self
            .registry
            .get(ctx.task_type)
            .is_some_and(|handler| handler.supports_reproduction);
        if !shows_it {
            return Ok(None);
        }
        if !self.can_run_commands() {
            self.log_info("Reproduction verification skipped: command execution is unavailable on this Runner.");
            return Ok(Some(FixReproductionEvidence::without_a_test(
                FixReproductionStatus::Skipped,
                SKIPPED_REASON,
            )));
        }
        let evidence = match &outcome.reproduction {
            None => FixReproductionEvidence::without_a_test(
                FixReproductionStatus::NotReproduced,
                "No reproduction test evidence was captured during the code agent run.",
            ),
            Some(reproduction) => {
                let mut files = outcome.changed_files.clone();
                files.extend(verification.repair_paths.iter().cloned());
                self.check_reproduction(
                    ctx,
                    copy,
                    reproduction,
                    &code_files(&files),
                    !verification.repair_paths.is_empty(),
                )
                .await?
            }
        };
        self.log_info(&format!(
            "Reproduction verification status: {}",
            evidence.status.as_str()
        ));
        Ok(Some(
            evidence.map_texts(|text| self.redactor.redact(text, &[])),
        ))
    }

    async fn check_reproduction(
        &self,
        ctx: &CodeFixTaskContext,
        copy: &WorkingCopy,
        reproduction: &Reproduction,
        code_files: &[String],
        was_repaired: bool,
    ) -> Result<FixReproductionEvidence, CodeAgentError> {
        let mut evidence = reproduction.evidence.clone();
        let command = reproduction
            .command
            .as_deref()
            .filter(|_| evidence.status == FixReproductionStatus::VerifiedRedToGreen);
        let Some(command) = command else {
            return Ok(evidence);
        };
        let guard = CodeAgentWorkspaceGuard::new(copy.path())?;
        let mut is_another_test = false;
        if !reproduction.red_tests.is_empty() {
            let (check, is_another) = check_tests(&guard, &reproduction.red_tests);
            is_another_test = is_another;
            let why = check.summary.clone().filter(|_| !check.passed);
            evidence.test_weakening_check = Some(check);
            if let Some(why) = why {
                return Ok(self.not_reproduced(evidence, why));
            }
        }
        if was_repaired {
            let run = self.run_test(ctx, copy, command).await;
            if run.exit_code != Some(0) {
                evidence.green_phase = Some(phase(false, as_run(command, &run)));
                let why = if run.timed_out {
                    "Reproduction test did not finish in time after build verification repair edits."
                } else {
                    "Reproduction test no longer passed after build verification repair edits."
                };
                return Ok(self.not_reproduced(evidence, why.to_string()));
            }
        }
        if is_another_test && !code_files.is_empty() {
            let check = self
                .check_on_base_code(ctx, copy, &guard, command, code_files)
                .await?;
            let why = check
                .summary
                .clone()
                .filter(|_| check.ran && !check.failed_on_base);
            evidence.base_code_check = Some(check);
            if let Some(why) = why {
                return Ok(self.not_reproduced(evidence, why));
            }
        }
        Ok(evidence)
    }

    /// `evidence`, which turned out to show nothing, for the reason `why`.
    fn not_reproduced(
        &self,
        mut evidence: FixReproductionEvidence,
        why: String,
    ) -> FixReproductionEvidence {
        self.log_info(&format!(
            "Reproduction verification downgraded to NotReproduced: {}",
            self.redactor.redact(&why, &[])
        ));
        evidence.status = FixReproductionStatus::NotReproduced;
        evidence.reason = Some(why);
        evidence
    }

    /// Runs `command` in the copy, where commands of code fixes run. One that could not be run
    /// has no exit code.
    async fn run_test(
        &self,
        ctx: &CodeFixTaskContext,
        copy: &WorkingCopy,
        command: &str,
    ) -> SandboxExecutionResult {
        let environment = runner_environment();
        let run = self.sandbox.execute(
            copy.path(),
            command,
            &environment,
            TEST_TIMEOUT,
            &self.redactor,
        );
        self.keeping_run_alive(&ctx.task_id, run)
            .await
            .unwrap_or_else(|error| SandboxExecutionResult {
                exit_code: None,
                output: self.redactor.redact(&error.to_string(), &[]),
                timed_out: false,
            })
    }

    /// Runs the test as it is now on the code as it was: `files`, the change's that are no
    /// tests, are set to the base code for the run, and put back after it
    /// (`verifyReproductionAgainstBase`).
    async fn check_on_base_code(
        &self,
        ctx: &CodeFixTaskContext,
        copy: &WorkingCopy,
        guard: &CodeAgentWorkspaceGuard,
        command: &str,
        files: &[String],
    ) -> Result<BaseCodeCheck, CodeAgentError> {
        let files = match read_files(copy, guard, files).await {
            Ok(files) => files,
            Err(why) => return Ok(not_run(None, &format!("Skipped base-code check: {why}"))),
        };
        self.log_info("Verifying final reproduction test against unmodified base code (HEAD)...");
        let set = files
            .iter()
            .try_for_each(|file| put_file(guard, &file.path, &file.base));
        let check = match set {
            Ok(()) => self.run_on_base_code(ctx, copy, command).await,
            Err(error) => not_run(
                None,
                &format!(
                    "Skipped base-code check: the base code could not be put in place: {error}"
                ),
            ),
        };
        for file in &files {
            put_file(guard, &file.path, &file.changed).map_err(|error| {
                CodeAgentError::Io(format!(
                    "{} could not be put back after a look at the base code: {error}",
                    file.path
                ))
            })?;
        }
        Ok(check)
    }

    async fn run_on_base_code(
        &self,
        ctx: &CodeFixTaskContext,
        copy: &WorkingCopy,
        command: &str,
    ) -> BaseCodeCheck {
        if let Some(build) = ctx
            .build_command
            .as_deref()
            .filter(|build| !build.trim().is_empty())
        {
            let built = self.run_test(ctx, copy, build).await;
            if built.exit_code.is_none() {
                return not_run(None, "Base-code check could not complete because the base build did not finish cleanly.");
            }
        }
        let run = self.run_test(ctx, copy, command).await;
        match run.exit_code {
            _ if run.timed_out => not_run(
                run.exit_code,
                "Base-code check timed out while running the reproduction test.",
            ),
            None => not_run(None, "Base-code check could not execute the reproduction command."),
            Some(0) => BaseCodeCheck {
                ran: true,
                failed_on_base: false,
                exit_code: Some(0),
                summary: Some("Final reproduction test passed on unmodified base code (exit code 0) \u{2014} it does not reproduce the defect.".to_string()),
            },
            Some(code @ (126 | 127)) => not_run(
                run.exit_code,
                &format!("Base-code check exited with code {code} and could not confirm a test failure."),
            ),
            Some(code) => BaseCodeCheck {
                ran: true,
                failed_on_base: true,
                exit_code: Some(i64::from(code)),
                summary: Some(format!("Confirmed: final reproduction test failed on unmodified base code (exit code {code}).")),
            },
        }
    }
}

fn as_run<'a>(command: &'a str, run: &'a SandboxExecutionResult) -> CommandRun<'a> {
    CommandRun {
        command,
        exit_code: run.exit_code,
        timed_out: run.timed_out,
        output: &run.output,
    }
}

/// A look at the base code that came to nothing.
fn not_run(exit_code: Option<i32>, why: &str) -> BaseCodeCheck {
    BaseCodeCheck {
        ran: false,
        failed_on_base: false,
        exit_code: exit_code.map(i64::from),
        summary: Some(why.to_string()),
    }
}

/// `files` as they are in the workspace and on the base code, or why they cannot be told.
async fn read_files(
    copy: &WorkingCopy,
    guard: &CodeAgentWorkspaceGuard,
    files: &[String],
) -> Result<Vec<ChangedFile>, String> {
    let read = |args: Vec<String>| async move {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let GitOutput {
            exit_code,
            stdout,
            is_cut,
            ..
        } = copy
            .read(&args, GIT_DEFAULT_TIMEOUT, MAX_GIT_OUTPUT_BYTES)
            .await;
        if exit_code == Some(0) && !is_cut {
            Ok(stdout)
        } else {
            Err("git could not read it".to_string())
        }
    };
    let mut args = vec!["ls-tree", "-r", "-z", "HEAD", "--"];
    args.extend(files.iter().map(String::as_str));
    let listed = read(args.into_iter().map(ToOwned::to_owned).collect()).await?;
    let listed = String::from_utf8_lossy(&listed).into_owned();
    // "<mode> <type> <id>\t<path>", each ended by a NUL.
    let on_base: Vec<(&str, &str)> = listed
        .split('\0')
        .filter_map(|entry| entry.split_once('\t'))
        .collect();
    let mut read_files = Vec::new();
    for path in files {
        let entry = on_base
            .iter()
            .find(|(_, listed)| listed == path)
            .map(|(entry, _)| entry.split(' ').collect::<Vec<_>>());
        let base = match entry.as_deref() {
            None => None,
            Some([mode @ ("100644" | "100755"), "blob", id]) => {
                let content = read(vec![
                    "cat-file".to_string(),
                    "blob".to_string(),
                    (*id).to_string(),
                ])
                .await?;
                let mode = if *mode == "100755" { 0o755 } else { 0o644 };
                Some((content, Permissions::from_mode(mode)))
            }
            Some(_) => return Err(format!("{path} is no plain file on the base code")),
        };
        read_files.push(ChangedFile {
            path: path.clone(),
            changed: read_file(guard, path)?,
            base,
        });
    }
    Ok(read_files)
}

/// What is at `path` in the workspace, or why it cannot be read.
fn read_file(guard: &CodeAgentWorkspaceGuard, path: &str) -> Result<Content, String> {
    let target = guard
        .resolve_entry(path)
        .map_err(|error| error.to_string())?;
    let read = |error: std::io::Error| format!("{path} cannot be read: {error}");
    let metadata = match fs::symlink_metadata(&target.absolute_path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        metadata => metadata.map_err(read)?,
    };
    if !metadata.is_file() {
        return Err(format!("{path} is no plain file"));
    }
    let bytes = fs::read(&target.absolute_path).map_err(read)?;
    Ok(Some((bytes, metadata.permissions())))
}

/// Puts `content` at `path` in the workspace, in place of what is there. The path is looked at
/// anew and a new file is made: what ran since may have put a link there.
fn put_file(
    guard: &CodeAgentWorkspaceGuard,
    path: &str,
    content: &Content,
) -> Result<(), CodeAgentError> {
    let io = |error: std::io::Error| CodeAgentError::Io(error.to_string());
    let target = guard.resolve_entry(path)?.absolute_path;
    match fs::remove_file(&target) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(io(error)),
        _ => {}
    }
    let Some((bytes, permissions)) = content else {
        return Ok(());
    };
    // A file is never the root, so it has a parent.
    fs::create_dir_all(target.parent().unwrap_or(guard.root())).map_err(io)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(io)?;
    file.write_all(bytes).map_err(io)?;
    file.set_permissions(permissions.clone()).map_err(io)
}
