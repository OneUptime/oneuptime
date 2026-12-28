//! ClickHouse, asked as the scripts ask it, and over its HTTP interface.

use std::collections::HashMap;
use std::fs;
use std::future::IntoFuture;

use axum::routing::any;
use axum::Router;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_ops::clickhouse::*;
use ou_ops::runner::Finished;
use ou_ops::settings::{Environment, Settings};
use tokio::net::TcpListener;

use crate::common::{closed_port, Terminal, TestResult};
use crate::world::{failed, ok, Overrides, World, DDL};

fn compose_ch(folder: &std::path::Path) -> ClickHouse {
    let env = Environment::new(Settings::parse("CLICKHOUSE_PASSWORD=pw\n"), HashMap::new());
    ClickHouse::of(&env, folder, None).unwrap_or(ClickHouse::Http {
        url: String::new(),
        user: String::new(),
        password: String::new(),
    })
}

#[test]
fn clickhouse_is_found_where_config_env_or_the_url_says() {
    let env = Environment::new(
        Settings::parse("CLICKHOUSE_USER=u\nCLICKHOUSE_PASSWORD=p\n"),
        HashMap::new(),
    );
    let folder = std::path::Path::new("/srv/oneuptime");
    assert_eq!(
        ClickHouse::of(&env, folder, Some("http://us%40er:p%2Fw%zz@h:8123/")),
        Ok(ClickHouse::Http {
            url: "http://h:8123".into(),
            user: "us@er".into(),
            password: "p/w%zz".into()
        })
    );
    assert_eq!(
        ClickHouse::of(&env, folder, Some("http://h:8123")),
        Ok(ClickHouse::Http {
            url: "http://h:8123".into(),
            user: "u".into(),
            password: "p".into()
        })
    );
    assert!(
        matches!(ClickHouse::of(&env, folder, None), Ok(ClickHouse::Compose { user, .. }) if user == "u")
    );
    assert!(is_name("_a1") && !is_name("1a") && !is_name("") && !is_name("a-b"));
    assert_eq!(
        ddl_for("CREATE TABLE a.b (x UInt8) ENGINE = Log", "d", "t", "u"),
        "CREATE TABLE `d`.`t` UUID 'u' (x UInt8) ENGINE = Log"
    );
    assert_eq!(
        ddl_for(DDL, "d", "t", "u").lines().next(),
        Some("CREATE TABLE `d`.`t` UUID 'u'")
    );
}

#[tokio::test]
async fn an_export_says_why_it_was_not_made() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path();
    let ch = compose_ch(path);
    let cases: Vec<(Overrides<'_>, u64, &str)> = vec![
        (vec![("system.tables", ok("Dist\tDistributed\n"))], 0, "ClickHouse backup failed: database oneuptime has no table that holds rows. Check CLICKHOUSE_DATABASE in config.env.\n"),
        (vec![("sum(data_uncompressed_bytes)", ok("200000000000"))], 0, "ClickHouse backup refused: "),
        (vec![("sum(data_uncompressed_bytes)", ok("1"))], 200_000_000_000, "and a scheduled backup leaves 186.3 GB free on the disk besides. Free some space there"),
        (vec![("SHOW CREATE TABLE", Finished::not_run("not-found"))], 0, "ClickHouse backup failed: ClickHouse did not export Monitor, and the export was deleted. Its error is above.\n"),
        (vec![("FORMAT Native", failed(1, "no"))], 0, "ClickHouse did not export Monitor"),
    ];
    for (overrides, reserve, said) in cases {
        let mut terminal = Terminal::default();
        let made = export(
            &ch,
            &World::with(&overrides),
            "oneuptime",
            path,
            "x",
            reserve,
            &mut terminal.console(),
        )
        .await;
        assert!(
            !made && terminal.said().contains(said),
            "{said}: {}",
            terminal.said()
        );
    }
    let mut terminal = Terminal::default();
    let made = export(
        &ch,
        &World::with(&[("SHOW CREATE TABLE", Finished::not_run("not-found"))]),
        "oneuptime",
        path,
        "x",
        0,
        &mut terminal.console(),
    )
    .await;
    assert!(!made && terminal.warned().contains(" (not-found)"));
    let mut terminal = Terminal::default();
    assert!(
        export(
            &ch,
            &World::with(&[("sum(data_uncompressed_bytes)", failed(1, ""))]),
            "oneuptime",
            path,
            "sized",
            0,
            &mut terminal.console()
        )
        .await
    );
    fs::write(path.join("file"), "")?;
    let mut terminal = Terminal::default();
    assert!(
        !export(
            &ch,
            &World::with(&[]),
            "oneuptime",
            &path.join("file"),
            "x",
            0,
            &mut terminal.console()
        )
        .await
    );
    assert!(terminal
        .said()
        .contains("ClickHouse backup failed: could not create "));
    fs::write(path.join("taken"), "")?;
    let mut terminal = Terminal::default();
    assert!(
        !export(
            &ch,
            &World::with(&[]),
            "oneuptime",
            path,
            "taken",
            0,
            &mut terminal.console()
        )
        .await
    );
    assert!(terminal
        .said()
        .contains("ClickHouse backup failed: the export was written, but "));
    assert!(!path.join("taken.partial").exists());
    Ok(())
}

#[tokio::test]
async fn a_switch_undoes_itself_when_it_cannot_finish() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path();
    let ch = compose_ch(path);
    let views = path.join("views.sql");
    let gone = path.join("gone/views.sql");
    let cases: Vec<(Overrides<'_>, &std::path::Path, Switched)> = vec![
        (
            vec![("system.databases", failed(1, ""))],
            &views,
            Switched::Undone,
        ),
        (vec![], &gone, Switched::Undone),
        (
            vec![
                ("system.databases", ok("0")),
                ("RENAME DATABASE `in` TO `live`", failed(1, "")),
            ],
            &views,
            Switched::Undone,
        ),
        (vec![("system.databases", ok("0"))], &views, Switched::Done),
    ];
    for (overrides, views, switched) in cases {
        assert_eq!(
            switch(&ch, &World::with(&overrides), "live", "in", "aside", views).await,
            switched
        );
    }
    assert!(
        !switch_back(
            &ch,
            &World::with(&[("RENAME DATABASE `live` TO `in`", failed(1, ""))]),
            "live",
            "in",
            "aside",
            &views
        )
        .await
    );
    Ok(())
}

#[tokio::test]
async fn clickhouse_answers_over_http() -> TestResult {
    let Some(server) = ou_testkit::ClickHouseServer::from_env()? else {
        return Ok(());
    };
    let url = std::env::var("OU_TEST_CLICKHOUSE_URL")?;
    let env = Environment::new(Settings::default(), HashMap::new());
    let folder = tempfile::tempdir()?;
    let ch = ClickHouse::of(&env, folder.path(), Some(&url))?;
    let world = World::with(&[]);
    assert_eq!(ch.query(&world, "SELECT 1").await, Ok("1\n".to_string()));
    assert!(ch
        .query(&world, "SELECT nonsense(")
        .await
        .is_err_and(|error| error.contains("Syntax error")));
    assert!(ch
        .query_into(&world, "SELECT 1", &folder.path().join("gone/x"))
        .await
        .is_err());
    assert!(ch
        .insert(
            &world,
            "INSERT INTO x FORMAT Native",
            &folder.path().join("gone")
        )
        .await
        .is_err());
    let closed = ClickHouse::Http {
        url: format!("http://127.0.0.1:{}", closed_port().await?),
        user: "u".into(),
        password: "p".into(),
    };
    assert!(closed.query(&world, "SELECT 1").await.is_err());
    assert!(server.execute("SELECT 1").await?.starts_with('1'));
    Ok(())
}

/// ClickHouse is the install's own service: the outbound proxy never sees what is exported, nor
/// the password (#17203). The test runs itself again as a child process behind a proxy.
#[tokio::test]
async fn clickhouse_over_http_is_asked_past_the_outbound_proxy() -> Result<(), TestError> {
    if is_behind_a_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let ch = ClickHouse::Http {
            url: format!("http://{}", listener.local_addr()?),
            user: "u".into(),
            password: "p".into(),
        };
        let app = Router::new().fallback(any(|| async { "1\n" }));
        tokio::spawn(axum::serve(listener, app).into_future());
        let answer = ch.query(&World::with(&[]), "SELECT 1").await;
        assert_eq!(answer, Ok("1\n".to_string()));
        return Ok(());
    }
    let test = "clickhouse::clickhouse_over_http_is_asked_past_the_outbound_proxy";
    assert_eq!(run_behind_a_proxy(test, "").await?, Vec::<String>::new());
    Ok(())
}
