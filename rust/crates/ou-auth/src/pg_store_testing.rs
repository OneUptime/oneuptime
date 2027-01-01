//! Fixtures for tests over [`PgIdentityStore`] (feature `testing`): the rows
//! the in-memory store's `seed_*` stand for, written as Node keeps them.

use super::{failed, id_of, private_tables, PgIdentityStore, SYSTEM_ACTOR};
use crate::server_sending::ServerEmailConfig;
use crate::store::{
    GlobalAuthSettings, InvitationRecord, OidcProviderConfig, PrivateResourceConfig,
    PrivateResourceDetails, PrivateResourceKind, SamlProviderConfig, SessionTimes, SsoDomainRecord,
};
use crate::AuthError;
use chrono::{DateTime, Utc};
use ou_db_pg::Slug;
use serde_json::{json, Value};
use uuid::Uuid;

fn uuid(text: &str) -> Result<Uuid, AuthError> {
    id_of(text).ok_or_else(|| AuthError::BadData(format!("Not a UUID: {text}")))
}

/// The pages a provider may be kept for, and their columns naming them.
const OWNER_TABLES: [(&str, &str); 3] = [
    ("StatusPage", "statusPageId"),
    ("Dashboard", "dashboardId"),
    ("Form", "formId"),
];

impl PgIdentityStore {
    /// Deletes an account as Node's `deleteBy` does: its sessions, links and
    /// second factors go with it (`ON DELETE CASCADE`).
    pub async fn remove_user(&self, user_id: &str) -> Result<(), AuthError> {
        sqlx::query(r#"DELETE FROM "User" WHERE "_id" = $1"#)
            .bind(uuid(user_id)?)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// The columns of `User` that hold something of `user_id`'s sign-up: where they came from, and
    /// what they said of their company.
    pub async fn kept_of_sign_up(&self, user_id: &str) -> Result<Value, AuthError> {
        sqlx::query_scalar(
            r#"SELECT jsonb_strip_nulls(to_jsonb(kept)) FROM (
                   SELECT "utmSource", "utmMedium", "utmCampaign", "utmTerm", "utmContent",
                          "utmUrl", "utmId", "utmSourcePlatform", "utmCreativeFormat",
                          "utmMarketingTactic", "gadSource", "gadCampaignId", "clickIds",
                          "firstTouchAttribution", "companyName", "companyPhoneNumber", "jobRole",
                          "companySize", "referral"
                   FROM "User" WHERE "_id" = $1
               ) kept"#,
        )
        .bind(uuid(user_id)?)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    /// Keeps a picture (`File`), as a profile page uploads one.
    pub async fn seed_picture(&self, file_id: &str) -> Result<(), AuthError> {
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "file", "name", "fileType", "slug", "version")
               VALUES ($1, '\x89504e47', 'picture.png', 'image/png', 'picture-png', 1)"#,
        )
        .bind(uuid(file_id)?)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Moves a session's `createdAt`, `lastActiveAt` and
    /// `refreshTokenExpiresAt` to `times`.
    pub async fn set_session_times(
        &self,
        session_id: &str,
        times: &SessionTimes,
    ) -> Result<(), AuthError> {
        sqlx::query(
            r#"UPDATE "UserSession" SET "createdAt" = $2, "lastActiveAt" = $3,
               "refreshTokenExpiresAt" = $4 WHERE "_id" = $1"#,
        )
        .bind(uuid(session_id)?)
        .bind(times.signed_in_at)
        .bind(times.last_active_at)
        .bind(times.refresh_token_expires_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Moves a private session's `refreshTokenExpiresAt` to `expires_at`.
    pub async fn set_private_session_expiry(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<(), AuthError> {
        let sessions = private_tables(kind).sessions;
        let sql =
            format!(r#"UPDATE "{sessions}" SET "refreshTokenExpiresAt" = $2 WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(uuid(session_id)?)
            .bind(expires_at)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// Deletes a private user of any page, their sessions with them.
    pub async fn remove_private_user(&self, user_id: &str) -> Result<(), AuthError> {
        let user = uuid(user_id)?;
        for table in [
            "StatusPagePrivateUser",
            "DashboardPrivateUser",
            "FormPrivateUser",
        ] {
            let sql = format!(r#"DELETE FROM "{table}" WHERE "_id" = $1"#);
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(user)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
        }
        Ok(())
    }

    /// `GlobalConfig`'s sign-in settings, and the first sign-up's token.
    pub async fn seed_global_settings(
        &self,
        settings: &GlobalAuthSettings,
    ) -> Result<(), AuthError> {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "disableSignup", "requireSsoForLogin",
               "requireTwoFactorAuthForMasterAdmins", "disableMagicLinkLogin",
               "blockedEmailDomains", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "disableSignup" = EXCLUDED."disableSignup",
               "requireSsoForLogin" = EXCLUDED."requireSsoForLogin",
               "requireTwoFactorAuthForMasterAdmins" =
               EXCLUDED."requireTwoFactorAuthForMasterAdmins",
               "disableMagicLinkLogin" = EXCLUDED."disableMagicLinkLogin",
               "blockedEmailDomains" = EXCLUDED."blockedEmailDomains""#,
        )
        .bind(Uuid::nil())
        .bind(settings.disable_signup)
        .bind(settings.is_sso_required)
        .bind(settings.require_two_factor_for_master_admins)
        .bind(settings.disable_magic_link_login)
        .bind(settings.blocked_email_domains.as_deref())
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        *self.first_account_setup_token.write() = settings.first_account_setup_token.clone();
        Ok(())
    }

    /// Seeds `GlobalConfig`'s email columns and `serverSendingHealth` for
    /// `ServerSendingStatus` tests (`#13938`, `#13904`).
    pub async fn seed_server_email_config(
        &self,
        config: Option<&ServerEmailConfig>,
    ) -> Result<(), AuthError> {
        let Some(cfg) = config else {
            sqlx::query(
                r#"UPDATE "GlobalConfig" SET "emailServerType" = NULL, "smtpHost" = NULL,
                   "smtpPort" = NULL, "smtpUsername" = NULL, "smtpPassword" = NULL,
                   "smtpFromEmail" = NULL, "smtpFromName" = NULL, "smtpTransportType" = 'SMTP',
                   "smtpAuthType" = 'Username and Password', "smtpClientId" = NULL,
                   "smtpClientSecret" = NULL, "smtpTokenUrl" = NULL, "smtpScope" = NULL,
                   "sendgridApiKey" = NULL,
                   "sendgridFromEmail" = NULL, "sendgridFromName" = NULL,
                   "amazonSesAuthenticationType" = NULL, "amazonSesAccessKeyId" = NULL,
                   "amazonSesSecretAccessKey" = NULL, "amazonSesRegion" = NULL,
                   "amazonSesFromEmail" = NULL, "mailgunApiKey" = NULL, "mailgunDomain" = NULL,
                   "mailgunFromEmail" = NULL, "postmarkServerToken" = NULL,
                   "postmarkFromEmail" = NULL, "resendApiKey" = NULL, "resendFromEmail" = NULL,
                   "serverSendingHealth" = NULL WHERE "_id" = $1"#,
            )
            .bind(Uuid::nil())
            .execute(&self.pool)
            .await
            .map_err(failed)?;
            return Ok(());
        };
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "emailServerType", "smtpTransportType",
               "smtpAuthType", "smtpHost", "smtpPort", "smtpUsername", "smtpPassword",
               "smtpFromEmail", "smtpFromName", "smtpClientId", "smtpClientSecret",
               "smtpTokenUrl", "sendgridApiKey", "sendgridFromEmail", "sendgridFromName",
               "amazonSesAuthenticationType", "amazonSesAccessKeyId",
               "amazonSesSecretAccessKey", "amazonSesRegion", "amazonSesFromEmail",
               "mailgunApiKey", "mailgunDomain", "mailgunFromEmail",
               "postmarkServerToken", "postmarkFromEmail",
               "resendApiKey", "resendFromEmail", "serverSendingHealth", "smtpScope",
               "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15,
               $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, 1,
               now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType",
               "smtpTransportType" = EXCLUDED."smtpTransportType",
               "smtpAuthType" = EXCLUDED."smtpAuthType",
               "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort",
               "smtpUsername" = EXCLUDED."smtpUsername",
               "smtpPassword" = EXCLUDED."smtpPassword",
               "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName",
               "smtpClientId" = EXCLUDED."smtpClientId",
               "smtpClientSecret" = EXCLUDED."smtpClientSecret",
               "smtpTokenUrl" = EXCLUDED."smtpTokenUrl",
               "sendgridApiKey" = EXCLUDED."sendgridApiKey",
               "sendgridFromEmail" = EXCLUDED."sendgridFromEmail",
               "sendgridFromName" = EXCLUDED."sendgridFromName",
               "amazonSesAuthenticationType" = EXCLUDED."amazonSesAuthenticationType",
               "amazonSesAccessKeyId" = EXCLUDED."amazonSesAccessKeyId",
               "amazonSesSecretAccessKey" = EXCLUDED."amazonSesSecretAccessKey",
               "amazonSesRegion" = EXCLUDED."amazonSesRegion",
               "amazonSesFromEmail" = EXCLUDED."amazonSesFromEmail",
               "mailgunApiKey" = EXCLUDED."mailgunApiKey",
               "mailgunDomain" = EXCLUDED."mailgunDomain",
               "mailgunFromEmail" = EXCLUDED."mailgunFromEmail",
               "postmarkServerToken" = EXCLUDED."postmarkServerToken",
               "postmarkFromEmail" = EXCLUDED."postmarkFromEmail",
               "resendApiKey" = EXCLUDED."resendApiKey",
               "resendFromEmail" = EXCLUDED."resendFromEmail",
               "serverSendingHealth" = EXCLUDED."serverSendingHealth",
               "smtpScope" = EXCLUDED."smtpScope""#,
        )
        .bind(Uuid::nil())
        .bind(&cfg.email_server_type)
        .bind(cfg.smtp_transport_type.as_deref().unwrap_or("SMTP"))
        .bind(
            cfg.smtp_auth_type
                .as_deref()
                .unwrap_or("Username and Password"),
        )
        .bind(&cfg.smtp_host)
        .bind(cfg.smtp_port)
        .bind(&cfg.smtp_username)
        .bind(&cfg.smtp_password)
        .bind(&cfg.smtp_from_email)
        .bind(&cfg.smtp_from_name)
        .bind(&cfg.smtp_client_id)
        .bind(&cfg.smtp_client_secret)
        .bind(&cfg.smtp_token_url)
        .bind(&cfg.sendgrid_api_key)
        .bind(&cfg.sendgrid_from_email)
        .bind(&cfg.sendgrid_from_name)
        .bind(&cfg.amazon_ses_authentication_type)
        .bind(&cfg.amazon_ses_access_key_id)
        .bind(&cfg.amazon_ses_secret_access_key)
        .bind(&cfg.amazon_ses_region)
        .bind(&cfg.amazon_ses_from_email)
        .bind(&cfg.mailgun_api_key)
        .bind(&cfg.mailgun_domain)
        .bind(&cfg.mailgun_from_email)
        .bind(&cfg.postmark_server_token)
        .bind(&cfg.postmark_from_email)
        .bind(&cfg.resend_api_key)
        .bind(&cfg.resend_from_email)
        .bind(&cfg.server_sending_health)
        .bind(&cfg.smtp_scope)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// The project `project_id`, with room for `seat_limit` people when
    /// given, and its teams `team_ids`.
    pub async fn seed_project(
        &self,
        project_id: &str,
        team_ids: &[String],
        seat_limit: Option<usize>,
    ) -> Result<(), AuthError> {
        let project = uuid(project_id)?;
        self.ensure_project(project).await?;
        if let Some(limit) = seat_limit {
            sqlx::query(r#"UPDATE "Project" SET "seatLimit" = $2 WHERE "_id" = $1"#)
                .bind(project)
                .bind(i32::try_from(limit).unwrap_or(i32::MAX))
                .execute(&self.pool)
                .await
                .map_err(failed)?;
        }
        // A team whose ID is not a UUID cannot be in Node's tables.
        let teams: Vec<Uuid> = team_ids.iter().filter_map(|team| id_of(team)).collect();
        for team in &teams {
            self.ensure_team(project, *team).await?;
        }
        // The project's teams are these and no others.
        sqlx::query(r#"DELETE FROM "Team" WHERE "projectId" = $1 AND NOT ("_id" = ANY($2))"#)
            .bind(project)
            .bind(&teams)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// A project that signs its people in with its own provider (`manageSignInWithSso`).
    pub async fn seed_project_managing_sign_in_with_sso(
        &self,
        project_id: &str,
    ) -> Result<(), AuthError> {
        let project = uuid(project_id)?;
        self.ensure_project(project).await?;
        sqlx::query(r#"UPDATE "Project" SET "manageSignInWithSso" = true, "requireSsoForLogin" = true WHERE "_id" = $1"#)
            .bind(project)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// Blocks a project as a master admin does, or unblocks it.
    pub async fn set_project_blocked(
        &self,
        project_id: &str,
        is_blocked: bool,
    ) -> Result<(), AuthError> {
        let project = uuid(project_id)?;
        self.ensure_project(project).await?;
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = $2 WHERE "_id" = $1"#)
            .bind(project)
            .bind(is_blocked)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn ensure_project(&self, project: Uuid) -> Result<(), AuthError> {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType",
               "createdAt", "updatedAt") VALUES ($1, 'Project', $2, 1, $3, now(), now())
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(project)
        .bind(Slug::get_slug("Project", Some(100)))
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// A project's domain, made now, and the providers it is named for.
    pub async fn seed_sso_domain(&self, record: &SsoDomainRecord) -> Result<(), AuthError> {
        let project = uuid(&record.project_id)?;
        self.ensure_project(project).await?;
        let domain = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "slug",
               "domainVerificationText", "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, clock_timestamp(), clock_timestamp())"#,
        )
        .bind(domain)
        .bind(project)
        .bind(&record.domain)
        .bind(Slug::get_slug(&record.domain, Some(100)))
        .bind(format!("oneuptime-verification-{domain}"))
        .bind(record.is_verified)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        let joins = [
            (
                "ProjectSsoDomain",
                "projectSsoId",
                &record.saml_provider_ids,
            ),
            (
                "ProjectOidcDomain",
                "projectOidcId",
                &record.oidc_provider_ids,
            ),
        ];
        for (table, column, providers) in joins {
            for provider in providers {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "{table}" ("{column}", "domainId") VALUES ($1, $2)"#
                )))
                .bind(uuid(provider)?)
                .bind(domain)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
        }
        Ok(())
    }

    /// Names a project.
    pub async fn name_project(&self, project_id: &str, name: &str) -> Result<(), AuthError> {
        let project = uuid(project_id)?;
        self.ensure_project(project).await?;
        sqlx::query(r#"UPDATE "Project" SET "name" = $2 WHERE "_id" = $1"#)
            .bind(project)
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps a global provider to the projects it is attached to.
    pub async fn keep_to_attached_projects(&self, provider_id: &str) -> Result<(), AuthError> {
        let provider = uuid(provider_id)?;
        for table in ["GlobalSSO", "GlobalOIDC"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET "restrictToAttachedProjects" = true WHERE "_id" = $1"#
            )))
            .bind(provider)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        }
        Ok(())
    }

    /// Has a project's people sign in through one provider.
    pub async fn require_provider(
        &self,
        project_id: &str,
        provider_id: &str,
    ) -> Result<(), AuthError> {
        let project = uuid(project_id)?;
        self.ensure_project(project).await?;
        sqlx::query(r#"UPDATE "Project" SET "requireSsoWithSsoProviderId" = $2 WHERE "_id" = $1"#)
            .bind(project)
            .bind(uuid(provider_id)?)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn ensure_team(&self, project: Uuid, team: Uuid) -> Result<(), AuthError> {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version",
               "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Team', $3, 1, $4, now(), now()) ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(team)
        .bind(project)
        .bind(Slug::get_slug("Team", Some(100)))
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// The table a provider of `owner` is kept in, its owner column and the
    /// owner's project: a status page's, a dashboard's or a form's when
    /// `owner` is one, else a project's.
    async fn owner_of(
        &self,
        owner: Uuid,
        suffix: &str,
    ) -> Result<(String, String, Uuid), AuthError> {
        for (table, column) in OWNER_TABLES {
            let sql = format!(r#"SELECT "projectId" FROM "{table}" WHERE "_id" = $1"#);
            let project: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(owner)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed)?;
            if let Some(project) = project {
                return Ok((format!("{table}{suffix}"), column.to_string(), project));
            }
        }
        self.ensure_project(owner).await?;
        Ok((format!("Project{suffix}"), "projectId".to_string(), owner))
    }

    /// A SAML provider: server-wide when it has no owner, with its projects.
    pub async fn seed_saml_provider(&self, provider: &SamlProviderConfig) -> Result<(), AuthError> {
        let id = uuid(&provider.id)?;
        let common = r#""name", "description", "signatureMethod", "digestMethod", "signOnURL",
            "issuerURL", "publicCertificate", "isEnabled""#;
        let updates = r#""name" = EXCLUDED."name", "description" = EXCLUDED."description",
            "signatureMethod" = EXCLUDED."signatureMethod", "digestMethod" = EXCLUDED."digestMethod",
            "signOnURL" = EXCLUDED."signOnURL", "issuerURL" = EXCLUDED."issuerURL",
            "publicCertificate" = EXCLUDED."publicCertificate", "isEnabled" = EXCLUDED."isEnabled""#;
        let signature_method = provider.signature_method.as_deref().unwrap_or("RSA-SHA256");
        let digest_method = provider.digest_method.as_deref().unwrap_or("SHA256");
        match provider.owner_id.as_deref() {
            None => {
                let sql = format!(
                    r#"INSERT INTO "GlobalSSO" ("_id", {common}, "disableSignUpWithSso",
                       "singleLogoutURL", "signOutOfIdentityProvider", "version", "createdAt",
                       "updatedAt") VALUES ($1, $2, $3, $11, $12, $4, $5, $6, $7,
                       $8, $9, $10, 1, now(), now()) ON CONFLICT ("_id") DO UPDATE SET {updates},
                       "disableSignUpWithSso" = EXCLUDED."disableSignUpWithSso",
                       "singleLogoutURL" = EXCLUDED."singleLogoutURL",
                       "signOutOfIdentityProvider" = EXCLUDED."signOutOfIdentityProvider""#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(id)
                    .bind(&provider.name)
                    .bind(&provider.description)
                    .bind(&provider.sign_on_url)
                    .bind(&provider.issuer_url)
                    .bind(&provider.public_certificate_pem)
                    .bind(provider.is_enabled)
                    .bind(provider.disable_sign_up_with_sso)
                    .bind(&provider.sign_out_url)
                    .bind(provider.sign_out_of_identity_provider)
                    .bind(signature_method)
                    .bind(digest_method)
                    .execute(&self.pool)
                    .await
                    .map_err(failed)?;
                self.seed_attachments(
                    id,
                    &provider.global_attachments,
                    (
                        "GlobalSSOProject",
                        "globalSsoId",
                        "GlobalSSOProjectTeam",
                        "globalSsoProjectId",
                    ),
                )
                .await
            }
            Some(owner) => {
                let owner = uuid(owner)?;
                let (table, column, project) = self.owner_of(owner, "SSO").await?;
                let is_project = table == "ProjectSSO";
                // Only a project's provider says how to sign out of it.
                let (sign_out, sign_out_values, sign_out_updates) = if is_project {
                    (
                        r#", "singleLogoutURL", "signOutOfIdentityProvider""#,
                        ", $11, $12",
                        r#", "singleLogoutURL" = EXCLUDED."singleLogoutURL",
                        "signOutOfIdentityProvider" = EXCLUDED."signOutOfIdentityProvider""#,
                    )
                } else {
                    ("", "", "")
                };
                // A project's provider is named by its project alone.
                let (owner_column, owner_value) = if is_project {
                    (String::new(), "")
                } else {
                    (format!(r#", "{column}""#), ", $11")
                };
                let sql = format!(
                    r#"INSERT INTO "{table}" ("_id", "projectId"{owner_column}, {common}{sign_out},
                       "version", "createdAt", "updatedAt") VALUES ($1, $8{owner_value}, $2, $3,
                       $9, $10, $4, $5, $6, $7{sign_out_values}, 1, now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET {updates}{sign_out_updates}"#
                );
                let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(id)
                    .bind(&provider.name)
                    .bind(&provider.description)
                    .bind(&provider.sign_on_url)
                    .bind(&provider.issuer_url)
                    .bind(&provider.public_certificate_pem)
                    .bind(provider.is_enabled)
                    .bind(project)
                    .bind(signature_method)
                    .bind(digest_method);
                query = if is_project {
                    query
                        .bind(&provider.sign_out_url)
                        .bind(provider.sign_out_of_identity_provider)
                } else {
                    query.bind(owner)
                };
                query.execute(&self.pool).await.map_err(failed)?;
                if is_project {
                    let join = ("ProjectSsoTeam", "projectSsoId");
                    self.seed_teams(id, project, &provider.default_team_ids, join)
                        .await?;
                }
                Ok(())
            }
        }
    }

    /// An OIDC provider, its client secret encrypted as Node keeps it.
    pub async fn seed_oidc_provider(&self, provider: &OidcProviderConfig) -> Result<(), AuthError> {
        let id = uuid(&provider.id)?;
        let secret = ou_crypto::encrypt(&provider.client_secret, &self.encryption_secret);
        let common = r#""name", "description", "discoveryURL", "issuerURL", "clientId",
            "clientSecret", "scopes", "emailClaimName", "nameClaimName", "isEnabled""#;
        let updates = r#""name" = EXCLUDED."name", "description" = EXCLUDED."description",
            "discoveryURL" = EXCLUDED."discoveryURL", "issuerURL" = EXCLUDED."issuerURL",
            "clientId" = EXCLUDED."clientId", "clientSecret" = EXCLUDED."clientSecret",
            "scopes" = EXCLUDED."scopes", "emailClaimName" = EXCLUDED."emailClaimName",
            "isEnabled" = EXCLUDED."isEnabled""#;
        let owner = provider.owner_id.as_deref().map(uuid).transpose()?;
        let (table, project) = match owner {
            None => ("GlobalOIDC".to_string(), None),
            Some(owner) => {
                let (table, column, project) = self.owner_of(owner, "OIDC").await?;
                (table, Some((column, project, owner)))
            }
        };
        let (owner_columns, owner_values) = match &project {
            None => (r#", "disableSignUpWithSso""#.to_string(), ", $11"),
            Some((column, _, _)) if column == "projectId" => {
                (r#", "projectId""#.to_string(), ", $11")
            }
            Some((column, _, _)) => (format!(r#", "projectId", "{column}""#), ", $11, $12"),
        };
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", {common}{owner_columns}, "version", "createdAt",
               "updatedAt") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'name',
               $10{owner_values}, 1, now(), now()) ON CONFLICT ("_id") DO UPDATE SET {updates}"#
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(&provider.name)
            .bind(&provider.description)
            .bind(&provider.discovery_url)
            .bind(&provider.issuer_url)
            .bind(&provider.client_id)
            .bind(secret)
            .bind(&provider.scopes)
            .bind(&provider.email_claim)
            .bind(provider.is_enabled);
        let query = match &project {
            None => query.bind(provider.disable_sign_up_with_sso),
            Some((column, project, _)) if column == "projectId" => query.bind(*project),
            Some((_, project, owner)) => query.bind(*project).bind(*owner),
        };
        query.execute(&self.pool).await.map_err(failed)?;
        // Only a project's and the server's providers say whether to sign out of them too.
        if table == "ProjectOIDC" || table == "GlobalOIDC" {
            let sql = format!(
                r#"UPDATE "{table}" SET "signOutOfIdentityProvider" = $1 WHERE "_id" = $2"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider.sign_out_of_identity_provider)
                .bind(id)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
        }
        match project {
            None => {
                let tables = (
                    "GlobalOIDCProject",
                    "globalOidcId",
                    "GlobalOIDCProjectTeam",
                    "globalOidcProjectId",
                );
                self.seed_attachments(id, &provider.global_attachments, tables)
                    .await
            }
            Some((_, project, _)) if table == "ProjectOIDC" => {
                let join = ("ProjectOidcTeam", "projectOidcId");
                self.seed_teams(id, project, &provider.default_team_ids, join)
                    .await
            }
            Some(_) => Ok(()),
        }
    }

    async fn seed_teams(
        &self,
        provider: Uuid,
        project: Uuid,
        team_ids: &[String],
        (join, column): (&str, &str),
    ) -> Result<(), AuthError> {
        let sql = format!(r#"DELETE FROM "{join}" WHERE "{column}" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(provider)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        for team in team_ids.iter().filter_map(|team| id_of(team)) {
            self.ensure_team(project, team).await?;
            let sql = format!(r#"INSERT INTO "{join}" ("{column}", "teamId") VALUES ($1, $2)"#);
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(provider)
                .bind(team)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
        }
        Ok(())
    }

    async fn seed_attachments(
        &self,
        provider: Uuid,
        attachments: &[crate::saml::GlobalSsoAttachment],
        (projects, column, project_teams, project_column): (&str, &str, &str, &str),
    ) -> Result<(), AuthError> {
        let sql = format!(
            r#"DELETE FROM "{project_teams}" WHERE "{project_column}" IN
               (SELECT "_id" FROM "{projects}" WHERE "{column}" = $1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(provider)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        let sql = format!(r#"DELETE FROM "{projects}" WHERE "{column}" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(provider)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        for attachment in attachments {
            let project = uuid(&attachment.project_id)?;
            self.ensure_project(project).await?;
            let attachment_id = Uuid::new_v4();
            let sql = format!(
                r#"INSERT INTO "{projects}" ("_id", "{column}", "projectId", "isEnabled",
                   "version", "createdAt", "updatedAt") VALUES ($1, $2, $3, $4, 1, now(), now())"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(attachment_id)
                .bind(provider)
                .bind(project)
                .bind(attachment.is_enabled)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            for team in attachment
                .valid_team_ids
                .iter()
                .filter_map(|team| id_of(team))
            {
                self.ensure_team(project, team).await?;
                let sql = format!(
                    r#"INSERT INTO "{project_teams}" ("{project_column}", "teamId") VALUES ($1, $2)"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(attachment_id)
                    .bind(team)
                    .execute(&self.pool)
                    .await
                    .map_err(failed)?;
            }
        }
        Ok(())
    }

    /// An invitation as Node keeps one: a team membership not yet accepted,
    /// of the account at its address - made for it when there is none, as
    /// inviting an address with no account does.
    pub async fn seed_invitation(&self, invitation: &InvitationRecord) -> Result<(), AuthError> {
        self.seed_invitation_with_details(invitation, None, None)
            .await
    }

    /// An invitation with optional inviter user ID and invitee name
    /// (`TeamMember.createdByUserId`, `TeamMember.inviteeName`, #13904).
    pub async fn seed_invitation_with_details(
        &self,
        invitation: &InvitationRecord,
        inviter_user_id: Option<&str>,
        invitee_name: Option<&str>,
    ) -> Result<(), AuthError> {
        let project = uuid(&invitation.project_id)?;
        self.ensure_project(project).await?;
        let team = uuid(&invitation.team_id)?;
        self.ensure_team(project, team).await?;
        let email = invitation.email.trim().to_lowercase();
        let existing: Option<Uuid> =
            sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "email" = $1"#)
                .bind(&email)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed)?;
        let user = match existing {
            Some(user) => user,
            None => {
                let user = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "User" ("_id", "email", "slug", "version", "createdByActorType",
                       "createdAt", "updatedAt") VALUES ($1, $2, $3, 1, $4, now(), now())"#,
                )
                .bind(user)
                .bind(&email)
                .bind(Slug::get_slug("user", Some(100)))
                .bind(SYSTEM_ACTOR)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
                user
            }
        };
        let created_by = inviter_user_id.and_then(id_of);
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
               "hasAcceptedInvitation", "inviteeEmail", "createdByUserId", "inviteeName",
               "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, now(), now())"#,
        )
        .bind(uuid(&invitation.token)?)
        .bind(team)
        .bind(project)
        .bind(user)
        .bind(invitation.accepted)
        .bind(&email)
        .bind(created_by)
        .bind(invitee_name)
        .bind(SYSTEM_ACTOR)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// A reseller (`Reseller`) whose ID is `id`.
    pub async fn seed_reseller(
        &self,
        id: &str,
        username: &str,
        password: &str,
    ) -> Result<(), AuthError> {
        sqlx::query(
            r#"INSERT INTO "Reseller" ("_id", "resellerId", "name", "description", "username",
               "password", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Reseller', 'Reseller', $3, $4, 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(username)
        .bind(password)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// A status page, dashboard or form whose private users sign in as
    /// `config` says, in a project of its own.
    pub async fn seed_private_resource(
        &self,
        config: &PrivateResourceConfig,
    ) -> Result<(), AuthError> {
        self.seed_private_resource_details(&PrivateResourceDetails {
            config: config.clone(),
            is_archived: false,
            has_master_password: false,
            ip_allowlist: Vec::new(),
            logo_url: None,
            smtp_config_id: None,
        })
        .await
    }

    /// A status page, dashboard or form with full archived, master-password,
    /// logo file, and custom SMTP config metadata (#13939).
    pub async fn seed_private_resource_details(
        &self,
        details: &PrivateResourceDetails,
    ) -> Result<(), AuthError> {
        let config = &details.config;
        let id = uuid(&config.resource_id)?;
        let project = uuid(&config.project_id)?;
        self.ensure_project(project).await?;
        let require = config.require_sign_in;
        let sso_only = !config.allow_password_sign_in;
        let name = &config.name;
        let ip_whitelist =
            (!details.ip_allowlist.is_empty()).then(|| details.ip_allowlist.join("\n"));
        let master_password = details
            .has_master_password
            .then_some("seeded-master-password");
        match config.kind {
            PrivateResourceKind::StatusPage => {
                let logo_file_id: Option<Uuid> = if details.logo_url.is_some() {
                    let file_id = Uuid::new_v4();
                    sqlx::query(
                        r#"INSERT INTO "File" ("_id", "projectId", "file", "name", "fileType",
                           "slug", "isPublic", "version", "createdAt", "updatedAt")
                           VALUES ($1, $2, '\x89504e47', 'logo.png', 'image/png', $3, false, 1,
                           now(), now())"#,
                    )
                    .bind(file_id)
                    .bind(project)
                    .bind(Slug::get_slug("logo", Some(100)))
                    .execute(&self.pool)
                    .await
                    .map_err(failed)?;
                    Some(file_id)
                } else {
                    None
                };
                let smtp_config_id: Option<Uuid> = match details.smtp_config_id.as_deref() {
                    Some(smtp) => {
                        let smtp_id = uuid(smtp)?;
                        sqlx::query(
                            r#"INSERT INTO "ProjectSMTPConfig" ("_id", "projectId", "name", "slug",
                               "fromEmail", "fromName", "version", "createdAt", "updatedAt")
                               VALUES ($1, $2, 'Status SMTP', $3, 'status@example.com', 'Status',
                               1, now(), now()) ON CONFLICT ("_id") DO NOTHING"#,
                        )
                        .bind(smtp_id)
                        .bind(project)
                        .bind(Slug::get_slug("status-smtp", Some(100)))
                        .execute(&self.pool)
                        .await
                        .map_err(failed)?;
                        Some(smtp_id)
                    }
                    None => None,
                };
                sqlx::query(
                    r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "pageTitle", "slug",
                       "isPublicStatusPage", "requireSsoForLogin", "enableMagicLinkLogin",
                       "isArchived", "enableMasterPassword", "masterPassword", "logoFileId",
                       "smtpConfigId", "ipWhitelist", "version", "createdAt", "updatedAt")
                       VALUES ($1, $12, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $13, 1, now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                       "pageTitle" = EXCLUDED."pageTitle",
                       "isPublicStatusPage" = EXCLUDED."isPublicStatusPage",
                       "requireSsoForLogin" = EXCLUDED."requireSsoForLogin",
                       "enableMagicLinkLogin" = EXCLUDED."enableMagicLinkLogin",
                       "isArchived" = EXCLUDED."isArchived",
                       "enableMasterPassword" = EXCLUDED."enableMasterPassword",
                       "masterPassword" = EXCLUDED."masterPassword",
                       "logoFileId" = EXCLUDED."logoFileId",
                       "smtpConfigId" = EXCLUDED."smtpConfigId",
                       "ipWhitelist" = EXCLUDED."ipWhitelist""#,
                )
                .bind(id)
                .bind(name)
                .bind(Slug::get_slug(name, Some(100)))
                .bind(!require)
                .bind(sso_only)
                .bind(config.allow_magic_link_sign_in)
                .bind(details.is_archived)
                .bind(details.has_master_password)
                .bind(master_password)
                .bind(logo_file_id)
                .bind(smtp_config_id)
                .bind(project)
                .bind(ip_whitelist)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            PrivateResourceKind::Dashboard => {
                sqlx::query(
                    r#"INSERT INTO "Dashboard" ("_id", "projectId", "name", "slug",
                       "dashboardViewConfig", "isPublicDashboard", "requireSignIn",
                       "requireSsoForLogin", "isArchived", "enableMasterPassword",
                       "masterPassword", "ipWhitelist", "version", "createdAt", "updatedAt")
                       VALUES ($1, $11, $2, $3, $4, $5, $6, $7, $8, $9, $10, $12, 1, now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                       "isPublicDashboard" = EXCLUDED."isPublicDashboard",
                       "requireSignIn" = EXCLUDED."requireSignIn",
                       "requireSsoForLogin" = EXCLUDED."requireSsoForLogin",
                       "isArchived" = EXCLUDED."isArchived",
                       "enableMasterPassword" = EXCLUDED."enableMasterPassword",
                       "masterPassword" = EXCLUDED."masterPassword",
                       "ipWhitelist" = EXCLUDED."ipWhitelist""#,
                )
                .bind(id)
                .bind(name)
                .bind(Slug::get_slug(name, Some(100)))
                .bind(json!({ "_type": "DashboardViewConfig", "components": [] }))
                // Its private users sign in on its public link.
                .bind(true)
                .bind(require)
                .bind(sso_only)
                .bind(details.is_archived)
                .bind(details.has_master_password)
                .bind(master_password)
                .bind(project)
                .bind(ip_whitelist)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
            PrivateResourceKind::Form => {
                sqlx::query(
                    r#"INSERT INTO "Form" ("_id", "projectId", "name", "shareKey", "requireSignIn",
                       "requireSsoForLogin", "isEnabled", "enableFollowUps", "ipWhitelist",
                       "version", "createdAt", "updatedAt")
                       VALUES ($1, $7, $2, $3, $4, $5, $6, $6, $8, 1, now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                       "requireSignIn" = EXCLUDED."requireSignIn",
                       "requireSsoForLogin" = EXCLUDED."requireSsoForLogin",
                       "isEnabled" = EXCLUDED."isEnabled",
                       "enableFollowUps" = EXCLUDED."enableFollowUps",
                       "ipWhitelist" = EXCLUDED."ipWhitelist""#,
                )
                .bind(id)
                .bind(name)
                .bind(Uuid::new_v4())
                .bind(require)
                .bind(sso_only)
                .bind(!details.is_archived)
                .bind(project)
                .bind(ip_whitelist)
                .execute(&self.pool)
                .await
                .map_err(failed)?;
            }
        }
        Ok(())
    }

    /// A custom domain of a page (`StatusPageDomain`, `DashboardDomain`,
    /// `FormDomain`), in its `Domain`.
    pub async fn seed_custom_domain(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        full_domain: &str,
        (is_ssl_provisioned, is_custom_certificate, is_cname_verified): (bool, bool, bool),
    ) -> Result<(), AuthError> {
        let resource = uuid(resource_id)?;
        let (owner, table, column) = match kind {
            PrivateResourceKind::StatusPage => ("StatusPage", "StatusPageDomain", "statusPageId"),
            PrivateResourceKind::Dashboard => ("Dashboard", "DashboardDomain", "dashboardId"),
            PrivateResourceKind::Form => ("Form", "FormDomain", "formId"),
        };
        // The domain is the project's that owns the page.
        let project: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "projectId" FROM "{owner}" WHERE "_id" = $1"#
        )))
        .bind(resource)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        let domain = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "slug",
               "domainVerificationText", "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, true, 1, now(), now())"#,
        )
        .bind(domain)
        .bind(project)
        .bind(full_domain)
        .bind(Slug::get_slug(full_domain, Some(100)))
        .bind(format!("oneuptime-verification-{domain}"))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "domainId", "{column}", "subdomain",
               "fullDomain", "cnameVerificationToken", "isSslProvisioned",
               "isCustomCertificate", "isCnameVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $8, $3, $2, '', $4, 'cname', $5, $6, $7, 1, now(), now())"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(resource)
            .bind(domain)
            .bind(full_domain)
            .bind(is_ssl_provisioned)
            .bind(is_custom_certificate)
            .bind(is_cname_verified)
            .bind(project)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }
}
