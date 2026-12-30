//! Docker's health check for the Rust app image (`ou_app::healthcheck`):
//! exits 0 when the server on this container's `PORT` is ready.

use std::process::ExitCode;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    ou_runtime::start_program();
    let env = ou_config::EnvSource::from_process_env().unwrap_or_default();
    match ou_app::healthcheck::run(&env).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
