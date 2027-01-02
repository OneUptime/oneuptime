//! The ingress's TLS certificates, from the app (#12140), as
//! `CertificateFetch.test.js` checked them: against a stand-in for the app's
//! route, in a folder of their own, with small scripts in place of nginx and
//! of the script that renders its configuration.

use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_ingress::from_app::{read_key, AppSettings, Copied, CopyError, Set, MAXIMUM_LINE_LENGTH};
use ou_ingress::status::Readiness;
use ou_ingress::{
    custom_domains_every, Env, LogLevel, MemoryLog, FALL_BACK_EXIT_STATUS, FIRST_COPY_GRACE,
    FIRST_COPY_RETRY, PRIMARY_HOST_EVERY,
};
use ou_runtime::testing::port_of_its_own;
use serde_json::json;

use crate::support::{
    certificate_of, certificates_answer, encoded_key, end_line, env_of, failed, head, inode_of,
    json_answer, key, key_of, line_of, mode_of, response, status_of, unchanged_answer,
    until_stopped, with, App, FakeClock, Ingress, Made, Part, TestResult, BOUND, NDJSON,
};

const QUARTER_HOUR: Duration = Duration::from_secs(15 * 60);

/// The ingress's environment, with your own certificate for HOST in
/// `certificate` and `key`.
fn own_certificate(app: &App, certificate: &std::path::Path, key: &std::path::Path) -> Env {
    with(
        app.env(),
        &[
            ("SSL_CERTIFICATE_FILE", &certificate.display().to_string()),
            ("SSL_CERTIFICATE_KEY_FILE", &key.display().to_string()),
            ("HOST", "oneuptime.acme.com"),
        ],
    )
}

#[tokio::test]
async fn copies_the_custom_domains_certificates_where_nginx_serves_them_a_key_readable_by_its_owner_alone_asking_the_app_with_the_key_in_its_header(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    app.answer_with(certificates_answer(
        &[line_of("status.acme.com", 1), line_of("dash.acme.com", 1)],
        "etag-1",
    ));
    let from_app = ingress.copies_from_app(app.env());
    let copied = from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(
        copied,
        Copied {
            certificates: 2,
            files_written: 4,
            write_failures: 0,
            unchanged: false,
        }
    );
    for domain in ["status.acme.com", "dash.acme.com"] {
        let certificate = ingress.file(&["StatusPageCerts", &format!("{domain}.crt")]);
        let key = ingress.file(&["StatusPageCerts", &format!("{domain}.key")]);
        assert_eq!(
            std::fs::read_to_string(&certificate)?,
            certificate_of(domain, 1)
        );
        assert_eq!(std::fs::read_to_string(&key)?, key_of(domain, 1));
        assert_eq!(mode_of(&certificate)?, 0o644);
        assert_eq!(mode_of(&key)?, 0o600);
    }
    // Nothing but the four files: no temporary file left behind.
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "dash.acme.com.crt",
            "dash.acme.com.key",
            "status.acme.com.crt",
            "status.acme.com.key"
        ]
    );
    let requests = app.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/api/ingress/certificates");
    assert_eq!(
        requests[0].header(CLUSTER_KEY_HEADER),
        Some(encoded_key().as_str())
    );
    assert!(requests[0]
        .header("content-type")
        .is_some_and(|value| value.starts_with("application/json")));
    assert_eq!(
        requests[0].json(),
        json!({"set": "custom-domains", "etag": ""})
    );
    Ok(())
}

#[tokio::test]
async fn asks_with_the_sets_last_etag_and_writes_nothing_when_the_app_answers_that_nothing_changed(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(app.env());
    app.answer_with(certificates_answer(
        &[line_of("status.acme.com", 1)],
        "etag-1",
    ));
    from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    let key = ingress.file(&["StatusPageCerts", "status.acme.com.key"]);
    let before = std::fs::metadata(&key)?;
    app.answer_with(unchanged_answer("etag-1"));
    let copied = from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(
        app.requests()[1].json(),
        json!({"set": "custom-domains", "etag": "etag-1"})
    );
    assert_eq!(
        copied,
        Copied {
            certificates: 0,
            files_written: 0,
            write_failures: 0,
            unchanged: true,
        }
    );
    let after = std::fs::metadata(&key)?;
    assert_eq!(after.ino(), before.ino());
    assert_eq!(after.modified()?, before.modified()?);
    Ok(())
}

#[tokio::test]
async fn writes_only_the_files_whose_bytes_changed_each_whole_a_new_file_renamed_over_the_old(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(app.env());
    app.answer_with(certificates_answer(
        &[line_of("a.acme.com", 1), line_of("b.acme.com", 1)],
        "etag-1",
    ));
    from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    let inodes = |domain: &str| -> std::io::Result<Vec<u64>> {
        ["crt", "key"]
            .iter()
            .map(|extension| {
                inode_of(&ingress.file(&["StatusPageCerts", &format!("{domain}.{extension}")]))
            })
            .collect()
    };
    let a_before = inodes("a.acme.com")?;
    let b_before = inodes("b.acme.com")?;
    // b's certificate renewed: its key and a's files are the same bytes.
    app.answer_with(certificates_answer(
        &[
            line_of("a.acme.com", 1),
            format!(
                "{}\n",
                json!({
                    "domain": "b.acme.com",
                    "certificate": certificate_of("b.acme.com", 2),
                    "key": key_of("b.acme.com", 1),
                })
            ),
        ],
        "etag-2",
    ));
    let copied = from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(copied.files_written, 1);
    assert_eq!(inodes("a.acme.com")?, a_before);
    let b_after = inodes("b.acme.com")?;
    assert_ne!(b_after[0], b_before[0]);
    assert_eq!(b_after[1], b_before[1]);
    assert_eq!(
        std::fs::read_to_string(ingress.file(&["StatusPageCerts", "b.acme.com.crt"]))?,
        certificate_of("b.acme.com", 2)
    );
    Ok(())
}

#[tokio::test]
async fn an_answer_that_ends_before_its_last_line_counts_for_nothing_the_sets_etag_is_kept(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(app.env());
    app.answer_with(certificates_answer(&[line_of("a.acme.com", 1)], "etag-1"));
    from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    // The app's read failed after its first line: the connection ends.
    let line = line_of("a.acme.com", 2);
    app.answer_with(vec![
        Part::Bytes(
            format!(
                "{}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{line}\r\n",
                head(200, &[("Content-Type", NDJSON)]),
                line.len()
            )
            .into_bytes(),
        ),
        Part::Pause(Duration::from_millis(20)),
    ]);
    assert_eq!(
        from_app.copy_set(Set::CustomDomains).await,
        Err(CopyError::Failed("terminated".to_string()))
    );
    // Or it ends cleanly, without the last line.
    app.answer_with(response(
        200,
        &[("Content-Type", NDJSON)],
        &line_of("a.acme.com", 3),
    ));
    assert_eq!(
        from_app.copy_set(Set::CustomDomains).await,
        Err(CopyError::Failed(
            "the app's answer ended before its last line".to_string()
        ))
    );
    // The set's ETag is the one before.
    app.answer_with(unchanged_answer("etag-1"));
    from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(
        app.requests().last().map(crate::support::Request::json),
        Some(json!({"set": "custom-domains", "etag": "etag-1"}))
    );
    Ok(())
}

#[tokio::test]
async fn writes_no_file_for_a_domain_that_cannot_name_one_and_still_writes_the_others() -> TestResult
{
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let long = format!("{}.com", "a".repeat(250));
    let unnamable = [
        "../escape.acme.com",
        "a/b.acme.com",
        ".hidden",
        "Upper.Acme.com",
        "",
        long.as_str(),
    ];
    let mut lines: Vec<String> = unnamable.iter().map(|domain| line_of(domain, 1)).collect();
    lines.push(format!(
        "{}\n",
        json!({"domain": "nokey.acme.com", "certificate": certificate_of("nokey.acme.com", 1)})
    ));
    lines.push(line_of("good.acme.com", 1));
    app.answer_with(certificates_answer(&lines, "etag-1"));
    let copied = ingress
        .copies_from_app(app.env())
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(copied.files_written, 2);
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        ["good.acme.com.crt", "good.acme.com.key"]
    );
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(errors.len(), unnamable.len() + 1);
    assert_eq!(
        errors[0],
        "Not writing a certificate the app sent for \"../escape.acme.com\": its domain cannot name a file, or its certificate or key is missing."
    );
    assert_eq!(
        errors[5],
        format!(
            "Not writing a certificate the app sent for \"{}\": its domain cannot name a file, or its certificate or key is missing.",
            "a".repeat(80)
        )
    );
    assert!(!ingress
        .directory
        .path()
        .join("escape.acme.com.crt")
        .exists());
    Ok(())
}

#[tokio::test]
async fn the_primary_hosts_certificate_is_written_to_server_certs_nginx_configured_for_it_and_reloaded_and_reloaded_again_only_when_it_changes(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(with(app.env(), &[("PROVISION_SSL", "true")]));
    app.answer_with(certificates_answer(
        &[line_of("oneuptime.acme.com", 1)],
        "etag-1",
    ));
    from_app.copy_set(Set::PrimaryHost).await.map_err(failed)?;
    assert_eq!(
        std::fs::read_to_string(ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]))?,
        certificate_of("oneuptime.acme.com", 1)
    );
    assert_eq!(
        mode_of(&ingress.file(&["ServerCerts", "oneuptime.acme.com.key"]))?,
        0o600
    );
    assert_eq!(
        app.requests()[0].json(),
        json!({"set": "primary-host", "etag": ""})
    );
    let conf = ingress.conf();
    assert_eq!(
        ingress.calls(),
        [
            "envsubst oneuptime.acme.com".to_string(),
            format!("nginx -t -c {conf}"),
            format!("nginx -c {conf} -s reload"),
        ]
    );
    // Unchanged: nginx is left alone.
    app.answer_with(unchanged_answer("etag-1"));
    from_app.copy_set(Set::PrimaryHost).await.map_err(failed)?;
    assert_eq!(ingress.calls().len(), 3);
    // Renewed: checked and reloaded, its configuration already naming it.
    app.answer_with(certificates_answer(
        &[line_of("oneuptime.acme.com", 2)],
        "etag-2",
    ));
    from_app.copy_set(Set::PrimaryHost).await.map_err(failed)?;
    assert_eq!(
        ingress.calls()[3..],
        [
            format!("nginx -t -c {conf}"),
            format!("nginx -c {conf} -s reload")
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Info),
        [
            "Reloaded nginx for the certificate of oneuptime.acme.com.",
            "Reloaded nginx for the certificate of oneuptime.acme.com."
        ]
    );
    Ok(())
}

#[tokio::test]
async fn nginx_runs_with_this_processs_own_stdout_and_stderr_so_it_can_open_the_error_log_nginx_conf_names(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    app.answer_with(certificates_answer(
        &[line_of("oneuptime.acme.com", 1)],
        "etag-1",
    ));
    ingress
        .copies_from_app(with(app.env(), &[("PROVISION_SSL", "true")]))
        .copy_set(Set::PrimaryHost)
        .await
        .map_err(failed)?;
    // The nginx image links /var/log/nginx/error.log to /dev/stderr, and nginx
    // cannot open that on a pipe of the sidecar's: under run.sh, this process's
    // own are the container's.
    let own = format!(
        "{} {}",
        std::fs::read_link("/proc/self/fd/1")?.display(),
        std::fs::read_link("/proc/self/fd/2")?.display()
    );
    assert_eq!(ingress.nginx_stdio(), [own.clone(), own]);
    assert!(ingress.said(LogLevel::Error).is_empty());
    Ok(())
}

#[tokio::test]
async fn an_nginx_that_fails_its_check_is_not_reloaded_said_so_and_checked_again_at_each_copy_until_it_passes(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(with(app.env(), &[("PROVISION_SSL", "true")]));
    let conf = ingress.conf();
    ingress.break_nginx(true)?;
    app.answer_with(certificates_answer(
        &[line_of("oneuptime.acme.com", 1)],
        "etag-1",
    ));
    from_app.copy_set(Set::PrimaryHost).await.map_err(failed)?;
    assert_eq!(
        ingress.calls(),
        [
            "envsubst oneuptime.acme.com".to_string(),
            format!("nginx -t -c {conf}")
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Error),
        [format!(
            "Could not configure nginx for the certificate of oneuptime.acme.com: nginx -t -c {conf} failed: it exited with status 1, and said why above. Trying again at the next copy."
        )]
    );
    // Still failing: checked again, the certificate unchanged.
    app.answer_with(unchanged_answer("etag-1"));
    from_app.copy_set(Set::PrimaryHost).await.map_err(failed)?;
    assert_eq!(ingress.calls()[2..], [format!("nginx -t -c {conf}")]);
    assert_eq!(ingress.said(LogLevel::Error).len(), 2);
    // Passing: checked and reloaded once, and then left alone.
    ingress.break_nginx(false)?;
    from_app.copy_set(Set::PrimaryHost).await.map_err(failed)?;
    from_app.copy_set(Set::PrimaryHost).await.map_err(failed)?;
    assert_eq!(
        ingress.calls()[3..],
        [
            format!("nginx -t -c {conf}"),
            format!("nginx -c {conf} -s reload")
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Info),
        ["Reloaded nginx for the certificate of oneuptime.acme.com."]
    );
    assert_eq!(ingress.said(LogLevel::Error).len(), 2);
    Ok(())
}

#[tokio::test]
async fn provision_ssl_not_true_the_primary_hosts_set_is_not_asked_for_and_counts_as_copied(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(app.env());
    from_app
        .keep_copying(Set::PrimaryHost)
        .await
        .map_err(failed)?;
    assert!(app.requests().is_empty());
    assert_eq!(
        from_app.problem().await.as_deref(),
        Some("Not ready: copying the custom domains' certificates from the app to disk.")
    );
    Ok(())
}

#[tokio::test]
async fn a_first_copy_that_fails_is_tried_again_15_seconds_later_once_copied_the_set_is_copied_again_every_15_minutes(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::with_clock(FakeClock::stopping_after(5))?;
    let attempts = Arc::new(AtomicUsize::new(0));
    app.answer({
        let attempts = Arc::clone(&attempts);
        move |_| {
            if attempts.fetch_add(1, Ordering::SeqCst) < 2 {
                json_answer(503, &json!({"message": "Starting up"}))
            } else {
                certificates_answer(&[line_of("a.acme.com", 1)], "etag-1")
            }
        }
    });
    let from_app = ingress.copies_from_app(app.env());
    assert!(
        until_stopped(&ingress.clock, from_app.keep_copying(Set::CustomDomains))
            .await?
            .is_none()
    );
    assert_eq!(
        ingress.clock.sleeps(),
        [
            FIRST_COPY_RETRY,
            FIRST_COPY_RETRY,
            QUARTER_HOUR,
            QUARTER_HOUR,
            QUARTER_HOUR
        ]
    );
    assert_eq!(FIRST_COPY_RETRY, Duration::from_secs(15));
    assert_eq!(custom_domains_every(&Env::new()), QUARTER_HOUR);
    assert_eq!(PRIMARY_HOST_EVERY, Duration::from_secs(60));
    // Each failure, and the copy once: not every copy that changed nothing.
    assert_eq!(
        ingress.said(LogLevel::Error),
        [
            "Could not copy the custom domains' certificates from the app to disk: the app answered HTTP 503: Starting up. Trying again in 15 seconds.",
            "Could not copy the custom domains' certificates from the app to disk: the app answered HTTP 503: Starting up. Trying again in 15 seconds."
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Info),
        ["Copied the custom domains' certificates from the app: 1 certificate, 2 files written."]
    );
    Ok(())
}

#[tokio::test]
async fn a_copy_that_fails_after_the_first_is_tried_again_at_the_sets_interval() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::with_clock(FakeClock::stopping_after(2))?;
    let attempts = Arc::new(AtomicUsize::new(0));
    app.answer({
        let attempts = Arc::clone(&attempts);
        move |_| {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                certificates_answer(&[line_of("a.acme.com", 1)], "etag-1")
            } else {
                json_answer(503, &json!({"message": "Starting up"}))
            }
        }
    });
    let from_app = ingress.copies_from_app(app.env());
    until_stopped(&ingress.clock, from_app.keep_copying(Set::CustomDomains)).await?;
    assert_eq!(ingress.clock.sleeps(), [QUARTER_HOUR, QUARTER_HOUR]);
    assert_eq!(
        ingress.said(LogLevel::Error),
        ["Could not copy the custom domains' certificates from the app to disk: the app answered HTTP 503: Starting up. Trying again in 900 seconds."]
    );
    Ok(())
}

#[tokio::test]
async fn an_error_answer_says_why_whether_the_apps_check_or_its_error_handler_wrote_it(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(app.env());
    let cut_short = format!(
        "{}Content-Length: 100\r\nConnection: close\r\n\r\n{{\"message\"",
        head(503, &[("Content-Type", "application/json")])
    );
    for (answer, says) in [
        // Response.sendErrorResponse, as the cluster key's check answers.
        (
            json_answer(503, &json!({"message": "Starting up"})),
            "the app answered HTTP 503: Starting up",
        ),
        // StartServer's expressErrorHandler, for an error a route hands on.
        (
            json_answer(503, &json!({"error": "Could not read the certificates."})),
            "the app answered HTTP 503: Could not read the certificates.",
        ),
        (
            json_answer(503, &json!({"message": "", "error": ""})),
            "the app answered HTTP 503",
        ),
        (
            response(503, &[("Content-Type", "text/html")], "<html></html>"),
            "the app answered HTTP 503",
        ),
        (
            vec![Part::Bytes(cut_short.clone().into_bytes())],
            "the app answered HTTP 503",
        ),
    ] {
        app.answer_with(answer);
        assert_eq!(
            from_app.copy_set(Set::CustomDomains).await,
            Err(CopyError::Failed(says.to_string()))
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_that_is_not_the_certificates_says_why() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(app.env());
    let url = from_app.settings().certificates_url.clone();
    for (answer, error) in [
        (
            response(200, &[], ""),
            CopyError::Refused(format!(
                "the app at {url} answered with no content type, not with the ingress's certificates"
            )),
        ),
        (
            json_answer(400, &json!({})),
            CopyError::Refused(
                "the app refused this ingress's ONEUPTIME_SECRET (HTTP 400): the app and the ingress need the same one"
                    .to_string(),
            ),
        ),
        (
            response(
                200,
                &[("Content-Type", NDJSON)],
                &format!("{}{}", end_line("etag-1", false, 0), line_of("a.acme.com", 1)),
            ),
            CopyError::Failed("the app's answer goes on after its last line".to_string()),
        ),
        (
            response(
                200,
                &[("Content-Type", NDJSON)],
                &"x".repeat(MAXIMUM_LINE_LENGTH + 10),
            ),
            CopyError::Failed(format!(
                "a line of the app's answer is longer than {MAXIMUM_LINE_LENGTH} bytes"
            )),
        ),
    ] {
        app.answer_with(answer);
        assert_eq!(from_app.copy_set(Set::CustomDomains).await, Err(error));
    }
    app.answer_with(response(200, &[("Content-Type", NDJSON)], "not json\n"));
    assert!(matches!(
        from_app.copy_set(Set::CustomDomains).await,
        Err(CopyError::Failed(_))
    ));
    // Blank lines are skipped, and the last line needs no line break.
    app.answer_with(response(
        200,
        &[("Content-Type", NDJSON)],
        &format!(
            "\n{}\n  \n{}",
            line_of("a.acme.com", 1),
            end_line("etag-1", false, 1).trim_end()
        ),
    ));
    assert_eq!(
        from_app.copy_set(Set::CustomDomains).await,
        Ok(Copied {
            certificates: 1,
            files_written: 2,
            write_failures: 0,
            unchanged: false,
        })
    );
    Ok(())
}

#[tokio::test]
async fn an_app_that_cannot_be_reached_is_said_as_nodes_fetch_says_it() -> TestResult {
    let ingress = Ingress::new()?;
    let env = env_of(&[
        ("SERVER_APP_HOSTNAME", "127.0.0.1"),
        ("APP_PORT", &port_of_its_own()?.to_string()),
        ("ONEUPTIME_SECRET", &key()),
    ]);
    assert_eq!(
        ingress
            .copies_from_app(env)
            .copy_set(Set::CustomDomains)
            .await,
        Err(CopyError::Failed("fetch failed".to_string()))
    );
    Ok(())
}

#[tokio::test]
async fn refusals_are_asked_again_every_15_seconds_not_ready_meanwhile_and_the_database_sidecars_work_after_5_minutes(
) -> TestResult {
    for (name, answer, says) in [
        (
            "an app without the route, being older than the ingress",
            json_answer(
                404,
                &json!({"message": "Page not found - /api/ingress/certificates"}),
            ),
            "has no route for the ingress's certificates",
        ),
        (
            "an app that refuses the key",
            json_answer(400, &json!({"message": "Invalid cluster key provided"})),
            "refused this ingress's ONEUPTIME_SECRET (Invalid cluster key provided)",
        ),
        (
            "a server that answers with something else",
            response(200, &[("Content-Type", "text/html")], "<html></html>"),
            "answered with text/html, not with the ingress's certificates",
        ),
    ] {
        let app = App::start().await?;
        let ingress = Ingress::new()?;
        app.answer_with(answer);
        let from_app = ingress.copies_from_app(app.env());
        let copied = tokio::time::timeout(BOUND, from_app.keep_copying(Set::CustomDomains)).await?;
        let Err(CopyError::FallBack(message)) = copied else {
            return Err(format!("{name}: {copied:?}").into());
        };
        assert!(message.contains(says), "{name}: {message}");
        assert!(
            message.ends_with(", and still did 5 minutes after the first copy began"),
            "{name}: {message}"
        );
        // At 0, 15, ..., 300 seconds.
        assert_eq!(app.requests().len(), 21, "{name}");
        assert!(ingress
            .clock
            .sleeps()
            .iter()
            .all(|sleep| *sleep == FIRST_COPY_RETRY));
        // Past the grace, still not ready: the database sidecar takes over.
        let problem = from_app.problem().await.unwrap_or_default();
        assert!(
            problem.starts_with("Not ready: ") && problem.contains(says),
            "{name}: {problem}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn once_the_app_has_answered_a_refusal_is_retried_as_any_failure_and_the_ingress_never_falls_back(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::with_clock(FakeClock::stopping_after(40))?;
    let attempts = Arc::new(AtomicUsize::new(0));
    app.answer({
        let attempts = Arc::clone(&attempts);
        move |_| {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                certificates_answer(&[line_of("a.acme.com", 1)], "etag-1")
            } else {
                json_answer(404, &json!({"message": "Page not found"}))
            }
        }
    });
    let from_app = ingress.copies_from_app(app.env());
    assert!(
        until_stopped(&ingress.clock, from_app.keep_copying(Set::CustomDomains))
            .await?
            .is_none()
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 40);
    assert_eq!(from_app.problem().await, None);
    Ok(())
}

#[tokio::test]
async fn ready_once_nginx_runs_and_each_set_has_been_copied_live_throughout() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::with_clock(FakeClock::stopping_after(1))?;
    let from_app = Arc::new(ingress.copies_from_app(app.env()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let (close, closed) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(ou_ingress::status::serve(
        listener,
        Arc::clone(&from_app) as Arc<dyn Readiness>,
        async {
            let _ = closed.await;
        },
    ));
    let ok = Some((200, json!({"status": "ok"})));
    assert_eq!(status_of(port, "/status/live").await, ok);
    assert_eq!(status_of(port, "/status").await, ok);
    assert_eq!(
        status_of(port, "/status/ready").await,
        Some((
            503,
            json!({"message": "Not ready: copying the primary host's certificate and the custom domains' certificates from the app to disk."})
        ))
    );
    // PROVISION_SSL is not true: the primary host's set counts as copied.
    from_app
        .keep_copying(Set::PrimaryHost)
        .await
        .map_err(failed)?;
    assert_eq!(
        status_of(port, "/status/ready").await,
        Some((
            503,
            json!({"message": "Not ready: copying the custom domains' certificates from the app to disk."})
        ))
    );
    app.answer_with(certificates_answer(&[], "etag-1"));
    until_stopped(&ingress.clock, from_app.keep_copying(Set::CustomDomains)).await?;
    assert_eq!(status_of(port, "/status/ready").await, ok);
    assert_eq!(
        ingress.said(LogLevel::Info),
        [
            "Copied the custom domains' certificates from the app: 0 certificates, 0 files written.",
            "Every TLS certificate has been copied from the app to disk."
        ]
    );
    // nginx has stopped: not ready, and still live.
    std::fs::write(&ingress.paths.pid_file, "999999999\n")?;
    assert_eq!(
        status_of(port, "/status/ready").await,
        Some((
            503,
            json!({"message": "Nginx master process (PID 999999999) is not running."})
        ))
    );
    assert_eq!(status_of(port, "/status/live").await, ok);
    std::fs::write(&ingress.paths.pid_file, format!("{}\n", std::process::id()))?;
    let client = reqwest::Client::new();
    let posted = client
        .post(format!("http://127.0.0.1:{port}/status/ready"))
        .send()
        .await?;
    assert_eq!(posted.status().as_u16(), 405);
    assert_eq!(
        posted.json::<serde_json::Value>().await?,
        json!({"message": "Method not allowed"})
    );
    assert_eq!(
        status_of(port, "/elsewhere").await,
        Some((404, json!({"message": "Not found"})))
    );
    let headed = client
        .head(format!("http://127.0.0.1:{port}/status/ready"))
        .send()
        .await?;
    assert_eq!(headed.status().as_u16(), 200);
    let _ = close.send(());
    tokio::time::timeout(BOUND, server).await???;
    Ok(())
}

#[tokio::test]
async fn ready_5_minutes_after_the_first_copy_began_without_a_set_that_could_not_be_copied_and_said_once(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::with_clock(FakeClock::stopping_after(1))?;
    app.answer_with(json_answer(503, &json!({"message": "Starting up"})));
    let from_app = ingress.copies_from_app(app.env());
    from_app
        .keep_copying(Set::PrimaryHost)
        .await
        .map_err(failed)?;
    until_stopped(&ingress.clock, from_app.keep_copying(Set::CustomDomains)).await?;
    assert_eq!(
        from_app.problem().await.as_deref(),
        Some("Not ready: copying the custom domains' certificates from the app to disk.")
    );
    ingress.clock.advance(FIRST_COPY_GRACE);
    assert_eq!(from_app.problem().await, None);
    assert_eq!(from_app.problem().await, None);
    assert_eq!(
        ingress
            .said(LogLevel::Error)
            .iter()
            .filter(|line| line.starts_with("Ready without"))
            .collect::<Vec<_>>(),
        ["Ready without the custom domains' certificates: they could not be copied from the app in 5 minutes. Until they are, TLS fails for the domains whose certificates are not on disk. The copies keep trying."]
    );
    assert_eq!(FIRST_COPY_GRACE, Duration::from_secs(5 * 60));
    Ok(())
}

#[tokio::test]
async fn both_sets_are_copied_for_as_long_as_it_runs_and_every_certificate_copied_is_said_once(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    app.answer(|request| {
        if request.json()["set"] == "primary-host" {
            certificates_answer(&[line_of("oneuptime.acme.com", 1)], "etag-1")
        } else {
            certificates_answer(&[line_of("a.acme.com", 1)], "etag-2")
        }
    });
    let from_app = ingress.copies_from_app(with(app.env(), &[("PROVISION_SSL", "true")]));
    let every = "Every TLS certificate has been copied from the app to disk.";
    let said_every = || {
        ingress
            .said(LogLevel::Info)
            .iter()
            .filter(|line| *line == every)
            .count()
    };
    // Each set's copies go on, on a clock that moves at each wait, until
    // both have been copied.
    let copying = tokio::time::timeout(BOUND, async {
        tokio::select! {
            error = from_app.keep_copying_all() => Err(error),
            () = async {
                while said_every() == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => Ok(()),
        }
    })
    .await?;
    assert_eq!(copying, Ok(()));
    assert_eq!(said_every(), 1);
    let infos = ingress.said(LogLevel::Info);
    assert!(infos.contains(
        &"Copied the primary host's certificate from the app: 1 certificate, 2 files written."
            .to_string()
    ));
    assert_eq!(from_app.problem().await, None);
    Ok(())
}

#[tokio::test]
async fn copying_both_sets_ends_when_the_app_cannot_be_asked() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    app.answer_with(json_answer(404, &json!({"message": "Page not found"})));
    let from_app = ingress.copies_from_app(app.env());
    let error = tokio::time::timeout(BOUND, from_app.keep_copying_all()).await?;
    assert!(
        matches!(&error, CopyError::FallBack(message) if message.contains("has no route")),
        "{error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn exits_with_the_fall_back_status_at_once_asking_the_app_nothing_when_oneuptime_secret_is_unset_or_shipped(
) -> TestResult {
    for shipped in [
        None,
        Some(""),
        Some("  "),
        Some("secret"),
        Some("please-change-this-to-random-value"),
    ] {
        let app = App::start().await?;
        app.answer_with(unchanged_answer("etag-1"));
        let ingress = Ingress::new()?;
        let mut env = env_of(&[
            ("SERVER_APP_HOSTNAME", "127.0.0.1"),
            ("APP_PORT", &app.port.to_string()),
        ]);
        if let Some(shipped) = shipped {
            env.insert("ONEUPTIME_SECRET".to_string(), shipped.to_string());
        }
        let status = tokio::time::timeout(BOUND, ingress.copies_from_app(env).run()).await?;
        assert_eq!(status, FALL_BACK_EXIT_STATUS, "{shipped:?}");
        assert_eq!(FALL_BACK_EXIT_STATUS, 78);
        assert_eq!(
            ingress.said(LogLevel::Error),
            ["Cannot ask the app for the certificates: ONEUPTIME_SECRET is unset or still a value this repository ships, which the app refuses from every caller. The ingress copies them from the database instead."],
            "{shipped:?}"
        );
        assert_eq!(
            ingress.said(LogLevel::Info),
            [format!(
                "Copying the TLS certificates from the app at http://127.0.0.1:{}/api/ingress/certificates.",
                app.port
            )]
        );
        assert!(app.requests().is_empty(), "{shipped:?}");
    }
    Ok(())
}

#[tokio::test]
async fn once_copies_each_set_once_and_exits_0_or_78_when_the_app_has_no_route_for_them(
) -> TestResult {
    let app = App::start().await?;
    app.answer_with(certificates_answer(&[], "etag-1"));
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(app.env());
    assert_eq!(from_app.run_once().await, 0);
    assert_eq!(
        ingress.said(LogLevel::Info),
        [
            "Not copying the primary host's certificate: PROVISION_SSL is not true.",
            "Copied the custom domains' certificates from the app: 0 certificates, 0 files written."
        ]
    );
    assert_eq!(app.requests().len(), 1);
    assert_eq!(
        app.requests()[0].header(CLUSTER_KEY_HEADER),
        Some(encoded_key().as_str())
    );
    app.answer_with(json_answer(404, &json!({"message": "Page not found"})));
    assert_eq!(from_app.run_once().await, 78);
    assert_eq!(
        ingress.said(LogLevel::Error),
        [format!(
            "Cannot ask the app for the certificates: the app at {} has no route for the ingress's certificates: it is older than this ingress.",
            from_app.settings().certificates_url
        )]
    );
    Ok(())
}

#[tokio::test]
async fn once_says_a_set_it_could_not_copy_and_exits_1() -> TestResult {
    let app = App::start().await?;
    app.answer(|request| {
        if request.json()["set"] == "primary-host" {
            certificates_answer(&[line_of("oneuptime.acme.com", 1)], "etag-1")
        } else {
            json_answer(503, &json!({"message": "Starting up"}))
        }
    });
    let ingress = Ingress::new()?;
    let from_app = ingress.copies_from_app(with(app.env(), &[("PROVISION_SSL", "true")]));
    assert_eq!(from_app.run_once().await, 1);
    assert_eq!(app.sets_asked(), ["primary-host", "custom-domains"]);
    assert_eq!(
        ingress.said(LogLevel::Info),
        [
            "Reloaded nginx for the certificate of oneuptime.acme.com.",
            "Copied the primary host's certificate from the app: 1 certificate, 2 files written."
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Error),
        ["Could not copy the custom domains' certificates from the app: the app answered HTTP 503: Starting up."]
    );
    Ok(())
}

#[tokio::test]
async fn asks_with_the_key_in_the_file_oneuptime_secret_file_names_over_oneuptime_secret(
) -> TestResult {
    let app = App::start().await?;
    app.answer_with(certificates_answer(&[], "etag-1"));
    let directory = tempfile::Builder::new()
        .prefix("certificate-fetch-secret-")
        .tempdir()?;
    let file = directory.path().join("oneuptime_secret");
    std::fs::write(&file, format!("{}\n", key()))?;
    let ingress = Ingress::new()?;
    let env = with(
        app.env(),
        &[
            ("ONEUPTIME_SECRET", "please-change-this-to-random-value"),
            ("ONEUPTIME_SECRET_FILE", &file.display().to_string()),
        ],
    );
    assert_eq!(ingress.copies_from_app(env).run_once().await, 0);
    assert_eq!(app.requests().len(), 1);
    assert_eq!(
        app.requests()[0].header(CLUSTER_KEY_HEADER),
        Some(encoded_key().as_str())
    );
    Ok(())
}

#[tokio::test]
async fn a_file_oneuptime_secret_file_names_that_cannot_be_read_is_said_the_app_not_asked_and_the_database_sidecars_work(
) -> TestResult {
    let app = App::start().await?;
    app.answer_with(unchanged_answer("etag-1"));
    let missing = std::env::temp_dir().join("certificate-fetch-no-such-secret");
    let ingress = Ingress::new()?;
    let env = with(
        app.env(),
        &[("ONEUPTIME_SECRET_FILE", &missing.display().to_string())],
    );
    let status = tokio::time::timeout(BOUND, ingress.copies_from_app(env).run()).await?;
    assert_eq!(status, FALL_BACK_EXIT_STATUS);
    let missing = missing.display();
    assert_eq!(
        ingress.said(LogLevel::Error)[0],
        format!(
            "Cannot read ONEUPTIME_SECRET_FILE, {missing}: ENOENT: no such file or directory, open '{missing}'."
        )
    );
    assert!(app.requests().is_empty());
    Ok(())
}

#[test]
fn read_key_is_the_files_key_without_the_spaces_and_line_breaks_around_it() -> TestResult {
    let directory = tempfile::Builder::new()
        .prefix("certificate-fetch-secret-")
        .tempdir()?;
    let file = directory.path().join("oneuptime_secret");
    std::fs::write(&file, format!("  {}\n", key()))?;
    assert_eq!(
        read_key(&file.display().to_string(), &MemoryLog::new()),
        key()
    );
    Ok(())
}

#[tokio::test]
async fn an_oneuptime_secret_file_of_spaces_names_no_file_and_asks_with_oneuptime_secret(
) -> TestResult {
    let app = App::start().await?;
    app.answer_with(certificates_answer(&[], "etag-1"));
    let ingress = Ingress::new()?;
    let env = with(app.env(), &[("ONEUPTIME_SECRET_FILE", "  ")]);
    assert_eq!(ingress.copies_from_app(env).run_once().await, 0);
    assert_eq!(
        app.requests()[0].header(CLUSTER_KEY_HEADER),
        Some(encoded_key().as_str())
    );
    Ok(())
}

#[test]
fn in_development_the_custom_domains_are_copied_every_minute() {
    let log = MemoryLog::new();
    let settings = AppSettings::from_env(&env_of(&[("ENVIRONMENT", "development")]), &log);
    assert_eq!(
        settings.intervals,
        [Duration::from_secs(60), Duration::from_secs(60)]
    );
    assert_eq!(
        settings.certificates_url,
        "http://app:3002/api/ingress/certificates"
    );
    assert!(!settings.provision_ssl);
    assert!(!settings.own_certificate);
    assert!(format!("{settings:?}").contains("certificates_url"));
}

#[tokio::test]
async fn a_custom_domain_whose_files_cannot_be_written_keeps_no_other_off_disk() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let blocked = ingress.file(&["StatusPageCerts", "bad.acme.com.crt"]);
    std::fs::create_dir_all(&blocked)?;
    app.answer_with(certificates_answer(
        &[line_of("bad.acme.com", 1), line_of("good.acme.com", 1)],
        "etag-1",
    ));
    let copied = ingress
        .copies_from_app(app.env())
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(copied.files_written, 2);
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].starts_with(
            "Could not write the certificate of bad.acme.com: EISDIR: illegal operation on a directory, rename '"
        ) && errors[0].ends_with(&format!(" -> '{}'", blocked.display())),
        "{}",
        errors[0]
    );
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        ["bad.acme.com.crt", "good.acme.com.crt", "good.acme.com.key"]
    );
    Ok(())
}

/// A customer decides how long the certificate of their own domain is. One that is longer than any
/// certificate is left out, wherever it stands, and everybody else's is still copied.
#[tokio::test]
async fn a_custom_domain_whose_line_is_too_long_keeps_no_other_off_disk() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let long = |domain: &str, length: usize| {
        format!(
            "{}\n",
            json!({ "domain": domain, "certificate": "x".repeat(length), "key": "y" })
        )
    };
    app.answer_with(certificates_answer(
        &[
            long("long.acme.com", 2 * MAXIMUM_LINE_LENGTH),
            line_of("first.acme.com", 1),
            long("longer.acme.com", 5 * MAXIMUM_LINE_LENGTH),
            line_of("last.acme.com", 1),
        ],
        "etag-1",
    ));
    let from_app = ingress.copies_from_app(app.env());
    let copied = from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(
        copied,
        Copied {
            certificates: 4,
            files_written: 4,
            write_failures: 0,
            unchanged: false,
        }
    );
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "first.acme.com.crt",
            "first.acme.com.key",
            "last.acme.com.crt",
            "last.acme.com.key"
        ]
    );
    assert_eq!(ingress.said(LogLevel::Error).len(), 2);

    // The primary host has one line, so its copy fails, as before.
    app.answer_with(certificates_answer(
        &[long("oneuptime.acme.com", 2 * MAXIMUM_LINE_LENGTH)],
        "etag-1",
    ));
    assert!(matches!(
        from_app.copy_set(Set::PrimaryHost).await,
        Err(CopyError::Failed(_))
    ));
    Ok(())
}

#[tokio::test]
async fn the_primary_hosts_certificate_that_cannot_be_written_fails_its_copy() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    std::fs::create_dir_all(ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]))?;
    app.answer_with(certificates_answer(
        &[line_of("oneuptime.acme.com", 1)],
        "etag-1",
    ));
    let copied = ingress
        .copies_from_app(with(app.env(), &[("PROVISION_SSL", "true")]))
        .copy_set(Set::PrimaryHost)
        .await;
    assert!(
        matches!(&copied, Err(CopyError::Failed(message)) if message.starts_with("EISDIR")),
        "{copied:?}"
    );
    assert!(ingress.calls().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_certificates_folder_that_cannot_be_made_is_said_for_each_domain() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    std::fs::write(&ingress.paths.certificates_directory, "not a folder")?;
    app.answer_with(certificates_answer(&[line_of("a.acme.com", 1)], "etag-1"));
    ingress
        .copies_from_app(app.env())
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    let folder = ingress.file(&["StatusPageCerts"]);
    assert_eq!(
        ingress.said(LogLevel::Error),
        [format!(
            "Could not write the certificate of a.acme.com: ENOTDIR: not a directory, mkdir '{}'",
            folder.display()
        )]
    );
    Ok(())
}

#[tokio::test]
async fn your_own_certificate_for_host_is_copied_from_its_files_where_nginx_serves_host_nginx_is_configured_and_reloaded_and_the_app_is_never_asked(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.good)?;
    let from_app = ingress.copies_from_app(own_certificate(&app, &certificate, &key));
    assert!(from_app.settings().own_certificate);
    let conf = ingress.conf();
    assert_eq!(
        from_app.copy_own_certificate().await?,
        Copied {
            certificates: 1,
            files_written: 2,
            write_failures: 0,
            unchanged: false,
        }
    );
    let served = ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]);
    let served_key = ingress.file(&["ServerCerts", "oneuptime.acme.com.key"]);
    assert_eq!(std::fs::read_to_string(&served)?, made.good.certificate);
    assert_eq!(std::fs::read_to_string(&served_key)?, made.good.key);
    assert_eq!(mode_of(&served_key)?, 0o600);
    assert_eq!(
        ingress.calls(),
        [
            "envsubst oneuptime.acme.com".to_string(),
            format!("nginx -t -c {conf}"),
            format!("nginx -c {conf} -s reload"),
        ]
    );
    assert_eq!(
        ingress.said(LogLevel::Info),
        [
            format!(
                "HOST (oneuptime.acme.com) is served with the certificate in {}, issued by Acme Corp for oneuptime.acme.com; it expires on {}.",
                certificate.display(),
                made.expires_on
            ),
            "Reloaded nginx for the certificate of oneuptime.acme.com.".to_string(),
        ]
    );
    assert!(ingress.said(LogLevel::Error).is_empty());
    assert!(app.requests().is_empty());
    // Unchanged: nothing written, and nginx left alone.
    assert_eq!(
        from_app.copy_own_certificate().await?,
        Copied {
            certificates: 1,
            files_written: 0,
            write_failures: 0,
            unchanged: false,
        }
    );
    assert_eq!(ingress.calls().len(), 3);
    // Renewed over the same files: served within the minute, with a reload.
    made.write_pair("host", &made.other)?;
    assert_eq!(from_app.copy_own_certificate().await?.files_written, 2);
    assert_eq!(std::fs::read_to_string(&served_key)?, made.other.key);
    assert_eq!(
        ingress.calls()[3..],
        [
            format!("nginx -t -c {conf}"),
            format!("nginx -c {conf} -s reload")
        ]
    );
    assert!(app.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_pair_that_cannot_be_served_is_not_copied_and_is_said_once_until_what_is_wrong_changes(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.good)?;
    let from_app = ingress.copies_from_app(own_certificate(&app, &certificate, &key));
    from_app.copy_own_certificate().await?;
    let served = ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]);
    let calls_before = ingress.calls().len();
    // A renewed certificate with the old key.
    made.write("host.crt", &made.other.certificate)?;
    for _minute in 0..3 {
        assert_eq!(from_app.copy_own_certificate().await?, Copied::default());
    }
    let mismatch = format!(
        "Not serving your own certificate for HOST: The private key in {} is not the key of the certificate in {}, so nginx cannot serve them. Put the key the certificate was issued with in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key. Until it can be served, HOST keeps the certificate it has, and the files are read again every minute.",
        key.display(),
        certificate.display()
    );
    assert_eq!(
        ingress.said(LogLevel::Error),
        std::slice::from_ref(&mismatch)
    );
    assert_eq!(std::fs::read_to_string(&served)?, made.good.certificate);
    assert_eq!(ingress.calls().len(), calls_before);
    // Something else wrong: said again.
    std::fs::remove_file(&certificate)?;
    from_app.copy_own_certificate().await?;
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(errors.len(), 2);
    assert!(errors[1].contains(&format!(
        "SSL_CERTIFICATE_FILE names {}, which does not exist.",
        certificate.display()
    )));
    // Fixed: served, and the next problem is said again.
    made.write_pair("host", &made.other)?;
    assert_eq!(from_app.copy_own_certificate().await?.files_written, 2);
    assert_eq!(std::fs::read_to_string(&served)?, made.other.certificate);
    made.write("host.crt", &made.good.certificate)?;
    from_app.copy_own_certificate().await?;
    assert_eq!(ingress.said(LogLevel::Error).len(), 3);
    Ok(())
}

#[tokio::test]
async fn with_your_own_certificate_the_primary_hosts_set_is_read_every_minute_ready_from_the_first_read_and_the_app_is_never_asked_for_it(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::with_clock(FakeClock::stopping_after(3))?;
    let made = Made::new()?;
    let (_, key) = made.write_pair("host", &made.good)?;
    let from_app = ingress.copies_from_app(own_certificate(&app, &made.path("missing.crt"), &key));
    assert!(
        until_stopped(&ingress.clock, from_app.keep_copying(Set::PrimaryHost))
            .await?
            .is_none()
    );
    let minute = Duration::from_secs(60);
    assert_eq!(ingress.clock.sleeps(), [minute, minute, minute]);
    assert_eq!(
        from_app.problem().await.as_deref(),
        Some("Not ready: copying the custom domains' certificates from the app to disk.")
    );
    assert!(app.requests().is_empty());
    assert_eq!(ingress.said(LogLevel::Error).len(), 1);
    Ok(())
}

#[tokio::test]
async fn onces_copy_fails_while_your_own_certificate_cannot_be_served_and_passes_once_it_is(
) -> TestResult {
    let app = App::start().await?;
    app.answer_with(certificates_answer(&[], "etag-1"));
    let ingress = Ingress::new()?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.elsewhere)?;
    let from_app = ingress.copies_from_app(own_certificate(&app, &certificate, &key));
    assert_eq!(from_app.run_once().await, 1);
    made.write_pair("host", &made.good)?;
    assert_eq!(from_app.run_once().await, 0);
    // The custom domains' certificates are still the app's.
    assert_eq!(app.sets_asked(), ["custom-domains", "custom-domains"]);
    Ok(())
}

#[tokio::test]
async fn your_own_certificate_that_cannot_be_copied_to_disk_is_said_and_tried_again_in_a_minute(
) -> TestResult {
    let app = App::start().await?;
    app.answer_with(certificates_answer(&[], "etag-1"));
    let ingress = Ingress::with_clock(FakeClock::stopping_after(1))?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.good)?;
    std::fs::write(&ingress.paths.certificates_directory, "not a folder")?;
    let from_app = ingress.copies_from_app(own_certificate(&app, &certificate, &key));
    until_stopped(&ingress.clock, from_app.keep_copying(Set::PrimaryHost)).await?;
    let folder = ingress.file(&["ServerCerts"]);
    let cannot = format!("ENOTDIR: not a directory, mkdir '{}'", folder.display());
    assert_eq!(
        ingress.said(LogLevel::Error),
        [format!(
            "Could not copy your own certificate for HOST to disk: {cannot}. Trying again in a minute."
        )]
    );
    assert_eq!(from_app.run_once().await, 1);
    assert_eq!(
        ingress.said(LogLevel::Error)[1],
        format!("Could not copy your own certificate for HOST: {cannot}.")
    );
    Ok(())
}

#[tokio::test]
async fn your_own_certificate_whose_files_cannot_be_written_fails_its_copy() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.good)?;
    std::fs::create_dir_all(ingress.file(&["ServerCerts", "oneuptime.acme.com.crt"]))?;
    let copied = ingress
        .copies_from_app(own_certificate(&app, &certificate, &key))
        .copy_own_certificate()
        .await;
    assert!(
        copied
            .as_ref()
            .is_err_and(|error| error.starts_with("EISDIR")),
        "{copied:?}"
    );
    Ok(())
}

#[tokio::test]
async fn your_own_certificate_that_expires_soon_is_served_with_a_warning_and_its_fix() -> TestResult
{
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.soon)?;
    let from_app = ingress.copies_from_app(own_certificate(&app, &certificate, &key));
    assert_eq!(from_app.copy_own_certificate().await?.files_written, 2);
    let errors = ingress.said(LogLevel::Error);
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].starts_with(&format!(
            "The certificate in {} expires on ",
            certificate.display()
        )) && errors[0].ends_with(
            "days. Put the renewed certificate and its key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name: the ingress serves them within a minute or two, with no restart."
        ),
        "{}",
        errors[0]
    );
    assert!(ingress.said(LogLevel::Info)[0].starts_with("HOST (oneuptime.acme.com) is served"));
    Ok(())
}

#[tokio::test]
async fn an_nginx_that_fails_for_your_own_certificate_is_said_and_tried_again_in_a_minute(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    ingress.break_nginx(true)?;
    let made = Made::new()?;
    let (certificate, key) = made.write_pair("host", &made.good)?;
    ingress
        .copies_from_app(own_certificate(&app, &certificate, &key))
        .copy_own_certificate()
        .await?;
    assert_eq!(
        ingress.said(LogLevel::Error),
        [format!(
            "Could not configure nginx for your own certificate of oneuptime.acme.com: nginx -t -c {} failed: it exited with status 1, and said why above. Trying again in a minute.",
            ingress.conf()
        )]
    );
    Ok(())
}

#[tokio::test]
async fn without_your_own_certificate_nothing_is_copied_from_files() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    assert_eq!(
        ingress
            .copies_from_app(app.env())
            .copy_own_certificate()
            .await?,
        Copied::default()
    );
    assert!(ingress.calls().is_empty());
    Ok(())
}

/// Regression for #21741: when a custom domain's certificate files fail to write (e.g. ENOSPC or
/// EISDIR), the ingress must NOT store the answer's ETag and must NOT claim all certificates were
/// copied, so once disk space / permissions recover the very next round writes the missing domain
/// even when the app's ETag has not changed.
#[tokio::test]
async fn a_custom_domain_that_could_not_be_written_is_retried_without_keeping_the_etag(
) -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let blocked = ingress.file(&["StatusPageCerts", "retry.acme.com.crt"]);
    std::fs::create_dir_all(&blocked)?;

    // App honors ETag: if the ingress sends "etag-1", app answers unchanged with no cert lines.
    app.answer(|request| {
        if request.json()["etag"] == "etag-1" {
            unchanged_answer("etag-1")
        } else {
            certificates_answer(
                &[line_of("retry.acme.com", 1), line_of("good.acme.com", 1)],
                "etag-1",
            )
        }
    });

    let from_app = ingress.copies_from_app(app.env());

    // Round 1: retry.acme.com fails to write, good.acme.com succeeds; ETag must NOT be stored!
    let first = from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(first.certificates, 2);
    assert_eq!(first.files_written, 2);
    assert_eq!(first.write_failures, 1);
    assert!(!first.unchanged);
    assert!(
        !ingress
            .said(LogLevel::Info)
            .iter()
            .any(|line| line.contains("Every TLS certificate has been copied")),
        "partial write failure must not log all certificates copied"
    );

    // Clear the write obstacle (simulating disk space freed) without changing the app's ETag.
    std::fs::remove_dir_all(&blocked)?;

    // Round 2: ingress must ask with an empty ETag so the app resends the set and writes retry.acme.com.
    let second = from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(second.certificates, 2);
    assert_eq!(second.files_written, 2);
    assert_eq!(second.write_failures, 0);
    assert!(!second.unchanged);
    assert_eq!(app.requests()[1].json()["etag"], "");
    assert_eq!(
        ingress.files_in("StatusPageCerts"),
        [
            "good.acme.com.crt",
            "good.acme.com.key",
            "retry.acme.com.crt",
            "retry.acme.com.key"
        ]
    );

    // Round 3: now that every certificate wrote cleanly, the ETag IS stored and app answers unchanged.
    let third = from_app
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(app.requests()[2].json()["etag"], "etag-1");
    assert!(third.unchanged);
    assert_eq!(third.write_failures, 0);

    Ok(())
}

/// Regression for #21737: malformed custom-domain PEMs already stored in the database (indented,
/// flattened onto one line, or with blank lines/tabs) are rewritten as canonical 64-char RFC 7468
/// PEM when the ingress writes them to disk for nginx.
#[tokio::test]
async fn indented_and_one_line_custom_domain_pem_is_written_canonically_for_nginx() -> TestResult {
    let app = App::start().await?;
    let ingress = Ingress::new()?;
    let made = Made::new()?;
    let indented_cert: String = made
        .good
        .certificate
        .lines()
        .map(|line| format!("    {line}\n"))
        .collect();
    let one_line_key = made.good.key.replace('\n', " ");
    let line = format!(
        "{}\n",
        json!({
            "domain": "status.acme.com",
            "certificate": indented_cert,
            "key": one_line_key,
        })
    );
    app.answer_with(certificates_answer(&[line], "etag-pem"));

    let copied = ingress
        .copies_from_app(app.env())
        .copy_set(Set::CustomDomains)
        .await
        .map_err(failed)?;
    assert_eq!(copied.files_written, 2);
    assert_eq!(copied.write_failures, 0);

    let written_cert =
        std::fs::read_to_string(ingress.file(&["StatusPageCerts", "status.acme.com.crt"]))?;
    let written_key =
        std::fs::read_to_string(ingress.file(&["StatusPageCerts", "status.acme.com.key"]))?;
    assert!(written_cert.starts_with("-----BEGIN CERTIFICATE-----\n"));
    assert!(written_cert.ends_with("-----END CERTIFICATE-----\n"));
    assert!(written_cert
        .lines()
        .all(|l| !l.starts_with(' ') && !l.is_empty() && l.len() <= 64));
    assert!(written_key.starts_with("-----BEGIN "));
    assert!(written_key
        .lines()
        .all(|l| !l.starts_with(' ') && !l.is_empty() && l.len() <= 64));
    Ok(())
}
