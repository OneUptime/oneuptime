//! The modules every command uses: config.env's lines, files, secrets, the
//! ingress's address, the console, the runner, and requests.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use chrono::TimeZone;
use ou_ops::console::{line, listed, Console};
use ou_ops::files;
use ou_ops::http::{ask, code_of, io_code_of, Request};
use ou_ops::ingress::{
    connectable_address_of, ingress_of, ingress_request_of, published_ingress_of,
    reads_proxy_protocol,
};
use ou_ops::runner::{Command, Finished, Input, Output, Runner, SystemRunner};
use ou_ops::secrets;
use ou_ops::settings::{self, Environment, Settings};

use crate::common::{closed_port, placeholder, serve, Terminal, TestResult};

#[test]
fn settings_read_config_env_as_node_does() {
    let contents = "# comment\n// also\nexport  A = \" one \" \r\nB='two'\nC=x=y\n=empty\nNOEQUALS\nA=last\nexport=kept\n";
    let settings = Settings::parse(contents);
    assert_eq!(settings.get("A"), Some("last"));
    assert_eq!(settings.get("B"), Some("two"));
    assert_eq!(settings.get("C"), Some("x=y"));
    assert_eq!(settings.get("export"), Some("kept"));
    assert!(!settings.has(""));
    assert_eq!(settings.keys(), ["A", "B", "C", "export"]);
    assert_eq!(settings.pairs()[0], ("A".to_string(), "last".to_string()));
    assert_eq!(settings.trimmed("MISSING"), "");
    assert_eq!(
        settings::assigned_key_of("exportX=1").as_deref(),
        Some("exportX")
    );
    assert_eq!(
        settings::assigned_key_of("export\tY=1").as_deref(),
        Some("Y")
    );
    assert_eq!(settings::unquoted("'a\""), "'a\"");
    assert_eq!(settings::unquoted("\"\""), "");
    assert_eq!(settings::with_new_value("K=old\r", "new"), "K=new\r");
    assert_eq!(settings::with_new_value("K", "new"), "K=new");
}

#[test]
fn values_are_written_as_compose_and_with_config_both_read_them() {
    // What `docker compose config --environment` (Compose 5.7.1) and
    // WithConfig.sh both read from each written line.
    let cases = [
        ("ops@example.com", Some("ops@example.com")),
        ("o'brien@example.com", Some("o'brien@example.com")),
        ("a#b", Some("a#b")),
        ("a\t#b", Some("a\t#b")),
        ("ends\\", Some("ends\\")),
        ("", Some("")),
        ("ops$team@example.com", Some("'ops$team@example.com'")),
        ("ops #1@example.com", Some("'ops #1@example.com'")),
        ("\"quoted\"", Some("'\"quoted\"'")),
        ("'quoted", None),
        ("it's$1", None),
        ("a$\\", None),
        (" spaced", None),
        ("two\nlines", None),
    ];
    for (value, written) in cases {
        assert_eq!(
            settings::written_alike(value).as_deref(),
            written,
            "{value}"
        );
    }
}

#[test]
fn placeholders_and_values_read_from_files() {
    let mut settings = Settings::parse(&format!(
        "ENCRYPTION_SECRET={}\nENCRYPTION_SECRET_FILE=/run/key\nX=secret\n",
        placeholder()
    ));
    assert!(!settings.is_placeholder("ENCRYPTION_SECRET"));
    assert!(settings.is_placeholder("X"));
    assert!(!settings.is_placeholder("MISSING"));
    settings.set("ENCRYPTION_SECRET_FILE", " ");
    assert!(settings.is_placeholder("ENCRYPTION_SECRET"));
    assert!(settings::is_placeholder_value("secret"));
    assert!(!settings::is_placeholder_value("secretive"));
}

#[test]
fn environment_puts_config_env_over_the_process() {
    let process: HashMap<String, String> = [("A", "process"), ("B", "process"), ("E", "")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let env = Environment::new(Settings::parse("A=config\nD=\n"), process);
    assert_eq!(env.get("A"), Some("config"));
    assert_eq!(env.get("B"), Some("process"));
    assert_eq!(env.get("C"), None);
    assert_eq!(env.or("D", "default"), "default");
    assert_eq!(env.or("E", "default"), "default");
    assert_eq!(env.or("A", "default"), "config");
    assert_eq!(env.config().get("A"), Some("config"));
    assert_eq!(env.exported().len(), 2);
}

#[test]
fn set_setting_writes_as_edit_config_does() {
    assert_eq!(
        settings::set_setting("A=1\nB = \"2\"\nB=3\n", "B", "9"),
        "A=1\nB = \"2\"\nB=9\n"
    );
    assert_eq!(settings::set_setting("B= '2'\r\n", "B", "9"), "B= '9'\r\n");
    assert_eq!(settings::set_setting("A=1", "B", "2"), "A=1\nB=2\n");
    assert_eq!(
        settings::set_setting("A=1\r\nC=3", "B", "2"),
        "A=1\r\nC=3\r\nB=2\r\n"
    );
    assert_eq!(settings::set_setting("A=1\r", "B", "2"), "A=1\r\nB=2\r\n");
    assert_eq!(settings::set_setting("", "B", "2"), "B=2\n");
    assert_eq!(settings::set_setting("A=1\n", "B", "2"), "A=1\nB=2\n");
}

#[test]
fn set_config_value_writes_as_the_installer_does() {
    assert_eq!(
        settings::set_config_value("HOST=a\r\n#HOST=b\nHOST=c", "HOST", "d"),
        "HOST=d\n#HOST=b\nHOST=d"
    );
    assert_eq!(
        settings::set_config_value("A=1\n", "HOST", "d"),
        "A=1\n\nHOST=d\n"
    );
    assert_eq!(
        settings::installer_current_value("HOST=a\n  HOST = \"b c\" \nHOSTNAME=x\n", "HOST"),
        "bc"
    );
    assert_eq!(settings::installer_current_value("A=1\n", "HOST"), "");
}

#[test]
fn listed_and_lines_say_lists_as_start_output_does() {
    assert_eq!(listed::<&str>(&[]), "");
    assert_eq!(listed(&["a"]), "a");
    assert_eq!(listed(&["a", "b", "c"]), "a, b and c");
    assert_eq!(line("!", "x"), "  ! x");
}

#[test]
fn console_says_warns_and_asks() {
    let mut terminal = Terminal::answering("yes\r\n");
    let mut console = terminal.console();
    console.say("out");
    console.warn("err");
    assert_eq!(console.ask("Go? ").as_deref(), Some("yes"));
    assert_eq!(console.ask("Again? "), None);
    assert!(format!("{console:?}").contains("Console"));
    assert_eq!(terminal.said(), "out\nGo? Again? ");
    assert_eq!(terminal.warned(), "err\n");
}

#[test]
fn the_system_runner_runs_programs() -> TestResult {
    let folder = tempfile::tempdir()?;
    let runner = SystemRunner;
    let echoed = runner.run(
        &Command::new("sh", ["-c", "printf \"$X\"; printf e >&2; cat"])
            .env("X", "x")
            .stdin(Input::Bytes(b"in".to_vec())),
    );
    assert_eq!(
        (
            echoed.stdout.as_str(),
            echoed.stderr.as_str(),
            echoed.code()
        ),
        ("xin", "e", 0)
    );
    let input = folder.path().join("input");
    fs::write(&input, "file")?;
    let output = folder.path().join("output");
    let copied = runner.run(
        &Command::new("cat", Vec::<String>::new())
            .stdin(Input::File(input.clone()))
            .stdout(Output::File(output.clone()))
            .cwd(folder.path().to_path_buf()),
    );
    assert!(copied.succeeded());
    assert_eq!(fs::read_to_string(&output)?, "file");
    let inherited = runner.run(
        &Command::new("sh", ["-c", "exit 3"])
            .stdout(Output::Inherit)
            .envs(&[("Y".to_string(), "y".to_string())]),
    );
    assert_eq!(inherited.code(), 3);
    let missing = runner.run(&Command::new("no-such-program-of-ou-ops", ["x"]));
    assert_eq!(
        (missing.error.as_deref(), missing.code()),
        (Some("not-found"), 127)
    );
    let no_input = runner.run(
        &Command::new("cat", Vec::<String>::new())
            .stdin(Input::File(folder.path().join("missing"))),
    );
    assert!(no_input
        .error
        .is_some_and(|error| error.contains("missing")));
    let no_output = runner.run(
        &Command::new("true", Vec::<String>::new())
            .stdout(Output::File(folder.path().join("no/such/folder"))),
    );
    assert!(!no_output.succeeded());
    let not_a_program = runner.run(&Command::new(
        &folder.path().display().to_string(),
        Vec::<String>::new(),
    ));
    assert_eq!(not_a_program.code(), 127);
    let killed = runner.run(&Command::new("sh", ["-c", "kill -9 $$"]));
    assert_eq!((killed.status, killed.code()), (None, 1));
    assert_eq!(Finished::exited(0, "x").stdout, "x");
    Ok(())
}

#[test]
fn the_system_runner_gives_up_on_a_command_past_its_time_limit() {
    let runner = SystemRunner;
    let started = std::time::Instant::now();
    let hung = runner.run(
        &Command::new(
            "sh",
            ["-c", "printf started; printf why >&2; exec sleep 30"],
        )
        .timeout(Duration::from_millis(300)),
    );
    assert!(hung.did_time_out());
    assert_eq!(
        (
            hung.status,
            hung.stdout.as_str(),
            hung.stderr.as_str(),
            hung.error.as_deref()
        ),
        (None, "started", "why", Some(ou_ops::runner::TIMED_OUT))
    );
    assert!(!hung.succeeded());
    assert!(started.elapsed() < Duration::from_secs(10));

    // One that finishes in time ends as it would with no limit, however much it prints.
    let quick = runner.run(
        &Command::new(
            "sh",
            [
                "-c",
                "head -c 300000 /dev/zero | tr '\\0' x; printf e >&2; exit 4",
            ],
        )
        .timeout(Duration::from_secs(20)),
    );
    assert!(!quick.did_time_out());
    assert_eq!(
        (quick.code(), quick.stdout.len(), quick.stderr.as_str()),
        (4, 300_000, "e")
    );
    let read = runner.run(
        &Command::new("cat", Vec::<String>::new())
            .stdin(Input::Bytes(b"in".to_vec()))
            .timeout(Duration::from_secs(20)),
    );
    assert_eq!((read.stdout.as_str(), read.code()), ("in", 0));

    // A program it started that keeps the output open does not hold it past the child.
    let started = std::time::Instant::now();
    let left_behind = runner
        .run(&Command::new("sh", ["-c", "sleep 5 & printf done"]).timeout(Duration::from_secs(20)));
    assert_eq!(
        (left_behind.stdout.as_str(), left_behind.code()),
        ("done", 0)
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        Finished::timed_out("a", "b"),
        Finished {
            status: None,
            stdout: "a".to_string(),
            stderr: "b".to_string(),
            error: Some("timed-out".to_string()),
        }
    );
}

#[test]
fn ingress_is_where_compose_publishes_it() {
    assert!(reads_proxy_protocol(Some(" true ")));
    assert!(!reads_proxy_protocol(Some("yes")));
    assert!(!reads_proxy_protocol(None));
    assert_eq!(published_ingress_of(None), Some((String::new(), 80)));
    assert_eq!(published_ingress_of(Some(" ")), Some((String::new(), 80)));
    assert_eq!(
        published_ingress_of(Some("[::1]:8080")),
        Some(("[::1]".to_string(), 8080))
    );
    assert_eq!(
        published_ingress_of(Some("::1:8080")),
        Some(("[::1]".to_string(), 8080))
    );
    assert_eq!(
        published_ingress_of(Some("10.0.0.5:8080")),
        Some(("10.0.0.5".to_string(), 8080))
    );
    assert_eq!(published_ingress_of(Some("nonsense")), None);
    assert_eq!(published_ingress_of(Some("a:b")), None);
    assert_eq!(connectable_address_of("0.0.0.0"), "localhost");
    assert_eq!(connectable_address_of("[::]"), "[::1]");
    let proxied = ingress_request_of(Some("80"), true);
    assert_eq!(
        proxied.map(|r| (r.url, r.host)),
        Some((
            "http://127.0.0.1:7848".to_string(),
            "localhost:7848".to_string()
        ))
    );
    let plain = ingress_request_of(Some("80"), false);
    assert_eq!(
        plain.map(|r| (r.url, r.host)),
        Some(("http://localhost".to_string(), "localhost".to_string()))
    );
    let fallback = ingress_of(&Settings::parse("ONEUPTIME_HTTP_PORT=what\n"));
    assert_eq!(
        (fallback.url.as_str(), fallback.host.as_str()),
        ("http://localhost", "localhost")
    );
}

#[test]
fn files_are_written_whole_and_kept_private() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("config.env");
    files::write_file_atomically(&path, "A=1\n", 0o600)?;
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
    files::write_file_atomically(&path, "A=2\n", 0o600)?;
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o640);
    let now = chrono::Utc
        .with_ymd_and_hms(2026, 12, 12, 9, 30, 5)
        .single()
        .ok_or("time")?;
    let first = files::rewrite_config(&path, "A=3\n", now)?;
    assert!(first.ends_with("config.env.bak-20261212-093005"));
    let second = files::back_up_config(&path, now)?;
    assert!(second.ends_with("config.env.bak-20261212-093005-2"));
    assert_eq!(fs::read_to_string(&first)?, "A=2\n");
    assert_eq!(fs::read_to_string(&path)?, "A=3\n");
    for attempt in 3..=100 {
        fs::write(format!("{}-{attempt}", first.display()), "")?;
    }
    assert!(
        files::back_up_config(&path, now).is_err_and(|error| error.to_string().contains("99 more"))
    );
    assert!(files::back_up_config(&folder.path().join("missing"), now).is_err());
    assert!(files::rewrite_config(&folder.path().join("missing"), "x", now).is_err());
    let uid = files::current_uid();
    let shared = files::shared_finding_of(&path, uid).ok_or("shared")?;
    assert!(shared
        .message
        .starts_with("Other users of this server can read config.env (mode 640)"));
    let made = files::make_private(&path, uid).ok_or("made private")?;
    assert!(made.changed && made.line.contains("(mode 600)"));
    assert_eq!(files::make_private(&path, uid), None);
    assert_eq!(files::shared_finding_of(&path, uid), None);
    assert_eq!(
        files::unreadable_finding_of(&path, "npm run doctor", uid),
        None
    );
    assert_eq!(files::make_private(&path, Some(u32::MAX - 1)), None);
    Ok(())
}

#[test]
fn files_say_whose_config_env_is() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("config.env");
    fs::write(&path, "A=1\n")?;
    let other = Some(u32::MAX - 1);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666))?;
    let shared = files::shared_finding_of(&path, other).ok_or("shared")?;
    assert!(shared
        .message
        .contains("can read and change config.env (mode 666)"));
    assert!(shared.fix.starts_with("Only "));
    let as_root = files::shared_finding_of(&path, Some(0)).ok_or("root")?;
    assert!(as_root.fix.contains("and root can, then run npm start as"));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o622))?;
    assert!(files::shared_finding_of(&path, other)
        .is_some_and(|said| said.message.contains("can change config.env")));
    assert_eq!(
        files::user_name_in("root:x:0:0::/root:/bin/sh\nshort\n", 0).as_deref(),
        Some("root")
    );
    assert_eq!(files::user_name_in("root:x:0:0::/root:/bin/sh\n", 7), None);
    assert_eq!(
        files::user_label_in("root:x:0:0::/root:/bin/sh\n", 7),
        "the user with id 7"
    );
    assert_eq!(
        files::user_argument_in("root:x:0:0::/root:/bin/sh\n", 7),
        "7"
    );
    assert_eq!(
        files::user_argument_in("root:x:0:0::/root:/bin/sh\n", 0),
        "root"
    );
    if files::current_uid() != Some(0) {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000))?;
        let own = files::unreadable_finding_of(&path, "npm run doctor", files::current_uid())
            .ok_or("own")?;
        assert_eq!(
            own.message,
            "config.env is here, but its mode, 000, lets nobody read it."
        );
        let theirs =
            files::unreadable_finding_of(&path, "npm run doctor", other).ok_or("theirs")?;
        assert!(theirs.fix.starts_with("Run npm run doctor as "));
        let nobody = files::unreadable_finding_of(&path, "npm run doctor", None).ok_or("nobody")?;
        assert!(
            nobody.message.contains("but you cannot read it")
                && nobody.fix.ends_with("sudo chown $(id -un) config.env")
        );
        assert!(files::write_file_atomically(&path, "x", 0o600).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o500))?;
        let refused = files::write_file_atomically(&path, "x", 0o600);
        let made = files::make_private(&path, files::current_uid());
        fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o700))?;
        assert!(refused.is_err());
        assert!(made.is_some_and(|made| made.changed));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400))?;
        let now = chrono::Utc::now();
        assert!(files::rewrite_config(&path, "x", now).is_err());
        assert_eq!(fs::read_dir(folder.path())?.count(), 1);
    }
    assert_eq!(files::mode_text(0o100_644), "644");
    Ok(())
}

#[test]
fn files_say_why_config_env_was_not_written() {
    use std::io::{Error, ErrorKind};
    let full = Error::from(ErrorKind::StorageFull);
    assert_eq!(
        files::not_written_reason_of(&full),
        "the disk it is on is full (ENOSPC)"
    );
    assert_eq!(
        files::not_written_fix_of(&full, "x"),
        "Free up space on that disk, then run x again."
    );
    let quota = Error::from(ErrorKind::QuotaExceeded);
    assert!(files::not_written_reason_of(&quota).ends_with("(EDQUOT)"));
    let denied = Error::from(ErrorKind::PermissionDenied);
    assert!(files::not_written_reason_of(&denied).ends_with("(EACCES)"));
    assert!(files::not_written_fix_of(&denied, "x").contains("as the user that owns"));
    let read_only = Error::from(ErrorKind::ReadOnlyFilesystem);
    assert!(files::not_written_reason_of(&read_only).ends_with("(EROFS)"));
    let other = Error::other("odd");
    assert_eq!(files::not_written_reason_of(&other), "odd");
    assert_eq!(
        files::not_written_fix_of(&other, "x"),
        "Make config.env writable, then run x again."
    );
}

#[test]
fn secrets_replace_placeholders_as_npm_start_does() {
    let p = placeholder();
    let contents = format!("ONEUPTIME_SECRET={p}\r\nREGISTER_PROBE_KEY=secret\nGLOBAL_RUNNER_KEY=kept\nCLICKHOUSE_HOST=clickhouse\nCLICKHOUSE_PASSWORD={p}\nVALKEY_HOST=elsewhere\nVALKEY_PASSWORD={p}\nLETS_ENCRYPT_ACCOUNT_KEY={p}\nREGISTER_PROBE_KEY=secret\n# ONEUPTIME_SECRET={p}\nOTHER={p}\n");
    let mut counter = 0;
    let mut make = || {
        counter += 1;
        format!("v{counter}")
    };
    let replaced = secrets::replace_placeholder_secrets(&contents, &mut make);
    assert_eq!(replaced.contents, format!("ONEUPTIME_SECRET=v1\r\nREGISTER_PROBE_KEY=v2\nGLOBAL_RUNNER_KEY=kept\nCLICKHOUSE_HOST=clickhouse\nCLICKHOUSE_PASSWORD=v3\nVALKEY_HOST=elsewhere\nVALKEY_PASSWORD={p}\nLETS_ENCRYPT_ACCOUNT_KEY=\nREGISTER_PROBE_KEY=v2\n# ONEUPTIME_SECRET={p}\nOTHER={p}\n"));
    assert_eq!(
        replaced.replaced,
        [
            "ONEUPTIME_SECRET",
            "REGISTER_PROBE_KEY",
            "CLICKHOUSE_PASSWORD"
        ]
    );
    assert_eq!(replaced.cleared, ["LETS_ENCRYPT_ACCOUNT_KEY"]);
    assert_eq!(replaced.left_for_operator.len(), 1);
    assert!(
        secrets::describe_external_datastore_password(&replaced.left_for_operator[0])
            .contains("VALKEY_PASSWORD in config.env is still")
    );
    let from_file = secrets::replace_placeholder_secrets(&format!("LETS_ENCRYPT_ACCOUNT_KEY={p}\nLETS_ENCRYPT_ACCOUNT_KEY_FILE=/k\nLETS_ENCRYPT_ACCOUNT_KEY=own\n"), &mut make);
    assert!(from_file.cleared.is_empty());
    let shared = secrets::replace_placeholder_secrets(
        &format!("REDIS_HOST=redis\nVALKEY_PASSWORD={p}\nREDIS_PASSWORD={p}\n"),
        &mut make,
    );
    assert_eq!(
        shared.contents,
        "REDIS_HOST=redis\nVALKEY_PASSWORD=v4\nREDIS_PASSWORD=v4\n"
    );
    let secret = secrets::generate_secret();
    assert!(
        secret.len() == 64
            && secret
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
}

#[test]
fn secrets_are_described_as_npm_start_describes_them() {
    let one = secrets::describe_replaced_secrets(&["ONEUPTIME_SECRET".to_string()]);
    assert_eq!(one, "  \u{2713} Gave ONEUPTIME_SECRET its own random value in config.env, in place of the public placeholders from config.example.env.");
    let both = secrets::describe_replaced_secrets(&[
        "CLICKHOUSE_PASSWORD".to_string(),
        "VALKEY_PASSWORD".to_string(),
        "REDIS_PASSWORD".to_string(),
    ]);
    assert!(both.ends_with("The bundled ClickHouse and Valkey take their new passwords as this start recreates them; anything else that signs in to them needs the new value from config.env."));
    let single = secrets::describe_replaced_secrets(&["VALKEY_PASSWORD".to_string()]);
    assert!(single.contains("The bundled Valkey takes its new password as this start recreates it; anything else that signs in to it"));
    assert!(secrets::describe_cleared_acme_key().contains("Cleared LETS_ENCRYPT_ACCOUNT_KEY"));
    assert!(secrets::describe_made_vapid_keys().contains("VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY"));
    assert!(secrets::describe_no_vapid_keys("why").contains("key pair: why."));
    assert!(secrets::describe_unchanged_config("read", "why").contains("could not be read (why)"));
    assert!(secrets::describe_uncleared_acme_key("why").contains("could not be written (why)"));
}

#[test]
fn vapid_keys_are_a_p256_pair_in_base64url() -> TestResult {
    use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let (public, private) = secrets::generate_vapid_keys()?;
    let public_bytes = URL_SAFE_NO_PAD.decode(&public)?;
    let private_bytes = URL_SAFE_NO_PAD.decode(&private)?;
    assert_eq!(
        (public_bytes.len(), public_bytes[0], private_bytes.len()),
        (65, 4, 32)
    );
    EcdsaKeyPair::from_private_key_and_public_key(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &private_bytes,
        &public_bytes,
    )
    .map_err(|_| "not a pair")?;
    assert!(secrets::vapid_keys_of(b"not pkcs8").is_err());
    let mut make = || Ok(("PUB".to_string(), "PRIV".to_string()));
    let added = secrets::add_vapid_keys("VAPID_PUBLIC_KEY=\r\nVAPID_PRIVATE_KEY=\nX=1", &mut make)?;
    assert_eq!(
        added.as_deref(),
        Some("VAPID_PUBLIC_KEY=PUB\r\nVAPID_PRIVATE_KEY=PRIV\nX=1")
    );
    assert_eq!(
        secrets::add_vapid_keys("VAPID_PUBLIC_KEY=\n", &mut make)?,
        None
    );
    assert_eq!(
        secrets::add_vapid_keys(
            "VAPID_PUBLIC_KEY=\nVAPID_PRIVATE_KEY=\nVAPID_PRIVATE_KEY_FILE=/k\n",
            &mut make
        )?,
        None
    );
    let mut failing = || Err("no randomness".to_string());
    assert_eq!(
        secrets::add_vapid_keys("VAPID_PUBLIC_KEY=\nVAPID_PRIVATE_KEY=\n", &mut failing),
        Err("no randomness".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn requests_say_errors_by_their_node_code() -> TestResult {
    use axum::routing::{get, post};
    let router = axum::Router::new()
        .route(
            "/json",
            get(|| async { axum::Json(serde_json::json!({"a": 1})) }),
        )
        .route(
            "/text",
            post(|body: String| async move { format!("got {body}") }),
        )
        .route(
            "/moved",
            get(|| async { axum::response::Redirect::temporary("/json") }),
        );
    let address = serve(router).await?;
    let mut request = Request {
        method: reqwest::Method::GET,
        url: format!("http://{address}/json"),
        host: "localhost".to_string(),
        headers: vec![("x-test".to_string(), "1".to_string())],
        body: None,
        limit: 4,
        timeout: std::time::Duration::from_secs(5),
        ca: None,
    };
    let answer = ask(&request).await?;
    assert_eq!((answer.status, answer.body.as_str()), (200, "{\"a\""));
    request.url = format!("http://{address}/moved");
    assert_eq!(ask(&request).await?.status, 307);
    request.method = reqwest::Method::POST;
    request.limit = 1024;
    request.url = format!("http://{address}/text");
    request.body = Some(serde_json::json!({"b": 2}));
    assert_eq!(ask(&request).await?.body, "got {\"b\":2}");
    request.body = None;
    assert_eq!(ask(&request).await?.body, "got ");
    request.headers = vec![("bad header".to_string(), "x".to_string())];
    assert_eq!(ask(&request).await, Err("EINVAL".to_string()));
    request.headers = vec![("x".to_string(), "bad\nvalue".to_string())];
    assert_eq!(ask(&request).await, Err("EINVAL".to_string()));
    request.headers.clear();
    request.url = format!("http://127.0.0.1:{}/", closed_port().await?);
    assert_eq!(ask(&request).await, Err("ECONNREFUSED".to_string()));
    request.url = "http://no-such-host.invalid/".to_string();
    assert_eq!(ask(&request).await, Err("ENOTFOUND".to_string()));
    request.url = "not a url".to_string();
    assert_eq!(ask(&request).await, Err("ERROR".to_string()));
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    request.url = format!("http://{}/", silent.local_addr()?);
    request.timeout = std::time::Duration::from_millis(200);
    assert_eq!(ask(&request).await, Err("ETIMEDOUT".to_string()));
    drop(silent);
    let closing = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    request.url = format!("http://{}/", closing.local_addr()?);
    request.timeout = std::time::Duration::from_secs(5);
    tokio::spawn(async move {
        if let Ok((stream, _)) = closing.accept().await {
            drop(stream);
        }
    });
    let closed = ask(&request).await;
    assert_eq!(closed, Err("ECONNRESET".to_string()));
    assert_eq!(io_code_of(ErrorKind::ConnectionReset), "ECONNRESET");
    assert_eq!(io_code_of(ErrorKind::HostUnreachable), "EHOSTUNREACH");
    assert_eq!(io_code_of(ErrorKind::NetworkUnreachable), "ENETUNREACH");
    assert_eq!(io_code_of(ErrorKind::TimedOut), "ETIMEDOUT");
    assert_eq!(io_code_of(ErrorKind::Other), "ERROR");
    let built = reqwest::Client::new().get("http://[").build();
    if let Err(error) = built {
        assert_eq!(code_of(&error), "ERROR");
    }
    Ok(())
}

#[test]
fn console_lines_are_made_with_the_marks() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut input = std::io::Cursor::new(Vec::new());
    let mut console = Console::new(&mut out, &mut err, &mut input);
    console.say(&line(ou_ops::console::OK, "fine"));
    assert_eq!(String::from_utf8_lossy(&out), "  \u{2713} fine\n");
}
