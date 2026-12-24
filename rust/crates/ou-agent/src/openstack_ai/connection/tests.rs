//! What the agent's settings and `clouds.yaml` come to (Node's `OpenStackExecutor.test.ts`, "the
//! settings").

use super::super::redact_openstack_text;
use super::*;
use std::error::Error;
use std::path::Path;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn Error>>;

const SECRET: &str = "correct-horse-battery-staple";
const OWN: [(&str, &str); 2] = [
    (AI_OPENSTACK_CREDENTIAL_ID_ENV, "agent-id"),
    (AI_OPENSTACK_CREDENTIAL_SECRET_ENV, "agent-secret"),
];

/// A `clouds.yaml` of the test's own, and the settings that name it.
struct Rig {
    dir: TempDir,
}

impl Rig {
    fn with(text: &str) -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("clouds.yaml"), text)?;
        Ok(Self { dir })
    }

    /// One whose first entry has these lines: those of `auth` stand below it.
    fn of_entry(fields: &[&str], auth: &[&str]) -> std::io::Result<Self> {
        let fields: String = fields.iter().map(|line| format!("    {line}\n")).collect();
        let auth: String = auth.iter().map(|line| format!("      {line}\n")).collect();
        Self::with(&format!("clouds:\n  a:\n{fields}    auth:\n{auth}"))
    }

    fn file(&self) -> std::path::PathBuf {
        self.dir.path().join("clouds.yaml")
    }

    fn env(&self, more: &[(&str, &str)]) -> EnvSource {
        settings(&self.file(), more)
    }

    fn read(&self, more: &[(&str, &str)]) -> Result<OpenStackConnection, String> {
        resolve_openstack_read_connection(&self.env(more))
    }
}

fn settings(file: &Path, more: &[(&str, &str)]) -> EnvSource {
    let file = file.to_string_lossy().into_owned();
    let more = more
        .iter()
        .map(|(name, value)| (*name, (*value).to_string()));
    EnvSource::from_pairs(std::iter::once((OPENSTACK_CLOUDS_FILE_ENV, file)).chain(more))
}

const AUTH_URL: &str = "auth_url: https://k.example:5000/v3";
const CREDENTIAL: [&str; 3] = [
    AUTH_URL,
    "application_credential_id: file-id",
    "application_credential_secret: file-secret",
];

fn application_credential(id: &str, secret: &str) -> OpenStackCredential {
    OpenStackCredential::ApplicationCredential {
        id: id.to_string(),
        secret: secret.to_string(),
    }
}

/// Why the settings are refused. No secret is in it, and nothing that is taken for one: every word
/// arrives at OneUptime.
fn problem_of(read: Result<OpenStackConnection, String>) -> String {
    let problem = read.err().unwrap_or_default();
    assert!(!problem.contains(SECRET), "{problem}");
    assert_eq!(redact_openstack_text(&problem), problem);
    problem
}

#[test]
fn the_installers_file_with_an_application_credential() -> TestResult {
    let rig = Rig::of_entry(&["region_name: RegionOne"], &CREDENTIAL)?;
    let expected = OpenStackConnection {
        auth_url: "https://k.example:5000/v3".to_string(),
        credential: application_credential("file-id", "file-secret"),
        credential_source: format!("entry \"a\" of {}", rig.file().display()),
        is_agent_credential: false,
        region_name: Some("RegionOne".to_string()),
        endpoint_interface: "public".to_string(),
        verify_tls: true,
        ca_file: None,
    };
    assert_eq!(rig.read(&[]), Ok(expected));
    Ok(())
}

/// Also in the words of clients older than Keystone's projects, and with one domain for both.
#[test]
fn a_password_is_read_with_the_names_it_has_in_an_openrc() -> TestResult {
    let password = |more: &[&str]| -> Result<OpenStackCredential, Box<dyn Error>> {
        let password = format!("password: \"{SECRET}\"");
        let mut auth = vec![AUTH_URL, "username: monitoring", &password];
        auth.extend(more);
        let rig = Rig::of_entry(&["auth_type: v3password"], &auth)?;
        Ok(rig.read(&[])?.credential)
    };
    let expected = |names: [Option<&str>; 6]| {
        let [user_domain_name, user_domain_id, project_name, project_id, project_domain_name, project_domain_id] =
            names.map(|name| name.map(str::to_string));
        OpenStackCredential::Password {
            username: "monitoring".to_string(),
            password: SECRET.to_string(),
            user_domain_name,
            user_domain_id,
            project_name,
            project_id,
            project_domain_name,
            project_domain_id,
        }
    };
    let (users, projects) = (Some("Users"), Some("Projects"));
    let named = password(&[
        "project_name: demo",
        "user_domain_name: Users",
        "project_domain_name: Projects",
    ])?;
    assert_eq!(
        named,
        expected([users, None, Some("demo"), None, projects, None])
    );
    let of_a_tenant = password(&["tenant_name: demo", "domain_name: Users"])?;
    assert_eq!(
        of_a_tenant,
        expected([users, None, Some("demo"), None, users, None])
    );
    let by_id = password(&["tenant_id: 12e4", "domain_id: default"])?;
    let default = Some("default");
    assert_eq!(
        by_id,
        expected([None, default, None, Some("12e4"), None, default])
    );
    Ok(())
}

#[test]
fn a_credential_of_the_agents_own_takes_the_rest_from_the_file() -> TestResult {
    let fields = [
        "region_name: RegionOne",
        "endpoint_type: internalURL",
        "cacert: /etc/openstack/ca.pem",
    ];
    let rig = Rig::of_entry(&fields, &CREDENTIAL)?;
    let expected = OpenStackConnection {
        auth_url: "https://k.example:5000/v3".to_string(),
        credential: application_credential("agent-id", "agent-secret"),
        credential_source: AI_OPENSTACK_CREDENTIAL_ID_ENV.to_string(),
        is_agent_credential: true,
        region_name: Some("RegionOne".to_string()),
        endpoint_interface: "internal".to_string(),
        verify_tls: true,
        ca_file: Some("/etc/openstack/ca.pem".to_string()),
    };
    assert_eq!(rig.read(&OWN), Ok(expected));

    // The agent's settings come before the file's.
    let more = [
        ("ONEUPTIME_AI_OPENSTACK_REGION", "RegionTwo"),
        ("ONEUPTIME_AI_OPENSTACK_INTERFACE", "ADMIN"),
        ("ONEUPTIME_AI_OPENSTACK_CA_FILE", "/etc/ca.pem"),
        (
            "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
            "https://other.example/identity/v3/",
        ),
    ];
    let read = rig.read(&[OWN.as_slice(), &more].concat())?;
    assert_eq!(read.region_name.as_deref(), Some("RegionTwo"));
    assert_eq!(read.endpoint_interface, "admin");
    assert_eq!(read.ca_file.as_deref(), Some("/etc/ca.pem"));
    assert_eq!(read.auth_url, "https://other.example/identity/v3");
    Ok(())
}

#[test]
fn a_credential_of_the_agents_own_needs_no_file_only_a_keystone() -> TestResult {
    let dir = tempfile::tempdir()?;
    let missing = dir.path().join("missing.yaml");
    let read = |more: &[(&str, &str)]| {
        let env = settings(&missing, &[OWN.as_slice(), more].concat());
        resolve_openstack_read_connection(&env)
    };
    assert!(problem_of(read(&[])).contains("needs a Keystone to log in to. Set OPENSTACK_AUTH_URL"));
    let shared = ("OPENSTACK_AUTH_URL", "https://k.example:5000");
    assert_eq!(read(&[shared])?.auth_url, "https://k.example:5000/v3");
    let own = (
        "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
        "https://own.example/identity",
    );
    assert_eq!(
        read(&[shared, own])?.auth_url,
        "https://own.example/identity/v3"
    );
    Ok(())
}

#[test]
fn half_a_credential_of_the_agents_own_is_refused() -> TestResult {
    let rig = Rig::of_entry(&[], &CREDENTIAL)?;
    let [id, secret] = OWN;
    for (present, missing) in [(id, secret), (secret, id)] {
        let expected = format!("{} is set but {} is not. Set both in the .env file the AI agent shares with the OpenStack collector (or the agent container's environment), or neither, to use the credential in clouds.yaml.", present.0, missing.0);
        assert_eq!(rig.read(&[present]), Err(expected));
    }
    Ok(())
}

#[test]
fn a_check_is_only_off_where_no_authority_is_named() -> TestResult {
    let verifies = |fields: &[&str]| -> Result<bool, Box<dyn Error>> {
        Ok(Rig::of_entry(fields, &CREDENTIAL)?.read(&[])?.verify_tls)
    };
    for off in ["false", "False", "no", "off", "0", "\"false\""] {
        let off = format!("verify: {off}");
        assert!(!verifies(&[&off])?, "{off}");
        assert!(verifies(&[&off, "cacert: /etc/ca.pem"])?, "{off}");
    }
    for on in ["verify: true", "verify: yes", "verify:"] {
        assert!(verifies(&[on])?, "{on}");
    }
    let rig = Rig::of_entry(&["verify: false"], &CREDENTIAL)?;
    let read = rig.read(&[("ONEUPTIME_AI_OPENSTACK_CA_FILE", "/etc/ca.pem")])?;
    assert!(read.verify_tls);
    Ok(())
}

#[test]
fn the_interface_is_read_as_clouds_yaml_and_an_openrc_write_it() -> TestResult {
    for (written, expected) in [
        ("interface: internal", "internal"),
        ("interface: internalURL", "internal"),
        ("endpoint_type: publicURL", "public"),
        ("interface: Admin", "admin"),
    ] {
        let read = Rig::of_entry(&[written], &CREDENTIAL)?.read(&[])?;
        assert_eq!(read.endpoint_interface, expected, "{written}");
    }
    let rig = Rig::of_entry(&["interface: public2"], &CREDENTIAL)?;
    assert_eq!(
        problem_of(rig.read(&[])),
        "The endpoint interface \"public2\" is not one of public, internal, admin."
    );
    Ok(())
}

#[test]
fn an_entry_that_does_not_do_says_why_without_a_secret() -> TestResult {
    let (url_with_login, password, secret, token) = (
        format!("auth_url: https://u:{SECRET}@k.example/v3"),
        format!("password: {SECRET}"),
        format!("application_credential_secret: {SECRET}"),
        format!("token: {SECRET}"),
    );
    let id = "application_credential_id: file-id";
    let not_plain = "The Keystone address the agent was given is not a plain http or https URL.";
    let cases: [(&[&str], &str); 7] = [
        (&[&url_with_login, id, &secret], not_plain),
        (&["auth_url: ftp://k.example/v3", id, &secret], not_plain),
        (
            &[AUTH_URL, &secret],
            "Entry \"a\" of clouds.yaml has half an application credential",
        ),
        (
            &[AUTH_URL, id],
            "Entry \"a\" of clouds.yaml has half an application credential",
        ),
        (
            &[AUTH_URL, &password],
            "Entry \"a\" of clouds.yaml names no credential",
        ),
        (
            &[AUTH_URL, &token],
            "Entry \"a\" of clouds.yaml uses a login the AI agent does not read",
        ),
        (&[id, &secret], "Entry \"a\" of clouds.yaml has no auth_url"),
    ];
    for (auth, expected) in cases {
        let problem = problem_of(Rig::of_entry(&[], auth)?.read(&[]));
        assert!(problem.starts_with(expected), "{expected}: {problem}");
    }
    let own = [
        OWN[0],
        OWN[1],
        (
            "OPENSTACK_AUTH_URL",
            "https://u:correct-horse-battery-staple@k.example/v3",
        ),
    ];
    let problem = problem_of(Rig::with("")?.read(&own));
    assert!(problem.starts_with(not_plain), "{problem}");
    Ok(())
}

#[test]
fn a_file_that_cannot_be_read_says_what_to_mount() -> TestResult {
    let dir = tempfile::tempdir()?;
    let read = |file: &Path| problem_of(resolve_openstack_read_connection(&settings(file, &[])));
    let missing = dir.path().join("missing.yaml");
    let shown = missing.display();
    assert_eq!(read(&missing), format!("The agent cannot read {shown} (ENOENT). Mount the OpenStack agent's clouds.yaml there, or set ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID and ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET in the .env file the AI agent shares with the OpenStack collector (or the agent container's environment)."));
    let shown = dir.path().display();
    assert_eq!(read(dir.path()), format!("{shown} is not a file. Mount the OpenStack agent's clouds.yaml there (the compose file's service does)."));
    let rig = Rig::with(&"#".repeat(2 * 1024 * 1024))?;
    assert!(problem_of(rig.read(&[])).contains("is larger than a clouds.yaml should be"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_only_its_owner_may_read_says_to_run_as_its_owner() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::of_entry(&[], &CREDENTIAL)?;
    fs::set_permissions(rig.file(), fs::Permissions::from_mode(0o000))?;
    // Root reads everything.
    if fs::read(rig.file()).is_err() {
        assert!(problem_of(rig.read(&[])).contains("(OPENSTACK_EXPORTER_USER in the .env)"));
    }
    Ok(())
}

#[test]
fn a_keystone_address_ends_in_its_version_and_never_carries_a_login() {
    let whole = Some("https://k.example:5000/v3");
    for (given, expected) in [
        ("https://k.example:5000/v3", whole),
        ("https://k.example:5000/v3/", whole),
        (" https://k.example:5000 ", whole),
        ("HTTPS://K.example:5000/", whole),
        (
            "http://10.0.0.1/identity",
            Some("http://10.0.0.1/identity/v3"),
        ),
        ("https://[::1]:5000/v3", Some("https://[::1]:5000/v3")),
        ("https://u:p@k.example/v3", None),
        ("https://u@k.example/v3", None),
        ("https://k.example/v3?x=1", None),
        ("https://k.example/v3#x", None),
        ("ftp://k.example/v3", None),
        ("k.example/v3", None),
        ("", None),
    ] {
        assert_eq!(normalize_auth_url(given).as_deref(), expected, "{given}");
    }
}

const WRITE: [(&str, &str); 2] = [
    (OPENSTACK_WRITE_CREDENTIAL_ID_ENV, "write-id"),
    (OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV, "write-secret"),
];

/// Whatever else names a Keystone, a change goes to the one the agent reads from, with all that
/// goes with it.
#[test]
fn a_change_goes_to_the_cloud_the_agent_reads() -> TestResult {
    let fields = ["region_name: RegionOne", "cacert: /etc/openstack/ca.pem"];
    let rig = Rig::of_entry(&fields, &CREDENTIAL)?;
    let elsewhere = ("OPENSTACK_AUTH_URL", "https://elsewhere.example/v3");
    let env = rig.env(&[WRITE[0], WRITE[1], elsewhere]);
    let read = resolve_openstack_read_connection(&env)?;
    assert_eq!(read.auth_url, "https://k.example:5000/v3");
    let expected = OpenStackConnection {
        credential: application_credential("write-id", "write-secret"),
        credential_source: OPENSTACK_WRITE_CREDENTIAL_ID_ENV.to_string(),
        is_agent_credential: true,
        ..read.clone()
    };
    assert_eq!(
        resolve_openstack_write_connection(&env, &read),
        Ok(expected)
    );
    Ok(())
}

#[test]
fn a_change_needs_a_credential_that_is_not_the_one_the_agent_reads_with() -> TestResult {
    let rig = Rig::of_entry(&[], &CREDENTIAL)?;
    let read = rig.read(&[])?;
    let problem = |more: &[(&str, &str)]| {
        let env = rig.env(more);
        problem_of(resolve_openstack_write_connection(&env, &read))
    };
    for half in [&WRITE[..0], &WRITE[..1], &WRITE[1..]] {
        assert!(problem(half).starts_with("A change uses a credential of its own, and this agent has none. Set ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID and "));
    }
    let same = [(OPENSTACK_WRITE_CREDENTIAL_ID_ENV, "file-id"), WRITE[1]];
    let source = &read.credential_source;
    assert_eq!(problem(&same), format!("ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID names the credential the agent reads with ({source}). A change uses a credential of its own. Make one with the least it needs, as the OpenStack agent's README says."));
    Ok(())
}

#[test]
fn a_connection_that_is_printed_shows_no_secret() -> TestResult {
    let password = format!("password: {SECRET}");
    let rig = Rig::of_entry(&[], &[AUTH_URL, "username: monitoring", &password])?;
    let own = [OWN[0], (AI_OPENSTACK_CREDENTIAL_SECRET_ENV, SECRET)];
    for more in [&own[..0], &own] {
        let shown = format!("{:?}", rig.read(more)?);
        assert!(!shown.contains(SECRET), "{shown}");
    }
    Ok(())
}

#[test]
fn the_authority_a_cloud_names_is_the_only_one_it_is_checked_with() -> TestResult {
    let rig = Rig::of_entry(&["verify: off"], &CREDENTIAL)?;
    assert!(rig.read(&[])?.trust() == Ok(Trust::Anyone));
    let checked = Rig::of_entry(&[], &CREDENTIAL)?;
    assert!(checked.read(&[])?.trust() == Ok(Trust::Agent));
    let ca_file = rig.dir.path().join("ca.pem");
    let path = ca_file.to_string_lossy().into_owned();
    let named = [("ONEUPTIME_AI_OPENSTACK_CA_FILE", path.as_str())];
    let missing = rig.read(&named)?.trust().err();
    assert_eq!(missing, Some(format!("Could not read the CA file {path} (ENOENT). Mount the cloud's certificate authority into the agent where clouds.yaml says it is.")));
    fs::write(&ca_file, "the authority")?;
    assert!(rig.read(&named)?.trust() == Ok(Trust::Only("the authority".to_string())));
    Ok(())
}
