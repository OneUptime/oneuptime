//! The AWS shared config and credentials files, read as the AWS SDKs read them (Node's
//! `AwsSharedConfigFiles`): `~/.aws/config` and `~/.aws/credentials`, or the files
//! `AWS_CONFIG_FILE` and `AWS_SHARED_CREDENTIALS_FILE` name, and the profile `AWS_PROFILE`
//! names (`default` when it names none).
//!
//! <https://docs.aws.amazon.com/sdkref/latest/guide/file-format.html>

use std::collections::BTreeMap;
use std::path::Path;

use crate::handlebars::is_js_space;

/// The profile that is read.
pub const AWS_PROFILE: &str = "AWS_PROFILE";
/// The config file, when it is not `~/.aws/config`.
pub const AWS_CONFIG_FILE: &str = "AWS_CONFIG_FILE";
/// The credentials file, when it is not `~/.aws/credentials`.
pub const AWS_SHARED_CREDENTIALS_FILE: &str = "AWS_SHARED_CREDENTIALS_FILE";
/// The longest file read: a profile is a few lines.
pub const MAX_SHARED_FILE_LENGTH: usize = 1024 * 1024;

const DEFAULT_PROFILE: &str = "default";

/// Which of the two files a text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedFileKind {
    /// `~/.aws/config`: its profiles are `[default]` and `[profile <name>]`.
    Config,
    /// `~/.aws/credentials`: its profiles are `[<name>]`.
    Credentials,
}

impl SharedFileKind {
    /// Its name in a message.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Credentials => "credentials",
        }
    }
}

/// One file's profiles: name, then each setting's name (in lower case) and value.
pub type IniProfiles = BTreeMap<String, BTreeMap<String, String>>;

/// A profile's setting, and the file it was read from: a `credential_process` runs only from a
/// file the server cannot write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileSetting {
    /// What it is set to.
    pub value: String,
    /// The file that sets it.
    pub file: String,
}

/// Where the files are, and which profile is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedConfigPaths {
    /// The profile.
    pub profile: String,
    /// The config file.
    pub config_file: String,
    /// The credentials file.
    pub credentials_file: String,
    /// Whether the environment names the config file: a named file must be there.
    pub is_config_file_named: bool,
    /// Whether the environment names the credentials file.
    pub is_credentials_file_named: bool,
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// A profile's name, as the SDKs take one.
pub fn is_profile_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+=,.@:/%-".contains(&b))
}

/// The profiles of one file. A section a config file does not write as a profile is left out, and
/// so is a nested setting.
pub fn parse_shared_file(text: &str, kind: SharedFileKind) -> IniProfiles {
    let mut profiles = IniProfiles::new();
    let mut current: Option<String> = None;
    let mut is_nested = false;
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = trimmed(before_comment(raw));
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            is_nested = false;
            current = profile_name(trimmed(header), kind);
            if let Some(name) = &current {
                profiles.entry(name.clone()).or_default();
            }
            continue;
        }
        // An indented line under a setting with no value is one of its own.
        if is_nested && raw.starts_with(is_js_space) {
            continue;
        }
        is_nested = false;
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(settings) = current.as_ref().and_then(|name| profiles.get_mut(name)) else {
            continue;
        };
        let key = trimmed(key).to_lowercase();
        let value = trimmed(value);
        if key.is_empty() {
            continue;
        }
        if value.is_empty() {
            is_nested = true;
            continue;
        }
        settings.insert(key, value.to_string());
    }
    profiles
}

/// A line without its comment: from a `#` or `;` that starts the line or follows a space.
fn before_comment(line: &str) -> &str {
    let mut before: Option<char> = None;
    for (at, character) in line.char_indices() {
        if matches!(character, '#' | ';') && before.is_none_or(is_js_space) {
            let end = at - before.map_or(0, char::len_utf8);
            return line.get(..end).unwrap_or_default();
        }
        before = Some(character);
    }
    line
}

/// The profile a section's header names: in a config file `default` or `profile <name>`, in a
/// credentials file the name itself, quoted or not.
fn profile_name(header: &str, kind: SharedFileKind) -> Option<String> {
    let name = if kind == SharedFileKind::Config && header != DEFAULT_PROFILE {
        let name = header.strip_prefix("profile")?;
        if !name.starts_with(is_js_space) {
            return None;
        }
        trimmed(name)
    } else {
        header
    };
    let name = ['"', '\'']
        .into_iter()
        .find_map(|quote| name.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(name);
    is_profile_name(name).then(|| name.to_string())
}

/// Where the files are and which profile is read. `read` gives an environment variable's value,
/// trimmed; a leading `~/` is the home directory.
pub fn shared_config_paths(read: impl Fn(&str) -> String, home: &Path) -> SharedConfigPaths {
    let in_home = |file: &str| home.join(file).to_string_lossy().into_owned();
    let expand = |file: String| match file.strip_prefix("~/") {
        Some(rest) => in_home(rest),
        None if file == "~" => home.to_string_lossy().into_owned(),
        None => file,
    };
    let config_file = read(AWS_CONFIG_FILE);
    let credentials_file = read(AWS_SHARED_CREDENTIALS_FILE);
    let profile = read(AWS_PROFILE);
    SharedConfigPaths {
        profile: if profile.is_empty() {
            DEFAULT_PROFILE.to_string()
        } else {
            profile
        },
        is_config_file_named: !config_file.is_empty(),
        is_credentials_file_named: !credentials_file.is_empty(),
        config_file: if config_file.is_empty() {
            in_home(".aws/config")
        } else {
            expand(config_file)
        },
        credentials_file: if credentials_file.is_empty() {
            in_home(".aws/credentials")
        } else {
            expand(credentials_file)
        },
    }
}

/// One profile's settings from both files, the credentials file's winning, or `None` when neither
/// has it.
pub fn merge_profile(
    paths: &SharedConfigPaths,
    config: &IniProfiles,
    credentials: &IniProfiles,
) -> Option<BTreeMap<String, ProfileSetting>> {
    let from_config = config.get(&paths.profile);
    let from_credentials = credentials.get(&paths.profile);
    if from_config.is_none() && from_credentials.is_none() {
        return None;
    }
    let mut merged = BTreeMap::new();
    for (settings, file) in [
        (from_config, &paths.config_file),
        (from_credentials, &paths.credentials_file),
    ] {
        for (key, value) in settings.into_iter().flatten() {
            merged.insert(
                key.clone(),
                ProfileSetting {
                    value: value.clone(),
                    file: file.clone(),
                },
            );
        }
    }
    Some(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(profiles: &IniProfiles, profile: &str) -> Vec<(String, String)> {
        profiles
            .get(profile)
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_config_files_profiles_are_default_and_those_written_as_one() {
        let text = "\
# the default profile\r
[default]\r
Region = eu-west-1 ; a note\r
[profile oneuptime]
aws_access_key_id = AKIA#1
 credential_process = /usr/local/bin/aws_signing_helper --arn x
[profile \"quoted one\"]
region = us-east-1
[profile 'quoted']
region = us-east-2
[oneuptime-without-profile]
region = us-west-1
[sso-session x]
region = us-west-2
[profilex]
region = us-gov-east-1
";
        let profiles = parse_shared_file(text, SharedFileKind::Config);
        assert_eq!(
            profiles.keys().map(String::as_str).collect::<Vec<_>>(),
            ["default", "oneuptime", "quoted"]
        );
        assert_eq!(
            settings(&profiles, "default"),
            pairs(&[("region", "eu-west-1")])
        );
        assert_eq!(
            settings(&profiles, "oneuptime"),
            pairs(&[
                ("aws_access_key_id", "AKIA#1"),
                (
                    "credential_process",
                    "/usr/local/bin/aws_signing_helper --arn x"
                ),
            ])
        );
        assert_eq!(
            settings(&profiles, "quoted"),
            pairs(&[("region", "us-east-2")])
        );
    }

    #[test]
    fn a_credentials_files_profiles_are_its_sections() {
        let profiles = parse_shared_file(
            "[default]\naws_access_key_id=A\n[team/one]\naws_access_key_id = B\n[profile x]\na = b\n",
            SharedFileKind::Credentials,
        );
        assert_eq!(
            profiles.keys().map(String::as_str).collect::<Vec<_>>(),
            ["default", "team/one"]
        );
    }

    #[test]
    fn nested_settings_and_lines_without_a_setting_are_left_out() {
        let profiles = parse_shared_file(
            "before = any section\n[default]\ns3 =\n  max_concurrent_requests = 20\n\taddressing_style = path\nregion = us-east-1\nnot a setting\n= no name\n",
            SharedFileKind::Config,
        );
        assert_eq!(
            settings(&profiles, "default"),
            pairs(&[("region", "us-east-1")])
        );
    }

    #[test]
    fn the_credentials_files_settings_win_and_each_keeps_its_file() {
        let paths = shared_config_paths(
            |name| match name {
                AWS_PROFILE => "one".to_string(),
                AWS_CONFIG_FILE => "~/cfg".to_string(),
                _ => String::new(),
            },
            Path::new("/home/ou"),
        );
        assert_eq!(
            paths,
            SharedConfigPaths {
                profile: "one".to_string(),
                config_file: "/home/ou/cfg".to_string(),
                credentials_file: "/home/ou/.aws/credentials".to_string(),
                is_config_file_named: true,
                is_credentials_file_named: false,
            }
        );
        let config = parse_shared_file(
            "[profile one]\nregion = r\naws_access_key_id = from-config\n",
            SharedFileKind::Config,
        );
        let credentials = parse_shared_file(
            "[one]\naws_access_key_id = from-credentials\n",
            SharedFileKind::Credentials,
        );
        let merged = merge_profile(&paths, &config, &credentials).unwrap_or_default();
        assert_eq!(
            merged.get("aws_access_key_id"),
            Some(&ProfileSetting {
                value: "from-credentials".to_string(),
                file: "/home/ou/.aws/credentials".to_string(),
            })
        );
        assert_eq!(
            merged.get("region").map(|s| s.file.as_str()),
            Some("/home/ou/cfg")
        );
        let nobody = SharedConfigPaths {
            profile: "two".to_string(),
            ..paths
        };
        assert_eq!(merge_profile(&nobody, &config, &credentials), None);
    }
}
