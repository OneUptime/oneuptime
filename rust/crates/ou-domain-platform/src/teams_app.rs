//! The Microsoft Teams app package an admin uploads to Microsoft Teams
//! (`GET /microsoft-teams/app-manifest-zip`, Project Settings > Workspace >
//! Microsoft Teams), as Node's `MicrosoftTeamsAPI` built it: a ZIP of the
//! app's `manifest.json` (`getTeamsAppManifest`), with the server's app
//! (`MICROSOFT_TEAMS_APP_CLIENT_ID`) as its id and its bot, and its two icons;
//! and the connector's configuration page (`GET
//! /microsoft-teams/connector-config`).

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::dashboards_integrations::json_error_response;
use crate::state::PlatformDomainState;

/// The app's color icon, 192 by 192 (`Images/MicrosoftTeams/color.png`).
pub const COLOR_ICON: &[u8] = include_bytes!("teams_app/color.png");

/// The app's outline icon, 32 by 32 (`Images/MicrosoftTeams/outline.png`).
pub const OUTLINE_ICON: &[u8] = include_bytes!("teams_app/outline.png");

/// The manifest's long description (`description.full`), as Node's wrote it.
const FULL_DESCRIPTION: &str = include_str!("teams_app/description.html");

/// The manifest's version when the image carries no release: bumped
/// whenever the manifest changes, since Teams takes an uploaded package as
/// an update only when its version is higher than the installed one.
const FALLBACK_VERSION: &str = "1.12.0";

/// The package's name, as the browser saves it.
const PACKAGE_FILE_NAME: &str = "oneuptime-teams-app.zip";

/// What a client ID Teams cannot take as the app's id is refused with.
pub const CLIENT_ID_NOT_A_GUID: &str =
    "Microsoft Teams App Client ID must be a valid GUID. Update the environment variable.";

/// The longest description Teams takes in a manifest command
/// (`MICROSOFT_TEAMS_MANIFEST_COMMAND_DESCRIPTION_MAX_LENGTH`).
const COMMAND_DESCRIPTION_MAX_LENGTH: usize = 128;

/// Whether `value` is a GUID as Teams takes one for the app's id and its
/// bot's (`/^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i`).
pub fn is_app_guid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            14 => (b'1'..=b'5').contains(byte),
            19 => matches!(byte.to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b'),
            _ => byte.is_ascii_hexdigit(),
        })
}

/// "list every command" as Teams' command menu says it: "List every
/// command." (`toSentence`).
fn to_sentence(summary: &str) -> String {
    let mut chars = summary.chars();
    let sentence = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    };
    if sentence.ends_with('.') {
        sentence
    } else {
        format!("{sentence}.")
    }
}

/// The first of `descriptions` Teams takes (128 characters); the last, cut,
/// when none fits (`toManifestDescription`).
fn to_manifest_description(descriptions: &[String]) -> String {
    if let Some(fits) = descriptions
        .iter()
        .find(|description| description.encode_utf16().count() <= COMMAND_DESCRIPTION_MAX_LENGTH)
    {
        return fits.clone();
    }
    let last = descriptions.last().map(String::as_str).unwrap_or_default();
    let cut: Vec<u16> = last
        .encode_utf16()
        .take(COMMAND_DESCRIPTION_MAX_LENGTH - 1)
        .collect();
    format!("{}…", String::from_utf16_lossy(&cut).trim_end())
}

/// The bot's commands as the manifest lists them, in the order the help
/// lists them (`MicrosoftTeamsCommands.getManifestCommands`): Slack's words
/// after `/oneuptime` (`WORKSPACE_COMMANDS`), with Teams' own lists of what
/// is open ahead of "help". Each says what it does, and what to type after
/// it, which the title Teams puts in the message cannot show.
/// `product_name` is the name the installation goes by.
pub fn manifest_commands(product_name: &str) -> Vec<Value> {
    // (name, what it does, what to type after it)
    let workspace_commands = [
        (
            "incident",
            "declare an incident, or act on one by its number".to_owned(),
            "Type a title or an incident's number after it.",
        ),
        (
            "maintenance",
            "schedule maintenance".to_owned(),
            "Type a title after it.",
        ),
        ("oncall", "see who is on call right now".to_owned(), ""),
        (
            "page",
            "page a person, a team or whoever is on call".to_owned(),
            "Mention who, then type a message.",
        ),
        (
            "ask",
            format!(
                "ask {product_name} AI about your logs, traces, metrics, incidents and monitors"
            ),
            "",
        ),
        ("help", "list every command".to_owned(), ""),
    ];
    let list_commands = [
        (
            "show active incidents",
            "list the incidents that are open right now",
        ),
        (
            "show active alerts",
            "list the alerts that are open right now",
        ),
        (
            "show scheduled maintenance",
            "list the maintenance events still to come",
        ),
        (
            "show ongoing maintenance",
            "list the maintenance events in progress",
        ),
    ];
    let mut commands = Vec::new();
    for (name, summary, hint) in workspace_commands {
        if name == "help" {
            for (command, summary) in list_commands {
                commands.push(json!({
                    "title": command,
                    "description": to_manifest_description(&[to_sentence(summary)]),
                }));
            }
        }
        let sentence = to_sentence(&summary);
        let descriptions = if hint.is_empty() {
            vec![sentence]
        } else {
            vec![format!("{sentence} {hint}"), sentence]
        };
        commands.push(json!({
            "title": name,
            "description": to_manifest_description(&descriptions),
        }));
    }
    commands
}

/// The app's manifest (`getTeamsAppManifest`), for the app `client_id` of
/// the server at `host` (its home page `home_url`), released as
/// `app_version`.
pub fn manifest(
    client_id: &str,
    app_version: Option<&str>,
    host: &str,
    home_url: &str,
    product_name: &str,
) -> Value {
    let version = app_version
        .filter(|version| !version.to_lowercase().contains("unknown"))
        .unwrap_or(FALLBACK_VERSION);
    json!({
        "$schema": "https://developer.microsoft.com/json-schemas/teams/v1.25/MicrosoftTeams.schema.json",
        "manifestVersion": "1.25",
        "version": version,
        "supportsChannelFeatures": "tier1",
        "id": client_id,
        "developer": {
            "name": "HackerBay Inc",
            "websiteUrl": "https://oneuptime.com",
            "privacyUrl": "https://oneuptime.com/legal/privacy",
            "termsOfUseUrl": "https://oneuptime.com/legal/terms",
        },
        "publisherDocsUrl": "https://oneuptime.com/docs/workspace-connections/microsoft-teams",
        "name": {
            "short": "OneUptime",
            "full": "OneUptime - Complete Observability Platform",
        },
        "description": {
            "short": "Complete open-source monitoring and observability platform. ",
            "full": FULL_DESCRIPTION,
        },
        "icons": {
            "outline": "outline.png",
            "color": "color.png",
        },
        "accentColor": "#000000",
        "bots": [{
            "botId": client_id,
            "needsChannelSelector": false,
            "isNotificationOnly": false,
            "scopes": ["team", "personal", "groupChat"],
            "supportsFiles": false,
            "supportsCalling": false,
            "supportsVideo": false,
            "commandLists": [{
                "scopes": ["team", "groupChat", "personal"],
                "commands": manifest_commands(product_name),
            }],
        }],
        "permissions": ["identity", "messageTeamMembers"],
        "authorization": {
            "permissions": {
                "resourceSpecific": [
                    { "type": "Application", "name": "ChannelMessage.Send.Group" },
                    { "type": "Application", "name": "ChannelMessage.Read.Group" },
                    { "type": "Application", "name": "Channel.Create.Group" },
                    { "type": "Application", "name": "ChatMessage.Read.Chat" },
                    { "type": "Application", "name": "ChatMember.Read.Chat" },
                    { "type": "Application", "name": "ChatSettings.Read.Chat" },
                    { "type": "Application", "name": "TeamsAppInstallation.Read.Group" },
                ],
            },
        },
        "validDomains": [host],
        "webApplicationInfo": {
            "id": client_id,
            "resource": home_url,
        },
    })
}

/// IEEE CRC-32, as a ZIP entry carries it.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let low_bit_set = crc & 1 == 1;
            crc >>= 1;
            if low_bit_set {
                crc ^= 0xEDB8_8320;
            }
        }
    }
    !crc
}

/// `files` as a ZIP archive, each stored as it is. Sizes and offsets fit
/// the archive's 32 bits: an app package is a few kilobytes.
pub fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    // 1980-01-01 00:00, the first moment a ZIP entry can say.
    const DOS_TIME: u16 = 0;
    const DOS_DATE: u16 = (1 << 5) | 1;
    let mut archive = Vec::new();
    let mut directory = Vec::new();
    let u16_of = |value: usize| u16::try_from(value).unwrap_or(u16::MAX);
    let u32_of = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
    for (name, data) in files {
        let offset = u32_of(archive.len());
        let crc = crc32(data);
        let size = u32_of(data.len());
        let name_length = u16_of(name.len());
        // The local header, then the file.
        archive.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        archive.extend_from_slice(&20_u16.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&DOS_TIME.to_le_bytes());
        archive.extend_from_slice(&DOS_DATE.to_le_bytes());
        archive.extend_from_slice(&crc.to_le_bytes());
        archive.extend_from_slice(&size.to_le_bytes());
        archive.extend_from_slice(&size.to_le_bytes());
        archive.extend_from_slice(&name_length.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(name.as_bytes());
        archive.extend_from_slice(data);
        // Its entry in the central directory.
        directory.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        directory.extend_from_slice(&20_u16.to_le_bytes());
        directory.extend_from_slice(&20_u16.to_le_bytes());
        directory.extend_from_slice(&0_u16.to_le_bytes());
        directory.extend_from_slice(&0_u16.to_le_bytes());
        directory.extend_from_slice(&DOS_TIME.to_le_bytes());
        directory.extend_from_slice(&DOS_DATE.to_le_bytes());
        directory.extend_from_slice(&crc.to_le_bytes());
        directory.extend_from_slice(&size.to_le_bytes());
        directory.extend_from_slice(&size.to_le_bytes());
        directory.extend_from_slice(&name_length.to_le_bytes());
        directory.extend_from_slice(&0_u16.to_le_bytes());
        directory.extend_from_slice(&0_u16.to_le_bytes());
        directory.extend_from_slice(&0_u16.to_le_bytes());
        directory.extend_from_slice(&0_u16.to_le_bytes());
        directory.extend_from_slice(&0_u32.to_le_bytes());
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let directory_offset = u32_of(archive.len());
    let entries = u16_of(files.len());
    archive.extend_from_slice(&directory);
    archive.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    archive.extend_from_slice(&0_u16.to_le_bytes());
    archive.extend_from_slice(&0_u16.to_le_bytes());
    archive.extend_from_slice(&entries.to_le_bytes());
    archive.extend_from_slice(&entries.to_le_bytes());
    archive.extend_from_slice(&u32_of(directory.len()).to_le_bytes());
    archive.extend_from_slice(&directory_offset.to_le_bytes());
    archive.extend_from_slice(&0_u16.to_le_bytes());
    archive
}

/// `GET /microsoft-teams/app-manifest-zip`: the app package, refused when
/// the server's client ID is no GUID Teams takes.
pub(crate) async fn app_package(state: &PlatformDomainState) -> Response {
    let app = &state.teams_connect;
    let Some(client_id) = app.client_id.as_deref().filter(|id| is_app_guid(id)) else {
        return json_error_response(StatusCode::BAD_REQUEST, CLIENT_ID_NOT_A_GUID);
    };
    let product_name = match &state.workspace_user_groups {
        Some(groups) => groups.product_name().await,
        None => "OneUptime".to_owned(),
    };
    let host = state.config.host.trim().trim_end_matches('/');
    let origin = crate::dashboards_integrations::platform_origin(state);
    let manifest = manifest(
        client_id,
        app.app_version.as_deref(),
        host,
        &format!("{origin}/"),
        &product_name,
    );
    let manifest = match serde_json::to_string_pretty(&manifest) {
        Ok(manifest) => manifest,
        Err(err) => {
            tracing::error!("Error creating Teams app manifest zip: {err}");
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "Failed to create Teams app manifest zip",
            );
        }
    };
    let package = zip(&[
        ("manifest.json", manifest.as_bytes()),
        ("color.png", COLOR_ICON),
        ("outline.png", OUTLINE_ICON),
    ]);
    let mut answer = package.into_response();
    let headers = answer.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    if let Ok(disposition) =
        HeaderValue::from_str(&format!("attachment; filename=\"{PACKAGE_FILE_NAME}\""))
    {
        headers.insert(header::CONTENT_DISPOSITION, disposition);
    }
    answer
}

/// The configuration page of the app's connector, as Node served it.
const CONNECTOR_CONFIG_PAGE: &str = r#"
<!DOCTYPE html>
<html>
<head>
    <title>OneUptime Teams Connector</title>
    <script src="https://statics.teams.cdn.office.net/sdk/v1.11.0/js/MicrosoftTeams.min.js"></script>
</head>
<body>
    <h1>OneUptime Teams Connector Setup</h1>
    <p>Configure OneUptime notifications for your team.</p>
    <button onclick="saveConfiguration()">Save Configuration</button>

    <script>
        microsoftTeams.initialize();

        function saveConfiguration() {
            microsoftTeams.settings.setSettings({
                entityId: "oneuptime-connector",
                contentUrl: "https://oneuptime.com",
                suggestedDisplayName: "OneUptime Notifications"
            });
            microsoftTeams.settings.setValidityState(true);
        }

        microsoftTeams.settings.registerOnSaveHandler((saveEvent) => {
            // Handle save configuration
            saveEvent.notifySuccess();
        });
    </script>
</body>
</html>"#;

/// `GET /microsoft-teams/connector-config`: the connector's configuration
/// page Teams opens.
pub(crate) fn connector_config() -> Response {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        CONNECTOR_CONFIG_PAGE,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_id_is_taken_as_teams_takes_a_guid() {
        assert!(is_app_guid("0e5480fd-a9c5-4ad3-9c0b-9f6045318daf"));
        assert!(is_app_guid("0E5480FD-A9C5-1AD3-BC0B-9F6045318DAF"));
        for refused in [
            "",
            "not-a-guid",
            "0e5480fd-a9c5-6ad3-9c0b-9f6045318daf",
            "0e5480fd-a9c5-4ad3-cc0b-9f6045318daf",
            "0e5480fd-a9c5-4ad3-9c0b-9f6045318dag",
            "0e5480fda9c54ad39c0b9f6045318daf",
            " 0e5480fd-a9c5-4ad3-9c0b-9f6045318daf",
        ] {
            assert!(!is_app_guid(refused), "{refused}");
        }
    }

    #[test]
    fn the_commands_are_the_ten_teams_suggests() {
        let commands = manifest_commands("OneUptime");
        let listed: Vec<(&str, &str)> = commands
            .iter()
            .map(|command| {
                (
                    command["title"].as_str().unwrap_or_default(),
                    command["description"].as_str().unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            vec![
                ("incident", "Declare an incident, or act on one by its number. Type a title or an incident's number after it."),
                ("maintenance", "Schedule maintenance. Type a title after it."),
                ("oncall", "See who is on call right now."),
                ("page", "Page a person, a team or whoever is on call. Mention who, then type a message."),
                ("ask", "Ask OneUptime AI about your logs, traces, metrics, incidents and monitors."),
                ("show active incidents", "List the incidents that are open right now."),
                ("show active alerts", "List the alerts that are open right now."),
                ("show scheduled maintenance", "List the maintenance events still to come."),
                ("show ongoing maintenance", "List the maintenance events in progress."),
                ("help", "List every command."),
            ]
        );
    }

    #[test]
    fn a_long_product_name_cuts_the_description_teams_would_refuse() {
        let name = "A".repeat(140);
        let commands = manifest_commands(&name);
        let ask = commands
            .iter()
            .find(|command| command["title"] == "ask")
            .and_then(|command| command["description"].as_str())
            .unwrap_or_default();
        assert_eq!(ask.encode_utf16().count(), COMMAND_DESCRIPTION_MAX_LENGTH);
        assert!(ask.ends_with('…'), "{ask}");
        assert_eq!(
            to_manifest_description(&["a fitting one".into(), "b".into()]),
            "a fitting one"
        );
    }

    #[test]
    fn the_version_is_the_release_else_the_manifests_own() {
        let released = manifest("id", Some("18.9.1"), "h", "https://h/", "OneUptime");
        assert_eq!(released["version"], "18.9.1");
        for unreleased in [None, Some("unknown"), Some("UNKNOWN-dev")] {
            assert_eq!(
                manifest("id", unreleased, "h", "https://h/", "OneUptime")["version"],
                FALLBACK_VERSION
            );
        }
    }

    #[test]
    fn crc32_is_ieee() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
