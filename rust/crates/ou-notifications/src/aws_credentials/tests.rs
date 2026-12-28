#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use super::*;

#[test]
fn a_container_uri_is_plain_http_only_to_this_machine_or_an_agent() {
    for allowed in [
        "https://credentials.example.com/role",
        "http://169.254.170.2/v2/credentials",
        "http://169.254.170.23/v1/credentials",
        "http://[fd00:ec2::23]/v1/credentials",
        "http://localhost:8080/credentials",
        "http://127.0.0.1:9911/x",
        "http://[::1]/x",
    ] {
        assert!(is_allowed_container_credentials_uri(allowed), "{allowed}");
    }
    for refused in [
        "http://credentials.example.com/role",
        "http://128.0.0.1/x",
        "http://127.0.0.256/x",
        "https://user:secret@credentials.example.com/",
        "ftp://127.0.0.1/x",
        "not a url",
    ] {
        assert!(!is_allowed_container_credentials_uri(refused), "{refused}");
    }
}

#[test]
fn credentials_are_fetched_again_before_they_expire() -> Result<(), String> {
    let at = |text: &str| {
        DateTime::parse_from_rfc3339(text)
            .map(|time| time.with_timezone(&Utc))
            .map_err(|error| error.to_string())
    };
    let fetched = at("2026-12-17T12:00:00Z")?;
    let credentials = |expires_at: Option<DateTime<Utc>>| AwsChainCredentials {
        access_key_id: "AKIA".to_string(),
        secret_access_key: "secret".to_string(),
        session_token: None,
        expires_at,
        source: AwsCredentialSource::Container,
    };
    assert_eq!(
        refresh_at(&credentials(None), fetched),
        at("2026-12-17T12:15:00Z")?
    );
    assert_eq!(
        refresh_at(&credentials(Some(at("2026-12-17T13:00:00Z")?)), fetched),
        at("2026-12-17T12:55:00Z")?
    );
    assert_eq!(
        refresh_at(&credentials(Some(at("2026-12-17T12:04:00Z")?)), fetched),
        at("2026-12-17T12:02:00Z")?
    );
    assert_eq!(
        refresh_at(&credentials(Some(at("2026-12-17T11:00:00Z")?)), fetched),
        fetched
    );
    Ok(())
}

#[test]
fn sts_answers_are_read_as_json_or_xml_and_refusals_hide_the_token() {
    let json = r#"{"AssumeRoleWithWebIdentityResponse":{"AssumeRoleWithWebIdentityResult":{"Credentials":{"AccessKeyId":"ASIA1","SecretAccessKey":"s1","SessionToken":"t1","Expiration":1797508800}}}}"#;
    let read = read_sts_credentials(json);
    assert_eq!(
        read.as_ref()
            .map(|c| (c.access_key_id.as_str(), c.session_token.as_deref())),
        Some(("ASIA1", Some("t1")))
    );
    assert_eq!(
        read.and_then(|c| c.expires_at).map(|t| t.timestamp()),
        Some(1_797_508_800)
    );
    let xml = "<AssumeRoleWithWebIdentityResponse><Credentials><AccessKeyId>ASIA2</AccessKeyId><SecretAccessKey>a&amp;b</SecretAccessKey><SessionToken>t2</SessionToken><Expiration>2026-12-17T13:00:00Z</Expiration></Credentials></AssumeRoleWithWebIdentityResponse>";
    let read = read_sts_credentials(xml);
    assert_eq!(
        read.as_ref().map(|c| c.secret_access_key.as_str()),
        Some("a&b")
    );
    assert!(read_sts_credentials("<Credentials></Credentials>").is_none());

    let refusal = AwsChainHttpResponse {
        status: 400,
        body_text: "<ErrorResponse><Error><Code>InvalidIdentityToken</Code><Message>Token eyJTOKENVALUE is not valid</Message></Error></ErrorResponse>".to_string(),
    };
    let error = explain_sts_error(
        &refusal,
        "arn:aws:iam::111122223333:role/r",
        &["eyJTOKENVALUE"],
    );
    assert!(!error.is_retryable);
    assert_eq!(
        error.message,
        "AWS STS did not accept this server's web identity token for the role arn:aws:iam::111122223333:role/r (HTTP 400 InvalidIdentityToken). Check that the token's issuer, the cluster's OIDC provider, is an identity provider in IAM. AWS STS said: Token [redacted] is not valid."
    );
    let throttled = AwsChainHttpResponse {
        status: 400,
        body_text: r#"{"Error":{"Code":"Throttling","Message":"Rate exceeded"}}"#.to_string(),
    };
    let error = explain_sts_error(&throttled, "arn:aws:iam::1:role/r", &[]);
    assert!(error.is_retryable);
    assert!(error.message.starts_with(
        "AWS STS could not give this server credentials just now (HTTP 400 Throttling)."
    ));
}

#[test]
fn a_source_s_words_are_cut_to_a_line_and_end_as_a_sentence() {
    assert_eq!(
        said_part("  no\n role  ", &[], "It said"),
        " It said: no role."
    );
    assert_eq!(said_part("done!", &[], "It said"), " It said: done!");
    assert_eq!(said_part("", &[], "It said"), "");
    let long = "x".repeat(400);
    let said = said_part(&long, &[], "It said");
    assert!(said.ends_with("x…"));
    assert_eq!(said.chars().count(), " It said: ".chars().count() + 301);
    assert_eq!(
        said_part("abc secret abc", &["abc"], "It said"),
        " It said: abc secret abc."
    );
}

#[test]
fn words_and_names_follow_node() {
    assert_eq!(
        describe_time_limit(Duration::from_millis(500)),
        "500 milliseconds"
    );
    assert_eq!(describe_time_limit(Duration::from_secs(1)), "1 second");
    assert_eq!(describe_time_limit(Duration::from_secs(30)), "30 seconds");
    assert_eq!(sts_host(" CN-North-1 "), "sts.cn-north-1.amazonaws.com.cn");
    assert_eq!(sts_host("eu-west-1"), "sts.eu-west-1.amazonaws.com");
    assert!(is_role_session_name("oneuptime-1797508800000"));
    assert!(!is_role_session_name("x"));
    assert!(!is_role_session_name("has space"));
    assert!(!is_header_safe("ASIA\tX"));
    assert!(is_header_safe("ASIAX"));
    assert_eq!(
        describe_container_endpoint("http://169.254.170.23/v1/credentials"),
        "the EKS Pod Identity agent (169.254.170.23)"
    );
    assert_eq!(
        describe_container_endpoint("http://127.0.0.1:9000/x"),
        "the container credentials endpoint (127.0.0.1:9000)"
    );
    assert_eq!(js_number(2.0), "2");
    assert_eq!(js_number(1.5), "1.5");
}

#[tokio::test]
async fn aws_credential_chain_debug_display_control_chars_ecs_imds_and_token_files(
) -> Result<(), Box<dyn std::error::Error>> {
    // AwsCredentialSource::as_str & Debug/Display impls
    for (src, name) in [
        (AwsCredentialSource::Environment, "environment"),
        (AwsCredentialSource::Profile, "profile"),
        (AwsCredentialSource::WebIdentity, "web-identity"),
        (AwsCredentialSource::Container, "container"),
        (AwsCredentialSource::InstanceProfile, "instance-profile"),
    ] {
        assert_eq!(src.as_str(), name);
    }
    let creds = AwsChainCredentials {
        access_key_id: "AKIA1234567890".to_owned(),
        secret_access_key: "SUPER_SECRET".to_owned(),
        session_token: Some("SESS".to_owned()),
        expires_at: None,
        source: AwsCredentialSource::Environment,
    };
    let cdbg = format!("{creds:?}");
    assert!(cdbg.contains("AKIA1234567890"));
    assert!(!cdbg.contains("SUPER_SECRET"));
    let err =
        AwsCredentialChainError::new("bad creds".to_owned(), false, AwsCredentialSource::Profile);
    assert_eq!(format!("{err}"), "bad creds");
    let opts_dbg = format!("{:?}", AwsChainOptions::default());
    assert!(opts_dbg.contains("AwsChainOptions"));

    // Control character in environment credentials
    let bad_env = AwsEnvironment::Given(std::collections::BTreeMap::from([
        ("AWS_ACCESS_KEY_ID".to_owned(), "AKIA\nBAD".to_owned()),
        ("AWS_SECRET_ACCESS_KEY".to_owned(), "SECRET".to_owned()),
    ]));
    let env_err = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: bad_env,
        sources: vec![AwsCredentialSource::Environment],
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(env_err.is_err_and(|e| e.message.contains("control character")));

    // Oversized shared credentials file (> MAX_SHARED_FILE_LENGTH)
    let tmp = tempfile::tempdir()?;
    let big_file = tmp.path().join("big_creds");
    std::fs::write(&big_file, vec![b'a'; MAX_SHARED_FILE_LENGTH + 16])?;
    let big_env = AwsEnvironment::Given(std::collections::BTreeMap::from([(
        "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
        big_file.to_string_lossy().into_owned(),
    )]));
    let big_err = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: big_env,
        sources: vec![AwsCredentialSource::Profile],
        home_directory: Some(tmp.path().to_string_lossy().into_owned()),
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(big_err.is_err_and(|e| e.message.contains("longer than")));

    // Empty token file & oversized token file for WebIdentity
    let empty_tok = tmp.path().join("empty.jwt");
    std::fs::write(&empty_tok, "   ")?;
    let wi_empty = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([
            (
                "AWS_ROLE_ARN".to_owned(),
                "arn:aws:iam::123456789012:role/wi".to_owned(),
            ),
            (
                "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                empty_tok.to_string_lossy().into_owned(),
            ),
        ])),
        sources: vec![AwsCredentialSource::WebIdentity],
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(wi_empty.is_err_and(|e| e.message.contains("is empty")));

    let newline_tok = tmp.path().join("bad.jwt");
    std::fs::write(&newline_tok, "header.payload\n.sig")?;
    let wi_nl = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([
            (
                "AWS_ROLE_ARN".to_owned(),
                "arn:aws:iam::123456789012:role/wi".to_owned(),
            ),
            (
                "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                newline_tok.to_string_lossy().into_owned(),
            ),
        ])),
        sources: vec![AwsCredentialSource::WebIdentity],
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(wi_nl.is_err_and(|e| e.message.contains("not a token")));

    // Container endpoint with control character in authorization token
    let bad_ecs_tok = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([
            (
                "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI".to_owned(),
                "/v2/credentials/1".to_owned(),
            ),
            (
                "AWS_CONTAINER_AUTHORIZATION_TOKEN".to_owned(),
                "bad\ntok".to_owned(),
            ),
        ])),
        sources: vec![AwsCredentialSource::Container],
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(bad_ecs_tok.is_err_and(|e| e.message.contains("control character")));

    // Container endpoint HTTP error & missing credentials JSON via mock AwsChainHttpClient
    #[derive(Debug)]
    struct StubHttp {
        status: u16,
        body: String,
        transport_err: bool,
    }
    #[async_trait]
    impl AwsChainHttpClient for StubHttp {
        async fn send(
            &self,
            _req: AwsChainHttpRequest,
        ) -> Result<AwsChainHttpResponse, AwsChainHttpError> {
            if self.transport_err {
                Err(AwsChainHttpError {
                    message: "connect refused".to_owned(),
                    is_timeout: false,
                })
            } else {
                Ok(AwsChainHttpResponse {
                    status: self.status,
                    body_text: self.body.clone(),
                })
            }
        }
    }

    let ecs_err = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI".to_owned(),
            "/v2/credentials/1".to_owned(),
        )])),
        http: Arc::new(StubHttp {
            status: 200,
            body: "{}".to_owned(),
            transport_err: true,
        }),
        sources: vec![AwsCredentialSource::Container],
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(ecs_err.is_err_and(|e| e.message.contains("did not answer")));

    let ecs_empty = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI".to_owned(),
            "/v2/credentials/1".to_owned(),
        )])),
        http: Arc::new(StubHttp {
            status: 200,
            body: "{}".to_owned(),
            transport_err: false,
        }),
        sources: vec![AwsCredentialSource::Container],
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(ecs_empty.is_err_and(|e| e.message.contains("answered without credentials")));

    // IMDSv2 IPv6 mode + transport error (first attempt hop limit message)
    let imds_v6 = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE".to_owned(),
            "IPv6".to_owned(),
        )])),
        http: Arc::new(StubHttp {
            status: 200,
            body: String::new(),
            transport_err: true,
        }),
        sources: vec![AwsCredentialSource::InstanceProfile],
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(imds_v6.is_err_and(|e| e.message.contains("hop limit")));

    // Profile with unparseable credential_process & empty credential_process
    let creds_bad_proc = tmp.path().join("bad_proc");
    std::fs::write(
        &creds_bad_proc,
        "[default]\ncredential_process = \"unterminated\n",
    )?;
    let proc_err = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
            creds_bad_proc.to_string_lossy().into_owned(),
        )])),
        sources: vec![AwsCredentialSource::Profile],
        home_directory: Some(tmp.path().to_string_lossy().into_owned()),
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(proc_err.is_err_and(|e| e.message.contains("is not one program")));

    let creds_empty_proc = tmp.path().join("empty_proc");
    std::fs::write(&creds_empty_proc, "[default]\ncredential_process = \"\"\n")?;
    let proc_empty = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
            creds_empty_proc.to_string_lossy().into_owned(),
        )])),
        sources: vec![AwsCredentialSource::Profile],
        home_directory: Some(tmp.path().to_string_lossy().into_owned()),
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-east-1"))
    .await;
    assert!(proc_empty.is_err_and(|e| e.message.contains("is empty")));

    // Profile credential_process failure variants (with can_write_file = false):
    // missing binary, oversized output, non-JSON, missing Version, missing keys, bad Expiration, expired Expiration, killed by signal!
    let run_cp = |cmd: &str, name: &str| {
        let p = tmp.path().join(name);
        let _ = std::fs::write(&p, format!("[default]\ncredential_process = {cmd}\n"));
        AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
                p.to_string_lossy().into_owned(),
            )])),
            sources: vec![AwsCredentialSource::Profile],
            home_directory: Some(tmp.path().to_string_lossy().into_owned()),
            can_write_file: Arc::new(|_| false),
            ..AwsChainOptions::default()
        })
    };
    assert!(run_cp("/nonexistent/oneuptime-cp-bin", "cp_missing")
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("could not be started")));
    assert!(run_cp(
        "/bin/sh -c 'head -c 200000 /dev/zero | tr \"\\0\" A'",
        "cp_big"
    )
    .credentials(None)
    .await
    .is_err_and(|e| e.message.contains("printed more than")));
    assert!(run_cp("/bin/sh -c 'kill -9 $$'", "cp_kill")
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("was stopped by")));
    assert!(run_cp("/bin/echo not-json", "cp_nojson")
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("JSON object")));
    assert!(run_cp("/bin/echo '{}'", "cp_noversion")
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("no Version")));
    assert!(run_cp("/bin/echo '{\"Version\":1}'", "cp_nokeys")
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("no AccessKeyId")));
    assert!(run_cp(
        "/bin/echo '{\"Version\":1,\"AccessKeyId\":\"AKIA1\",\"SecretAccessKey\":\"SEC1\",\"Expiration\":\"not-a-date\"}'",
        "cp_baddate"
    )
    .credentials(None)
    .await
    .is_err_and(|e| e.message.contains("not a date")));
    assert!(run_cp(
        "/bin/echo '{\"Version\":1,\"AccessKeyId\":\"AKIA1\",\"SecretAccessKey\":\"SEC1\",\"Expiration\":\"2000-01-01T00:00:00Z\"}'",
        "cp_expired"
    )
    .credentials(None)
    .await
    .is_err_and(|e| e.message.contains("expired at")));

    // Profile with control character in aws_secret_access_key & partial keys & unreadable dir
    let creds_ctrl = tmp.path().join("ctrl_creds");
    std::fs::write(
        &creds_ctrl,
        "[default]\naws_access_key_id = AKIA1\naws_secret_access_key = SEC\x07BAD\n",
    )?;
    assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
            creds_ctrl.to_string_lossy().into_owned(),
        )])),
        sources: vec![AwsCredentialSource::Profile],
        home_directory: Some(tmp.path().to_string_lossy().into_owned()),
        ..AwsChainOptions::default()
    })
    .credentials(None)
    .await
    .is_err_and(|e| e.message.contains("control character")));

    let creds_partial = tmp.path().join("partial_creds");
    std::fs::write(
        &creds_partial,
        "[default]\naws_secret_access_key = ONLY_SEC\n",
    )?;
    assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
            creds_partial.to_string_lossy().into_owned(),
        )])),
        sources: vec![AwsCredentialSource::Profile],
        home_directory: Some(tmp.path().to_string_lossy().into_owned()),
        ..AwsChainOptions::default()
    })
    .credentials(None)
    .await
    .is_err());

    // Environment partial key (only secret)
    assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_SECRET_ACCESS_KEY".to_owned(),
            "ONLY_SEC".to_owned(),
        )])),
        sources: vec![AwsCredentialSource::Environment],
        ..AwsChainOptions::default()
    })
    .credentials(None)
    .await
    .is_err());

    // WebIdentity: invalid role ARN, STS transport failure, STS empty credentials, custom session name
    let valid_tok = tmp.path().join("valid.jwt");
    std::fs::write(&valid_tok, "eyJ.valid.token")?;
    assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([
            ("AWS_ROLE_ARN".to_owned(), "not-an-arn".to_owned()),
            (
                "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                valid_tok.to_string_lossy().into_owned(),
            ),
        ])),
        sources: vec![AwsCredentialSource::WebIdentity],
        ..AwsChainOptions::default()
    })
    .credentials(None)
    .await
    .is_err_and(|e| e.message.contains("is not the ARN")));

    assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([
            (
                "AWS_ROLE_ARN".to_owned(),
                "arn:aws:iam::111122223333:role/oneuptime".to_owned(),
            ),
            (
                "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                valid_tok.to_string_lossy().into_owned(),
            ),
            (
                "AWS_ROLE_SESSION_NAME".to_owned(),
                "custom-session".to_owned(),
            ),
        ])),
        http: Arc::new(StubHttp {
            status: 200,
            body: String::new(),
            transport_err: true,
        }),
        sources: vec![AwsCredentialSource::WebIdentity],
        ..AwsChainOptions::default()
    })
    .credentials(Some("us-west-2"))
    .await
    .is_err_and(|e| e.message.contains("AWS STS could not be reached")));

    assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(std::collections::BTreeMap::from([
            (
                "AWS_ROLE_ARN".to_owned(),
                "arn:aws:iam::111122223333:role/oneuptime".to_owned(),
            ),
            (
                "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                valid_tok.to_string_lossy().into_owned(),
            ),
        ])),
        http: Arc::new(StubHttp {
            status: 200,
            body: r#"{"AssumeRoleWithWebIdentityResponse":{}}"#.to_owned(),
            transport_err: false,
        }),
        sources: vec![AwsCredentialSource::WebIdentity],
        ..AwsChainOptions::default()
    })
    .credentials(None)
    .await
    .is_err_and(|e| e.message.contains("answered without credentials")));

    // IMDSv2 second-request transport error ("stopped answering")
    #[derive(Debug)]
    struct SecondFailsHttp(std::sync::atomic::AtomicUsize);
    #[async_trait]
    impl AwsChainHttpClient for SecondFailsHttp {
        async fn send(
            &self,
            _req: AwsChainHttpRequest,
        ) -> Result<AwsChainHttpResponse, AwsChainHttpError> {
            if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                Ok(AwsChainHttpResponse {
                    status: 200,
                    body_text: "imds-token".to_owned(),
                })
            } else {
                Err(AwsChainHttpError {
                    message: "reset".to_owned(),
                    is_timeout: false,
                })
            }
        }
    }
    assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
        http: Arc::new(SecondFailsHttp(std::sync::atomic::AtomicUsize::new(0))),
        sources: vec![AwsCredentialSource::InstanceProfile],
        ..AwsChainOptions::default()
    })
    .credentials(None)
    .await
    .is_err_and(|e| e.message.contains("stopped answering")));

    // credential_process: relative path, writable config file, TooMuchOutput, and Killed (Unix)
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir()?;
        let home = dir.path().to_string_lossy().into_owned();
        let cfg_rel = dir.path().join("cfg_rel");
        std::fs::write(&cfg_rel, "[default]\ncredential_process = relative_bin\n")?;
        let err_rel = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(BTreeMap::from([(
                "AWS_CONFIG_FILE".to_owned(),
                cfg_rel.to_string_lossy().into_owned(),
            )])),
            home_directory: Some(home.clone()),
            sources: vec![AwsCredentialSource::Profile],
            can_write_file: Arc::new(|_| false),
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await;
        assert!(
            err_rel
                .as_ref()
                .is_err_and(|e| e.message.contains("without its full path")),
            "{err_rel:?}"
        );

        let writable_script = dir.path().join("writable.sh");
        std::fs::write(&writable_script, "#!/bin/sh\necho ok\n")?;
        std::fs::set_permissions(&writable_script, std::fs::Permissions::from_mode(0o755))?;
        let cfg_writable = dir.path().join("cfg_writable");
        std::fs::write(
            &cfg_writable,
            format!(
                "[default]\ncredential_process = {}\n",
                writable_script.display()
            ),
        )?;
        let err_writable = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(BTreeMap::from([(
                "AWS_CONFIG_FILE".to_owned(),
                cfg_writable.to_string_lossy().into_owned(),
            )])),
            home_directory: Some(home.clone()),
            sources: vec![AwsCredentialSource::Profile],
            can_write_file: Arc::new(|_| true),
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await;
        assert!(
            err_writable
                .as_ref()
                .is_err_and(|e| e.message.contains("read-only")),
            "{err_writable:?}"
        );

        // Script that outputs > 64KB -> TooMuchOutput
        let noisy_script = dir.path().join("noisy.sh");
        std::fs::write(
            &noisy_script,
            "#!/bin/sh\nhead -c 70000 /dev/zero | tr '\\0' 'a'\n",
        )?;
        std::fs::set_permissions(&noisy_script, std::fs::Permissions::from_mode(0o755))?;
        let cfg_noisy = dir.path().join("cfg_noisy");
        std::fs::write(
            &cfg_noisy,
            format!(
                "[default]\ncredential_process = {}\n",
                noisy_script.display()
            ),
        )?;
        let err_noisy = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(BTreeMap::from([(
                "AWS_CONFIG_FILE".to_owned(),
                cfg_noisy.to_string_lossy().into_owned(),
            )])),
            home_directory: Some(home.clone()),
            sources: vec![AwsCredentialSource::Profile],
            can_write_file: Arc::new(|_| false),
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await;
        assert!(
            err_noisy
                .as_ref()
                .is_err_and(|e| e.message.contains("printed more than")),
            "{err_noisy:?}"
        );

        // Script that kills itself with SIGKILL -> Killed
        let kill_script = dir.path().join("kill.sh");
        std::fs::write(&kill_script, "#!/bin/sh\nkill -9 $$\n")?;
        std::fs::set_permissions(&kill_script, std::fs::Permissions::from_mode(0o755))?;
        let cfg_kill = dir.path().join("cfg_kill");
        std::fs::write(
            &cfg_kill,
            format!(
                "[default]\ncredential_process = {}\n",
                kill_script.display()
            ),
        )?;
        let err_kill = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(BTreeMap::from([(
                "AWS_CONFIG_FILE".to_owned(),
                cfg_kill.to_string_lossy().into_owned(),
            )])),
            home_directory: Some(home),
            sources: vec![AwsCredentialSource::Profile],
            can_write_file: Arc::new(|_| false),
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await;
        assert!(
            err_kill
                .as_ref()
                .is_err_and(|e| e.message.contains("was stopped by")),
            "{err_kill:?}"
        );
    }

    Ok(())
}
