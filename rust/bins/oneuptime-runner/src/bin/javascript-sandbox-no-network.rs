//! The JavaScript sandbox's no-network filter, which runs a global Runner's step where it may
//! open no socket: see [`ou_js_step_sandbox::no_network`].

use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(ou_js_step_sandbox::no_network::main(
        std::env::args_os().collect(),
    ))
}
