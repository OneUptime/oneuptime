//! Integration tests exercising the compiled `oneuptime` binary.

#[cfg(unix)]
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::{Duration, Instant};

mod postgresql_alone;

#[test]
fn oneuptime_binary_check_config_and_error_exit() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");

    let ok = std::process::Command::new(bin)
        .args(["--role", "all", "--check-config"])
        .output()?;
    assert!(ok.status.success());
    assert!(String::from_utf8_lossy(&ok.stdout).contains("\"role\":\"all\""));

    let bad = std::process::Command::new(bin)
        .args(["--role", "bogus", "--check-config"])
        .output()?;
    assert!(!bad.status.success());

    let bad_env = std::process::Command::new(bin)
        .env("ENCRYPTION_SECRET_FILE", "/nonexistent/secret-file-path")
        .args(["--check-config"])
        .output()?;
    assert!(!bad_env.status.success());
    Ok(())
}

/// The docs have people run it in the probe's container, whose image has no nslookup (#22068).
#[test]
fn lookup_prints_the_addresses_of_a_name_and_fails_without_any(
) -> Result<(), Box<dyn std::error::Error>> {
    let look_up = |name: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"))
            .args(["lookup", name])
            // It reads no setting, so one that stops the probe does not matter.
            .env("PROBE_KEY_FILE", "/nonexistent/secret-file-path")
            .output()
    };

    let found = look_up("localhost")?;
    assert!(found.status.success());
    assert!(String::from_utf8(found.stdout)?
        .lines()
        .any(|line| ["127.0.0.1", "::1"].contains(&line)));

    let none = look_up(&"a".repeat(64))?;
    assert_eq!(none.status.code(), Some(1));
    assert!(none.stdout.is_empty());
    assert!(String::from_utf8(none.stderr)?.contains(" has no address: "));
    Ok(())
}

/// Docker and Kubernetes keep each line as it is printed, and the doctor reads it there: its
/// level is a word of its own, and as JSON it names the process.
#[test]
fn the_server_and_the_probe_print_lines_without_colours_that_name_the_process_as_json(
) -> Result<(), Box<dyn std::error::Error>> {
    const SAID: &str = "Invalid environment variable LOG_LEVEL=\"loud\"";
    for (role, service) in [("all", "api"), ("probe", "probe")] {
        for format in ["text", "json"] {
            let checked = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"))
                .args(["--role", role, "--check-config"])
                .env_remove("NO_COLOR")
                .env_remove("RUST_LOG")
                .env("LOG_LEVEL", "loud")
                .env("LOG_FORMAT", format)
                .output()?;
            let printed = String::from_utf8(checked.stderr)?;
            assert!(checked.status.success(), "{printed}");
            assert!(!printed.contains('\u{1b}'), "{printed}");
            let line = printed
                .lines()
                .find(|line| line.contains("LOG_LEVEL"))
                .ok_or(printed.clone())?;
            if format == "text" {
                let (_time, line) = line.split_once(' ').ok_or(printed.clone())?;
                assert!(line.starts_with(&format!("WARN {SAID}")), "{line}");
                continue;
            }
            let line: serde_json::Value = serde_json::from_str(line)?;
            assert_eq!(line["level"], "WARN");
            assert_eq!(line["service"], service);
            assert!(line["message"]
                .as_str()
                .is_some_and(|message| message.starts_with(SAID)));
        }
    }
    Ok(())
}

/// An installation on which no certificate is checked is told so at each start (#17957).
#[test]
fn the_server_and_the_probe_say_that_they_check_no_certificate(
) -> Result<(), Box<dyn std::error::Error>> {
    for role in ["all", "probe"] {
        for (set, times) in [("0", 1), ("1", 0)] {
            let checked = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"))
                .args(["--role", role, "--check-config"])
                .env("NODE_TLS_REJECT_UNAUTHORIZED", set)
                .output()?;
            let printed = String::from_utf8(checked.stderr)?;
            let said = printed.matches(ou_http_kit::CHECKS_NOTHING).count();
            assert_eq!(said, times, "{role}, {set}: {printed}");
        }
    }
    Ok(())
}

/// A setting of the file `--env-file` names counts where the environment itself is read, too,
/// as these two are. One that the environment has wins.
#[test]
fn a_setting_of_the_env_file_is_one_of_the_environment() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let file = folder.path().join("config.env");
    std::fs::write(&file, "NODE_TLS_REJECT_UNAUTHORIZED=0\nLOG_LEVEL=loud\n")?;
    for role in ["all", "probe"] {
        for (given, checks_nothing) in [(None, true), (Some("1"), false)] {
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"));
            command
                .args(["--role", role, "--check-config", "--env-file"])
                .arg(&file)
                .env_remove("RUST_LOG")
                .env_remove("LOG_LEVEL")
                .env_remove("NODE_TLS_REJECT_UNAUTHORIZED")
                .envs(given.map(|given| ("NODE_TLS_REJECT_UNAUTHORIZED", given)));
            let checked = command.output()?;
            let printed = String::from_utf8(checked.stderr)?;
            assert!(checked.status.success(), "{printed}");
            assert!(printed.contains("LOG_LEVEL=\"loud\""), "{role}: {printed}");
            let said = printed.contains(ou_http_kit::CHECKS_NOTHING);
            assert_eq!(said, checks_nothing, "{role}, {given:?}: {printed}");
        }
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn oneuptime_binary_home_role_stops_cleanly_on_sigterm() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let free = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = free.local_addr()?.port().to_string();
    drop(free);
    let mut child = std::process::Command::new(bin)
        .args(["--role", "home", "--port", &port])
        .env("BIND_HOST", "127.0.0.1")
        .env("OPENTELEMETRY_PROMETHEUS_PORT", "off")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut saw_listening = false;
    for _ in 0..40 {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        if line.contains("oneuptime server listening") {
            saw_listening = true;
            break;
        }
    }
    assert!(saw_listening, "expected server listening log line");

    // Send SIGTERM to exercise wait_for_os_shutdown_signal() + run_cli() shutdown path.
    let pid = child.id().to_string();
    let kill_status = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()?;
    assert!(kill_status.success());

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            return Err("oneuptime --role home did not exit after SIGTERM".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(status.success(), "expected clean exit, got {status}");
    Ok(())
}

/// Nobody reads the log of a container while its node is too busy to keep it. Neither the health
/// check nor the end waits for that (#18362).
#[cfg(unix)]
#[test]
fn a_server_answers_and_stops_while_nobody_reads_its_log() -> Result<(), Box<dyn std::error::Error>>
{
    let free = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = free.local_addr()?.port();
    drop(free);
    let mut server = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"));
    server
        .args(["--role", "home", "--port", &port.to_string()])
        .env("BIND_HOST", "127.0.0.1")
        .env("OPENTELEMETRY_PROMETHEUS_PORT", "off");
    let ended = ou_runtime::testing::run_unread(server, port, "/status/live")?;
    assert!(ended.success(), "{ended}");
    Ok(())
}

/// The settings of a server whose PostgreSQL is at `url`, and which has no other datastore.
#[cfg(unix)]
fn postgres_settings(url: &str) -> Result<Vec<(&'static str, String)>, url::ParseError> {
    let url = url::Url::parse(url)?;
    Ok(vec![
        (
            "DATABASE_HOST",
            url.host_str().unwrap_or_default().to_string(),
        ),
        ("DATABASE_PORT", url.port().unwrap_or(5432).to_string()),
        ("DATABASE_USERNAME", url.username().to_string()),
        (
            "DATABASE_PASSWORD",
            url.password().unwrap_or_default().to_string(),
        ),
        (
            "DATABASE_NAME",
            url.path().trim_start_matches('/').to_string(),
        ),
        ("OPENTELEMETRY_PROMETHEUS_PORT", "off".to_string()),
        ("BIND_HOST", "127.0.0.1".to_string()),
        // No listener for telemetry, whose ports another test may hold.
        ("RECEIVES_INGRESS_TRAFFIC", "false".to_string()),
    ])
}

#[cfg(unix)]
#[tokio::test]
async fn a_pooler_that_keeps_no_prepared_statements_is_named_with_what_to_set(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_testkit::{PreparedStatements, TestPgDatabase, TransactionPooler};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    let bin = env!("CARGO_BIN_EXE_oneuptime");
    let database = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let loses = TransactionPooler::start(database.url(), PreparedStatements::Lost).await?;
    let settings = postgres_settings(loses.url())?;
    let what_to_set = "The connection pooler in front of PostgreSQL does not keep prepared statements. Set max_prepared_statements in PgBouncer (1.21 or later), or connect to PostgreSQL directly.";

    // Before an update stops the release that runs, and before anything is migrated.
    for arguments in [&["migrate", "--check-connection"][..], &["migrate"]] {
        let refused = tokio::process::Command::new(bin)
            .args(arguments)
            .envs(settings.clone())
            .output()
            .await?;
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{arguments:?}");
        assert!(said.contains(what_to_set), "{arguments:?}: {said}");
    }

    // The server says so at once, and goes on trying.
    let free = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = free.local_addr()?.port().to_string();
    drop(free);
    let mut server = tokio::process::Command::new(bin)
        .args(["--role", "all", "--port", &port])
        .envs(settings)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(server.stdout.take().ok_or("missing stdout")?).lines();
    let mut errors = server.stderr.take().ok_or("missing stderr")?;
    let line = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(line) = lines.next_line().await? {
            if line.contains("Waiting for PostgreSQL") {
                return Ok(line);
            }
        }
        let mut said = String::new();
        errors.read_to_string(&mut said).await?;
        Err::<_, Box<dyn std::error::Error>>(format!("the server ended: {said}").into())
    })
    .await??;
    assert!(
        line.contains("the connection pooler in front of it does not keep prepared statements (42P05). Check max_prepared_statements in PgBouncer, and set it to 200 (PgBouncer 1.21 or later), or connect to PostgreSQL directly"),
        "{line}"
    );
    assert!(server.try_wait()?.is_none());

    // One that keeps them is as good as PostgreSQL itself.
    let keeps = TransactionPooler::start(database.url(), PreparedStatements::Kept).await?;
    for url in [keeps.url(), database.url()] {
        let taken = tokio::process::Command::new(bin)
            .args(["migrate", "--check-connection"])
            .envs(postgres_settings(url)?)
            .output()
            .await?;
        assert!(taken.status.success(), "{taken:?}");
    }
    Ok(())
}

/// What an operator reads in their terminal, and what a script that keeps the link gets: the
/// link alone on standard output, and a refusal as an error.
#[cfg(unix)]
#[tokio::test]
async fn recover_admin_prints_a_link_for_a_master_admin_and_fails_for_anybody_else(
) -> Result<(), Box<dyn std::error::Error>> {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for (email, is_master_admin) in [("ada@example.com", true), ("grace@example.com", false)] {
        sqlx::query(
            r#"INSERT INTO "User" ("email", "slug", "isMasterAdmin", "version")
               VALUES ($1, $1, $2, 1)"#,
        )
        .bind(email)
        .bind(is_master_admin)
        .execute(&pool)
        .await?;
    }
    // As the containers are given their settings: from the environment, or a file.
    let folder = tempfile::tempdir()?;
    let file = folder.path().join("config.env");
    let mut settings = postgres_settings(database.url())?;
    settings.push(("HOST", "oneuptime.example.com".to_string()));
    settings.push(("HTTP_PROTOCOL", "https".to_string()));
    let lines = settings
        .iter()
        .map(|(name, value)| format!("{name}={value}\n"));
    std::fs::write(&file, lines.collect::<String>())?;
    let run = async |arguments: &[&str], settings: &[(&'static str, String)]| {
        let mut program = tokio::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"));
        program.args(arguments).envs(settings.iter().cloned());
        let ended = program.output().await?;
        let read = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
        Ok::<_, std::io::Error>((ended.status, read(&ended.stdout), read(&ended.stderr)))
    };
    let from_file = file.to_str().ok_or("non-utf8 path")?;
    let of_ada: [&[&str]; 2] = [
        &["recover-admin", "ada@example.com"],
        &["--env-file", from_file, "recover-admin", "ada@example.com"],
    ];
    for (arguments, settings) in of_ada.into_iter().zip([&settings[..], &[]]) {
        let (status, said, log) = run(arguments, settings).await?;
        assert!(status.success(), "{log}");
        assert!(said.starts_with("The authenticator apps,"), "{said}");
        let link = said.lines().last().unwrap_or_default();
        let page = "https://oneuptime.example.com/accounts/reset-password/";
        let token = link.strip_prefix(page).ok_or("no link")?;
        assert_eq!(token.len(), 36, "{link}");
        // A log is kept, and read by others.
        assert!(!log.contains(token), "{log}");
    }
    let (status, said, log) = run(&["recover-admin", "grace@example.com"], &settings).await?;
    assert_eq!((status.success(), said.as_str()), (false, ""));
    let refusal = "No master admin of this server has the email \"grace@example.com\". Its master admins: ada@example.com.";
    assert!(log.contains(refusal), "{log}");
    let (status, _, log) = run(&["recover-admin"], &settings).await?;
    assert!(!status.success() && log.contains("<EMAIL>"), "{log}");
    Ok(())
}

/// The first line of the log of a server with `settings` that holds `words`.
#[cfg(unix)]
async fn line_of_a_server(
    settings: &[(&'static str, String)],
    words: &str,
) -> Result<String, ou_tls::testing::TestError> {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let free = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = free.local_addr()?.port().to_string();
    drop(free);
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"))
        .args(["--role", "all", "--port", &port])
        .envs(settings.iter().cloned())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(server.stdout.take().ok_or("missing stdout")?).lines();
    tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(line) = lines.next_line().await? {
            if line.contains(words) {
                return Ok(line);
            }
        }
        Err(format!("the server ended without {words:?}").into())
    })
    .await?
}

/// Of Valkey and ClickHouse too, the server says what is wrong with the certificate and what to
/// change (#17370): an update before the release that runs is stopped, the migrations before they
/// change anything, and the server while it waits.
#[cfg(unix)]
#[tokio::test]
async fn a_refused_certificate_is_named_with_what_to_change(
) -> Result<(), ou_tls::testing::TestError> {
    use ou_testkit::TestPgDatabase;
    use ou_tls::testing::{cases, Server, Speaks};

    let database = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let postgres = postgres_settings(database.url())?;
    // A server that starts migrates PostgreSQL without the other two (#17777). What the
    // migrations leave as it is has a database of its own.
    let untouched = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let cases = cases()?;
    let (mut servers, mut said) = (Vec::new(), Vec::new());
    let mut all = postgres_settings(untouched.url())?;
    for (name, [host, port, ca], kind, cause) in [
        (
            "Valkey",
            ["VALKEY_HOST", "VALKEY_PORT", "VALKEY_TLS_CA"],
            "expired",
            "TLS failed: its certificate has expired (CERT_HAS_EXPIRED). Check the dates of Valkey's certificate, and renew it if this server's clock is right",
        ),
        (
            "ClickHouse",
            ["CLICKHOUSE_HOST", "CLICKHOUSE_PORT", "CLICKHOUSE_TLS_CA"],
            "for another name",
            "TLS failed: its certificate is for another host: localhost is not in the cert's altnames: DNS:other.example.com (ERR_TLS_CERT_ALTNAME_INVALID). Check CLICKHOUSE_HOST in config.env (Helm: externalClickhouse.host): it has to be a name or an address that ClickHouse's certificate holds",
        ),
    ] {
        let case = cases.iter().find(|case| case.kind == kind).ok_or(kind)?;
        let server = Server::answering(Speaks::Tls13.server(&case.certificate, None)?, "").await?;
        let own = [
            (host, "localhost".to_string()),
            (port, server.port().to_string()),
            (ca, case.ca.pem()?),
        ];
        said.push(format!("could not use {name} at localhost:{}: {cause}", server.port()));

        // The server waits for this one, and says why.
        let settings = [&postgres[..], &own[..]].concat();
        let line = line_of_a_server(&settings, &format!("Waiting for {name}")).await?;
        assert!(line.contains(cause), "{line}");
        all.extend(own);
        servers.push(server);
    }

    for arguments in [&["migrate", "--check-connection"][..], &["migrate"]] {
        let refused = tokio::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"))
            .args(arguments)
            .envs(all.clone())
            .output()
            .await?;
        assert!(!refused.status.success(), "{arguments:?}");
        let errors = String::from_utf8_lossy(&refused.stderr);
        for line in &said {
            assert!(errors.contains(line), "{arguments:?}: {errors}");
        }
    }
    let pool = sqlx::PgPool::connect(untouched.url()).await?;
    let tables: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(tables, 0, "something was migrated");
    Ok(())
}

/// Every host is this machine, and which were asked for.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct ThisMachine(std::sync::Mutex<Vec<String>>);

#[cfg(target_os = "linux")]
#[async_trait::async_trait]
impl ou_http_kit::Hosts for ThisMachine {
    async fn addresses(&self, host: &str, _port: u16) -> Result<Vec<std::net::IpAddr>, String> {
        let mut asked = self.0.lock().map_err(|error| error.to_string())?;
        asked.push(host.to_string());
        Ok(vec![std::net::Ipv4Addr::LOCALHOST.into()])
    }
}

/// A listener of an Oracle database that answers its first client with a packet of type `kind`
/// that says `words`: its port.
#[cfg(target_os = "linux")]
fn oracle_listener(kind: u8, words: &str) -> std::io::Result<u16> {
    use std::io::{Read as _, Write as _};

    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let length = words.len().to_be_bytes();
    let mut answer = vec![0, 0, 0, 0, kind, 0, 0, 0];
    // A refusal gives two reasons first.
    answer.resize(if kind == 4 { 10 } else { 8 }, 0);
    answer.extend_from_slice(&length[length.len() - 2..]);
    answer.extend_from_slice(words.as_bytes());
    let whole = answer.len().to_be_bytes();
    answer[..2].copy_from_slice(&whole[whole.len() - 2..]);
    std::thread::spawn(move || {
        let (mut client, _) = listener.accept()?;
        let mut said = [0; 8192];
        let _ = client.read(&mut said)?;
        client.write_all(&answer)?;
        // Until the client has gone.
        std::io::copy(&mut client, &mut std::io::sink())
    });
    Ok(port)
}

/// The server gives memory back a second after it was last used, on a thread of its own, and a
/// helper process of it does so at once: the allocator says so as the program ends.
#[cfg(target_os = "linux")]
#[test]
fn memory_goes_back_after_a_second_or_at_once() -> Result<(), Box<dyn std::error::Error>> {
    let (name, at_once) = ou_runtime::helper_process::HANDS_MEMORY_BACK_AT_ONCE;
    let and_say_so = "stats_print:true";
    for (settings, says) in [
        (
            and_say_so.to_string(),
            ["opt.background_thread: true", "opt.dirty_decay_ms: 1000 "],
        ),
        (
            format!("{at_once},{and_say_so}"),
            ["opt.retain: false", "opt.dirty_decay_ms: 0 "],
        ),
    ] {
        let ended = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"))
            .arg("--version")
            .env(name, settings)
            .output()?;
        let said = String::from_utf8(ended.stderr)?;
        for setting in says {
            assert!(said.contains(setting), "no {setting:?} in {said}");
        }
        // It names each setting that it does not know, or not this value of.
        assert!(!said.contains("<jemalloc>:"), "{said}");
    }
    Ok(())
}

/// The server starts its own binary again to read an Oracle database, and connects to its hosts
/// itself.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_oracle_database_is_read_by_a_process_of_its_own(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_oracle_reader::{Limits, OracleDatabase, OracleSettings, READ_ORACLE_FLAG};
    use std::io::Write as _;

    let reads = || {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"));
        command.arg(READ_ORACLE_FLAG);
        command
    };
    let refuses = oracle_listener(4, "(DESCRIPTION=(ERR=12514)(VSNNUM=318767104))")?;
    let sends_on = oracle_listener(
        5,
        &format!(
            "(ADDRESS=(PROTOCOL=tcp)(HOST=node1.example.com)(PORT={refuses}))\0(DESCRIPTION=)"
        ),
    )?;
    let hosts = ThisMachine::default();
    let saved = format!("oracle://reader:secret@db.example.com:{sends_on}/ORCLPDB1");
    let limits = Limits {
        connect: Duration::from_secs(20),
        statement: Duration::from_secs(20),
    };
    let settings = OracleSettings::read(&saved)?;
    let refused = OracleDatabase::open_through(reads(), &settings, &hosts, limits).await;
    let why = refused.err().ok_or("connected")?;
    assert!(
        why.contains("ORCLPDB1") && why.contains(&format!("\"db.example.com\" port {sends_on}")),
        "the driver's own words: {why:?}"
    );
    let asked = hosts.0.lock().map_err(|error| error.to_string())?.clone();
    assert_eq!(asked, ["db.example.com", "node1.example.com"]);

    // It may use only so much memory, and leaves none of it on the disk.
    let mut process = reads()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut answer = String::new();
    let asks = process.stdin.as_mut().ok_or("no standard input")?;
    asks.write_all(b"{\"Query\":{\"sql\":\"\",\"binds\":[],\"max_rows\":0}}\n")?;
    BufReader::new(process.stdout.take().ok_or("no standard output")?).read_line(&mut answer)?;
    let limits = std::fs::read_to_string(format!("/proc/{}/limits", process.id()))?;
    assert!(process.wait()?.success(), "it ends with its standard input");
    assert!(answer.contains("Nobody has signed in"), "{answer}");
    let limit = |name: &str| {
        let line = limits.lines().find_map(|line| line.strip_prefix(name))?;
        line.split_whitespace().next().map(String::from)
    };
    assert_eq!(limit("Max data size").as_deref(), Some("1073741824"));
    assert_eq!(limit("Max core file size").as_deref(), Some("0"));
    Ok(())
}

/// The server starts its own binary again to draw a logo.
#[cfg(target_os = "linux")]
#[test]
fn a_logo_is_drawn_by_a_process_of_its_own() -> Result<(), Box<dyn std::error::Error>> {
    use ou_notifications::email_logos::DRAW_LOGO_FLAG;
    use std::io::Write as _;
    use std::os::unix::process::ExitStatusExt as _;

    let start = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_oneuptime"))
            .args([DRAW_LOGO_FLAG, "600", "144"])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    let draw = |shapes: &str| {
        let mut process = start()?;
        let mut file = process.stdin.take().ok_or("no standard input")?;
        write!(
            file,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 40">{shapes}</svg>"#
        )?;
        drop(file);
        Ok::<_, Box<dyn std::error::Error>>(process.wait_with_output()?)
    };

    let drawn = draw(r#"<rect width="60" height="40" fill="teal"/>"#)?;
    let said = String::from_utf8_lossy(&drawn.stderr);
    assert!(drawn.status.success() && said.is_empty(), "{said}");
    assert_eq!(drawn.stdout[..8], *b"\x89PNG\r\n\x1a\n");
    let side = |at: usize| {
        drawn.stdout[at..at + 4]
            .iter()
            .fold(0, |side, byte| side * 256 + u32::from(*byte))
    };
    assert_eq!((side(16), side(20)), (432, 144));

    let refused = draw("<text>Acme</text>")?;
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(why.contains("an SVG with words"), "{why}");

    // One that no program can draw ends this process, if anything, and no other.
    let deep = 50_000;
    let endless = draw(&["<g opacity=\".9\">".repeat(deep), "</g>".repeat(deep)].concat())?;
    assert!(!endless.status.success() && endless.stdout.is_empty());
    assert!(!endless.status.core_dumped());

    // It may use only so much memory, and leaves none of it on the disk.
    let mut waiting = start()?;
    let limits = format!("/proc/{}/limits", waiting.id());
    let limit = |name: &str| {
        let limits = std::fs::read_to_string(&limits).ok()?;
        let line = limits.lines().find_map(|line| line.strip_prefix(name))?;
        line.split_whitespace().next().map(String::from)
    };
    // Both are waited for: a shell that writes no core files has the second one from the start.
    let is_limited = || {
        limit("Max data size").as_deref() == Some("536870912")
            && limit("Max core file size").as_deref() == Some("0")
    };
    let end = Instant::now() + Duration::from_secs(20);
    while !is_limited() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(limit("Max data size").as_deref(), Some("536870912"));
    assert_eq!(limit("Max core file size").as_deref(), Some("0"));
    drop(waiting.stdin.take());
    waiting.wait()?;
    Ok(())
}
