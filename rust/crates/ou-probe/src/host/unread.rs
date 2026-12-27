//! What a probe says of the parts of a host that it could not read, beside those that it did: what
//! is missing, why, and what to do about it. The Dashboard has these sentences in the reader's
//! language, in `packages/Common/Types/HostCollection/HostCollectionWarnings.ts`.

/// Of a Windows server that does not let an account read its services.
pub(super) const WINDOWS_SERVICES: &str = "Services: Windows does not let this account read them. Use an administrator's account, or switch off Collect service states.";

/// Of a Windows server that shows an account some of its services.
pub(super) const SOME_WINDOWS_SERVICES: &str = "Services: Windows shows this account only some of them. Use an administrator's account, or switch off Collect service states.";

/// Of a Windows server that does not let an account read its performance counters.
pub(super) const WINDOWS_COUNTERS: &str = "CPU usage, network traffic and disk activity: Windows gives this account no performance counters. Add it to the group Performance Monitor Users.";

/// The longest reason that is handed on.
const MAX_REASON_LENGTH: usize = 300;

/// A part of a host that a collection can go without.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// What the machine is: its name and its CPUs.
    Computer,
    CpuUsage,
    Disks,
    NetworkTraffic,
    DiskActivity,
    Services,
    Processes,
}

impl Part {
    /// What it is called where it is missing.
    fn name(self) -> &'static str {
        match self {
            Self::Computer => "Name and CPU count",
            Self::CpuUsage => "CPU usage",
            Self::Disks => "Disks",
            Self::NetworkTraffic => "Network traffic",
            Self::DiskActivity => "Disk activity",
            Self::Services => "Services",
            Self::Processes => "Processes",
        }
    }

    /// That it is missing, for the reason the host or the way to it gave.
    pub(super) fn missing_because(self, reason: &str) -> String {
        let reason: String = reason.trim().chars().take(MAX_REASON_LENGTH).collect();
        format!("{}: {reason}", self.name())
    }
}
