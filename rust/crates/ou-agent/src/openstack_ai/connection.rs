//! Which cloud the agent reads, where its Keystone is, and what the agent logs in with: from the
//! settings it shares with the OpenStack agent, and the `clouds.yaml` of that one's exporter.

use super::clouds::{choose_cloud, parse_clouds_yaml, CloudsYamlEntry};
use crate::direct_http::{file_problem, Trust};
use crate::resource_ai::{
    OPENSTACK_WRITE_CREDENTIAL_ID_ENV, OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV,
};
use ou_config::EnvSource;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use url::Url;

/// The entry of `clouds.yaml` that is the agent's.
pub(super) const AI_OPENSTACK_CLOUD_ENV: &str = "ONEUPTIME_AI_OPENSTACK_CLOUD";
const OPENSTACK_CLOUDS_FILE_ENV: &str = "OS_CLIENT_CONFIG_FILE";
const DEFAULT_OPENSTACK_CLOUDS_FILE: &str = "/etc/openstack/clouds.yaml";
/// A credential of the agent's own, which is used in place of the one in `clouds.yaml`.
pub(super) const AI_OPENSTACK_CREDENTIAL_ID_ENV: &str =
    "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID";
const AI_OPENSTACK_CREDENTIAL_SECRET_ENV: &str =
    "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET";
const AI_OPENSTACK_AUTH_URL_ENV: &str = "ONEUPTIME_AI_OPENSTACK_AUTH_URL";
/// What the installer of the OpenStack agent keeps in the `.env` the two share.
const OPENSTACK_AUTH_URL_ENV: &str = "OPENSTACK_AUTH_URL";
const AI_OPENSTACK_REGION_ENV: &str = "ONEUPTIME_AI_OPENSTACK_REGION";
const AI_OPENSTACK_INTERFACE_ENV: &str = "ONEUPTIME_AI_OPENSTACK_INTERFACE";
pub(super) const AI_OPENSTACK_CA_FILE_ENV: &str = "ONEUPTIME_AI_OPENSTACK_CA_FILE";

const ENDPOINT_INTERFACES: [&str; 3] = ["public", "internal", "admin"];
/// Longer than any `clouds.yaml` somebody wrote.
const MAX_CLOUDS_FILE_BYTES: u64 = 1024 * 1024;
const WHERE_TO_SET: &str = "in the .env file the AI agent shares with the OpenStack collector (or the agent container's environment)";

/// What the agent logs in to Keystone with.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum OpenStackCredential {
    ApplicationCredential {
        id: String,
        secret: String,
    },
    Password {
        username: String,
        password: String,
        user_domain_name: Option<String>,
        user_domain_id: Option<String>,
        project_name: Option<String>,
        project_id: Option<String>,
        project_domain_name: Option<String>,
        project_domain_id: Option<String>,
    },
}

// Neither a secret nor a password is ever printed.
impl fmt::Debug for OpenStackCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = formatter.debug_struct("OpenStackCredential");
        match self {
            Self::ApplicationCredential { id, .. } => shown.field("id", id),
            Self::Password { username, .. } => shown.field("username", username),
        };
        shown.finish_non_exhaustive()
    }
}

/// Everything the agent needs to reach a cloud as one credential of its own sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenStackConnection {
    /// Ends in `/v3`.
    pub(super) auth_url: String,
    pub(super) credential: OpenStackCredential,
    /// Where the credential comes from, as messages name it.
    pub(super) credential_source: String,
    /// The credential is one of the agent's own, not the one in `clouds.yaml`.
    pub(super) is_agent_credential: bool,
    /// The region of a command that names none. With none here it is the catalog's first.
    pub(super) region_name: Option<String>,
    pub(super) endpoint_interface: String,
    pub(super) verify_tls: bool,
    pub(super) ca_file: Option<String>,
}

impl OpenStackConnection {
    /// Whose certificates the cloud may present, or why the CA file cannot be read.
    pub(super) fn trust(&self) -> Result<Trust, String> {
        match &self.ca_file {
            Some(file) => fs::read(file)
                .map(|pem| Trust::Only(String::from_utf8_lossy(&pem).into_owned()))
                .map_err(|err| format!("Could not read the CA file {file} ({}). Mount the cloud's certificate authority into the agent where clouds.yaml says it is.", file_problem(&err))),
            None if self.verify_tls => Ok(Trust::Agent),
            None => Ok(Trust::Anyone),
        }
    }
}

/// The address a login goes to, ending in `/v3`: `clouds.yaml` says it with or without the
/// version, and with a path a load balancer gives it. `None` for one that is not plain http or
/// https, and for one that carries a login: what is wrong with it is never shown.
pub(super) fn normalize_auth_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim()).ok()?;
    let is_plain = matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    let host = url.host_str().filter(|_| is_plain)?;
    let port = url
        .port()
        .map_or_else(String::new, |port| format!(":{port}"));
    let path = url.path().trim_end_matches('/');
    let version = if path.ends_with("/v3") { "" } else { "/v3" };
    Some(format!("{}://{host}{port}{path}{version}", url.scheme()))
}

/// The entry of `clouds.yaml` the agent reads, or why it has none.
fn read_cloud(env: &EnvSource, file: &str) -> Result<CloudsYamlEntry, String> {
    let unreadable = |err: std::io::Error| {
        if err.kind() == ErrorKind::PermissionDenied {
            format!("The agent may not read {file}, whose owner alone can. Run it as the file's owner (OPENSTACK_EXPORTER_USER in the .env), as the exporter does.")
        } else {
            format!("The agent cannot read {file} ({}). Mount the OpenStack agent's clouds.yaml there, or set {AI_OPENSTACK_CREDENTIAL_ID_ENV} and {AI_OPENSTACK_CREDENTIAL_SECRET_ENV} {WHERE_TO_SET}.", file_problem(&err))
        }
    };
    let found = fs::metadata(file).map_err(unreadable)?;
    if !found.is_file() {
        return Err(format!("{file} is not a file. Mount the OpenStack agent's clouds.yaml there (the compose file's service does)."));
    }
    if found.len() > MAX_CLOUDS_FILE_BYTES {
        return Err(format!(
            "{file} is larger than a clouds.yaml should be, so the agent does not read it."
        ));
    }
    let text = fs::read(file).map_err(unreadable)?;
    choose_cloud(parse_clouds_yaml(&String::from_utf8_lossy(&text))?, env)
}

/// What an entry of `clouds.yaml` logs in with.
fn credential_of(entry: &CloudsYamlEntry) -> Result<OpenStackCredential, String> {
    let name = &entry.name;
    let set = |field: &str| entry.auth.get(field).cloned();
    let read = |field: &str, other: &str| set(field).or_else(|| set(other));
    match (
        set("application_credential_id"),
        set("application_credential_secret"),
    ) {
        (Some(id), Some(secret)) => {
            return Ok(OpenStackCredential::ApplicationCredential { id, secret });
        }
        (None, None) => {}
        _ => {
            return Err(format!("Entry \"{name}\" of clouds.yaml has half an application credential. It needs application_credential_id and application_credential_secret."));
        }
    }
    if let (Some(username), Some(password)) = (set("username"), set("password")) {
        return Ok(OpenStackCredential::Password {
            username,
            password,
            user_domain_name: read("user_domain_name", "domain_name"),
            user_domain_id: read("user_domain_id", "domain_id"),
            project_name: read("project_name", "tenant_name"),
            project_id: read("project_id", "tenant_id"),
            project_domain_name: read("project_domain_name", "domain_name"),
            project_domain_id: read("project_domain_id", "domain_id"),
        });
    }
    let is_another_login = entry
        .fields
        .get("auth_type")
        .is_some_and(|kind| kind == "v3oidcpassword");
    if is_another_login || set("token").is_some() {
        return Err(format!("Entry \"{name}\" of clouds.yaml uses a login the AI agent does not read. Give the agent an application credential of its own in {AI_OPENSTACK_CREDENTIAL_ID_ENV} and {AI_OPENSTACK_CREDENTIAL_SECRET_ENV}."));
    }
    Err(format!("Entry \"{name}\" of clouds.yaml names no credential. It needs application_credential_id and application_credential_secret, or username and password."))
}

/// A login, where its Keystone is, and where the login comes from.
struct Login {
    credential: OpenStackCredential,
    auth_url: String,
    source: String,
}

/// The agent's own credential, where one is set: the Keystone it is for is the one that is set,
/// else the entry's.
fn own_login(env: &EnvSource, entry: Option<&CloudsYamlEntry>) -> Result<Option<Login>, String> {
    let id = env.get_non_empty(AI_OPENSTACK_CREDENTIAL_ID_ENV);
    let secret = env.get_non_empty(AI_OPENSTACK_CREDENTIAL_SECRET_ENV);
    let (id, secret) = match (id, secret) {
        (None, None) => return Ok(None),
        (Some(id), Some(secret)) => (id, secret),
        (id, _) => {
            let mut names = [
                AI_OPENSTACK_CREDENTIAL_ID_ENV,
                AI_OPENSTACK_CREDENTIAL_SECRET_ENV,
            ];
            if id.is_none() {
                names.reverse();
            }
            let [present, missing] = names;
            return Err(format!("{present} is set but {missing} is not. Set both {WHERE_TO_SET}, or neither, to use the credential in clouds.yaml."));
        }
    };
    let auth_url = env
        .get_non_empty(AI_OPENSTACK_AUTH_URL_ENV)
        .or_else(|| env.get_non_empty(OPENSTACK_AUTH_URL_ENV))
        .or_else(|| entry?.auth.get("auth_url").cloned())
        .ok_or_else(|| format!("{AI_OPENSTACK_CREDENTIAL_ID_ENV} needs a Keystone to log in to. Set {OPENSTACK_AUTH_URL_ENV} {WHERE_TO_SET}."))?;
    Ok(Some(Login {
        credential: OpenStackCredential::ApplicationCredential { id, secret },
        auth_url,
        source: AI_OPENSTACK_CREDENTIAL_ID_ENV.to_string(),
    }))
}

/// The connection the agent reads through, or the first problem with its settings, without any
/// secret in it (`resolveOpenStackConnection`).
///
/// The file also says the region, the interface of the endpoints and the cloud's certificate
/// authority, so it is read whichever credential is used. It has to be there only when it is
/// what holds the credential.
pub(super) fn resolve_openstack_read_connection(
    env: &EnvSource,
) -> Result<OpenStackConnection, String> {
    let file = env
        .get_non_empty(OPENSTACK_CLOUDS_FILE_ENV)
        .unwrap_or_else(|| DEFAULT_OPENSTACK_CLOUDS_FILE.to_string());
    let read = read_cloud(env, &file);
    let own = own_login(env, read.as_ref().ok())?;
    let is_agent_credential = own.is_some();
    let entry = match read {
        Ok(entry) => entry,
        Err(_) if is_agent_credential => CloudsYamlEntry::default(),
        Err(problem) => return Err(problem),
    };
    let login = match own {
        Some(own) => own,
        None => Login {
            credential: credential_of(&entry)?,
            auth_url: entry
                .auth
                .get("auth_url")
                .cloned()
                .or_else(|| env.get_non_empty(OPENSTACK_AUTH_URL_ENV))
                .ok_or_else(|| format!("Entry \"{}\" of clouds.yaml has no auth_url. Say which Keystone to log in to.", entry.name))?,
            source: format!("entry \"{}\" of {file}", entry.name),
        },
    };
    let auth_url = normalize_auth_url(&login.auth_url).ok_or_else(|| "The Keystone address the agent was given is not a plain http or https URL. Use what clouds.yaml calls auth_url, such as https://keystone.example.com:5000/v3, with no user name or password in it.".to_string())?;
    let field = |name: &str| entry.fields.get(name).cloned();
    let interface = env
        .get_non_empty(AI_OPENSTACK_INTERFACE_ENV)
        .or_else(|| field("interface"))
        .or_else(|| field("endpoint_type"))
        .unwrap_or_else(|| "public".to_string());
    // An openrc says internalURL where clouds.yaml says internal.
    let lower = interface.to_lowercase();
    let endpoint_interface = lower.strip_suffix("url").unwrap_or(&lower).to_string();
    if !ENDPOINT_INTERFACES.contains(&endpoint_interface.as_str()) {
        let known = ENDPOINT_INTERFACES.join(", ");
        return Err(format!(
            "The endpoint interface \"{interface}\" is not one of {known}."
        ));
    }
    let ca_file = env
        .get_non_empty(AI_OPENSTACK_CA_FILE_ENV)
        .or_else(|| field("cacert"));
    let is_off = field("verify").is_some_and(|verify| {
        ["false", "no", "off", "0"].contains(&verify.to_lowercase().as_str())
    });
    Ok(OpenStackConnection {
        auth_url,
        credential: login.credential,
        credential_source: login.source,
        is_agent_credential,
        region_name: env
            .get_non_empty(AI_OPENSTACK_REGION_ENV)
            .or_else(|| field("region_name")),
        endpoint_interface,
        // An authority that is named is there to check against.
        verify_tls: ca_file.is_some() || !is_off,
        ca_file,
    })
}

/// The connection a change goes through: the cloud, the region and the authority of `read`, and
/// a credential of its own. The one that reads is refused in its place: one that can read
/// everything and change something is what having two avoids
/// (`resolveOpenStackWriteConnection`).
pub(super) fn resolve_openstack_write_connection(
    env: &EnvSource,
    read: &OpenStackConnection,
) -> Result<OpenStackConnection, String> {
    let id = env.get_non_empty(OPENSTACK_WRITE_CREDENTIAL_ID_ENV);
    let secret = env.get_non_empty(OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV);
    let (Some(id), Some(secret)) = (id, secret) else {
        return Err(format!("A change uses a credential of its own, and this agent has none. Set {OPENSTACK_WRITE_CREDENTIAL_ID_ENV} and {OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV} {WHERE_TO_SET}. The OpenStack agent's README says how to make one with the least it needs."));
    };
    let is_the_read_one = matches!(&read.credential, OpenStackCredential::ApplicationCredential { id: read_id, .. } if *read_id == id);
    if is_the_read_one {
        return Err(format!("{OPENSTACK_WRITE_CREDENTIAL_ID_ENV} names the credential the agent reads with ({}). A change uses a credential of its own. Make one with the least it needs, as the OpenStack agent's README says.", read.credential_source));
    }
    Ok(OpenStackConnection {
        credential: OpenStackCredential::ApplicationCredential { id, secret },
        credential_source: OPENSTACK_WRITE_CREDENTIAL_ID_ENV.to_string(),
        is_agent_credential: true,
        ..read.clone()
    })
}

#[cfg(test)]
mod tests;
