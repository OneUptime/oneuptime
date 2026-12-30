//! The code agent's workspace guard against Node's
//! (`packages/Common/Server/Utils/AI/CodeFix/CodeAgentWorkspaceGuard.ts`).

use ou_runbook::{CodeAgentError, CodeAgentWorkspaceGuard};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn refused(command: &str) -> bool {
    CodeAgentWorkspaceGuard::check_shell_command(command).is_err()
}

#[test]
fn git_is_refused_however_its_name_is_quoted() -> TestResult {
    // Node strips the quotes around the executable's name: `"git"` runs git.
    for command in [
        "\"git\" push origin main",
        "'git' commit -m wip",
        "\"/usr/bin/git\" reset --hard",
        "npm test && 'git' stash",
        "\"git push",
        "git\" checkout -b x",
    ] {
        assert!(refused(command), "{command}");
    }
    // A subcommand in quotes is no subcommand Node knows either.
    assert!(!refused("git \"push\""));
    // Refusing GIT too is the Rust guard's own choice: on a case-insensitive file
    // system (macOS, Windows) it runs git.
    assert!(refused("GIT push"));
    Ok(())
}

#[test]
fn a_refusal_tells_the_model_what_to_do_instead() -> TestResult {
    assert_eq!(
        CodeAgentWorkspaceGuard::check_shell_command("npm test && git -C sub PUSH origin"),
        Err(CodeAgentError::WorkspaceRefused(
            "Refused: `git push` is not available to you. The surrounding pipeline owns this \
             repository's git state — it created the branch, and it stages, commits and pushes \
             your changes once you are done. Running git yourself would hide your work from it. \
             Change files with edit_file, write_file, delete_file and move_file and leave git \
             alone; read-only git (status, diff, log, show, grep) is allowed."
                .to_string()
        ))
    );
    Ok(())
}

#[test]
fn only_a_git_command_that_changes_the_repository_is_refused() {
    for allowed in [
        "git status",
        "; git log",
        "echo hi;",
        "echo hi; ; ls",
        "GIT_DIR=x",
        "git --version",
        "git --no-pager log -p",
        "git -C sub status",
        "FOO=1 BAR=2 git diff",
    ] {
        assert!(!refused(allowed), "{allowed}");
    }
    for blocked in [
        "FOO=1 git push",
        "git -C sub -c user.name=x --no-pager commit -m wip",
    ] {
        assert!(refused(blocked), "{blocked}");
    }
}

#[test]
fn a_workspace_that_is_not_there_is_refused() {
    let refusal = CodeAgentWorkspaceGuard::new("/nonexistent/workspace").err();
    assert!(
        matches!(&refusal, Some(CodeAgentError::WorkspaceRefused(message)) if message.starts_with("invalid workspace root: ")),
        "{refusal:?}"
    );
}

#[test]
fn an_entry_to_delete_or_move_is_found_where_it_lies() -> TestResult {
    let dir = tempfile::TempDir::new()?;
    std::fs::write(dir.path().join("top.txt"), "x")?;
    std::fs::create_dir(dir.path().join("src"))?;
    let guard = CodeAgentWorkspaceGuard::new(dir.path())?;
    let top = guard.resolve_entry("top.txt")?;
    assert_eq!(top.relative_path, std::path::Path::new("top.txt"));
    assert_eq!(top.absolute_path, guard.root().join("top.txt"));
    let nested = guard.resolve_entry("src/../src/new.txt")?;
    assert_eq!(nested.relative_path, std::path::Path::new("src/new.txt"));
    assert_eq!(
        guard.resolve_entry(".").err(),
        Some(CodeAgentError::WorkspaceRefused(
            "Cannot delete or move the workspace root itself: .".to_string()
        ))
    );
    assert_eq!(
        guard.resolve_entry(".git/config").err(),
        Some(CodeAgentError::WorkspaceRefused(
            "Refused: .git/config is inside repository git metadata (.git)".to_string()
        ))
    );
    // A path through a file is no path.
    let through_a_file = guard.resolve_for_read("top.txt/inner.txt").err();
    assert!(
        matches!(&through_a_file, Some(CodeAgentError::Io(message)) if message.starts_with("Not a directory")),
        "{through_a_file:?}"
    );
    Ok(())
}
