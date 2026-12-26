//! How ceph connects: the settings the agent reads for it, each with a default, and the two
//! files they name.

use ou_config::EnvSource;
use std::fs;
use std::io::ErrorKind;

pub(super) const CEPH_CONF_ENV: &str = "CEPH_CONF";
pub(super) const CEPH_KEYRING_ENV: &str = "CEPH_KEYRING";
pub(super) const CEPH_CLIENT_ID_ENV: &str = "CEPH_CLIENT_ID";

const DEFAULT_CONF: &str = "/etc/ceph/ceph.conf";
const DEFAULT_CLIENT_ID: &str = "oneuptime-ai";

/// What `ceph --id` puts in front of a client's name.
const CLIENT_PREFIX: &str = "client.";

/// The most characters a client's name may have.
const MAX_CLIENT_NAME_LENGTH: usize = 128;

/// The caps of a client that only reads.
pub(super) const READ_CAPS: &str = "mon 'allow r' mgr 'allow r' osd 'allow r'";

/// A file that ceph connects with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CephFile {
    pub(super) path: String,
    /// The setting it came from: none when it is the default.
    pub(super) setting: Option<&'static str>,
}

impl CephFile {
    fn from_env(env: &EnvSource, setting: &'static str, default: String) -> Self {
        match env.get_non_empty(setting) {
            Some(path) => Self {
                path,
                setting: Some(setting),
            },
            None => Self {
                path: default,
                setting: None,
            },
        }
    }

    /// Why the path that a setting names is none ceph may be given. ceph reads a list of files
    /// where a comma is and fills in `$cluster`, `$id` and the like: the file that is checked is
    /// the one it opens.
    fn path_problem(&self) -> Option<String> {
        let (setting, path) = (self.setting?, &self.path);
        if !path.starts_with('/') {
            return Some(format!("{setting}=\"{path}\" is not an absolute path. Set it to the file's path inside the agent's container, e.g. /etc/ceph/..."));
        }
        let is_plain = !path.contains(|character: char| {
            matches!(character, ',' | '$') || character.is_ascii_control()
        });
        (!is_plain).then(|| format!("{setting}=\"{path}\" must name one file by a plain path (no commas, no $ variables, no control characters)."))
    }

    /// Where a person puts it.
    fn place(&self) -> String {
        match self.setting {
            Some(setting) => format!("where {setting} points"),
            None => "in the ceph/ folder next to docker-compose.yml".to_string(),
        }
    }
}

/// Why the agent cannot read a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unreadable {
    /// It is in a directory the agent may not enter.
    ShutAway,
    Missing,
    NotAFile,
    NotAllowed,
}

impl Unreadable {
    fn of(path: &str) -> Option<Self> {
        match fs::metadata(path) {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => Some(Self::ShutAway),
            Err(_) => Some(Self::Missing),
            Ok(found) if !found.is_file() => Some(Self::NotAFile),
            Ok(_) => fs::File::open(path).is_err().then_some(Self::NotAllowed),
        }
    }
}

/// Everything ceph needs from the agent's settings to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CephConnection {
    pub(super) conf: CephFile,
    pub(super) keyring: CephFile,
    /// The client's name without `client.`.
    pub(super) client_id: String,
    /// Why that is no client's name.
    client_problem: Option<String>,
}

fn is_client_name(name: &str) -> bool {
    let is_word = |character: char| character.is_ascii_alphanumeric() || character == '_';
    name.starts_with(is_word)
        && name.len() <= MAX_CLIENT_NAME_LENGTH
        && name.chars().all(|c| is_word(c) || matches!(c, '.' | '-'))
}

/// What the log says once, when the agent starts, of a client that is set as `client.NAME`.
pub(crate) fn start_warning(env: &EnvSource) -> Option<String> {
    let written = env.get_non_empty(CEPH_CLIENT_ID_ENV)?;
    let bare = written.strip_prefix(CLIENT_PREFIX)?;
    is_client_name(bare).then(|| format!("{CEPH_CLIENT_ID_ENV}=\"{written}\" starts with \"{CLIENT_PREFIX}\", which ceph --id adds itself; the agent uses \"{bare}\". Set {CEPH_CLIENT_ID_ENV}={bare}."))
}

impl CephConnection {
    pub(super) fn from_env(env: &EnvSource) -> Self {
        let written = env.get_non_empty(CEPH_CLIENT_ID_ENV);
        let written = written.unwrap_or_else(|| DEFAULT_CLIENT_ID.to_string());
        let client_id = written.strip_prefix(CLIENT_PREFIX).unwrap_or(&written);
        let client_problem = (!is_client_name(client_id)).then(|| format!("{CEPH_CLIENT_ID_ENV}=\"{written}\" is not a Ceph client name. Set it to the name of the client you created for the agent, without \"client.\" (e.g. oneuptime-ai for client.oneuptime-ai)."));
        let keyring = format!("/etc/ceph/ceph.client.{client_id}.keyring");
        Self {
            conf: CephFile::from_env(env, CEPH_CONF_ENV, DEFAULT_CONF.to_string()),
            keyring: CephFile::from_env(env, CEPH_KEYRING_ENV, keyring),
            client_id: client_id.to_string(),
            client_problem,
        }
    }

    /// Why ceph cannot connect with these settings and files, and what to do about it. Asked
    /// before every command and every look: a person puts it right while the agent runs.
    pub(super) fn problem(&self) -> Option<String> {
        let settings: Vec<String> = [
            self.client_problem.clone(),
            self.conf.path_problem(),
            self.keyring.path_problem(),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !settings.is_empty() {
            return Some(settings.join(" "));
        }
        let conf = Unreadable::of(&self.conf.path).map(|why| self.conf_problem(why));
        conf.or_else(|| Unreadable::of(&self.keyring.path).map(|why| self.keyring_problem(why)))
    }

    /// Why the agent cannot read the ceph.conf, and what to do about it.
    pub(super) fn conf_problem(&self, why: Unreadable) -> String {
        let (subject, place) = (
            format!("The ceph.conf at {}", self.conf.path),
            self.conf.place(),
        );
        match why {
            Unreadable::Missing => format!("{subject} is not in the agent's container. Put the cluster's ceph.conf (ceph config generate-minimal-conf) {place}."),
            Unreadable::NotAllowed => format!("{subject} is not readable by the agent (UID 1000). It holds no secret: chmod 644 it."),
            Unreadable::NotAFile => not_a_file(&subject, "ceph.conf"),
            Unreadable::ShutAway => shut_away(&subject),
        }
    }

    /// Why the agent cannot read the keyring, and what to do about it.
    pub(super) fn keyring_problem(&self, why: Unreadable) -> String {
        let (subject, place) = (
            format!("The keyring {}", self.keyring.path),
            self.keyring.place(),
        );
        let client = self.client();
        match why {
            Unreadable::Missing => format!("{subject} is not in the agent's container. Create it (ceph auth get-or-create {client} {READ_CAPS}) and put it {place}."),
            Unreadable::NotAllowed => format!("{subject} is not readable by the agent (UID 1000). On the host: chown 1000:1000 and chmod 600 the keyring file."),
            Unreadable::NotAFile => not_a_file(&subject, "keyring"),
            Unreadable::ShutAway => shut_away(&subject),
        }
    }

    /// The client's name as Ceph writes it.
    pub(super) fn client(&self) -> String {
        format!("{CLIENT_PREFIX}{}", self.client_id)
    }

    /// ceph's arguments: how it connects, then the command's own words as they are.
    pub(super) fn arguments(&self, connect_seconds: u64, words: &[String]) -> Vec<String> {
        let seconds = connect_seconds.to_string();
        let connects = [
            ("--conf", &self.conf.path),
            ("--keyring", &self.keyring.path),
            ("--id", &self.client_id),
            ("--connect-timeout", &seconds),
        ];
        let connects = connects
            .into_iter()
            .flat_map(|(option, value)| [option.to_string(), value.clone()]);
        connects.chain(words.iter().cloned()).collect()
    }
}

fn not_a_file(subject: &str, file: &str) -> String {
    format!("{subject} is not a file (Docker mounts an empty directory when the file is missing on the host). Put the {file} there and restart the agent.")
}

fn shut_away(subject: &str) -> String {
    format!("{subject} is in a directory the agent (UID 1000) cannot enter: make the mounted directory readable (chmod 755).")
}
