//! What every OneUptime program does before anything else.

use crate::{faults, open_files};
use rustls::crypto::aws_lc_rs;

/// The first line of every program's `main`: a panic ends the program
/// ([`faults::stop_on_panic`]) until it says that it goes on ([`faults::keep_running`]), it may
/// have as many connections open as the system lets it ([`open_files::raise_limit`]), and its
/// TLS has its cryptography ([`choose_tls_cryptography`]).
pub fn start_program() {
    faults::stop_on_panic();
    open_files::raise_limit();
    choose_tls_cryptography();
}

/// Has this process's TLS use aws-lc-rs wherever a library leaves the choice to the program. A
/// test that reaches such a library calls it itself: only a program has a `main`.
///
/// rustls can do its cryptography with aws-lc-rs or with ring. Every program holds both, as
/// one library asks for the first and another for the second, so rustls cannot tell which one
/// a library that names none is to have, and panics. The database driver is such a library: it
/// did so for each connection with `sslmode=verify-ca` or `ssl-mode=VERIFY_CA`.
///
/// aws-lc-rs can do all that ring can, and takes certificates with a P-521 key besides.
pub fn choose_tls_cryptography() {
    // An error says that one was chosen before, which only this function does.
    let _ = aws_lc_rs::default_provider().install_default();
}

/// What `words`, `program`'s command line, ask it to say of itself: its `help` for `--help`, its
/// name and its version for `--version`. For the programs that read their few words themselves;
/// clap answers for the others.
pub fn help_or_version(program: &str, help: &str, words: &[String]) -> Option<String> {
    words.iter().find_map(|word| match word.as_str() {
        "-h" | "--help" => Some(help.trim_end().to_string()),
        "-V" | "--version" => Some(format!("{program} {}", env!("CARGO_PKG_VERSION"))),
        _ => None,
    })
}
