//! `oneuptime-enterprise`: the `oneuptime` binary of the Enterprise Edition. It runs
//! the Community binary's entry ([`oneuptime::run`]), so every server role,
//! the probe, the migrations and every command-line tool, with the
//! Enterprise module ([`ou_ee::server::OneUptimeEnterprise`]) handed to the
//! server, as Node's App loads `ee/Server` (`EnterpriseLoader`). The
//! Enterprise image installs it as `/usr/local/bin/oneuptime`.

use std::process::ExitCode;
use std::sync::Arc;

use ou_ee::server::OneUptimeEnterprise;

fn main() -> ExitCode {
    oneuptime::run(Some(Arc::new(OneUptimeEnterprise::default())))
}
