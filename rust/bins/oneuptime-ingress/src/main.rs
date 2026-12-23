//! `oneuptime-ingress`: the certificate sidecar of the `oneuptime/nginx`
//! image, beside nginx (`ou_ingress::cli`).

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    ou_runtime::faults::stop_on_panic();
    ou_runtime::open_files::raise_limit();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let status = ou_ingress::cli::run(&args, ou_ingress::process_env()).await;
    ExitCode::from(u8::try_from(status).unwrap_or(1))
}
