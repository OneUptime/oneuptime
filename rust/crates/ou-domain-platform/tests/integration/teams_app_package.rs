//! The Microsoft Teams app package downloads as the ZIP Microsoft Teams
//! takes, as Node's `MicrosoftTeamsAPI` built it: `manifest.json`, with the
//! server's app (`MICROSOFT_TEAMS_APP_CLIENT_ID`) as its id and its bot, the
//! bot's commands and the two icons it names, and the icons themselves. A
//! client ID Teams cannot take is refused in Node's words, and the
//! connector's configuration page is Node's page.
use crate::common;
use std::sync::Arc;

use crate::common::{send, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_config::EnvSource;
use ou_domain_platform::teams_app::{COLOR_ICON, OUTLINE_ICON};
use ou_domain_platform::teams_connect::TeamsConnectApp;
use serde_json::{json, Value};

const APP_ID: &str = "0e5480fd-a9c5-4ad3-9c0b-9f6045318daf";
const PACKAGE: &str = "/api/microsoft-teams/app-manifest-zip";

fn platform(env: &[(&'static str, &'static str)]) -> Router {
    let (mut state, _) = common::platform_parts();
    state.teams_connect = TeamsConnectApp::from_env(&EnvSource::from_pairs(env.iter().copied()));
    common::router(Arc::new(state))
}

fn u16_at(bytes: &[u8], at: usize) -> TestResult<u16> {
    let field = bytes.get(at..at + 2).ok_or("the archive ends early")?;
    Ok(u16::from_le_bytes([field[0], field[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> TestResult<u32> {
    let field = bytes.get(at..at + 4).ok_or("the archive ends early")?;
    Ok(u32::from_le_bytes([field[0], field[1], field[2], field[3]]))
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// The files of a ZIP archive, as its central directory lists them, each
/// read from its local header and checked against its size and checksum.
fn unzip(archive: &[u8]) -> TestResult<Vec<(String, Vec<u8>)>> {
    let end = archive
        .len()
        .checked_sub(22)
        .ok_or("too short for a ZIP archive")?;
    assert_eq!(
        u32_at(archive, end)?,
        0x0605_4b50,
        "end of central directory"
    );
    let count = usize::from(u16_at(archive, end + 10)?);
    let mut at = usize::try_from(u32_at(archive, end + 16)?)?;
    let mut files = Vec::new();
    for _ in 0..count {
        assert_eq!(u32_at(archive, at)?, 0x0201_4b50, "central directory entry");
        let method = u16_at(archive, at + 10)?;
        let crc = u32_at(archive, at + 16)?;
        let size = usize::try_from(u32_at(archive, at + 24)?)?;
        let name_length = usize::from(u16_at(archive, at + 28)?);
        let skip = name_length
            + usize::from(u16_at(archive, at + 30)?)
            + usize::from(u16_at(archive, at + 32)?);
        let local = usize::try_from(u32_at(archive, at + 42)?)?;
        let name = String::from_utf8(
            archive
                .get(at + 46..at + 46 + name_length)
                .ok_or("no name")?
                .to_vec(),
        )?;
        assert_eq!(method, 0, "{name} is stored");
        assert_eq!(
            u32_at(archive, local)?,
            0x0403_4b50,
            "{name}'s local header"
        );
        let data_at = local
            + 30
            + usize::from(u16_at(archive, local + 26)?)
            + usize::from(u16_at(archive, local + 28)?);
        let data = archive
            .get(data_at..data_at + size)
            .ok_or("an entry ends past the archive")?
            .to_vec();
        assert_eq!(crc32(&data), crc, "{name}'s checksum");
        files.push((name, data));
        at += 46 + skip;
    }
    Ok(files)
}

/// A PNG's width and height (its IHDR chunk).
fn png_size(png: &[u8]) -> TestResult<(u32, u32)> {
    assert_eq!(png.get(..8), Some(&b"\x89PNG\r\n\x1a\n"[..]));
    let size = |at: usize| -> TestResult<u32> {
        let field = png.get(at..at + 4).ok_or("no IHDR")?;
        Ok(u32::from_be_bytes([field[0], field[1], field[2], field[3]]))
    };
    Ok((size(16)?, size(20)?))
}

#[tokio::test]
async fn the_package_is_the_zip_microsoft_teams_takes() -> TestResult {
    let router = platform(&[("MICROSOFT_TEAMS_APP_CLIENT_ID", APP_ID)]);
    let package = send(&router, Method::GET, PACKAGE, &[], None).await?;
    assert_eq!(package.status, StatusCode::OK);
    assert_eq!(package.header("content-type"), Some("application/zip"));
    assert_eq!(
        package.header("content-disposition"),
        Some("attachment; filename=\"oneuptime-teams-app.zip\"")
    );
    let files = unzip(&package.body)?;
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["manifest.json", "color.png", "outline.png"]);

    // The icons the manifest names are in the package, Node's own.
    assert_eq!(files[1].1, COLOR_ICON);
    assert_eq!(files[2].1, OUTLINE_ICON);
    assert_eq!(png_size(&files[1].1)?, (192, 192));
    assert_eq!(png_size(&files[2].1)?, (32, 32));

    let manifest: Value = serde_json::from_slice(&files[0].1)?;
    assert_eq!(manifest["manifestVersion"], "1.25");
    assert_eq!(
        manifest["$schema"],
        "https://developer.microsoft.com/json-schemas/teams/v1.25/MicrosoftTeams.schema.json"
    );
    // No release in the image: the manifest's own version.
    assert_eq!(manifest["version"], "1.12.0");
    assert_eq!(manifest["id"], APP_ID);
    assert_eq!(
        manifest["icons"],
        json!({ "color": "color.png", "outline": "outline.png" })
    );
    assert_eq!(manifest["validDomains"], json!(["oneuptime.com"]));
    assert_eq!(
        manifest["webApplicationInfo"],
        json!({ "id": APP_ID, "resource": "https://oneuptime.com/" })
    );
    assert_eq!(
        manifest["permissions"],
        json!(["identity", "messageTeamMembers"])
    );
    let resource_specific: Vec<&str> = manifest["authorization"]["permissions"]["resourceSpecific"]
        .as_array()
        .ok_or("no resource-specific permissions")?
        .iter()
        .filter_map(|permission| permission["name"].as_str())
        .collect();
    assert_eq!(
        resource_specific,
        [
            "ChannelMessage.Send.Group",
            "ChannelMessage.Read.Group",
            "Channel.Create.Group",
            "ChatMessage.Read.Chat",
            "ChatMember.Read.Chat",
            "ChatSettings.Read.Chat",
            "TeamsAppInstallation.Read.Group",
        ]
    );
    let bot = &manifest["bots"][0];
    assert_eq!(bot["botId"], APP_ID);
    assert_eq!(bot["scopes"], json!(["team", "personal", "groupChat"]));
    let commands: Vec<&str> = bot["commandLists"][0]["commands"]
        .as_array()
        .ok_or("no commands")?
        .iter()
        .filter_map(|command| command["title"].as_str())
        .collect();
    assert_eq!(
        commands,
        [
            "incident",
            "maintenance",
            "oncall",
            "page",
            "ask",
            "show active incidents",
            "show active alerts",
            "show scheduled maintenance",
            "show ongoing maintenance",
            "help",
        ]
    );
    let full = manifest["description"]["full"]
        .as_str()
        .ok_or("no description")?;
    assert!(full.starts_with("<p>OneUptime is a comprehensive solution"));
    assert!(full.contains("mailto:support@oneuptime.com"));
    Ok(())
}

#[tokio::test]
async fn a_released_image_versions_the_package_with_its_release() -> TestResult {
    let router = platform(&[
        ("MICROSOFT_TEAMS_APP_CLIENT_ID", APP_ID),
        ("APP_VERSION", "18.9.3"),
    ]);
    let package = send(&router, Method::GET, PACKAGE, &[], None).await?;
    assert_eq!(package.status, StatusCode::OK);
    let files = unzip(&package.body)?;
    let manifest: Value = serde_json::from_slice(&files[0].1)?;
    assert_eq!(manifest["version"], "18.9.3");
    Ok(())
}

#[tokio::test]
async fn a_client_id_teams_cannot_take_is_refused() -> TestResult {
    for env in [
        vec![("MICROSOFT_TEAMS_APP_CLIENT_ID", "my-teams-app")],
        vec![],
    ] {
        let router = platform(&env);
        let refused = send(&router, Method::GET, PACKAGE, &[], None).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json()?["message"],
            "Microsoft Teams App Client ID must be a valid GUID. Update the environment variable."
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_connector_configuration_page_is_nodes() -> TestResult {
    let router = platform(&[("MICROSOFT_TEAMS_APP_CLIENT_ID", APP_ID)]);
    let page = send(
        &router,
        Method::GET,
        "/api/microsoft-teams/connector-config",
        &[],
        None,
    )
    .await?;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(
        page.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    let html = page.text()?;
    assert!(html.contains("<h1>OneUptime Teams Connector Setup</h1>"));
    assert!(html.contains("microsoftTeams.settings.registerOnSaveHandler"));
    assert!(html.contains("entityId: \"oneuptime-connector\""));
    Ok(())
}
