//! What engine a database is (`DatabaseSystem.ts`): its one name whatever it is called in,
//! its family, its port, and the collector receiver that reads it.

use super::catalog::DATABASE_SYSTEMS;
use super::text::{canonical, first_units, trim, trim_trailing};

/// Where an engine runs (`DatabaseDeployment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deployment {
    /// A server of its own, which an address finds.
    Server,
    /// A service of a cloud, whose address every customer shares.
    CloudApi,
    /// Part of the program that uses it.
    Embedded,
}

/// An engine OneUptime knows (`DatabaseSystemDescriptor`).
#[derive(Debug, Clone, Copy)]
pub struct DatabaseSystem {
    /// Its OpenTelemetry name.
    pub system: &'static str,
    /// Its name for people.
    pub display_name: &'static str,
    /// What else it is called in telemetry.
    pub aliases: &'static [&'static str],
    /// The port it is served on unless somebody chose another.
    pub default_port: Option<u16>,
    /// The collector receivers that read it.
    pub receiver_types: &'static [&'static str],
    /// The image repositories it is run from.
    pub image_repositories: &'static [&'static str],
    /// The Helm charts it is installed with.
    pub kubernetes_chart_names: &'static [&'static str],
    /// The engine whose protocol it speaks.
    pub family: Option<&'static str>,
    /// A word of its version that its family's other engines do not say.
    pub version_word: Option<&'static str>,
    /// The major version it starts at, past every one of its family's.
    pub version_major_from: Option<u32>,
    /// The attributes in which it says its family's version and not its own.
    pub compatibility_version_attributes: &'static [&'static str],
    /// Where it runs.
    pub deployment: Deployment,
}

/// `getDatabaseSystemDescriptor`: the engine `system` names, by its name or another of them.
pub fn describe(system: &str) -> Option<&'static DatabaseSystem> {
    let name = canonical(system);
    // Of two engines that share a name the later one takes it, as in Node's map.
    DATABASE_SYSTEMS
        .iter()
        .rev()
        .find(|known| known.system == name || known.aliases.contains(&name.as_str()))
}

/// `normalizeDatabaseSystem`: an engine's one name; an engine OneUptime does not know is
/// called what it says. None for no name.
pub fn normalize(system: &str) -> Option<String> {
    let name = canonical(system);
    if name.is_empty() {
        return None;
    }
    Some(describe(&name).map_or(name, |known| known.system.to_string()))
}

/// `isKnownDatabaseSystem`.
pub fn is_known(system: &str) -> bool {
    describe(system).is_some()
}

/// `getDatabaseSystemFamily`: the engine whose protocol it speaks; itself for most.
pub fn family_of(system: &str) -> Option<String> {
    match describe(system) {
        Some(known) => Some(known.family.unwrap_or(known.system).to_string()),
        None => Some(canonical(system)).filter(|name| !name.is_empty()),
    }
}

/// `isSameDatabaseFamily`.
pub fn is_same_family(a: &str, b: &str) -> bool {
    let family = family_of(a);
    family.is_some() && family == family_of(b)
}

/// `getMoreSpecificDatabaseSystem`: MariaDB over MySQL, once telemetry says so; an engine
/// that is already told apart stays what it is.
pub fn more_specific(current: &str, observed: &str) -> Option<String> {
    let observed = normalize(observed);
    let Some(current) = normalize(current) else {
        return observed;
    };
    let Some(observed) = observed.filter(|observed| *observed != current) else {
        return Some(current);
    };
    let is_of_its_family = describe(&observed).is_some_and(|known| known.family == Some(&current));
    let is_told_apart = describe(&current).is_some_and(|known| known.family.is_some());
    if is_of_its_family && !is_told_apart {
        return Some(observed);
    }
    Some(current)
}

/// `readVersionMajor`: the number a version starts with, of four digits at most.
fn version_major(version: &str) -> Option<u32> {
    let text = version.trim_start();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let digits = text
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if !(1..=4).contains(&digits) {
        return None;
    }
    text[..digits].parse().ok()
}

/// `refineDatabaseSystemFromVersion`: which engine of a family a version is of.
pub fn refine_from_version(system: &str, version: &str) -> Option<String> {
    let normalized = normalize(system)?;
    if trim(version).is_empty() || describe(&normalized).is_some_and(|known| known.family.is_some())
    {
        return Some(normalized);
    }
    let family = family_of(&normalized);
    let sample = first_units(version, 256);
    let lower = sample.to_lowercase();
    let of_the_family = || {
        DATABASE_SYSTEMS
            .iter()
            .filter(|known| known.family.is_some() && known.family == family.as_deref())
    };
    if let Some(known) =
        of_the_family().find(|known| known.version_word.is_some_and(|word| lower.contains(word)))
    {
        return Some(known.system.to_string());
    }
    if let Some(major) = version_major(sample) {
        if let Some(known) = of_the_family()
            .find(|known| known.version_major_from.is_some_and(|from| major >= from))
        {
            return Some(known.system.to_string());
        }
    }
    Some(normalized)
}

/// `isCompatibilityVersionAttribute`: whether the engine says its family's version in it.
pub fn is_compatibility_version_attribute(system: &str, attribute: &str) -> bool {
    describe(system).is_some_and(|known| {
        let key = trim(attribute);
        known
            .compatibility_version_attributes
            .contains(&key.strip_prefix("resource.").unwrap_or(key))
    })
}

/// `isAutoCreatableDatabaseSystem`: whether an address says which database it is.
pub fn is_auto_creatable(system: &str) -> bool {
    describe(system).is_some_and(|known| known.deployment == Deployment::Server)
}

/// `getDatabaseSystemDisplayName`.
pub fn display_name(system: &str) -> String {
    if let Some(known) = describe(system) {
        return known.display_name.to_string();
    }
    let name = trim(system);
    if name.is_empty() { "Database" } else { name }.to_string()
}

/// `getDefaultDatabasePort`.
pub fn default_port(system: &str) -> Option<u16> {
    describe(system)?.default_port
}

/// `getDatabaseSystemFromReceiverScopeName`: the engine a collector receiver reads, by the
/// scope its series come under (`.../receiver/postgresqlreceiver`).
pub fn of_receiver_scope(scope_name: &str) -> Option<&'static str> {
    let name = canonical(scope_name);
    let name = trim_trailing(&name, '/');
    let last = name.rsplit('/').next().unwrap_or(name);
    let receiver = last
        .strip_suffix("receiver")
        .filter(|receiver| !receiver.is_empty())?;
    DATABASE_SYSTEMS
        .iter()
        .rev()
        .find(|known| known.family.is_none() && known.receiver_types.contains(&receiver))
        .map(|known| known.system)
}

/// `getDatabaseReceiverSystemHint`: the engine the first receiver among `scope_names` reads.
pub fn receiver_hint<'a>(scope_names: impl IntoIterator<Item = &'a str>) -> Option<&'static str> {
    scope_names.into_iter().find_map(of_receiver_scope)
}
