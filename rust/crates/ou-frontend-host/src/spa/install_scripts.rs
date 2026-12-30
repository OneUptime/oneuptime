//! Static-allowlist `/install/:name[/:file]` install and diagnostic script host.

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use bytes::Bytes;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

// ============================================================================
// Static-Allowlist Install Script Host (`/install/:name[/:file]`)
// ============================================================================

/// Route prefix where install scripts are served.
pub const INSTALL_SCRIPTS_ROUTE: &str = "/install";
/// Default script filename inside agent folders.
pub const INSTALL_SCRIPT_FILE: &str = "install.sh";
/// Default troubleshoot script filename.
pub const TROUBLESHOOT_SCRIPT_FILE: &str = "troubleshoot.sh";
/// Helm diagnostic script filename stamped with `SCRIPT_RELEASE`.
pub const DIAGNOSE_SCRIPT_FILE: &str = "diagnose.sh";
/// 404 headline printed for unknown install script requests (deliberately brand-neutral).
pub const INSTALL_NOT_FOUND_HEADLINE: &str = "Not found. These install scripts are served here:";

/// One statically allowlisted install script entry (exact parity with `InstallScripts.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallScriptEntry {
    /// Entry URL segment (`/install/<name>`).
    pub name: &'static str,
    /// Human-readable title (brand-neutral).
    pub title: &'static str,
    /// Source directory relative to repository/image root.
    pub source_directory: &'static str,
    /// Primary script served at `/install/<name>`, or `None` if files-only.
    pub script: Option<&'static str>,
    /// Exact allowlisted relative filenames served at `/install/<name>/<file>`.
    pub files: &'static [&'static str],
}

/// All 17 statically allowlisted install script entries.
pub const INSTALL_SCRIPTS: &[InstallScriptEntry] = &[
    InstallScriptEntry {
        name: "air-gapped",
        title: "Air-gapped image bundle",
        source_directory: "HelmChart/AirGap",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[INSTALL_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "ceph-agent",
        title: "Ceph agent",
        source_directory: "agents/CephAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-ceph-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "cli",
        title: "CLI",
        source_directory: "Install/CLI",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[INSTALL_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "database-agent",
        title: "Database agent",
        source_directory: "agents/DatabaseAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "configs/elasticsearch.yaml",
            "configs/memcached.yaml",
            "configs/mongodb.yaml",
            "configs/mysql.yaml",
            "configs/oracledb.yaml",
            "configs/postgresql.yaml",
            "configs/redis.yaml",
            "configs/sqlserver.yaml",
            "systemd/oneuptime-database-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "diagnose",
        title: "Helm install diagnostics",
        source_directory: "HelmChart/Public",
        script: Some(DIAGNOSE_SCRIPT_FILE),
        files: &[DIAGNOSE_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "docker-agent",
        title: "Docker agent",
        source_directory: "agents/DockerAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "systemd/oneuptime-docker-agent.service",
        ],
    },
    InstallScriptEntry {
        name: "docker-swarm-agent",
        title: "Docker Swarm agent",
        source_directory: "agents/DockerSwarmAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "inventory-snapshot.sh",
            "systemd/oneuptime-docker-swarm-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "host-ai-agent",
        title: "Host AI agent",
        source_directory: "agents/HostAIAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "systemd/oneuptime-host-ai-agent.service",
        ],
    },
    InstallScriptEntry {
        name: "kubernetes-agent",
        title: "Kubernetes agent",
        source_directory: "HelmChart/Public/kubernetes-agent",
        script: None,
        files: &[TROUBLESHOOT_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "openstack-agent",
        title: "OpenStack agent",
        source_directory: "agents/OpenStackAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-openstack-agent.service",
            "systemd/oneuptime-openstack-agent-native.service",
            "systemd/oneuptime-openstack-exporter-native.service",
            "systemd/oneuptime-openstack-quota-exporter-native.service",
            "access/application-credential-access-rules.json",
            "access/access-rules-for-cloud.py",
            "access/policy/keystone.yaml",
            "access/policy/neutron.yaml",
            "access/policy/nova.yaml",
            "access/policy/placement.yaml",
            "access/write-application-credential-access-rules.json",
            "access/policy/write-nova.yaml",
            "control-plane-targets.py",
            "install-logs.sh",
            "docker-compose.logs.yml",
            "otel-collector-logs-files.yaml",
            "otel-collector-logs-journald.yaml",
            "systemd/oneuptime-openstack-logs-native.service",
            "install-traces.sh",
            "docker-compose.traces.yml",
            "otel-collector-traces.yaml",
            "systemd/oneuptime-openstack-traces-native.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "podman-agent",
        title: "Podman agent",
        source_directory: "agents/PodmanAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "systemd/oneuptime-podman-agent.service",
        ],
    },
    InstallScriptEntry {
        name: "probe",
        title: "Custom probe",
        source_directory: "Install/Probe",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[INSTALL_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "proxmox-agent",
        title: "Proxmox agent",
        source_directory: "agents/ProxmoxAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-proxmox-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "runner",
        title: "Self-hosted runner",
        source_directory: "Install/Runner",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[INSTALL_SCRIPT_FILE],
    },
    InstallScriptEntry {
        name: "storage-array-agent",
        title: "Storage Array agent",
        source_directory: "agents/StorageArrayAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "otel-collector-config.flasharray-exporter.yaml",
            "otel-collector-config.flashblade.yaml",
            "otel-collector-config.powerstore.yaml",
            "powerstore-exporter.Dockerfile",
            "powerstore-syslog.yaml",
            "otel-collector-config.netapp-ontap.yaml",
            "netapp-harvest.yml",
            "netapp-harvest-rest.yaml",
            "netapp-harvest-keyperf.yaml",
            "netapp-harvest-restperf.yaml",
            "otel-collector-config.powerscale.yaml",
            "systemd/oneuptime-storage-array-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "vmware-agent",
        title: "VMware agent",
        source_directory: "agents/VMwareAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-vmware-agent.service",
            "systemd/oneuptime-vmware-agent-native.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
    InstallScriptEntry {
        name: "xcp-ng-agent",
        title: "XCP-ng agent",
        source_directory: "agents/XcpNgAgent",
        script: Some(INSTALL_SCRIPT_FILE),
        files: &[
            INSTALL_SCRIPT_FILE,
            "docker-compose.yml",
            "otel-collector-config.yaml",
            "systemd/oneuptime-xcp-ng-agent.service",
            TROUBLESHOOT_SCRIPT_FILE,
        ],
    },
];

/// Looks up an install script entry by exact `name`.
pub fn get_install_script_entry(name: &str) -> Option<&'static InstallScriptEntry> {
    INSTALL_SCRIPTS.iter().find(|e| e.name == name)
}

/// Looks up a listed file of `entry` by exact string equality (never path-normalized).
pub fn get_install_script_file(
    entry: &'static InstallScriptEntry,
    file: &str,
) -> Option<&'static str> {
    entry.files.iter().copied().find(|&f| f == file)
}

/// Normalizes `version` for `X-OneUptime-Version` (omits empty or `"unknown"`).
pub fn served_version(version: &str) -> Option<&str> {
    let trimmed = version.trim();
    if trimmed.is_empty() || trimmed == "unknown" {
        None
    } else {
        Some(trimmed)
    }
}

/// `/^[0-9A-Za-z][0-9A-Za-z._+-]*$/`: a plain version token, safe inside bash double quotes.
fn is_safe_release_version(version: &str) -> bool {
    version
        .bytes()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
}

/// The line `diagnose.sh` leaves for its release.
const DIAGNOSE_RELEASE_LINE: &str = "SCRIPT_RELEASE=\"\"";

/// Stamps `SCRIPT_RELEASE="<version>"` into `diagnose.sh`, as stampDiagnoseScript does: in place
/// of the first `/^SCRIPT_RELEASE=""$/m` of the file read as UTF-8 - a line ends at "\n", "\r",
/// U+2028 or U+2029, as JavaScript's multiline `^` and `$` take it - when `version` is a plain
/// version token. The file as it is otherwise.
pub fn stamp_diagnose_script(content: &[u8], version: &str) -> Bytes {
    let Some(served) = served_version(version).filter(|v| is_safe_release_version(v)) else {
        return Bytes::copy_from_slice(content);
    };
    let text = String::from_utf8_lossy(content);
    let is_line_end = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    let release_line = text
        .match_indices(DIAGNOSE_RELEASE_LINE)
        .map(|(at, line)| (at, at + line.len()))
        .find(|&(at, end)| {
            text[..at].chars().next_back().is_none_or(is_line_end)
                && text[end..].chars().next().is_none_or(is_line_end)
        });
    match release_line {
        Some((at, end)) => Bytes::from(format!(
            "{}SCRIPT_RELEASE=\"{served}\"{}",
            &text[..at],
            &text[end..]
        )),
        None => Bytes::copy_from_slice(content),
    }
}

/// Builds the brand-neutral 404 listing of served install scripts.
pub fn install_not_found_text() -> String {
    let scripts: Vec<&InstallScriptEntry> = INSTALL_SCRIPTS
        .iter()
        .filter(|e| e.script.is_some())
        .collect();
    let width = scripts
        .iter()
        .map(|e| INSTALL_SCRIPTS_ROUTE.len() + 1 + e.name.len())
        .max()
        .unwrap_or(0);
    let mut lines = vec![INSTALL_NOT_FOUND_HEADLINE.to_string(), String::new()];
    for entry in scripts {
        let addr = format!("{INSTALL_SCRIPTS_ROUTE}/{}", entry.name);
        lines.push(format!("  {addr:<width$}   {}", entry.title));
    }
    lines.push(String::new());
    lines.join("\n")
}

/// Preloaded in-memory `/install` script host.
#[derive(Debug, Clone)]
pub struct InstallScriptHost {
    version: String,
    files: Arc<HashMap<String, Option<Bytes>>>,
}

impl InstallScriptHost {
    /// Preloads every allowlisted install script from `root` once at startup,
    /// stamping `SCRIPT_RELEASE` into `diagnose.sh`.
    pub fn load_from_root(root: &Path, version: impl Into<String>) -> Self {
        let version = version.into();
        let mut files = HashMap::new();
        for entry in INSTALL_SCRIPTS {
            for &file in entry.files {
                let full_path = root.join(entry.source_directory).join(file);
                let key = format!("{}/{file}", entry.name);
                let data = std::fs::read(&full_path).ok().map(|raw| {
                    if entry.name == "diagnose" && file == DIAGNOSE_SCRIPT_FILE {
                        stamp_diagnose_script(&raw, &version)
                    } else {
                        Bytes::from(raw)
                    }
                });
                files.insert(key, data);
            }
        }
        Self {
            version,
            files: Arc::new(files),
        }
    }

    /// Creates an in-memory `InstallScriptHost` from explicit `(key, content)` pairs
    /// (key format: `"<name>/<file>"`). Stamps `diagnose.sh` automatically.
    #[cfg(any(test, feature = "testing"))]
    pub fn from_in_memory(version: impl Into<String>, entries: HashMap<String, Bytes>) -> Self {
        let version = version.into();
        let mut files = HashMap::new();
        for entry in INSTALL_SCRIPTS {
            for &file in entry.files {
                let key = format!("{}/{file}", entry.name);
                let data = entries.get(&key).map(|raw| {
                    if entry.name == "diagnose" && file == DIAGNOSE_SCRIPT_FILE {
                        stamp_diagnose_script(raw, &version)
                    } else {
                        raw.clone()
                    }
                });
                files.insert(key, data);
            }
        }
        Self {
            version,
            files: Arc::new(files),
        }
    }

    fn common_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        // A version that cannot be a header value (a control character in it) goes without the
        // header: Node's setHeader would throw, and every install address answer 500.
        if let Some(ver) = served_version(&self.version) {
            if let Ok(val) = HeaderValue::from_str(ver) {
                headers.insert(HeaderName::from_static("x-oneuptime-version"), val);
            }
        }
        headers
    }

    fn not_found_response(&self) -> Response {
        (
            StatusCode::NOT_FOUND,
            self.common_headers(),
            install_not_found_text(),
        )
            .into_response()
    }

    fn send_file(&self, entry: &'static InstallScriptEntry, file: &'static str) -> Response {
        let key = format!("{}/{file}", entry.name);
        let mut headers = self.common_headers();
        let Some(Some(content)) = self.files.get(&key) else {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                headers,
                format!(
                    "This OneUptime cannot read {INSTALL_SCRIPTS_ROUTE}/{}/{file}. Its logs say why.\n",
                    entry.name
                ),
            )
                .into_response();
        };
        let basename = file.rsplit('/').next().unwrap_or(file);
        // Every listed file's name can be a header value; one that could not would go without it.
        headers.extend(
            HeaderValue::from_str(&format!("inline; filename=\"{basename}\""))
                .ok()
                .map(|disposition| (header::CONTENT_DISPOSITION, disposition)),
        );
        (StatusCode::OK, headers, Body::from(content.clone())).into_response()
    }

    /// Builds an Axum router mounted at `/install`.
    pub fn into_router(self) -> Router {
        let state = Arc::new(self);
        Router::new()
            .route("/install", get(install_root_not_found))
            .route("/install/{name}", get(install_script_handler))
            .route("/install/{name}/{*file}", get(install_file_handler))
            .with_state(state)
    }
}

async fn install_root_not_found(State(host): State<Arc<InstallScriptHost>>) -> Response {
    host.not_found_response()
}

async fn install_script_handler(
    State(host): State<Arc<InstallScriptHost>>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let Some(entry) = get_install_script_entry(&name) else {
        return host.not_found_response();
    };
    let Some(script) = entry.script else {
        return host.not_found_response();
    };
    host.send_file(entry, script)
}

async fn install_file_handler(
    State(host): State<Arc<InstallScriptHost>>,
    AxumPath((name, file)): AxumPath<(String, String)>,
) -> Response {
    let Some(entry) = get_install_script_entry(&name) else {
        return host.not_found_response();
    };
    let Some(listed) = get_install_script_file(entry, &file) else {
        return host.not_found_response();
    };
    host.send_file(entry, listed)
}
