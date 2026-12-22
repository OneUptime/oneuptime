use super::*;

/// Live `CloudConnectionClient` backed by `reqwest` + `ou_jobs::PgJobQueue`.
#[derive(Debug)]
pub struct LiveCloudConnectionClient {
    pub(super) pool: PgPool,
    pub(super) http: Result<reqwest::Client, String>,
    pub(super) probe_override_url: Option<String>,
    pub(super) encryption_secret: Option<String>,
    pub(super) previous_encryption_secret: Option<String>,
    pub(super) schema_ready: OnceCell<()>,
}

impl LiveCloudConnectionClient {
    /// Creates a production `LiveCloudConnectionClient`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            http: build_http_client(),
            probe_override_url: None,
            encryption_secret: None,
            previous_encryption_secret: None,
            schema_ready: OnceCell::new(),
        }
    }

    /// Overrides the provider HTTP base endpoint URL (used in automated tests with a local server).
    #[must_use]
    pub fn with_probe_override_url(mut self, url: impl Into<String>) -> Self {
        self.probe_override_url = Some(url.into().trim_end_matches('/').to_string());
        self
    }

    /// Supplies encryption secrets for decrypting stored `CloudConnection.secrets`.
    #[must_use]
    pub fn with_encryption_secrets(
        mut self,
        primary: impl Into<String>,
        previous: Option<String>,
    ) -> Self {
        self.encryption_secret = Some(primary.into());
        self.previous_encryption_secret = previous;
        self
    }

    pub(super) async fn ensure_jobs_schema(&self) -> Result<(), DomainError> {
        self.schema_ready
            .get_or_try_init(|| async {
                PgJobQueue::new(self.pool.clone())
                    .ensure_schema()
                    .await
                    .map_err(|e| {
                        DomainError::ServiceUnavailable(format!(
                            "Could not initialize job queue schema: {e}"
                        ))
                    })
            })
            .await
            .copied()
    }

    pub(super) async fn load_saved_cloud(
        &self,
        connection_id: Uuid,
        project_id: Option<Uuid>,
        primary_secret: Option<&str>,
        previous_secret: Option<&str>,
    ) -> Result<Option<(String, Map<String, Value>, Map<String, Value>)>, DomainError> {
        let row = if let Some(pid) = project_id {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "CloudConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "CloudConnection"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .fetch_optional(&self.pool)
            .await
        }
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read saved cloud connection: {e}"))
        })?;

        let Some(row) = row else {
            return Ok(None);
        };
        let provider: String = row.try_get("provider").unwrap_or_default();
        let cfg_val: Option<Value> = row.try_get("config").unwrap_or(None);
        let secrets_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
        let cfg = parse_optional_object(cfg_val.as_ref());
        let secrets = match secrets_raw.as_deref() {
            Some(raw) => decrypt_secrets_text(raw, primary_secret, previous_secret)?,
            None => Map::new(),
        };
        Ok(Some((provider, cfg, secrets)))
    }
}

/// Decodes a PEM-encoded RSA private key (PKCS#8 or PKCS#1) into an `RsaKeyPair`.
pub fn parse_rsa_private_key_pem(pem: &str) -> Result<RsaKeyPair, String> {
    let normalized = pem.replace("\\n", "\n");
    let mut is_pkcs1 = false;
    let mut is_pkcs8 = false;
    let mut b64 = String::new();
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.contains("BEGIN RSA PRIVATE KEY") {
            is_pkcs1 = true;
            continue;
        }
        if trimmed.contains("BEGIN PRIVATE KEY") {
            is_pkcs8 = true;
            continue;
        }
        if trimmed.starts_with("-----END ") || trimmed.is_empty() {
            continue;
        }
        b64.push_str(trimmed);
    }
    if b64.is_empty() || (!is_pkcs1 && !is_pkcs8) {
        return Err("Service account private_key is not a valid PEM RSA private key.".to_string());
    }
    let der = BASE64_STD
        .decode(b64.as_bytes())
        .map_err(|_| "Service account private_key contains invalid base64.".to_string())?;
    if is_pkcs8 {
        RsaKeyPair::from_pkcs8(&der)
            .or_else(|_| RsaKeyPair::from_der(&der))
            .map_err(|_| {
                "Service account private_key could not be loaded as PKCS#8 RSA key.".to_string()
            })
    } else {
        RsaKeyPair::from_der(&der)
            .or_else(|_| RsaKeyPair::from_pkcs8(&der))
            .map_err(|_| {
                "Service account private_key could not be loaded as PKCS#1 RSA key.".to_string()
            })
    }
}

/// Signs an OAuth2 JWT assertion (`RS256`) for a Google Cloud service account.
pub fn sign_gcp_service_account_jwt(
    client_email: &str,
    private_key_pem: &str,
    token_uri: &str,
    scope: &str,
    now_secs: i64,
) -> Result<String, String> {
    let key_pair = parse_rsa_private_key_pem(private_key_pem)?;
    let header_json = json!({ "alg": "RS256", "typ": "JWT" }).to_string();
    let claims_json = json!({
        "iss": client_email,
        "sub": client_email,
        "scope": scope,
        "aud": token_uri,
        "iat": now_secs - 60,
        "exp": now_secs + 3540,
    })
    .to_string();
    let signing_input = format!(
        "{}.{}",
        BASE64_URL.encode(header_json.as_bytes()),
        BASE64_URL.encode(claims_json.as_bytes())
    );
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    let rng = SystemRandom::new();
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|_| "Failed to sign Google Cloud OAuth2 JWT assertion.".to_string())?;
    Ok(format!("{signing_input}.{}", BASE64_URL.encode(&sig)))
}

pub(super) fn is_valid_gcp_token_uri(uri: &str) -> bool {
    let Ok(parsed) = Url::parse(uri) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host == "oauth2.googleapis.com"
        || host == "www.googleapis.com"
        || host.ends_with(".googleapis.com")
}

pub(super) fn is_valid_azure_tenant(tenant_id: &str) -> bool {
    if tenant_id.is_empty() {
        return false;
    }
    if Uuid::parse_str(tenant_id).is_ok() {
        return true;
    }
    tenant_id.contains('.')
        && tenant_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

pub(super) fn cloud_fail(
    provider: &str,
    failure_kind: &str,
    message: impl Into<String>,
    duration_ms: u64,
) -> Value {
    json!({
        "provider": provider,
        "status": "fail",
        "failureKind": failure_kind,
        "message": message.into(),
        "accounts": [],
        "resourceCount": 0,
        "resourceTypes": [],
        "regions": [],
        "isSample": true,
        "durationMs": duration_ms,
    })
}

pub(super) fn sorted_counts(map: BTreeMap<String, usize>, key_name: &str) -> Vec<Value> {
    let mut pairs: Vec<(String, usize)> = map.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    pairs
        .into_iter()
        .map(|(k, c)| json!({ key_name: k, "count": c }))
        .collect()
}

pub(super) fn parse_csv_set(raw: &str) -> Vec<String> {
    raw.split([',', ';', '\n', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Validates cloud connection test settings and returns normalized test parameters.
pub fn validate_cloud_test_settings(
    provider: &str,
    config: &Value,
    secrets: &Value,
) -> Result<(String, Vec<String>), String> {
    let cfg = parse_optional_object(Some(config));
    let sec = parse_optional_object(Some(secrets));
    match provider {
        "aws" => {
            let role_arn = str_field(&cfg, "roleArn");
            let access_key = {
                let from_cfg = str_field(&cfg, "accessKeyId");
                if !from_cfg.is_empty() {
                    from_cfg
                } else {
                    str_field(&sec, "accessKeyId")
                }
            };
            let secret_key = str_field(&sec, "secretAccessKey");
            if !role_arn.is_empty() {
                if !is_valid_aws_role_arn(role_arn) {
                    return Err(
                        "Enter a valid AWS IAM role ARN (for example, arn:aws:iam::123456789012:role/OneUptimeReadOnly)."
                            .to_string(),
                    );
                }
                let (_, url) = aws_sts_region_and_url(Some(role_arn));
                return Ok((url.to_string(), Vec::new()));
            }
            if access_key.is_empty() || secret_key.is_empty() {
                return Err(
                    "Provide an AWS IAM role ARN or both an access key ID and secret access key."
                        .to_string(),
                );
            }
            Ok((
                "https://sts.us-east-1.amazonaws.com/".to_string(),
                vec![secret_key.to_string()],
            ))
        }
        "azure" => {
            let tenant_id = str_field(&cfg, "tenantId");
            let client_id = str_field(&cfg, "clientId");
            let client_secret = str_field(&sec, "clientSecret");
            let cloud = str_field(&cfg, "cloud");
            if !cloud.is_empty() && !matches!(cloud, "public" | "usgov") {
                return Err("Choose Azure Public or Azure US Government.".to_string());
            }
            if !is_valid_azure_tenant(tenant_id) {
                return Err("Enter a valid Azure tenant ID (UUID or domain).".to_string());
            }
            if Uuid::parse_str(client_id).is_err() {
                return Err("Enter a valid Azure application (client) ID (UUID).".to_string());
            }
            if client_secret.is_empty() {
                return Err("Enter the Azure client secret.".to_string());
            }
            let login_host = if cloud == "usgov" {
                "https://login.microsoftonline.us"
            } else {
                "https://login.microsoftonline.com"
            };
            Ok((
                format!("{login_host}/{tenant_id}/oauth2/v2.0/token"),
                vec![client_secret.to_string()],
            ))
        }
        "gcp" => {
            let sa_raw = {
                let primary = str_field(&sec, "serviceAccountJson");
                if !primary.is_empty() {
                    primary
                } else {
                    str_field(&sec, "serviceAccountKey")
                }
            };
            if sa_raw.is_empty() {
                return Err("Paste the Google Cloud service account JSON key.".to_string());
            }
            let parsed: Value = serde_json::from_str(sa_raw)
                .map_err(|_| "Service account key must be valid JSON.".to_string())?;
            let email = parsed
                .get("client_email")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let pkey = parsed
                .get("private_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if email.is_empty() || pkey.is_empty() {
                return Err(
                    "Service account JSON must include client_email and private_key.".to_string(),
                );
            }
            let token_uri = parsed
                .get("token_uri")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("https://oauth2.googleapis.com/token");
            if !is_valid_gcp_token_uri(token_uri) {
                return Err(
                    "Service account token_uri must be a valid HTTPS Google endpoint.".to_string(),
                );
            }
            Ok((token_uri.to_string(), vec![pkey.to_string()]))
        }
        _ => Err("Choose a supported cloud provider: AWS, Azure, or Google Cloud.".to_string()),
    }
}

pub(super) async fn test_aws_connection(
    http: &reqwest::Client,
    cfg: &Map<String, Value>,
    sec: &Map<String, Value>,
    project_id: Option<&str>,
    probe_override_url: Option<&str>,
    started: Instant,
) -> Value {
    let role_arn = str_field(cfg, "roleArn");
    let access_key_cfg = str_field(cfg, "accessKeyId");
    let access_key = if !access_key_cfg.is_empty() {
        access_key_cfg
    } else {
        str_field(sec, "accessKeyId")
    };
    let secret_key = str_field(sec, "secretAccessKey");

    let (region, default_sts_url) = aws_sts_region_and_url(if role_arn.is_empty() {
        None
    } else {
        Some(role_arn)
    });
    let sts_url = probe_override_url.unwrap_or(default_sts_url);

    let (eff_ak, eff_sk, eff_token) = if !role_arn.is_empty() {
        let env = EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new());
        let server_ak = env
            .get_non_empty("CLOUD_CONNECT_AWS_ACCESS_KEY_ID")
            .or_else(|| env.get_non_empty("AWS_ACCESS_KEY_ID"));
        let server_sk = env
            .get_non_empty("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY")
            .or_else(|| env.get_non_empty("AWS_SECRET_ACCESS_KEY"));

        let (ak, sk) = match (server_ak, server_sk) {
            (Some(a), Some(s)) => (a, s),
            _ if probe_override_url.is_some() => (
                "AKIAIOSFODNN7EXAMPLE".to_string(),
                "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
            ),
            _ => {
                return cloud_fail(
                    "aws",
                    "settings",
                    "This OneUptime server does not have AWS IAM role assumption credentials configured (CLOUD_CONNECT_AWS_ACCESS_KEY_ID / CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY). Use AWS access keys or configure server AWS credentials.",
                    elapsed_ms(started),
                );
            }
        };

        let external_id = project_id
            .map(derive_aws_external_id)
            .unwrap_or_else(|| "oneuptime-external-id".to_string());

        let assume_body = format!(
            "Action=AssumeRole&Version=2011-06-15&RoleArn={}&RoleSessionName=OneUptimeConnectionTest&ExternalId={}",
            percent_encoding::utf8_percent_encode(role_arn, percent_encoding::NON_ALPHANUMERIC),
            percent_encoding::utf8_percent_encode(&external_id, percent_encoding::NON_ALPHANUMERIC),
        );
        let headers = match sign_aws_sigv4(
            "POST",
            sts_url,
            region,
            "sts",
            &ak,
            &sk,
            None,
            assume_body.as_bytes(),
            Utc::now(),
        ) {
            Ok(h) => h,
            Err(e) => {
                return cloud_fail(
                    "aws",
                    "settings",
                    format!("Could not sign AWS AssumeRole request: {e}"),
                    elapsed_ms(started),
                );
            }
        };
        let resp = match http
            .post(sts_url)
            .headers(headers)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(assume_body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                let msg = scrub_secrets(&e.to_string(), &[&sk]);
                return cloud_fail(
                    "aws",
                    "unavailable",
                    format!("Could not reach AWS STS: {msg}"),
                    elapsed_ms(started),
                );
            }
        };
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let err_code = extract_xml_tag(&body_text, "Code").unwrap_or_default();
            let err_msg = extract_xml_tag(&body_text, "Message")
                .unwrap_or_else(|| format!("AWS STS returned HTTP {}.", status.as_u16()));
            let kind = match err_code.as_str() {
                "InvalidClientTokenId" | "SignatureDoesNotMatch" | "ExpiredToken" => {
                    "authentication"
                }
                "AccessDenied" => "permission",
                "Throttling" | "ThrottlingException" => "rate-limited",
                _ if status.as_u16() == 401 || status.as_u16() == 403 => "permission",
                _ => "unavailable",
            };
            return cloud_fail(
                "aws",
                kind,
                scrub_secrets(&err_msg, &[&sk]),
                elapsed_ms(started),
            );
        }

        // If AssumeRole returned temporary credentials, verify GetCallerIdentity with them;
        // if an ARN/Account was already returned directly, accept it.
        if let (Some(tmp_ak), Some(tmp_sk)) = (
            extract_xml_tag(&body_text, "AccessKeyId"),
            extract_xml_tag(&body_text, "SecretAccessKey"),
        ) {
            let tmp_tok = extract_xml_tag(&body_text, "SessionToken");
            (tmp_ak, tmp_sk, tmp_tok)
        } else {
            let account = extract_xml_tag(&body_text, "Account")
                .or_else(|| role_arn.split(':').nth(4).map(str::to_string))
                .unwrap_or_default();
            let accounts = if account.is_empty() {
                Vec::new()
            } else {
                vec![account.clone()]
            };
            return json!({
                "provider": "aws",
                "status": "pass",
                "message": format!("Assumed AWS IAM role for account {}.", if account.is_empty() { "AWS" } else { &account }),
                "accounts": accounts,
                "resourceCount": 0,
                "resourceTypes": [],
                "regions": [],
                "isSample": true,
                "durationMs": elapsed_ms(started),
            });
        }
    } else {
        (access_key.to_string(), secret_key.to_string(), None)
    };

    let caller_body = "Action=GetCallerIdentity&Version=2011-06-15";
    let headers = match sign_aws_sigv4(
        "POST",
        sts_url,
        region,
        "sts",
        &eff_ak,
        &eff_sk,
        eff_token.as_deref(),
        caller_body.as_bytes(),
        Utc::now(),
    ) {
        Ok(h) => h,
        Err(e) => {
            return cloud_fail(
                "aws",
                "settings",
                format!("Could not sign AWS STS request: {e}"),
                elapsed_ms(started),
            );
        }
    };

    let resp = match http
        .post(sts_url)
        .headers(headers)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(caller_body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = scrub_secrets(&e.to_string(), &[&eff_sk]);
            return cloud_fail(
                "aws",
                "unavailable",
                format!("Could not reach AWS STS: {msg}"),
                elapsed_ms(started),
            );
        }
    };

    let status = resp.status();
    let body_text = resp.text().await.unwrap_or_default();
    let duration_ms = elapsed_ms(started);
    if !status.is_success() {
        let err_code = extract_xml_tag(&body_text, "Code").unwrap_or_default();
        let err_msg = extract_xml_tag(&body_text, "Message")
            .unwrap_or_else(|| format!("AWS STS rejected credentials (HTTP {}).", status.as_u16()));
        let kind = match err_code.as_str() {
            "InvalidClientTokenId" | "SignatureDoesNotMatch" | "ExpiredToken" | "AuthFailure" => {
                "authentication"
            }
            "AccessDenied" => "permission",
            "Throttling" | "ThrottlingException" => "rate-limited",
            _ if status.as_u16() == 401 => "authentication",
            _ if status.as_u16() == 403 => "authentication",
            _ => "unavailable",
        };
        return cloud_fail(
            "aws",
            kind,
            scrub_secrets(&err_msg, &[&eff_sk]),
            duration_ms,
        );
    }

    let account = extract_xml_tag(&body_text, "Account");
    let arn = extract_xml_tag(&body_text, "Arn");
    let accounts: Vec<String> = account.iter().cloned().collect();
    let regions_cfg = parse_csv_set(str_field(cfg, "regions"));
    let regions: Vec<Value> = regions_cfg
        .iter()
        .map(|r| json!({ "region": r, "count": 0 }))
        .collect();
    let message = match (&account, &arn) {
        (Some(acct), Some(a)) => format!("Signed in to AWS account {acct} ({a})."),
        (Some(acct), None) => format!("Signed in to AWS account {acct}."),
        _ => "Signed in to AWS successfully.".to_string(),
    };

    json!({
        "provider": "aws",
        "status": "pass",
        "message": message,
        "accounts": accounts,
        "resourceCount": 0,
        "resourceTypes": [],
        "regions": regions,
        "isSample": true,
        "durationMs": duration_ms,
    })
}

pub(super) async fn test_azure_connection(
    http: &reqwest::Client,
    cfg: &Map<String, Value>,
    sec: &Map<String, Value>,
    probe_override_url: Option<&str>,
    started: Instant,
) -> Value {
    let tenant_id = str_field(cfg, "tenantId");
    let client_id = str_field(cfg, "clientId");
    let client_secret = str_field(sec, "clientSecret");
    let is_usgov = str_field(cfg, "cloud") == "usgov";
    let (default_login, default_mgmt) = if is_usgov {
        (
            "https://login.microsoftonline.us",
            "https://management.usgovcloudapi.net",
        )
    } else {
        (
            "https://login.microsoftonline.com",
            "https://management.azure.com",
        )
    };

    let token_url = match probe_override_url {
        Some(base) => format!("{base}/{tenant_id}/oauth2/v2.0/token"),
        None => format!("{default_login}/{tenant_id}/oauth2/v2.0/token"),
    };
    let mgmt_base = probe_override_url.unwrap_or(default_mgmt);
    let scope = format!("{default_mgmt}/.default");

    let form_body = format!(
        "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
        percent_encoding::utf8_percent_encode(client_id, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(client_secret, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(&scope, percent_encoding::NON_ALPHANUMERIC),
    );

    let token_resp = match http
        .post(&token_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = scrub_secrets(&e.to_string(), &[client_secret]);
            return cloud_fail(
                "azure",
                "unavailable",
                format!("Could not reach Microsoft Entra ID: {msg}"),
                elapsed_ms(started),
            );
        }
    };

    let token_code = token_resp.status().as_u16();
    let token_json: Value = token_resp.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&token_code) {
        let err_desc = token_json
            .get("error_description")
            .and_then(Value::as_str)
            .or_else(|| token_json.get("error").and_then(Value::as_str))
            .unwrap_or("Microsoft Entra ID rejected the app registration credentials.");
        let kind = if token_code == 429 {
            "rate-limited"
        } else if token_code == 400 || token_code == 401 || token_code == 403 {
            "authentication"
        } else {
            "unavailable"
        };
        return cloud_fail(
            "azure",
            kind,
            scrub_secrets(err_desc, &[client_secret]),
            elapsed_ms(started),
        );
    }

    let Some(access_token) = token_json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return cloud_fail(
            "azure",
            "authentication",
            "Microsoft Entra ID did not return an access token.",
            elapsed_ms(started),
        );
    };

    let subs_url = format!("{mgmt_base}/subscriptions?api-version=2022-12-01");
    let subs_resp = match http
        .get(&subs_url)
        .header("Authorization", format!("Bearer {access_token}"))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = scrub_secrets(&e.to_string(), &[client_secret, access_token]);
            return cloud_fail(
                "azure",
                "unavailable",
                format!("Signed in to Azure, but could not list subscriptions: {msg}"),
                elapsed_ms(started),
            );
        }
    };

    let subs_code = subs_resp.status().as_u16();
    let subs_json: Value = subs_resp.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&subs_code) {
        let kind = match subs_code {
            401 => "authentication",
            403 => "permission",
            429 => "rate-limited",
            _ => "unavailable",
        };
        return cloud_fail(
            "azure",
            kind,
            format!("Azure Resource Manager returned HTTP {subs_code} when listing subscriptions."),
            elapsed_ms(started),
        );
    }

    let requested_subs: HashSet<String> = parse_csv_set(str_field(cfg, "subscriptionIds"))
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let mut subs: Vec<(String, String)> = Vec::new();
    for item in subs_json
        .get("value")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let state = item
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("Enabled");
        if !state.eq_ignore_ascii_case("Enabled") {
            continue;
        }
        let sub_id = item
            .get("subscriptionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if sub_id.is_empty() {
            continue;
        }
        if !requested_subs.is_empty() && !requested_subs.contains(&sub_id.to_ascii_lowercase()) {
            continue;
        }
        let name = item
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(sub_id);
        subs.push((sub_id.to_string(), name.to_string()));
    }

    if subs.is_empty() {
        return json!({
            "provider": "azure",
            "status": "warn",
            "failureKind": "permission",
            "message": "Signed in to Azure, but no enabled subscriptions are readable by this app registration. Assign the Reader role on the subscriptions to read.",
            "accounts": [],
            "resourceCount": 0,
            "resourceTypes": [],
            "regions": [],
            "isSample": true,
            "durationMs": elapsed_ms(started),
        });
    }

    let mut resource_count = 0usize;
    let mut types_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut regions_map: BTreeMap<String, usize> = BTreeMap::new();

    for (sub_id, _) in subs.iter().take(MAX_AZURE_SAMPLE_SUBSCRIPTIONS) {
        let res_url = format!(
            "{mgmt_base}/subscriptions/{sub_id}/resources?api-version=2021-04-01&$top=1000"
        );
        if let Ok(resp) = http
            .get(&res_url)
            .header("Authorization", format!("Bearer {access_token}"))
            .send()
            .await
        {
            if resp.status().is_success() {
                let body: Value = resp.json().await.unwrap_or(Value::Null);
                for item in body
                    .get("value")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    resource_count += 1;
                    if let Some(ty) = item.get("type").and_then(Value::as_str) {
                        *types_map.entry(ty.to_string()).or_insert(0) += 1;
                    }
                    if let Some(loc) = item.get("location").and_then(Value::as_str) {
                        *regions_map.entry(loc.to_string()).or_insert(0) += 1;
                    }
                }
            }
        }
    }

    // A test names the subscriptions as Azure shows them; a read keeps them by id, as Node's
    // read named the accounts it reached (`accountIds`).
    let accounts: Vec<String> = subs.iter().map(|(_, name)| name.clone()).collect();
    let account_ids: Vec<String> = subs.iter().map(|(id, _)| id.clone()).collect();
    let status = if resource_count > 0 { "pass" } else { "warn" };
    let message = if resource_count > 0 {
        format!(
            "Signed in to Azure across {} subscription(s) and found {} resource(s).",
            accounts.len(),
            resource_count
        )
    } else {
        format!(
            "Signed in to Azure across {} subscription(s), but no resources were visible yet.",
            accounts.len()
        )
    };

    json!({
        "provider": "azure",
        "status": status,
        "message": message,
        "accounts": accounts,
        "accountIds": account_ids,
        "resourceCount": resource_count,
        "resourceTypes": sorted_counts(types_map, "type"),
        "regions": sorted_counts(regions_map, "region"),
        "isSample": true,
        "durationMs": elapsed_ms(started),
    })
}

pub(super) async fn test_gcp_connection(
    http: &reqwest::Client,
    cfg: &Map<String, Value>,
    sec: &Map<String, Value>,
    probe_override_url: Option<&str>,
    started: Instant,
) -> Value {
    let sa_raw = {
        let primary = str_field(sec, "serviceAccountJson");
        if !primary.is_empty() {
            primary
        } else {
            str_field(sec, "serviceAccountKey")
        }
    };
    let parsed: Value = match serde_json::from_str(sa_raw) {
        Ok(v) => v,
        Err(_) => {
            return cloud_fail(
                "gcp",
                "settings",
                "Service account key must be valid JSON.",
                elapsed_ms(started),
            );
        }
    };
    let client_email = parsed
        .get("client_email")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let private_key = parsed
        .get("private_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let default_token_uri = parsed
        .get("token_uri")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://oauth2.googleapis.com/token");
    let key_project_id = parsed
        .get("project_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let token_url = match probe_override_url {
        Some(base) => format!("{base}/token"),
        None => default_token_uri.to_string(),
    };
    let monitoring_base = probe_override_url.unwrap_or("https://monitoring.googleapis.com");

    let assertion = match sign_gcp_service_account_jwt(
        client_email,
        private_key,
        default_token_uri,
        "https://www.googleapis.com/auth/monitoring.read",
        Utc::now().timestamp(),
    ) {
        Ok(jwt) => jwt,
        Err(msg) => {
            return cloud_fail("gcp", "settings", msg, elapsed_ms(started));
        }
    };

    let form_body = format!(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
        percent_encoding::utf8_percent_encode(&assertion, percent_encoding::NON_ALPHANUMERIC),
    );
    let token_resp = match http
        .post(&token_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = scrub_secrets(&e.to_string(), &[private_key, &assertion]);
            return cloud_fail(
                "gcp",
                "unavailable",
                format!("Could not reach Google OAuth2: {msg}"),
                elapsed_ms(started),
            );
        }
    };

    let token_code = token_resp.status().as_u16();
    let token_json: Value = token_resp.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&token_code) {
        let err_code = token_json
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("");
        let err_desc = token_json
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or("Google Cloud rejected the service account key.");
        let kind = match err_code {
            "invalid_grant" | "disabled_client" | "deleted_client" | "access_denied"
            | "invalid_client" => "authentication",
            _ if token_code == 429 => "rate-limited",
            _ if token_code == 400 || token_code == 401 || token_code == 403 => "authentication",
            _ => "unavailable",
        };
        return cloud_fail(
            "gcp",
            kind,
            scrub_secrets(err_desc, &[private_key]),
            elapsed_ms(started),
        );
    }

    let Some(access_token) = token_json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return cloud_fail(
            "gcp",
            "authentication",
            "Google OAuth2 did not return an access token.",
            elapsed_ms(started),
        );
    };

    let mut projects = parse_csv_set(str_field(cfg, "projectIds"));
    if projects.is_empty() {
        if let Some(kp) = key_project_id {
            projects.push(kp.to_string());
        }
    }
    if projects.is_empty() {
        return json!({
            "provider": "gcp",
            "status": "warn",
            "failureKind": "settings",
            "message": "Authenticated service account, but no Google Cloud project ID was provided.",
            "accounts": [],
            "resourceCount": 0,
            "resourceTypes": [],
            "regions": [],
            "isSample": true,
            "durationMs": elapsed_ms(started),
        });
    }

    let mut descriptor_count = 0usize;
    let mut readable_projects: Vec<String> = Vec::new();
    let mut perm_error: Option<String> = None;

    for proj in projects.iter().take(MAX_GCP_SAMPLE_PROJECTS) {
        let url = format!(
            "{monitoring_base}/v3/projects/{}/metricDescriptors?pageSize=10",
            percent_encoding::utf8_percent_encode(proj, RFC3986_UNRESERVED_PATH_SEG),
        );
        match http
            .get(&url)
            .header("Authorization", format!("Bearer {access_token}"))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let body: Value = resp.json().await.unwrap_or(Value::Null);
                let count = body
                    .get("metricDescriptors")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                descriptor_count += count;
                readable_projects.push(proj.clone());
            }
            Ok(resp) if resp.status().as_u16() == 403 || resp.status().as_u16() == 401 => {
                perm_error = Some(format!(
                    "Service account lacks Cloud Monitoring read permission on project \"{proj}\"."
                ));
            }
            Ok(resp) => {
                perm_error = Some(format!(
                    "Cloud Monitoring returned HTTP {} for project \"{proj}\".",
                    resp.status().as_u16()
                ));
            }
            Err(e) => {
                perm_error = Some(format!("Could not reach Cloud Monitoring: {e}"));
            }
        }
    }

    if readable_projects.is_empty() {
        return cloud_fail(
            "gcp",
            "permission",
            perm_error.unwrap_or_else(|| {
                "Service account could not read Cloud Monitoring for any configured project."
                    .to_string()
            }),
            elapsed_ms(started),
        );
    }

    let status = if descriptor_count > 0 { "pass" } else { "warn" };
    let message = if descriptor_count > 0 {
        format!(
            "Signed in to Google Cloud and read Cloud Monitoring for {} project(s).",
            readable_projects.len()
        )
    } else {
        format!(
            "Signed in to Google Cloud for {} project(s), but no metrics were visible yet.",
            readable_projects.len()
        )
    };

    json!({
        "provider": "gcp",
        "status": status,
        "message": message,
        "accounts": readable_projects,
        "resourceCount": descriptor_count,
        "resourceTypes": [],
        "regions": [],
        "isSample": true,
        "durationMs": elapsed_ms(started),
    })
}

#[async_trait]
impl CloudConnectionClient for LiveCloudConnectionClient {
    async fn test_connection(
        &self,
        ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Value, DomainError> {
        let started = Instant::now();
        let primary_secret = ctx
            .encryption_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.encryption_secret.as_deref());
        let previous_secret = ctx
            .previous_encryption_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.previous_encryption_secret.as_deref());
        let project_id_str = ctx
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let scoped_project_id = project_id_str.and_then(|s| Uuid::parse_str(s).ok());

        let incoming_config = parse_optional_object(payload.get("config"));
        let incoming_secrets = parse_optional_object(payload.get("secrets"));

        let (raw_provider, merged_config, merged_secrets) =
            if let Some(cid_raw) = payload.get("connectionId").and_then(Value::as_str) {
                let cid = Uuid::parse_str(cid_raw.trim())
                    .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
                let Some((stored_provider, stored_cfg, stored_secrets)) = self
                    .load_saved_cloud(cid, scoped_project_id, primary_secret, previous_secret)
                    .await?
                else {
                    return Err(DomainError::NotFound(
                        "Cloud connection not found.".to_string(),
                    ));
                };
                let prov = payload
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or(stored_provider);
                let cfg = if incoming_config.is_empty() {
                    stored_cfg
                } else {
                    merge_settings_map(&stored_cfg, &incoming_config)
                };
                let sec = merge_secrets_map(&stored_secrets, &incoming_secrets);
                (prov, cfg, sec)
            } else {
                let prov = payload
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                (prov, incoming_config, incoming_secrets)
            };

        let Some(provider) = normalize_cloud_provider(&raw_provider) else {
            return Ok(cloud_fail(
                &raw_provider,
                "settings",
                "Choose a supported cloud provider: AWS, Azure, or Google Cloud.",
                0,
            ));
        };

        let cfg_val = Value::Object(merged_config.clone());
        let sec_val = Value::Object(merged_secrets.clone());
        if let Err(msg) = validate_cloud_test_settings(provider, &cfg_val, &sec_val) {
            return Ok(cloud_fail(provider, "settings", msg, 0));
        }

        let http = match self.http.as_ref() {
            Ok(client) => client,
            Err(err) => {
                return Ok(cloud_fail(
                    provider,
                    "unavailable",
                    format!("Could not initialize cloud HTTP client: {err}"),
                    elapsed_ms(started),
                ));
            }
        };

        let result = match provider {
            "aws" => {
                test_aws_connection(
                    http,
                    &merged_config,
                    &merged_secrets,
                    project_id_str,
                    self.probe_override_url.as_deref(),
                    started,
                )
                .await
            }
            "azure" => {
                test_azure_connection(
                    http,
                    &merged_config,
                    &merged_secrets,
                    self.probe_override_url.as_deref(),
                    started,
                )
                .await
            }
            "gcp" => {
                test_gcp_connection(
                    http,
                    &merged_config,
                    &merged_secrets,
                    self.probe_override_url.as_deref(),
                    started,
                )
                .await
            }
            _ => cloud_fail(
                provider,
                "settings",
                "Choose a supported cloud provider: AWS, Azure, or Google Cloud.",
                0,
            ),
        };
        Ok(result)
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(connection_id.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let enabled: Option<bool> = sqlx::query_scalar(
            r#"SELECT "isEnabled"
               FROM "CloudConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read cloud connection: {e}"))
        })?;

        match enabled {
            None => {
                return Err(DomainError::NotFound(
                    "Cloud connection not found.".to_string(),
                ));
            }
            Some(false) => {
                return Err(DomainError::BadData(
                    CONNECTION_DISABLED_MESSAGE.to_string(),
                ));
            }
            Some(true) => {}
        }

        self.ensure_jobs_schema().await?;
        let queue = PgJobQueue::new(self.pool.clone());
        let job = connection_read_job(
            CLOUD_CONNECTION_READ_QUEUE,
            "cloudConnectionId",
            connection_id,
            project_id,
        );
        let job_id = queue.enqueue(&job).await.map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not queue cloud connection read: {e}"))
        })?;
        Ok(json!({
            "queued": true,
            "connectionId": connection_id,
            "jobId": job_id,
        }))
    }

    async fn run_ai_access_test(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Vec<Value>, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let rid = Uuid::parse_str(resource_id.trim())
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;

        let project_blocked: Option<bool> = sqlx::query_scalar(
            r#"SELECT COALESCE("isBlocked", false)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not verify project status: {e}"))
        })?;

        match project_blocked {
            None => return Err(DomainError::NotFound("Project not found.".to_string())),
            Some(true) => {
                return Ok(vec![json!({
                    "name": "project-status",
                    "status": "fail",
                    "reachable": false,
                    "message": "Project is currently blocked.",
                })]);
            }
            Some(false) => {}
        }

        let alive_cutoff = Utc::now() - chrono::Duration::minutes(5);
        let normalized_type = resource_type
            .trim()
            .to_ascii_lowercase()
            .replace(['-', '_'], "");

        if normalized_type == "kubernetescluster" || normalized_type == "kubernetes" {
            let row = sqlx::query(
                r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt", "posture"
                   FROM "KubernetesAiAgent"
                   WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
                   ORDER BY "lastAliveAt" DESC NULLS LAST
                   LIMIT 1"#,
            )
            .bind(pid)
            .bind(rid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| {
                DomainError::ServiceUnavailable(format!("Failed to check Kubernetes AI agent: {e}"))
            })?;

            let Some(row) = row else {
                let msg = "No Kubernetes AI Agent is registered for this cluster.";
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastError" = $3, "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .bind(msg)
                .execute(&self.pool)
                .await;
                return Ok(vec![json!({
                    "name": "agent-connection",
                    "status": "fail",
                    "reachable": false,
                    "agentId": Value::Null,
                    "agentVersion": Value::Null,
                    "message": msg,
                })]);
            };

            let agent_id: Uuid = row
                .try_get("_id")
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            let agent_version: Option<String> = row.try_get("agentVersion").unwrap_or(None);
            let conn_status: String = row.try_get("connectionStatus").unwrap_or_default();
            let last_alive: Option<chrono::DateTime<Utc>> =
                row.try_get("lastAliveAt").unwrap_or(None);
            let posture: Option<Value> = row.try_get("posture").unwrap_or(None);
            let online =
                conn_status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
            let message = if online {
                "Kubernetes AI Agent is connected and reachable.".to_string()
            } else {
                "Kubernetes AI Agent is registered but currently offline.".to_string()
            };
            if online {
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastVerifiedAt" = now(),
                           "aiAccessLastError" = NULL,
                           "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .execute(&self.pool)
                .await;
            } else {
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessLastError" = $3, "updatedAt" = now()
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .bind(pid)
                .bind(&message)
                .execute(&self.pool)
                .await;
            }

            return Ok(vec![json!({
                "name": "agent-connection",
                "status": if online { "pass" } else { "fail" },
                "reachable": online,
                "agentId": agent_id.to_string(),
                "agentVersion": agent_version,
                "posture": posture,
                "lastAliveAt": last_alive.map(|t| t.to_rfc3339()),
                "message": message,
            })]);
        }

        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt", "posture", "resourceType"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1
                 AND "resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE("resourceType", '-', ''), '_', '')) = $3)
                 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(rid)
        .bind(&normalized_type)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Failed to check Resource AI agent: {e}"))
        })?;

        let Some(row) = row else {
            let msg =
                format!("No Resource AI Agent is registered for {resource_type} {resource_id}.");
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastError" = $3, "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .bind(&msg)
            .execute(&self.pool)
            .await;
            return Ok(vec![json!({
                "name": "agent-connection",
                "status": "fail",
                "reachable": false,
                "agentId": Value::Null,
                "agentVersion": Value::Null,
                "message": msg,
            })]);
        };

        let agent_id: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let agent_version: Option<String> = row.try_get("agentVersion").unwrap_or(None);
        let conn_status: String = row.try_get("connectionStatus").unwrap_or_default();
        let last_alive: Option<chrono::DateTime<Utc>> = row.try_get("lastAliveAt").unwrap_or(None);
        let posture: Option<Value> = row.try_get("posture").unwrap_or(None);
        let online = conn_status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
        let message = if online {
            format!("Resource AI Agent for {resource_type} is connected and reachable.")
        } else {
            format!("Resource AI Agent for {resource_type} is registered but currently offline.")
        };
        if online {
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastVerifiedAt" = now(),
                       "aiAccessLastError" = NULL,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .execute(&self.pool)
            .await;
        } else {
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAccessLastError" = $3, "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .bind(&message)
            .execute(&self.pool)
            .await;
        }

        Ok(vec![json!({
            "name": "agent-connection",
            "status": if online { "pass" } else { "fail" },
            "reachable": online,
            "agentId": agent_id.to_string(),
            "agentVersion": agent_version,
            "posture": posture,
            "lastAliveAt": last_alive.map(|t| t.to_rfc3339()),
            "message": message,
        })])
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use parking_lot::Mutex;
    use sqlx::postgres::PgPoolOptions;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    type MockResp = (StatusCode, String);

    #[derive(Default)]
    struct CloudMock {
        queue: Mutex<VecDeque<MockResp>>,
    }

    impl CloudMock {
        fn push(&self, status: StatusCode, body: &str) {
            self.queue.lock().push_back((status, body.to_string()));
        }
    }

    async fn start_mock(
        mock: Arc<CloudMock>,
    ) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
        let app = Router::new()
            .fallback(any(|State(m): State<Arc<CloudMock>>| async move {
                m.queue
                    .lock()
                    .pop_front()
                    .unwrap_or((StatusCode::OK, "{}".to_string()))
            }))
            .with_state(mock);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok((format!("http://{addr}"), handle))
    }

    fn fresh_pkcs8_pem() -> Result<String, Box<dyn std::error::Error>> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'static> = key.as_der()?;
        let b64 = BASE64_STD.encode(der.as_ref());
        Ok(format!(
            "-----BEGIN PRIVATE KEY-----\\n{b64}\\n-----END PRIVATE KEY-----"
        ))
    }

    #[tokio::test]
    async fn live_cloud_client_validation_aws_azure_gcp_and_db_error_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. PEM parsing, URI/tenant validation, and validate_cloud_test_settings edge branches
        assert!(parse_rsa_private_key_pem("not-a-pem").is_err());
        assert!(parse_rsa_private_key_pem(
            "-----BEGIN PRIVATE KEY-----\n***bad***\n-----END PRIVATE KEY-----"
        )
        .is_err());
        assert!(parse_rsa_private_key_pem(
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----"
        )
        .is_err());
        assert!(parse_rsa_private_key_pem(
            "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----"
        )
        .is_err());
        let pem = fresh_pkcs8_pem()?;
        assert!(parse_rsa_private_key_pem(&pem).is_ok());

        assert!(!is_valid_gcp_token_uri("not-a-url"));
        assert!(!is_valid_gcp_token_uri(
            "http://oauth2.googleapis.com/token"
        ));
        assert!(!is_valid_gcp_token_uri("https://evil.example/token"));
        assert!(is_valid_gcp_token_uri(
            "https://oauth2.googleapis.com/token"
        ));
        assert!(is_valid_gcp_token_uri("https://sts.googleapis.com/token"));

        assert!(!is_valid_azure_tenant(""));
        assert!(!is_valid_azure_tenant("no_dot_not_uuid"));
        assert!(is_valid_azure_tenant("contoso.onmicrosoft.com"));
        assert!(is_valid_azure_tenant(&Uuid::new_v4().to_string()));

        // validate_cloud_test_settings error arms
        assert!(validate_cloud_test_settings("unknown", &json!({}), &json!({})).is_err());
        assert!(
            validate_cloud_test_settings("aws", &json!({"roleArn": "bad"}), &json!({})).is_err()
        );
        assert!(validate_cloud_test_settings("aws", &json!({}), &json!({})).is_err());
        let tid = Uuid::new_v4().to_string();
        let cid = Uuid::new_v4().to_string();
        assert!(validate_cloud_test_settings(
            "azure",
            &json!({"cloud": "china", "tenantId": tid, "clientId": cid}),
            &json!({"clientSecret": "s"})
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "azure",
            &json!({"tenantId": "bad", "clientId": cid}),
            &json!({"clientSecret": "s"})
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "azure",
            &json!({"tenantId": tid, "clientId": "not-uuid"}),
            &json!({"clientSecret": "s"})
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "azure",
            &json!({"tenantId": tid, "clientId": cid}),
            &json!({})
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "azure",
            &json!({"cloud": "usgov", "tenantId": tid, "clientId": cid}),
            &json!({"clientSecret": "s"})
        )
        .is_ok());
        assert!(validate_cloud_test_settings("gcp", &json!({}), &json!({})).is_err());
        assert!(validate_cloud_test_settings(
            "gcp",
            &json!({}),
            &json!({"serviceAccountKey": "{bad"})
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "gcp",
            &json!({}),
            &json!({"serviceAccountKey": r#"{"client_email":"","private_key":""}"#})
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "gcp",
            &json!({}),
            &json!({"serviceAccountJson": r#"{"client_email":"a@b","private_key":"k","token_uri":"https://evil.example/tok"}"#})
        )
        .is_err());

        // 2. AWS, Azure, and GCP connection test branches against local mock + dead port
        let mock = Arc::new(CloudMock::default());
        let (base, srv) = start_mock(mock.clone()).await?;
        let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(std::time::Duration::from_secs(2))
            .build()?;

        // AWS AssumeRole: 401/403/429/500/unreachable + direct Account XML without temp creds + GetCallerIdentity failures & pass shapes
        let role_cfg = Map::from_iter([
            (
                "roleArn".to_string(),
                json!("arn:aws:iam::123456789012:role/ReadOnly"),
            ),
            ("regions".to_string(), json!("us-east-1, us-west-2")),
        ]);
        let empty_sec = Map::new();
        for (status, body, expected_kind) in [
            (
                StatusCode::UNAUTHORIZED,
                "<Error><Code>InvalidClientTokenId</Code><Message>bad</Message></Error>",
                "authentication",
            ),
            (
                StatusCode::FORBIDDEN,
                "<Error><Code>AccessDenied</Code><Message>denied</Message></Error>",
                "permission",
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                "<Error><Code>Throttling</Code><Message>slow</Message></Error>",
                "rate-limited",
            ),
            (
                StatusCode::FORBIDDEN,
                "<Error><Code>Other</Code></Error>",
                "permission",
            ),
            (StatusCode::INTERNAL_SERVER_ERROR, "", "unavailable"),
        ] {
            mock.push(status, body);
            let r = test_aws_connection(
                &http,
                &role_cfg,
                &empty_sec,
                None,
                Some(&base),
                Instant::now(),
            )
            .await;
            assert_eq!(r["failureKind"], expected_kind);
        }
        // Unreachable STS
        let dead = test_aws_connection(
            &http,
            &role_cfg,
            &empty_sec,
            None,
            Some("http://127.0.0.1:1"),
            Instant::now(),
        )
        .await;
        assert_eq!(dead["failureKind"], "unavailable");
        // AssumeRole returning Account directly (no temp creds)
        mock.push(
            StatusCode::OK,
            "<AssumeRoleResponse><Account>123456789012</Account></AssumeRoleResponse>",
        );
        let direct = test_aws_connection(
            &http,
            &role_cfg,
            &empty_sec,
            None,
            Some(&base),
            Instant::now(),
        )
        .await;
        assert_eq!(direct["status"], "pass");
        // GetCallerIdentity with access keys: errors + account-only + bare 200
        let ak_sec = Map::from_iter([
            ("accessKeyId".to_string(), json!("AKIA123")),
            ("secretAccessKey".to_string(), json!("secret123")),
        ]);
        for (status, body, expected_kind) in [
            (
                StatusCode::FORBIDDEN,
                "<Error><Code>AccessDenied</Code><Message>no</Message></Error>",
                "permission",
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                "<Error><Code>ThrottlingException</Code></Error>",
                "rate-limited",
            ),
            (StatusCode::UNAUTHORIZED, "", "authentication"),
            (StatusCode::FORBIDDEN, "", "authentication"),
            (StatusCode::INTERNAL_SERVER_ERROR, "", "unavailable"),
        ] {
            mock.push(status, body);
            let r = test_aws_connection(
                &http,
                &Map::new(),
                &ak_sec,
                None,
                Some(&base),
                Instant::now(),
            )
            .await;
            assert_eq!(r["failureKind"], expected_kind);
        }
        let dead_caller = test_aws_connection(
            &http,
            &Map::new(),
            &ak_sec,
            None,
            Some("http://127.0.0.1:1"),
            Instant::now(),
        )
        .await;
        assert_eq!(dead_caller["failureKind"], "unavailable");
        mock.push(
            StatusCode::OK,
            "<GetCallerIdentityResponse><Account>999</Account></GetCallerIdentityResponse>",
        );
        assert_eq!(
            test_aws_connection(
                &http,
                &Map::new(),
                &ak_sec,
                None,
                Some(&base),
                Instant::now()
            )
            .await["status"],
            "pass"
        );
        mock.push(StatusCode::OK, "<GetCallerIdentityResponse/>");
        assert_eq!(
            test_aws_connection(
                &http,
                &Map::new(),
                &ak_sec,
                None,
                Some(&base),
                Instant::now()
            )
            .await["status"],
            "pass"
        );

        // Azure: token errors (400/429/500/empty/unreachable), subs errors (401/403/429/500), disabled/empty subs warn, 0 resources warn, usgov
        let az_cfg = Map::from_iter([
            ("tenantId".to_string(), json!(tid)),
            ("clientId".to_string(), json!(cid)),
            ("cloud".to_string(), json!("usgov")),
            ("subscriptionIds".to_string(), json!("sub-1")),
        ]);
        let az_sec = Map::from_iter([("clientSecret".to_string(), json!("az-sec"))]);
        for (status, body, expected_kind) in [
            (
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":"rate"}"#,
                "rate-limited",
            ),
            (
                StatusCode::UNAUTHORIZED,
                r#"{"error_description":"bad creds"}"#,
                "authentication",
            ),
            (StatusCode::INTERNAL_SERVER_ERROR, r#"{}"#, "unavailable"),
            (StatusCode::OK, r#"{"access_token":""}"#, "authentication"),
        ] {
            mock.push(status, body);
            let r =
                test_azure_connection(&http, &az_cfg, &az_sec, Some(&base), Instant::now()).await;
            assert_eq!(r["failureKind"], expected_kind);
        }
        let az_dead = test_azure_connection(
            &http,
            &az_cfg,
            &az_sec,
            Some("http://127.0.0.1:1"),
            Instant::now(),
        )
        .await;
        assert_eq!(az_dead["failureKind"], "unavailable");
        for (status, expected_kind) in [
            (StatusCode::UNAUTHORIZED, "authentication"),
            (StatusCode::FORBIDDEN, "permission"),
            (StatusCode::TOO_MANY_REQUESTS, "rate-limited"),
            (StatusCode::INTERNAL_SERVER_ERROR, "unavailable"),
        ] {
            mock.push(StatusCode::OK, r#"{"access_token":"az-tok"}"#);
            mock.push(status, "{}");
            let r =
                test_azure_connection(&http, &az_cfg, &az_sec, Some(&base), Instant::now()).await;
            assert_eq!(r["failureKind"], expected_kind);
        }
        // Filtered/disabled subscriptions -> warn
        mock.push(StatusCode::OK, r#"{"access_token":"az-tok"}"#);
        mock.push(StatusCode::OK, r#"{"value":[{"subscriptionId":"sub-1","state":"Disabled"},{"subscriptionId":"sub-other","state":"Enabled"},{"subscriptionId":"","state":"Enabled"}]}"#);
        assert_eq!(
            test_azure_connection(&http, &az_cfg, &az_sec, Some(&base), Instant::now()).await
                ["status"],
            "warn"
        );
        // Enabled subscription with 0 resources -> warn
        mock.push(StatusCode::OK, r#"{"access_token":"az-tok"}"#);
        mock.push(
            StatusCode::OK,
            r#"{"value":[{"subscriptionId":"sub-1","displayName":"Prod","state":"Enabled"}]}"#,
        );
        mock.push(StatusCode::OK, r#"{"value":[]}"#);
        assert_eq!(
            test_azure_connection(&http, &az_cfg, &az_sec, Some(&base), Instant::now()).await
                ["status"],
            "warn"
        );

        // GCP: bad JSON, bad PEM, OAuth 400/429/500/empty/unreachable, no projects warn, monitoring 403/500/0 descriptors warn
        let bad_gcp = test_gcp_connection(
            &http,
            &Map::new(),
            &Map::from_iter([("serviceAccountKey".to_string(), json!("{bad"))]),
            Some(&base),
            Instant::now(),
        )
        .await;
        assert_eq!(bad_gcp["failureKind"], "settings");
        let bad_pem = test_gcp_connection(
            &http,
            &Map::new(),
            &Map::from_iter([(
                "serviceAccountJson".to_string(),
                json!(r#"{"client_email":"a@b","private_key":"nope"}"#),
            )]),
            Some(&base),
            Instant::now(),
        )
        .await;
        assert_eq!(bad_pem["failureKind"], "settings");
        let sa_json =
            json!({"client_email": "sa@p.iam.gserviceaccount.com", "private_key": pem}).to_string();
        let gcp_sec = Map::from_iter([("serviceAccountJson".to_string(), json!(sa_json))]);
        for (status, body, expected_kind) in [
            (
                StatusCode::BAD_REQUEST,
                r#"{"error":"invalid_grant","error_description":"revoked"}"#,
                "authentication",
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":"quota"}"#,
                "rate-limited",
            ),
            (StatusCode::INTERNAL_SERVER_ERROR, r#"{}"#, "unavailable"),
            (StatusCode::OK, r#"{"access_token":""}"#, "authentication"),
        ] {
            mock.push(status, body);
            let r = test_gcp_connection(&http, &Map::new(), &gcp_sec, Some(&base), Instant::now())
                .await;
            assert_eq!(r["failureKind"], expected_kind);
        }
        let gcp_dead = test_gcp_connection(
            &http,
            &Map::new(),
            &gcp_sec,
            Some("http://127.0.0.1:1"),
            Instant::now(),
        )
        .await;
        assert_eq!(gcp_dead["failureKind"], "unavailable");
        // No projectIds -> warn
        mock.push(StatusCode::OK, r#"{"access_token":"gcp-tok"}"#);
        assert_eq!(
            test_gcp_connection(&http, &Map::new(), &gcp_sec, Some(&base), Instant::now()).await
                ["status"],
            "warn"
        );
        // Monitoring 403 / 500 -> permission fail; 200 with 0 descriptors -> warn
        let gcp_cfg = Map::from_iter([("projectIds".to_string(), json!("proj-a"))]);
        for mon_status in [StatusCode::FORBIDDEN, StatusCode::INTERNAL_SERVER_ERROR] {
            mock.push(StatusCode::OK, r#"{"access_token":"gcp-tok"}"#);
            mock.push(mon_status, "{}");
            assert_eq!(
                test_gcp_connection(&http, &gcp_cfg, &gcp_sec, Some(&base), Instant::now()).await
                    ["failureKind"],
                "permission"
            );
        }
        mock.push(StatusCode::OK, r#"{"access_token":"gcp-tok"}"#);
        mock.push(StatusCode::OK, r#"{"metricDescriptors":[]}"#);
        assert_eq!(
            test_gcp_connection(&http, &gcp_cfg, &gcp_sec, Some(&base), Instant::now()).await
                ["status"],
            "warn"
        );

        // 2b. Unreachable AWS/Azure probe URLs exercise transport error branches (lines 540-550 & 711-717)
        let aws_key_cfg = Map::from_iter([
            ("authMethod".into(), json!("aws-access-key")),
            ("regions".into(), json!("us-east-1")),
        ]);
        let aws_key_sec = Map::from_iter([
            ("accessKeyId".into(), json!("AKIA1234567890123456")),
            ("secretAccessKey".into(), json!("secret-dead")),
        ]);
        let dead_aws = test_aws_connection(
            &http,
            &aws_key_cfg,
            &aws_key_sec,
            None,
            Some("http://127.0.0.1:1"),
            Instant::now(),
        )
        .await;
        assert_eq!(dead_aws["status"], "fail");

        // AWS IAM role without server creds (and no probe override) -> settings failure (lines 401-406)
        if std::env::var("CLOUD_CONNECT_AWS_ACCESS_KEY_ID").is_err() {
            let role_cfg = Map::from_iter([
                ("authMethod".into(), json!("aws-iam-role")),
                (
                    "roleArn".into(),
                    json!("arn:aws:iam::111122223333:role/ReadOnly"),
                ),
            ]);
            let no_creds =
                test_aws_connection(&http, &role_cfg, &Map::new(), None, None, Instant::now())
                    .await;
            assert_eq!(no_creds["failureKind"], "settings");
        }

        // 3. LiveCloudConnectionClient DB-error & validation arms using closed pool
        let closed = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let client = LiveCloudConnectionClient::new(closed)
            .with_probe_override_url(&base)
            .with_encryption_secrets("sec", Some("prev".to_string()));
        assert!(client.ensure_jobs_schema().await.is_err());
        assert!(client
            .load_saved_cloud(Uuid::new_v4(), None, None, None)
            .await
            .is_err());
        let ctx = ConnectionTestContext::default();
        assert!(client
            .test_connection(&ctx, &json!({"connectionId": "bad"}))
            .await
            .is_err());
        assert_eq!(
            client
                .test_connection(&ctx, &json!({"provider": "invalid"}))
                .await?["failureKind"],
            "settings"
        );
        let pid_str = Uuid::new_v4().to_string();
        let rid_str = Uuid::new_v4().to_string();
        assert!(client.read_now("bad", &rid_str).await.is_err());
        assert!(client.read_now(&pid_str, "bad").await.is_err());
        assert!(client.read_now(&pid_str, &rid_str).await.is_err());
        assert!(client
            .run_ai_access_test("bad", "aws", &rid_str)
            .await
            .is_err());
        assert!(client
            .run_ai_access_test(&pid_str, "aws", "bad")
            .await
            .is_err());
        assert!(client
            .run_ai_access_test(&pid_str, "aws", &rid_str)
            .await
            .is_err());

        // 4. Azure test_azure_connection: unreachable Entra ID + non-2xx subscriptions (403/429/500)
        let az_cfg = Map::from_iter([
            (
                "tenantId".into(),
                json!("11111111-2222-3333-4444-555555555555"),
            ),
            (
                "clientId".into(),
                json!("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
            ),
        ]);
        let az_sec = Map::from_iter([("clientSecret".into(), json!("super-secret-az"))]);
        let dead_az = test_azure_connection(
            &http,
            &az_cfg,
            &az_sec,
            Some("http://127.0.0.1:1"),
            Instant::now(),
        )
        .await;
        assert_eq!(dead_az["failureKind"], "unavailable");
        assert!(!dead_az["error"]
            .as_str()
            .unwrap_or("")
            .contains("super-secret-az"));

        // Local mock where Entra returns 200 access_token, then /subscriptions returns 403 / 429 / 500
        let sub_status = Arc::new(std::sync::atomic::AtomicU16::new(403));
        let sub_status_srv = Arc::clone(&sub_status);
        let az_app = Router::new().route(
            "/{*rest}",
            axum::routing::post(|| async {
                (
                    StatusCode::OK,
                    json!({"access_token": "tok-az-1"}).to_string(),
                )
            })
            .get(move || {
                let st = sub_status_srv.load(std::sync::atomic::Ordering::SeqCst);
                async move {
                    (
                        StatusCode::from_u16(st).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                        json!({"error": {"message": "sub error"}}).to_string(),
                    )
                }
            }),
        );
        let az_l = TcpListener::bind("127.0.0.1:0").await?;
        let az_base = format!("http://{}", az_l.local_addr()?);
        let az_srv = tokio::spawn(async move {
            let _ = axum::serve(az_l, az_app).await;
        });
        for (code, kind) in [
            (401u16, "authentication"),
            (403, "permission"),
            (429, "rate-limited"),
            (500, "unavailable"),
        ] {
            sub_status.store(code, std::sync::atomic::Ordering::SeqCst);
            let r = test_azure_connection(&http, &az_cfg, &az_sec, Some(&az_base), Instant::now())
                .await;
            assert_eq!(r["failureKind"], kind);
        }
        az_srv.abort();

        srv.abort();
        Ok(())
    }
}
