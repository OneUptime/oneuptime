//! Links to a record's own channels, and the shapes of the ids they are built from (Node's
//! `WorkspaceChannelLinkUtil`): Slack's own link to a channel, Microsoft Teams' "Get link to
//! channel", a channel's address on the project's Mattermost server, and a Matrix room on the
//! project's web client or `matrix.to`. Each is built only from ids of the shape its product gives
//! them, so nothing a record holds can draw a link to somewhere else.

use serde_json::Value;
use url::Url;

use crate::teams::MicrosoftTeamsCloud;

/// What a stored JSON value names as text (`readStoredText`): a string,
/// trimmed; anything else names nothing.
pub fn stored_text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).map_or("", str::trim)
}

/// Node's `ObjectID.isValidUUID`: the hyphenated form, in either case.
pub fn is_object_id(value: &str) -> bool {
    value.len() == 36
        && value.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Teams on the web of the Microsoft cloud this server is set up for
/// (`MicrosoftTeamsHosts.getTeamsWebOrigin`): the commercial cloud's for
/// none, or for one it does not know.
pub fn teams_web_origin() -> &'static str {
    let setting = std::env::var("MICROSOFT_TEAMS_CLOUD").ok();
    MicrosoftTeamsCloud::parse(setting.as_deref())
        .unwrap_or(MicrosoftTeamsCloud::Commercial)
        .hosts()
        .teams_web_origin
}

/// `SLACK_ID_PATTERN`: `^[A-Z0-9]{2,32}$`.
pub fn is_slack_id(value: &str) -> bool {
    (2..=32).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// A Microsoft Entra id, a team's or a tenant's: a GUID.
pub fn is_microsoft_id(value: &str) -> bool {
    is_object_id(value)
}

/// A Microsoft Teams channel id: `19:<letters, digits, ., _, ->@thread.tacv2`
/// (or `.skype` for older teams).
pub fn is_teams_channel_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("19:") else {
        return false;
    };
    let Some((name, thread)) = rest.rsplit_once('@') else {
        return false;
    };
    (1..=200).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && (thread == "thread.tacv2" || thread == "thread.skype")
}

/// A Mattermost team's or channel's name in addresses:
/// `^[a-z0-9_-]{1,64}$` (`MATTERMOST_NAME_PATTERN`).
pub fn is_mattermost_name(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

/// A Mattermost id: `^[a-z0-9]{26}$`.
pub fn is_mattermost_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// A Matrix server name: `^[A-Za-z0-9.-]+(?::\d{1,5})?$`.
pub fn is_matrix_server_name(value: &str) -> bool {
    let (host, port) = match value.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (value, None),
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && port.is_none_or(|port| {
            (1..=5).contains(&port.len()) && port.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// A Matrix room id: `!<opaque localpart>:<server name>`
/// (`MATRIX_ROOM_ID_PATTERN`).
pub fn is_matrix_room_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('!') else {
        return false;
    };
    let Some((local, server)) = rest.split_once(':') else {
        return false;
    };
    (1..=200).contains(&local.len())
        && local.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'=' | b'-')
        })
        && is_matrix_server_name(server)
}

/// JavaScript's `encodeURIComponent`.
pub fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Slack's own link to a channel, which opens it in the Slack app when it
/// is installed and in the browser otherwise; none unless both ids have
/// the shape of a Slack id (`getSlackChannelUrl`).
pub fn slack_channel_url(team_id: &str, channel_id: &str) -> Option<String> {
    let (team_id, channel_id) = (team_id.trim(), channel_id.trim());
    (is_slack_id(team_id) && is_slack_id(channel_id))
        .then(|| format!("https://slack.com/app_redirect?channel={channel_id}&team={team_id}"))
}

/// Microsoft Teams' link to a channel, what "Get link to channel" copies,
/// on Teams on the web of the cloud the team is in; the tenant left out
/// when it is not known (`getMicrosoftTeamsChannelUrl`).
pub fn teams_channel_url(
    tenant_id: &str,
    team_id: &str,
    channel_id: &str,
    channel_name: &str,
    teams_web_origin: &str,
) -> Option<String> {
    let (tenant_id, team_id, channel_id) = (tenant_id.trim(), team_id.trim(), channel_id.trim());
    let channel_name = match channel_name.trim() {
        "" => "channel",
        name => name,
    };
    if !is_teams_channel_id(channel_id) || !is_microsoft_id(team_id) {
        return None;
    }
    let mut url = format!(
        "{teams_web_origin}/l/channel/{}/{}?groupId={team_id}",
        encode_uri_component(channel_id),
        encode_uri_component(channel_name)
    );
    if is_microsoft_id(tenant_id) {
        url.push_str(&format!("&tenantId={tenant_id}"));
    }
    Some(url)
}

/// A Mattermost server's address (`parseMattermostAddress`): http or
/// https, with no user name, query or fragment.
pub fn mattermost_address(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    let is_web = matches!(url.scheme(), "http" | "https");
    let is_plain = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none_or(str::is_empty)
        && url.fragment().is_none_or(str::is_empty);
    (is_web && is_plain).then_some(url)
}

/// An address's origin and path, its trailing slashes taken off.
pub fn origin_and_path(url: &Url) -> String {
    format!(
        "{}{}",
        url.origin().ascii_serialization(),
        url.path().trim_end_matches('/')
    )
}

/// Mattermost's address of a channel, on the server the project was
/// connected to: `<server>/<team>/channels/<channel>`
/// (`getMattermostChannelUrl`).
pub fn mattermost_channel_url(
    server_url: &str,
    team_name: &str,
    channel_name: &str,
) -> Option<String> {
    let server = mattermost_address(server_url.trim())?;
    let (team_name, channel_name) = (team_name.trim(), channel_name.trim());
    if !is_mattermost_name(team_name) || !is_mattermost_name(channel_name) {
        return None;
    }
    Some(format!(
        "{}/{team_name}/channels/{channel_name}",
        origin_and_path(&server)
    ))
}

/// A link to a Matrix room, on the project's Matrix web client when it
/// names one, else a `matrix.to` permalink (`getMatrixChannelUrl`).
pub fn matrix_channel_url(
    room_id: &str,
    homeserver_url: Option<&str>,
    web_client_url: Option<&str>,
) -> Option<String> {
    let room_id = room_id.trim();
    if !is_matrix_room_id(room_id) {
        return None;
    }
    let encoded_room_id = encode_uri_component(room_id);
    let web_client = web_client_url.map_or("", str::trim);
    if !web_client.is_empty() {
        if let Some(client) = mattermost_address(web_client) {
            return Some(format!(
                "{}/#/room/{encoded_room_id}",
                origin_and_path(&client)
            ));
        }
    }
    let mut via_server = room_id
        .split_once(':')
        .map(|(_, server)| server)
        .filter(|server| is_matrix_server_name(server))
        .unwrap_or_default()
        .to_string();
    if via_server.is_empty() {
        if let Some(homeserver) = homeserver_url
            .filter(|url| !url.is_empty())
            .and_then(|url| mattermost_address(url.trim()))
        {
            let host = match (homeserver.host_str(), homeserver.port()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.to_string(),
                _ => String::new(),
            };
            if is_matrix_server_name(&host) {
                via_server = host;
            }
        }
    }
    Some(if via_server.is_empty() {
        format!("https://matrix.to/#/{encoded_room_id}")
    } else {
        format!(
            "https://matrix.to/#/{encoded_room_id}?via={}",
            encode_uri_component(&via_server)
        )
    })
}

/// The name in addresses of the Mattermost team a channel a record holds
/// is in (`MattermostTeams.getTeamNameOfChannel`): the team the channel
/// was stored with, or - for one that names none - the team the project
/// was connected to; empty when the connection does not list that team.
pub fn mattermost_team_name_of_channel(
    workspace_project_id: &str,
    misc_data: &Value,
    channel_team_id: &str,
) -> String {
    let id_of = |value: &str| -> String {
        if is_mattermost_id(value) {
            value.to_string()
        } else {
            String::new()
        }
    };
    let text_of = |key: &str| stored_text(misc_data.get(key)).to_string();
    let connected_team_id = id_of(workspace_project_id);
    let default_team_id = match id_of(
        misc_data
            .get("teamId")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    ) {
        id if id.is_empty() => connected_team_id.clone(),
        id => id,
    };
    if default_team_id.is_empty() {
        return String::new();
    }
    // The teams as stored, each a Mattermost id, each once.
    let mut teams: Vec<(String, String)> = Vec::new();
    if let Some(listed) = misc_data.get("teams").and_then(Value::as_array) {
        for team in listed {
            let id = id_of(team.get("id").and_then(Value::as_str).unwrap_or_default());
            if id.is_empty() || teams.iter().any(|(kept, _)| *kept == id) {
                continue;
            }
            teams.push((id, stored_text(team.get("name")).to_string()));
        }
    }
    if !teams.iter().any(|(id, _)| *id == default_team_id) {
        teams.push((default_team_id.clone(), text_of("teamName")));
    }
    let connected_team_id = if connected_team_id.is_empty() {
        default_team_id.clone()
    } else {
        connected_team_id
    };
    let team_id = match id_of(channel_team_id) {
        id if id.is_empty() => connected_team_id,
        id => id,
    };
    let team_id = if team_id.is_empty() {
        default_team_id
    } else {
        team_id
    };
    teams
        .into_iter()
        .find(|(id, _)| *id == team_id)
        .map(|(_, name)| name)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_object_id_is_a_hyphenated_uuid() {
        assert!(is_object_id("5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c11"));
        assert!(is_object_id("5A0DD5F6-1B4B-4E4E-9B8E-6F0E0F7A1C11"));
        assert!(!is_object_id("5a0dd5f61b4b4e4e9b8e6f0e0f7a1c11"));
        assert!(!is_object_id(" 5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c11"));
        assert!(!is_object_id("5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c1g"));
    }

    #[test]
    fn slack_links_are_built_only_from_slack_ids() {
        assert_eq!(
            slack_channel_url(" T0123ABC ", "C0456DEF").as_deref(),
            Some("https://slack.com/app_redirect?channel=C0456DEF&team=T0123ABC")
        );
        assert_eq!(slack_channel_url("T0123ABC", "c0456def"), None);
        assert_eq!(slack_channel_url("T0123ABC", "C0456DEF&team=evil"), None);
        assert_eq!(slack_channel_url("", "C0456DEF"), None);
    }

    #[test]
    fn teams_links_carry_the_team_and_a_known_tenant() {
        let team = "11111111-2222-3333-4444-555555555555";
        let tenant = "66666666-7777-8888-9999-000000000000";
        assert_eq!(
            teams_channel_url(
                tenant,
                team,
                "19:abc_DEF-1.2@thread.tacv2",
                "inc 42",
                "https://teams.microsoft.com"
            )
            .as_deref(),
            Some("https://teams.microsoft.com/l/channel/19%3Aabc_DEF-1.2%40thread.tacv2/inc%2042?groupId=11111111-2222-3333-4444-555555555555&tenantId=66666666-7777-8888-9999-000000000000")
        );
        assert_eq!(
            teams_channel_url("", team, "19:x@thread.skype", "", "https://gov.teams.microsoft.us")
                .as_deref(),
            Some("https://gov.teams.microsoft.us/l/channel/19%3Ax%40thread.skype/channel?groupId=11111111-2222-3333-4444-555555555555")
        );
        assert_eq!(
            teams_channel_url(tenant, "not-a-guid", "19:x@thread.tacv2", "a", "https://t"),
            None
        );
        assert_eq!(
            teams_channel_url(tenant, team, "19:x/y@thread.tacv2", "a", "https://t"),
            None
        );
    }

    #[test]
    fn mattermost_links_are_on_the_connected_server_only() {
        assert_eq!(
            mattermost_channel_url("https://chat.example.com/mm/", "ops", "inc-42").as_deref(),
            Some("https://chat.example.com/mm/ops/channels/inc-42")
        );
        assert_eq!(
            mattermost_channel_url("http://chat.example.com:8065", "ops", "inc-42").as_deref(),
            Some("http://chat.example.com:8065/ops/channels/inc-42")
        );
        assert_eq!(
            mattermost_channel_url("https://user@chat.example.com", "ops", "inc-42"),
            None
        );
        assert_eq!(
            mattermost_channel_url("https://chat.example.com/?a=b", "ops", "inc-42"),
            None
        );
        assert_eq!(
            mattermost_channel_url("chat.example.com", "ops", "inc-42"),
            None
        );
        assert_eq!(
            mattermost_channel_url("https://chat.example.com", "Ops", "inc-42"),
            None
        );
        assert_eq!(
            mattermost_channel_url("ftp://chat.example.com", "ops", "inc-42"),
            None
        );
    }

    #[test]
    fn matrix_links_open_the_web_client_or_matrix_to() {
        assert_eq!(
            matrix_channel_url("!abc:example.org", None, Some("https://app.element.io/"))
                .as_deref(),
            Some("https://app.element.io/#/room/!abc%3Aexample.org")
        );
        assert_eq!(
            matrix_channel_url(
                "!abc:example.org:8448",
                Some("https://hs.example.org"),
                None
            )
            .as_deref(),
            Some("https://matrix.to/#/!abc%3Aexample.org%3A8448?via=example.org%3A8448")
        );
        assert_eq!(
            matrix_channel_url("!abc:example.org", None, Some("not an address")).as_deref(),
            Some("https://matrix.to/#/!abc%3Aexample.org?via=example.org")
        );
        assert_eq!(matrix_channel_url("#alias:example.org", None, None), None);
        assert_eq!(matrix_channel_url("!a b:example.org", None, None), None);
    }

    #[test]
    fn a_mattermost_channel_is_in_the_team_it_names_or_the_connected_one() {
        let connected = "aaaaaaaaaaaaaaaaaaaaaaaaaa";
        let other = "bbbbbbbbbbbbbbbbbbbbbbbbbb";
        let misc = json!({
            "teamId": connected,
            "teamName": "ops",
            "teams": [
                { "id": other, "name": "platform" },
                { "id": "not-an-id", "name": "ignored" }
            ]
        });
        assert_eq!(mattermost_team_name_of_channel(connected, &misc, ""), "ops");
        assert_eq!(
            mattermost_team_name_of_channel(connected, &misc, other),
            "platform"
        );
        assert_eq!(
            mattermost_team_name_of_channel(connected, &misc, "cccccccccccccccccccccccccc"),
            ""
        );
        assert_eq!(mattermost_team_name_of_channel("", &json!({}), ""), "");
        // A connection listing the default team takes its name as listed.
        let renamed = json!({ "teamId": connected, "teamName": "old", "teams": [{ "id": connected, "name": "new" }] });
        assert_eq!(
            mattermost_team_name_of_channel(connected, &renamed, ""),
            "new"
        );
    }

    #[test]
    fn uri_components_are_encoded_as_javascript_encodes_them() {
        assert_eq!(
            encode_uri_component("a-b_c.d!e~f*g'h(i)j"),
            "a-b_c.d!e~f*g'h(i)j"
        );
        assert_eq!(encode_uri_component("a b/c:d@é"), "a%20b%2Fc%3Ad%40%C3%A9");
    }
}
