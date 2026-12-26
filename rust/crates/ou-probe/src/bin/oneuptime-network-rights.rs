//! Starts a program with the rights to ping and to open ports below 1024, as far as the container
//! has them: `oneuptime-network-rights /usr/local/bin/oneuptime --role probe`.
//!
//! The probe's image starts with this program, which has the rights as file capabilities
//! (`rust/Dockerfile.probe`). The probe inherits them, and so does each program the probe starts,
//! such as `ping`. File capabilities on those programs would not do: under `no-new-privileges`,
//! or `allowPrivilegeEscalation: false` in Kubernetes, only the first program of a container
//! gets any. Nor would they do on the probe: Kerberos ignores `KRB5CCNAME` in a program that has
//! some, and SQL Server monitors sign in with it. It reads it in one that inherited its rights.

use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    linux::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> ExitCode {
    ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
mod linux {
    use rustix::process::{set_dumpable_behavior, DumpableBehavior};
    use rustix::thread::{
        capabilities, configure_capability_in_ambient_set, set_capabilities, CapabilitySet,
    };
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, ExitCode};

    const NAME: &str = "oneuptime-network-rights";

    pub(super) fn main() -> ExitCode {
        let mut arguments = std::env::args_os().skip(1);
        let Some(program) = arguments.next() else {
            eprintln!("Usage: {NAME} PROGRAM [ARGUMENTS]");
            return ExitCode::from(2);
        };
        // The probe has other work than what needs these rights, and says on its page what it
        // cannot do without them.
        if let Err(error) = hand_on_rights() {
            eprintln!("{NAME}: {} starts without the rights to ping and to open ports below 1024: {error}", program.display());
        }
        let mut command = Command::new(&program);
        command.args(arguments);
        if let Ok(environment) = whole_environment() {
            command.env_clear().envs(environment);
        }
        let error = command.exec();
        eprintln!("{NAME}: {} did not start: {error}", program.display());
        ExitCode::FAILURE
    }

    /// Lets the programs started from here inherit those of the rights that this one has.
    fn hand_on_rights() -> rustix::io::Result<()> {
        let mut own = capabilities(None)?;
        let rights = own.permitted & (CapabilitySet::NET_RAW | CapabilitySet::NET_BIND_SERVICE);
        own.inheritable |= rights;
        set_capabilities(None, own)?;
        rights
            .iter()
            .try_for_each(|right| configure_capability_in_ambient_set(right, true))
    }

    /// The environment as the container gives it. The C library takes some variables, such as
    /// `RES_OPTIONS`, from a program with file capabilities before it starts, and the system
    /// shows such a program its environment only once it asks for it.
    fn whole_environment() -> io::Result<Vec<(OsString, OsString)>> {
        set_dumpable_behavior(DumpableBehavior::Dumpable)?;
        let environment = std::fs::read("/proc/self/environ")?;
        Ok(environment
            .split(|octet| *octet == 0)
            .filter_map(|variable| {
                let equals = variable.iter().position(|octet| *octet == b'=')?;
                let (name, value) = variable.split_at(equals);
                let value = value.get(1..)?;
                (!name.is_empty()).then(|| {
                    (
                        OsStr::from_bytes(name).into(),
                        OsString::from_vec(value.to_vec()),
                    )
                })
            })
            .collect())
    }
}
