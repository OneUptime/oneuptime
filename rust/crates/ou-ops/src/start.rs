//! Starts the release a folder holds, as its `npm start` does: beside the one
//! that serves, which goes on until the new one is ready (#20787).

use crate::compose::{compose, words};
use crate::console::{Console, STOP};
use crate::install::Install;
use crate::runner::{Command, Output, Runner};

/// The script that does it. The releases before 18.8 have none: Compose stops
/// the app that serves before it starts theirs.
const START_BESIDE: &str = "Scripts/Install/StartBeside.sh";

fn start_command(install: &Install) -> Command {
    let up = compose(
        &install.folder,
        &install.env,
        &words(&["up", "--remove-orphans", "-d"]),
    )
    .stdout(Output::Inherit);
    if !install.folder.join(START_BESIDE).is_file() {
        return up;
    }
    let script = [START_BESIDE.to_string(), up.program];
    Command {
        program: "sh".to_string(),
        args: script.into_iter().chain(up.args).collect(),
        ..up
    }
    // It names this program's commands, not npm's.
    .env("ONEUPTIME_COMMAND", "oneuptime")
}

/// Whether the release started; if not, that is said.
pub(crate) fn start(install: &Install, runner: &dyn Runner, console: &mut Console<'_>) -> bool {
    let started = runner.run(&start_command(install));
    if !started.succeeded() {
        console.say(&format!(
            "  {STOP} The release did not start as it should (exit {}). Run oneuptime doctor to inspect.",
            started.code()
        ));
    }
    started.succeeded()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// The release's own script starts it, with what Compose gets: the
    /// install's folder, config.env's settings and the files Compose reads.
    #[test]
    fn a_release_starts_with_its_script_and_one_without_it_with_compose_alone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        std::fs::write(
            folder.path().join(crate::CONFIG_FILE),
            "HOST=example.com\nONEUPTIME_COMPOSE_OVERLAY=low-ram\n",
        )?;
        let install = Install::load(folder.path(), HashMap::new());

        let alone = start_command(&install);
        assert_eq!(alone.shown(), "docker compose up --remove-orphans -d");

        std::fs::create_dir_all(folder.path().join("Scripts/Install"))?;
        std::fs::write(folder.path().join(START_BESIDE), "")?;
        let beside = start_command(&install);
        assert_eq!(
            beside.shown(),
            "sh Scripts/Install/StartBeside.sh docker compose up --remove-orphans -d"
        );

        assert!(alone
            .env
            .iter()
            .any(|(name, value)| name == "COMPOSE_FILE" && value.contains("low-ram")));
        let mut settings = alone.env.clone();
        settings.push(("ONEUPTIME_COMMAND".to_string(), "oneuptime".to_string()));
        assert_eq!(beside.env, settings);
        assert_eq!(beside.cwd, alone.cwd);
        assert_eq!(
            (beside.stdout, alone.stdout),
            (Output::Inherit, Output::Inherit)
        );
        Ok(())
    }
}
