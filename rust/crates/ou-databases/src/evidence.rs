//! Which engine a database's row shows, as the sources that report it are weighed
//! (`DatabaseSystemEvidence`, `decideDatabaseSystem` and `renameForDatabaseSystem` of
//! `DatabaseServerService.ts`): a person's choice stands, a fork refines the engine it forks
//! on evidence at least as strong, and anything else changes it only on stronger evidence.

use super::endpoint::{parse_endpoint, server_display_name, DatabaseEndpoint, Named};
use super::system::{more_specific, normalize};
use super::text::{first_units, trim};

/// The most a short text column holds (`cleanShortText`, `truncateShortText`).
const SHORT_TEXT_LENGTH: usize = 100;

/// What named a row's engine (`DatabaseSystemEvidence`), weakest last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence {
    /// A person chose it.
    Manual,
    /// The engine reported on itself, through a collector's receiver or the Database Agent.
    Collector,
    /// The image or chart of the container workload it runs as.
    Container,
    /// What an application's client library called it, which names the engine the library
    /// speaks to rather than the one it reached.
    ClientSpans,
}

impl Evidence {
    /// Its word in `dbSystemSource`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Collector => "collector",
            Self::Container => "container",
            Self::ClientSpans => "client-spans",
        }
    }

    /// The evidence a stored word names, none for a word that names none.
    pub fn parse(word: &str) -> Option<Self> {
        [
            Self::Manual,
            Self::Collector,
            Self::Container,
            Self::ClientSpans,
        ]
        .into_iter()
        .find(|evidence| evidence.as_str() == word)
    }

    /// `DATABASE_SYSTEM_EVIDENCE_RANK`.
    fn rank(self) -> u8 {
        match self {
            Self::Manual => 4,
            Self::Collector => 3,
            Self::Container => 2,
            Self::ClientSpans => 1,
        }
    }

    /// `DATABASE_SYSTEM_EVIDENCE_LABEL`: what a feed item says named the engine.
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "a person",
            Self::Collector => "its OpenTelemetry Collector receiver or Database Agent",
            Self::Container => "its container image",
            Self::ClientSpans => "application traces",
        }
    }

    /// `getDatabaseSystemEvidenceForSource`: the evidence a discovery source's own report of
    /// an engine carries.
    pub fn of_source(source: &str) -> Option<Self> {
        match source {
            "manual" => Some(Self::Manual),
            "collector" => Some(Self::Collector),
            "kubernetes" | "docker" | "podman" => Some(Self::Container),
            "client-spans" => Some(Self::ClientSpans),
            _ => None,
        }
    }

    /// `getStoredDatabaseSystemEvidence`: what named a row's engine - `dbSystemSource` once
    /// anything refined it, else the source that made the row.
    pub fn of_row(db_system_source: Option<&str>, discovery_source: Option<&str>) -> Option<Self> {
        db_system_source
            .and_then(Self::parse)
            .or_else(|| discovery_source.and_then(Self::of_source))
    }
}

/// `cleanShortText(normalizeDatabaseSystem(system))`.
fn clean_system(system: &str) -> Option<String> {
    let normalized = normalize(system)?;
    let clean = trim(first_units(&normalized, SHORT_TEXT_LENGTH)).to_string();
    Some(clean).filter(|clean| !clean.is_empty())
}

/// `decideDatabaseSystem`: the engine, and the evidence behind it, a row should show once
/// `incoming` evidence of `incoming_system` arrives; none to leave it as it is.
pub fn decide(
    current_system: Option<&str>,
    current_evidence: Option<Evidence>,
    incoming_system: &str,
    incoming: Evidence,
) -> Option<(String, Evidence)> {
    let incoming_system = clean_system(incoming_system)?;
    let Some(current_system) = current_system.and_then(normalize) else {
        return Some((incoming_system, incoming));
    };
    if current_evidence == Some(Evidence::Manual) {
        return None;
    }
    let current_rank = current_evidence.map_or(0, Evidence::rank);
    let incoming_rank = incoming.rank();
    if incoming_system == current_system {
        return (incoming_rank > current_rank).then_some((current_system, incoming));
    }
    let from_image = incoming == Evidence::Container;
    let is_fork_of_current = more_specific(&current_system, &incoming_system).as_deref()
        == Some(incoming_system.as_str());
    if is_fork_of_current {
        return (incoming_rank >= current_rank || from_image)
            .then_some((incoming_system, incoming));
    }
    let current_is_fork = more_specific(&incoming_system, &current_system).as_deref()
        == Some(current_system.as_str());
    if current_is_fork {
        return (from_image && incoming_rank > current_rank).then_some((incoming_system, incoming));
    }
    (incoming_rank > current_rank).then_some((incoming_system, incoming))
}

/// The columns a row's generated name is made from (`DatabaseServerNameSource`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NameSource<'a> {
    /// The row's name.
    pub name: Option<&'a str>,
    /// Its engine.
    pub db_system: Option<&'a str>,
    /// Its address.
    pub server_address: Option<&'a str>,
    /// Its port.
    pub server_port: Option<i64>,
    /// Its workload's namespace.
    pub kubernetes_namespace: Option<&'a str>,
    /// Its workload's name.
    pub workload_name: Option<&'a str>,
}

/// `truncateShortText`.
fn short_text(text: &str) -> String {
    first_units(text, SHORT_TEXT_LENGTH).to_string()
}

/// `findGeneratedNameForm` then `buildDatabaseServerDisplayName`: the name discovery would
/// give the row under `system`, by the form its present name was generated in; none when a
/// person named it.
fn generated_name(row: &NameSource<'_>, system: &str, current_system: &str) -> Option<String> {
    let name = trim(row.name.unwrap_or(""));
    if name.is_empty() {
        return None;
    }
    let endpoint = row.server_address.map(|host| DatabaseEndpoint {
        host: host.to_string(),
        port: row
            .server_port
            .filter(|port| *port > 0)
            .and_then(|port| u16::try_from(port).ok()),
        kubernetes_cluster_name: None,
    });
    let forms = [
        endpoint.as_ref().map(Named::Endpoint),
        row.workload_name.map(|workload_name| Named::Workload {
            name: workload_name,
            namespace: row.kubernetes_namespace,
        }),
    ];
    for form in forms.into_iter().flatten() {
        if short_text(&server_display_name(current_system, form)) == name {
            return Some(short_text(&server_display_name(system, form)));
        }
    }
    None
}

/// `renameForDatabaseSystem`: the row's name under its new engine, only while it carries the
/// name discovery generated for its old one; none for a name a person chose, or one that
/// would not change.
pub fn rename_for(row: &NameSource<'_>, new_system: &str) -> Option<String> {
    let current_system = row.db_system.filter(|system| !system.is_empty())?;
    let renamed = generated_name(row, new_system, current_system)?;
    (renamed != trim(row.name.unwrap_or(""))).then_some(renamed)
}

/// `hasDiscoveryGeneratedName`: whether the row still carries the name discovery generated for
/// it and its engine; a name no generated form makes is one a person chose.
pub fn has_generated_name(row: &NameSource<'_>) -> bool {
    row.db_system
        .filter(|system| !system.is_empty())
        .is_some_and(|system| generated_name(row, system, system).is_some())
}

/// A row the client-socket sweep reads (`ClientSocketDatabaseServerRow`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ClientSocketRow<'a> {
    /// Its name.
    pub name: Option<&'a str>,
    /// Its engine.
    pub db_system: Option<&'a str>,
    /// Its address.
    pub server_address: Option<&'a str>,
    /// Its port.
    pub server_port: Option<i64>,
    /// Every live endpoint it owns, formatted.
    pub endpoints: &'a [String],
}

/// `isClientSocketDatabaseServerRow`: whether a row application traces made names nothing but
/// the client end of a connection - it keeps the name discovery gave it, and its own address
/// and port, and every endpoint it owns, are client sockets of its engine. An endpoint that
/// does not read, or a row with no address, is never one.
pub fn is_client_socket_row(row: &ClientSocketRow<'_>) -> bool {
    let db_system = trim(row.db_system.unwrap_or(""));
    let server_address = trim(row.server_address.unwrap_or(""));
    let Some(server_port) = row.server_port else {
        return false;
    };
    if db_system.is_empty() || server_address.is_empty() {
        return false;
    }
    let named = NameSource {
        name: row.name,
        db_system: Some(db_system),
        server_address: Some(server_address),
        server_port: Some(server_port),
        ..NameSource::default()
    };
    if !has_generated_name(&named) {
        return false;
    }
    let Ok(port) = u16::try_from(server_port) else {
        return false;
    };
    let mut endpoints = vec![DatabaseEndpoint {
        host: server_address.to_string(),
        port: Some(port),
        kubernetes_cluster_name: None,
    }];
    for value in row.endpoints {
        let Some(endpoint) = parse_endpoint(value, db_system, None, None) else {
            return false;
        };
        endpoints.push(endpoint);
    }
    endpoints
        .iter()
        .all(|endpoint| endpoint.is_client_socket(db_system))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_named_by_discovery_and_reached_only_on_client_sockets_is_one_of_a_client() {
        let endpoints = vec!["10.0.0.5:40123".to_string()];
        let row = ClientSocketRow {
            name: Some("PostgreSQL 10.0.0.5:40123"),
            db_system: Some("postgresql"),
            server_address: Some("10.0.0.5"),
            server_port: Some(40123),
            endpoints: &endpoints,
        };
        assert!(is_client_socket_row(&row));
        // Renamed: somebody looked after it.
        assert!(!is_client_socket_row(&ClientSocketRow {
            name: Some("Orders"),
            ..row
        }));
        // An endpoint on a server's port: a real database.
        let served = vec![
            "10.0.0.5:40123".to_string(),
            "db.example.com:5432".to_string(),
        ];
        assert!(!is_client_socket_row(&ClientSocketRow {
            endpoints: &served,
            ..row
        }));
        // Db2's own port is in the range, and is no client's.
        let db2 = ClientSocketRow {
            name: Some("IBM Db2 db2.example.com:50000"),
            db_system: Some("ibm.db2"),
            server_address: Some("db2.example.com"),
            server_port: Some(50000),
            endpoints: &[],
        };
        assert!(!is_client_socket_row(&db2));
        let unreadable = vec!["".to_string()];
        assert!(!is_client_socket_row(&ClientSocketRow {
            endpoints: &unreadable,
            ..row
        }));
        assert!(!is_client_socket_row(&ClientSocketRow {
            server_address: None,
            ..row
        }));
    }

    #[test]
    fn a_stored_word_and_a_source_name_their_evidence() {
        assert_eq!(Evidence::parse("container"), Some(Evidence::Container));
        assert_eq!(Evidence::parse("image"), None);
        assert_eq!(Evidence::of_source("podman"), Some(Evidence::Container));
        assert_eq!(Evidence::of_source("somewhere"), None);
        assert_eq!(
            Evidence::of_row(Some("collector"), Some("client-spans")),
            Some(Evidence::Collector)
        );
        assert_eq!(
            Evidence::of_row(Some("unknown"), Some("client-spans")),
            Some(Evidence::ClientSpans)
        );
        assert_eq!(Evidence::of_row(None, None), None);
    }

    #[test]
    fn a_person_s_engine_is_never_changed_and_a_row_without_one_takes_the_report() {
        assert_eq!(
            decide(
                Some("mysql"),
                Some(Evidence::Manual),
                "mariadb",
                Evidence::Collector
            ),
            None
        );
        assert_eq!(
            decide(None, None, "Postgres", Evidence::ClientSpans),
            Some(("postgresql".to_string(), Evidence::ClientSpans))
        );
        assert_eq!(decide(Some("mysql"), None, "  ", Evidence::Collector), None);
    }

    #[test]
    fn a_fork_refines_its_family_on_evidence_at_least_as_strong_or_from_an_image() {
        let traces = Some(Evidence::ClientSpans);
        assert_eq!(
            decide(Some("mysql"), traces, "mariadb", Evidence::ClientSpans),
            Some(("mariadb".to_string(), Evidence::ClientSpans))
        );
        // Client spans never refine what a collector named.
        assert_eq!(
            decide(
                Some("redis"),
                Some(Evidence::Collector),
                "valkey",
                Evidence::ClientSpans
            ),
            None
        );
        // An image names the exact engine where a family's receiver cannot.
        assert_eq!(
            decide(
                Some("redis"),
                Some(Evidence::Collector),
                "valkey",
                Evidence::Container
            ),
            Some(("valkey".to_string(), Evidence::Container))
        );
    }

    #[test]
    fn only_an_image_undoes_a_fork_and_only_one_traces_named() {
        assert_eq!(
            decide(
                Some("mariadb"),
                Some(Evidence::ClientSpans),
                "mysql",
                Evidence::Container
            ),
            Some(("mysql".to_string(), Evidence::Container))
        );
        assert_eq!(
            decide(
                Some("mariadb"),
                Some(Evidence::ClientSpans),
                "mysql",
                Evidence::Collector
            ),
            None
        );
        assert_eq!(
            decide(
                Some("mariadb"),
                Some(Evidence::Container),
                "mysql",
                Evidence::Container
            ),
            None
        );
    }

    #[test]
    fn another_engine_wins_only_on_stronger_evidence_and_the_same_one_records_it() {
        assert_eq!(
            decide(
                Some("mysql"),
                Some(Evidence::ClientSpans),
                "cockroachdb",
                Evidence::Container
            ),
            Some(("cockroachdb".to_string(), Evidence::Container))
        );
        assert_eq!(
            decide(
                Some("mysql"),
                Some(Evidence::Container),
                "postgresql",
                Evidence::ClientSpans
            ),
            None
        );
        assert_eq!(
            decide(
                Some("postgresql"),
                Some(Evidence::ClientSpans),
                "postgresql",
                Evidence::Collector
            ),
            Some(("postgresql".to_string(), Evidence::Collector))
        );
        assert_eq!(
            decide(
                Some("postgresql"),
                Some(Evidence::Collector),
                "postgres",
                Evidence::ClientSpans
            ),
            None
        );
    }

    #[test]
    fn a_generated_name_follows_the_engine_and_a_person_s_name_stays() {
        let row = NameSource {
            name: Some("MySQL orders.example.com:3306"),
            db_system: Some("mysql"),
            server_address: Some("orders.example.com"),
            server_port: Some(3306),
            ..NameSource::default()
        };
        assert_eq!(
            rename_for(&row, "mariadb").as_deref(),
            Some("MariaDB orders.example.com:3306")
        );
        let named = NameSource {
            name: Some("Orders"),
            ..row
        };
        assert_eq!(rename_for(&named, "mariadb"), None);
        let workload = NameSource {
            name: Some("MySQL shop/orders-db"),
            db_system: Some("mysql"),
            kubernetes_namespace: Some("shop"),
            workload_name: Some("orders-db"),
            ..NameSource::default()
        };
        assert_eq!(
            rename_for(&workload, "mariadb").as_deref(),
            Some("MariaDB shop/orders-db")
        );
        assert_eq!(rename_for(&row, "mysql"), None);
    }

    #[test]
    fn evidence_labels_sources_and_client_socket_edge_cases() {
        assert_eq!(Evidence::Manual.label(), "a person");
        assert!(Evidence::Collector.label().contains("Collector"));
        assert!(Evidence::Container.label().contains("container"));
        assert!(Evidence::ClientSpans.label().contains("traces"));

        assert_eq!(Evidence::of_source("manual"), Some(Evidence::Manual));
        assert_eq!(Evidence::of_source("collector"), Some(Evidence::Collector));
        assert_eq!(Evidence::of_source("docker"), Some(Evidence::Container));
        assert_eq!(
            Evidence::of_source("client-spans"),
            Some(Evidence::ClientSpans)
        );
        assert_eq!(Evidence::of_source("other"), None);

        assert_eq!(
            decide(
                Some("postgresql"),
                Some(Evidence::Manual),
                "mysql",
                Evidence::Collector
            ),
            None
        );
        assert_eq!(
            decide(
                Some("postgresql"),
                Some(Evidence::Collector),
                "postgresql",
                Evidence::Manual
            ),
            Some(("postgresql".to_string(), Evidence::Manual))
        );
        assert!(!has_generated_name(&NameSource {
            name: Some("   "),
            db_system: Some("postgresql"),
            ..NameSource::default()
        }));
        assert!(!is_client_socket_row(&ClientSocketRow {
            name: Some("PostgreSQL 10.0.0.1:50000"),
            db_system: Some("postgresql"),
            server_address: Some("10.0.0.1"),
            server_port: None,
            endpoints: &[],
        }));
        assert!(!is_client_socket_row(&ClientSocketRow {
            name: Some("PostgreSQL 10.0.0.1"),
            db_system: Some("postgresql"),
            server_address: Some("10.0.0.1"),
            server_port: Some(-1),
            endpoints: &[],
        }));
    }
}
