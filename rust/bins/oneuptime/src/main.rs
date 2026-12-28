//! The `oneuptime` binary, the Community build: everything it does is its
//! library's (`oneuptime::run`), with no Enterprise module.

use std::process::ExitCode;

fn main() -> ExitCode {
    oneuptime::run(None)
}
