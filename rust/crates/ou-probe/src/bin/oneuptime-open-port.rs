//! Opens a port below 1024 for the probe and hands it over: `oneuptime-open-port udp 0.0.0.0:162`.
//! The probe's image gives this program alone the privilege for it (`rust/Dockerfile.probe`).

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    ou_probe::receivers::open_port::handover::open_and_hand_over(&arguments)
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    ExitCode::FAILURE
}
