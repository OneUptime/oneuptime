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
