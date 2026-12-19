//! The global Runner's JavaScript sandbox launcher, which the Runner's image installs setuid
//! root, runnable by the Runner's group alone: see [`ou_js_step_sandbox::launcher`].

use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(ou_js_step_sandbox::launcher::main(
        std::env::args_os().collect(),
    ))
}
