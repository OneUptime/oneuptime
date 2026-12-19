//! The launcher's step side, which the launcher runs as a JavaScript step's own user: see
//! [`ou_js_step_sandbox::step`].

use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(ou_js_step_sandbox::step::main(
        std::env::args_os().collect(),
    ))
}
