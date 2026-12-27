//! Enterprise license customer emails, expiry reminders, and PgEnterpriseLicensing adapter.

use super::*;
use crate::caller::thrown;
use crate::license::{
    compute_effective_user_count, evaluate_seat_limit, format_seat_limit_reached_message,
    get_due_reminder, is_instance_counted_towards_usage, is_license_live, license_reason_message,
    reminder_dedup_key, sign_license_token, EffectiveLicenseUsageInput, EnterpriseFeature,
    LicenseEnvironment, LicenseInputs, LicenseInputsLoader, LicenseInstanceUsageRecord,
    LicenseProvider, LicenseSnapshot, LicenseStatus, LicenseTokenClaims, LicenseTokenSource,
    LicenseUserCountSource, LicenseVerification, DEFAULT_EXPIRY_REMINDER_DAYS, GRACE_PERIOD_DAYS,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use crate::license_hooks::mask_license_key;
use crate::marketplace::classify_marketplace_license;
use crate::pg_billing::BillingMailer;
use crate::server::or_logged;
use async_trait::async_trait;
use aws_lc_rs::signature::Ed25519KeyPair;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_app::licensing::{
    CloudMarketplace, EnterpriseLicenseEnvironment, EnterpriseLicenseFeatures,
    EnterpriseLicenseGraceReason, EnterpriseLicenseSnapshot, EnterpriseLicenseStatus,
    EnterpriseLicenseTokenSource, EnterpriseLicenseVerification, EnterpriseLicensing, SeatUsage,
};
use ou_auth::request_origin::{EmailReader, RequestOrigin, RequestOriginEmailVars};
use ou_auth::server_sending::SeatLimitChecker;
use ou_auth::AuthError;
use ou_base_api::session_token::is_valid_email;
use ou_db_pg::DbError;
use ou_runtime::job_failures::one_failed;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

struct LicenseNotificationContext<'a> {
    reminder_days: i64,
    one_uptime_copy: Option<&'a str>,
    mailer: Option<&'a dyn BillingMailer>,
    public_url: &'a str,
    now: DateTime<Utc>,
}

impl PgLicenseStore {
    /// Marks `"isLicenseEmailPending" = true` for `license_id`, returning `true` if found.
    pub async fn mark_email_pending(&self, license_id: Uuid) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "isLicenseEmailPending" = true, "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(license_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// The license email (a new license, or one a master admin sends again from the Admin
    /// Dashboard) or its renewal (Node's `LicenseCustomerEmails.sendLicenseEmail`): to the
    /// license's contacts, each with a link of their own to the license page, and for a renewal
    /// to the master admins of its installations too. A `dedup_key` makes it an automatic email,
    /// claimed once; whoever claimed it first sends it.
    pub async fn send_license_email_now(
        &self,
        license: &PgEnterpriseLicense,
        is_renewal: bool,
        dedup_key: Option<&str>,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<LicenseEmailOutcome, sqlx::Error> {
        let master_admins = if is_renewal {
            master_admin_emails_of(&self.list_instances(license.id).await?)
        } else {
            Vec::new()
        };
        let recipients = license_email_recipients(&license.contacts(), &master_admins, None);
        let vars = license_email_vars(license);
        let (activity_type, subject, template) = if is_renewal {
            (
                ACTIVITY_RENEWAL_EMAIL,
                format!(
                    "Your OneUptime Enterprise license for {} is renewed until {}",
                    license_company_name(license),
                    format_license_email_date(license.expires_at)
                ),
                "EnterpriseLicenseRenewed.hbs",
            )
        } else {
            (
                ACTIVITY_LICENSE_EMAIL,
                format!(
                    "Your OneUptime Enterprise license for {} is ready",
                    license_company_name(license)
                ),
                "EnterpriseLicenseReady.hbs",
            )
        };
        Box::pin(self.send_claimed_license_email(
            license,
            &PreparedLicenseEmail {
                activity_type,
                reminder_stage: None,
                dedup_key: dedup_key.map(str::to_string),
                asked_by: None,
                subject,
                template,
                vars,
            },
            &recipients,
            mailer,
            public_url,
            now,
        ))
        .await
    }

    /// Sends `email` a link of their own to the page of each license it is a contact of, as was
    /// asked for on the license page (Node's `LicenseCustomerEmails.sendPageLink`). An address that
    /// is no contact is sent nothing. Anybody can ask with any address, so the email says when, and
    /// from where, it was asked for.
    pub(super) async fn send_requested_page_links(
        &self,
        email: &str,
        origin: &RequestOrigin,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let (mailer, public_url) = self.configured_mailer_and_url();
        let request =
            RequestOriginEmailVars::written_for(EmailReader::default(), Some(origin), now);
        let recipients = license_email_recipients(&[email.to_string()], &[], None);
        for license in self.find_licenses_for_contact_email(email).await? {
            let mut vars = license_email_vars(&license);
            for (name, value) in request.vars() {
                vars.insert(name.to_string(), serde_json::json!(value));
            }
            let home = public_url.trim_end_matches('/');
            vars.insert("homeUrl".to_string(), serde_json::json!(home));
            Box::pin(self.send_claimed_license_email(
                &license,
                &PreparedLicenseEmail {
                    activity_type: ACTIVITY_PAGE_LINK_EMAIL,
                    reminder_stage: None,
                    dedup_key: None,
                    asked_by: Some(email.to_string()),
                    subject: format!(
                        "Your OneUptime Enterprise license page for {}",
                        license_company_name(&license)
                    ),
                    template: "EnterpriseLicensePageLink.hbs",
                    vars,
                },
                &recipients,
                mailer.as_deref(),
                &public_url,
                now,
            ))
            .await?;
        }
        Ok(())
    }

    /// Claims an email (an `"EnterpriseLicenseActivity"` row; with a dedup key, once), sends each
    /// recipient theirs - a contact with a fresh link to the license page - and records how
    /// many the mail service took (Node's `LicenseCustomerEmails.sendClaimed`).
    async fn send_claimed_license_email(
        &self,
        license: &PgEnterpriseLicense,
        email: &PreparedLicenseEmail,
        recipients: &[LicenseRecipient],
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<LicenseEmailOutcome, sqlx::Error> {
        let addresses: Vec<String> = recipients.iter().map(|r| r.email.clone()).collect();
        let claimed: Option<Uuid> = sqlx::query_scalar(
            r#"INSERT INTO "EnterpriseLicenseActivity"
               (_id, version, "enterpriseLicenseId", "activityType", "reminderStage",
                "dedupKey", recipients, "licenseExpiresAt", "deliveryStatus", "actorEmail",
                "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System')
               ON CONFLICT ("enterpriseLicenseId", "dedupKey") DO NOTHING
               RETURNING _id"#,
        )
        .bind(Uuid::new_v4())
        .bind(license.id)
        .bind(email.activity_type)
        .bind(email.reminder_stage.as_deref())
        .bind(email.dedup_key.as_deref())
        .bind(serde_json::json!(addresses))
        .bind(license.expires_at)
        .bind(if addresses.is_empty() {
            DELIVERY_NO_RECIPIENTS
        } else {
            DELIVERY_SENDING
        })
        .bind(email.asked_by.as_deref())
        .fetch_optional(&self.pool)
        .await?;
        let Some(activity_id) = claimed else {
            return Ok(LicenseEmailOutcome {
                claimed: false,
                delivery: DELIVERY_SENT,
                recipients: addresses,
            });
        };

        let base = public_url.trim_end_matches('/');
        let request_link_url = format!("{base}/accounts/enterprise-license");
        let mut sent = 0usize;
        for recipient in recipients {
            let mut vars = email.vars.clone();
            vars.insert(
                "requestLinkUrl".to_string(),
                serde_json::json!(request_link_url),
            );
            if recipient.role == LicenseRecipientRole::Contact {
                let (token, _) = self
                    .create_access_link(license.id, &recipient.email, now)
                    .await?;
                vars.insert(
                    "licensePageUrl".to_string(),
                    serde_json::json!(format!("{request_link_url}/{token}")),
                );
            }
            vars.insert(
                "recipientReason".to_string(),
                serde_json::json!(recipient.role.reason()),
            );
            let Some(mailer) = mailer else {
                continue;
            };
            match mailer
                .send_template(&recipient.email, &email.subject, email.template, vars, None)
                .await
            {
                Ok(()) => sent += 1,
                Err(err) => {
                    let message = format!("Enterprise license server: the mail service did not take the {} email for license {}: {err}", email.activity_type, license.id);
                    tracing::error!("{message}");
                    one_failed("emails", &err);
                }
            }
        }
        let delivery = classify_delivery_status(sent, recipients.len());
        // How it went; a status that cannot be written stays Sending, and what was sent was sent.
        let written = sqlx::query(
            r#"UPDATE "EnterpriseLicenseActivity" SET "deliveryStatus" = $2, "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(activity_id)
        .bind(delivery)
        .execute(&self.pool)
        .await;
        or_logged(
            written,
            format_args!(
                "Enterprise license server: could not record how the {} email for license {} went",
                email.activity_type, license.id
            ),
        );
        Ok(LicenseEmailOutcome {
            claimed: true,
            delivery,
            recipients: addresses,
        })
    }

    /// `EnterpriseLicense:SendCustomerLicenseEmails` with the configured mailer (Node's
    /// `CustomerLicenseEmailRun.run`): only on OneUptime Cloud, where licenses are issued.
    pub async fn process_pending_customer_emails(
        &self,
        now: DateTime<Utc>,
    ) -> Result<CustomerLicenseEmailRun, sqlx::Error> {
        if !self.is_billing_enabled() {
            return Ok(CustomerLicenseEmailRun::default());
        }
        let (mailer, public_url) = self.configured_mailer_and_url();
        self.process_pending_customer_emails_with_mailer(mailer.as_deref(), &public_url, now)
            .await
    }

    /// Tells each license's customer about it as soon as there is news (Node's
    /// `CustomerLicenseEmailRun`): a license waiting for its license email is sent it once it
    /// has a contact; a license whose expiry moved on by more than a day is a renewal, and its
    /// contacts and its installations' master admins are told; a license the job has not seen
    /// starts from the expiry it has. An email the mail service took for nobody is tried again
    /// a quarter of an hour later, up to four times, then the job stops waiting for it.
    pub async fn process_pending_customer_emails_with_mailer(
        &self,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<CustomerLicenseEmailRun, sqlx::Error> {
        let rows: Vec<EnterpriseLicenseRow> = sqlx::query_as(
            r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                      "currentUserCount", "userCountUpdatedAt", "userCountSource",
                      "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
               FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL
                 AND ("isLicenseEmailPending" = true
                      OR "customerNotifiedExpiresAt" IS NULL
                      OR "expiresAt" > $1)
               ORDER BY "createdAt" ASC, _id ASC"#,
        )
        .bind(now - ChronoDuration::days(2))
        .fetch_all(&self.pool)
        .await?;
        let pending: HashSet<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL AND "isLicenseEmailPending" = true"#,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect();

        let mut run = CustomerLicenseEmailRun::default();
        for row in rows {
            let license = row_to_license(row);
            match Box::pin(self.customer_license_email_for(
                &license,
                pending.contains(&license.id),
                mailer,
                public_url,
                now,
            ))
            .await
            {
                Ok((_, Some(delivery))) if is_delivered(delivery) => run.sent += 1,
                Ok((_, Some(_))) => run.undelivered += 1,
                Ok((CustomerLicenseEmailAction::WaitForContacts, None)) => run.waiting += 1,
                Ok((CustomerLicenseEmailAction::StartFromExpiry, None))
                | Ok((CustomerLicenseEmailAction::MoveToExpiry, None)) => run.started += 1,
                Ok(_) => {}
                Err(err) => {
                    let message = format!("Enterprise license server: could not email the customer of license {}: {err}", license.id);
                    tracing::error!("{message}");
                    one_failed("licenses", &err);
                    run.failed += 1;
                }
            }
        }
        Ok(run)
    }

    async fn customer_license_email_for(
        &self,
        license: &PgEnterpriseLicense,
        is_pending: bool,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<(CustomerLicenseEmailAction, Option<&'static str>), sqlx::Error> {
        let action = decide_customer_license_email(
            is_pending,
            license.customer_notified_expires_at,
            license.expires_at,
            license.contacts().len(),
        );
        match action {
            CustomerLicenseEmailAction::SendLicenseEmail
            | CustomerLicenseEmailAction::SendRenewalEmail => {
                let is_renewal = action == CustomerLicenseEmailAction::SendRenewalEmail;
                let dedup_key =
                    customer_license_email_dedup_key(is_renewal, license.expires_at, now);
                let outcome = Box::pin(self.send_license_email_now(
                    license,
                    is_renewal,
                    Some(&dedup_key),
                    mailer,
                    public_url,
                    now,
                ))
                .await?;
                // Another worker has it this quarter hour.
                if !outcome.claimed {
                    return Ok((action, None));
                }
                if outcome.delivery == DELIVERY_FAILED {
                    let activity_type = if is_renewal {
                        ACTIVITY_RENEWAL_EMAIL
                    } else {
                        ACTIVITY_LICENSE_EMAIL
                    };
                    let failed: i64 = sqlx::query_scalar(
                        r#"SELECT COUNT(*) FROM "EnterpriseLicenseActivity"
                           WHERE "enterpriseLicenseId" = $1 AND "activityType" = $2
                             AND "licenseExpiresAt" = $3 AND "deliveryStatus" = $4
                             AND "deletedAt" IS NULL"#,
                    )
                    .bind(license.id)
                    .bind(activity_type)
                    .bind(license.expires_at)
                    .bind(DELIVERY_FAILED)
                    .fetch_one(&self.pool)
                    .await?;
                    // Tried again next quarter hour, a few times.
                    if failed < MAX_LICENSE_EMAIL_ATTEMPTS {
                        return Ok((action, Some(outcome.delivery)));
                    }
                    let message = format!("Enterprise license server: the {activity_type} email of license {} failed {failed} times; it is not tried again until a master admin sends it.", license.id);
                    tracing::warn!("{message}");
                }
                self.mark_customer_told(license).await?;
                Ok((action, Some(outcome.delivery)))
            }
            CustomerLicenseEmailAction::StartFromExpiry
            | CustomerLicenseEmailAction::MoveToExpiry => {
                self.mark_customer_told(license).await?;
                Ok((action, None))
            }
            CustomerLicenseEmailAction::WaitForContacts | CustomerLicenseEmailAction::Nothing => {
                Ok((action, None))
            }
        }
    }

    /// The customer knows the license's expiry, and its email is not waited for.
    async fn mark_customer_told(&self, license: &PgEnterpriseLicense) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "EnterpriseLicense"
               SET "isLicenseEmailPending" = false, "customerNotifiedExpiresAt" = $2
               WHERE _id = $1"#,
        )
        .bind(license.id)
        .bind(license.expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `EnterpriseLicense:SendLicenseNotificationEmails` with the configured mailer: only on
    /// OneUptime Cloud, where licenses are issued.
    pub async fn process_expiry_reminders(
        &self,
        now: DateTime<Utc>,
    ) -> Result<LicenseNotificationRun, sqlx::Error> {
        if !self.is_billing_enabled() {
            return Ok(LicenseNotificationRun::default());
        }
        let (mailer, public_url) = self.configured_mailer_and_url();
        self.process_expiry_reminders_with_mailer(mailer.as_deref(), &public_url, now)
            .await
    }

    /// The reminders each license's customer gets, once a day (Node's
    /// `SendLicenseNotificationEmails`): while its installations together have more users than
    /// it allows, at most once a week; and its expiry reminders, each once for each expiry date.
    /// To its contacts, the master admins its installations report, and OneUptime's own copy.
    pub async fn process_expiry_reminders_with_mailer(
        &self,
        mailer: Option<&dyn BillingMailer>,
        public_url: &str,
        now: DateTime<Utc>,
    ) -> Result<LicenseNotificationRun, sqlx::Error> {
        let cfg_row: Option<(Option<i32>, Option<String>)> = sqlx::query_as(
            r#"SELECT "enterpriseLicenseExpiryReminderDays", "enterpriseLicenseNotificationEmail"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(&self.pool)
        .await?;
        let reminder_days = cfg_row
            .as_ref()
            .and_then(|(days, _)| *days)
            .filter(|days| *days > 0)
            .map(i64::from)
            .unwrap_or(DEFAULT_EXPIRY_REMINDER_DAYS);
        let one_uptime_copy = cfg_row.and_then(|(_, copy)| copy);

        let rows: Vec<EnterpriseLicenseRow> = sqlx::query_as(
            r#"SELECT _id, "companyName", "licenseKey", "expiresAt", "userLimit",
                      "isEvaluationLicense", "canBeWhiteLabelled", email, "otherContactEmails",
                      "currentUserCount", "userCountUpdatedAt", "userCountSource",
                      "legacyUserCount", "legacyUserCountUpdatedAt", "customerNotifiedExpiresAt"
               FROM "EnterpriseLicense"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, _id ASC"#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut run = LicenseNotificationRun::default();
        let ctx = LicenseNotificationContext {
            reminder_days,
            one_uptime_copy: one_uptime_copy.as_deref(),
            mailer,
            public_url,
            now,
        };
        for row in rows {
            let license = row_to_license(row);
            if let Err(err) =
                Box::pin(self.license_notifications_for(&license, &ctx, &mut run)).await
            {
                let message = format!("EnterpriseLicense:SendLicenseNotificationEmails: Error while processing license of {}: {err}", license.company_name);
                tracing::error!("{message}");
                one_failed("licenses", &err);
                run.failed += 1;
            }
        }
        Ok(run)
    }

    async fn license_notifications_for(
        &self,
        license: &PgEnterpriseLicense,
        ctx: &LicenseNotificationContext<'_>,
        run: &mut LicenseNotificationRun,
    ) -> Result<(), sqlx::Error> {
        let LicenseNotificationContext {
            reminder_days,
            one_uptime_copy,
            mailer,
            public_url,
            now,
        } = *ctx;
        let instances = self.list_instances(license.id).await?;
        let master_admins = master_admin_emails_of(&instances);
        let recipients =
            license_email_recipients(&license.contacts(), &master_admins, one_uptime_copy);

        // The user limit, at most once a week while the license is over it.
        let usage_records = instances_to_usage_records(&instances);
        let (effective, _) = compute_effective_user_count(&EffectiveLicenseUsageInput {
            instances: &usage_records,
            stored_user_count: license.current_user_count,
            stored_user_count_updated_at: license.user_count_updated_at,
            stored_user_count_source: LicenseUserCountSource::parse(
                license.user_count_source.as_deref(),
            ),
            legacy_user_count: license.legacy_user_count,
            legacy_user_count_updated_at: license.legacy_user_count_updated_at,
            now,
        });
        let user_count = effective.unwrap_or(0);
        if let Some(limit) = license.user_limit.filter(|limit| *limit > 0) {
            if user_count > limit {
                let last_sent: Option<DateTime<Utc>> = sqlx::query_scalar(
                    r#"SELECT MAX("createdAt") FROM "EnterpriseLicenseActivity"
                       WHERE "enterpriseLicenseId" = $1 AND "activityType" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(license.id)
                .bind(ACTIVITY_USER_LIMIT_EMAIL)
                .fetch_one(&self.pool)
                .await?;
                let is_due = last_sent.is_none_or(|at| {
                    now.signed_duration_since(at).num_milliseconds() >= USER_LIMIT_EMAIL_INTERVAL_MS
                });
                if is_due {
                    let mut vars = license_email_vars(license);
                    vars.insert(
                        "userLimit".to_string(),
                        serde_json::json!(limit.to_string()),
                    );
                    vars.insert(
                        "currentUserCount".to_string(),
                        serde_json::json!(user_count.to_string()),
                    );
                    vars.insert(
                        "usersOverLimit".to_string(),
                        serde_json::json!(user_count.saturating_sub(limit).to_string()),
                    );
                    // Those whose users were counted, not every installation there ever was.
                    let counted = usage_records
                        .iter()
                        .filter(|instance| is_instance_counted_towards_usage(instance, now));
                    vars.insert(
                        "instanceCount".to_string(),
                        serde_json::json!(counted.count().to_string()),
                    );
                    let outcome = Box::pin(self.send_claimed_license_email(
                            license,
                            &PreparedLicenseEmail {
                                activity_type: ACTIVITY_USER_LIMIT_EMAIL,
                                reminder_stage: None,
                                dedup_key: Some(user_limit_dedup_key(now)),
                                asked_by: None,
                                subject: format!(
                                    "[Action Required] OneUptime Enterprise license for {} is over its user limit",
                                    license_company_name(license)
                                ),
                                template: "EnterpriseLicenseUserLimitBreach.hbs",
                                vars,
                            },
                            &recipients,
                            mailer,
                            public_url,
                            now,
                        ))
                        .await?;
                    if outcome.claimed && is_delivered(outcome.delivery) {
                        run.user_limit_emails += 1;
                    }
                }
            }
        }

        // The expiry: each reminder once for its stage and the license's expiry.
        let Some((stage, _)) = get_due_reminder(license.expires_at, reminder_days, now) else {
            return Ok(());
        };
        let copy = license_expiry_reminder_copy(
            &license_company_name(license),
            license.expires_at,
            now,
            license.is_evaluation,
        );
        let mut vars = license_email_vars(license);
        vars.insert(
            "emailTitle".to_string(),
            serde_json::json!(copy.email_title),
        );
        vars.insert(
            "expiryStatus".to_string(),
            serde_json::json!(copy.expiry_status),
        );
        vars.insert(
            "expiryStatusMessage".to_string(),
            serde_json::json!(copy.expiry_status_message),
        );
        vars.insert(
            "whatStopsWhen".to_string(),
            serde_json::json!(copy.what_stops_when),
        );
        vars.insert("whatStops".to_string(), what_stops_with_the_license());
        let outcome = Box::pin(self.send_claimed_license_email(
            license,
            &PreparedLicenseEmail {
                activity_type: ACTIVITY_EXPIRY_REMINDER,
                reminder_stage: Some(stage.as_str().to_string()),
                dedup_key: Some(reminder_dedup_key(stage, license.expires_at)),
                asked_by: None,
                subject: copy.subject,
                template: "EnterpriseLicenseExpiryReminder.hbs",
                vars,
            },
            &recipients,
            mailer,
            public_url,
            now,
        ))
        .await?;
        if outcome.claimed && is_delivered(outcome.delivery) {
            run.expiry_reminders += 1;
        }
        Ok(())
    }
}

// ============================================================================
// The emails a license's customer gets (Node's `LicenseServer/CustomerAccess/
// LicenseCustomerEmails.ts`, `CustomerLicenseEmailRun.ts` and
// `LicenseExpiryReminderCopy.ts`, #14512)
// ============================================================================

/// An email claimed whose recipients are being sent it.
pub const DELIVERY_SENDING: &str = "Sending";

/// Whether the mail service took an email for at least one of its recipients.
fn is_delivered(delivery: &str) -> bool {
    matches!(delivery, DELIVERY_SENT | DELIVERY_PARTLY_SENT)
}

/// `"EnterpriseLicenseActivity"."activityType"` of the email sent while a license is over its
/// user limit.
pub const ACTIVITY_USER_LIMIT_EMAIL: &str = "UserLimitEmail";

/// How many times an email nobody got is tried, a quarter hour apart, before the job stops
/// waiting for it (Node's `MAX_LICENSE_EMAIL_ATTEMPTS`).
pub const MAX_LICENSE_EMAIL_ATTEMPTS: i64 = 4;

/// How long before an email nobody got is tried again: the claim's bucket (Node's
/// `RETRY_BUCKET_IN_MS`).
pub const LICENSE_EMAIL_RETRY_BUCKET_MS: i64 = 15 * 60 * 1000;

/// A renewal moves the expiry by more than this; less is a correction (Node's
/// `RENEWAL_THRESHOLD_IN_MS`).
pub const LICENSE_RENEWAL_THRESHOLD_MS: i64 = 24 * 60 * 60 * 1000;

/// How long after a user limit email the next one may go: a week, less half a day, so the
/// daily job's next email falls on the same weekday (Node's `USER_LIMIT_EMAIL_INTERVAL_IN_MS`).
pub const USER_LIMIT_EMAIL_INTERVAL_MS: i64 = 6 * 24 * 60 * 60 * 1000 + 12 * 60 * 60 * 1000;

/// How a claimed license email went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseEmailOutcome {
    /// False when the email had been claimed before, and nothing was sent.
    pub claimed: bool,
    /// `Sent`, `PartlySent`, `Failed` or `NoRecipients`.
    pub delivery: &'static str,
    /// Who it is for.
    pub recipients: Vec<String>,
}

/// What a run of `EnterpriseLicense:SendCustomerLicenseEmails` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomerLicenseEmailRun {
    /// License and renewal emails the mail service took for at least one recipient.
    pub sent: u64,
    /// License and renewal emails the mail service took for nobody: tried again a quarter hour
    /// later, up to four times.
    pub undelivered: u64,
    /// New licenses waiting for a contact to send their email to.
    pub waiting: u64,
    /// Licenses whose expiry the job took as their customer's, with no email.
    pub started: u64,
    /// Licenses an error stopped: logged, and tried again by the next run.
    pub failed: u64,
}

/// What a run of `EnterpriseLicense:SendLicenseNotificationEmails` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LicenseNotificationRun {
    /// User limit emails the mail service took for at least one recipient.
    pub user_limit_emails: u64,
    /// Expiry reminders the mail service took for at least one recipient.
    pub expiry_reminders: u64,
    /// Licenses an error stopped: logged, and tried again by the next run.
    pub failed: u64,
}

struct PreparedLicenseEmail {
    activity_type: &'static str,
    reminder_stage: Option<String>,
    dedup_key: Option<String>,
    /// The address of whoever asked for it, where somebody did.
    asked_by: Option<String>,
    subject: String,
    template: &'static str,
    vars: serde_json::Map<String, serde_json::Value>,
}

/// Why a person is sent a license's email: the last line of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseRecipientRole {
    /// One of the license's contacts: they get the license page.
    Contact,
    /// A master admin of an installation that uses the license.
    MasterAdmin,
    /// The address OneUptime keeps its own copy at.
    OneUptimeCopy,
}

impl LicenseRecipientRole {
    /// The email's last line for this recipient (Node's `RECIPIENT_REASONS`).
    pub fn reason(self) -> &'static str {
        match self {
            Self::Contact => "You are receiving this email because you are a contact for this OneUptime Enterprise license.",
            Self::MasterAdmin => "You are receiving this email because you are a master admin of a OneUptime installation that uses this license.",
            Self::OneUptimeCopy => "You are receiving a copy of this email because this address gets OneUptime's Enterprise license notifications.",
        }
    }
}

/// One person a license's email goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseRecipient {
    /// Their address, lowercase.
    pub email: String,
    /// Why they get it.
    pub role: LicenseRecipientRole,
}

/// Everyone an email goes to, each once, in the role that gives them the most: a contact who
/// is also a master admin is a contact (Node's `getRecipients`).
pub fn license_email_recipients(
    contacts: &[String],
    master_admins: &[String],
    one_uptime_copy: Option<&str>,
) -> Vec<LicenseRecipient> {
    let mut recipients: Vec<LicenseRecipient> = Vec::new();
    let mut add = |email: &str, role: LicenseRecipientRole| {
        let address = email.trim().to_ascii_lowercase();
        if address.is_empty()
            || !is_valid_email(&address)
            || recipients.iter().any(|r| r.email == address)
        {
            return;
        }
        recipients.push(LicenseRecipient {
            email: address,
            role,
        });
    };
    for email in contacts {
        add(email, LicenseRecipientRole::Contact);
    }
    for email in master_admins {
        add(email, LicenseRecipientRole::MasterAdmin);
    }
    if let Some(copy) = one_uptime_copy {
        add(copy, LicenseRecipientRole::OneUptimeCopy);
    }
    recipients
}

/// The master admins of a license's installations, as they last reported (Node's
/// `getMasterAdminEmailsOf`).
pub fn master_admin_emails_of(instances: &[PgLicenseInstance]) -> Vec<String> {
    let mut emails: Vec<String> = Vec::new();
    for instance in instances {
        for email in &instance.master_admin_emails {
            let address = email.trim().to_ascii_lowercase();
            if !address.is_empty() && is_valid_email(&address) && !emails.contains(&address) {
                emails.push(address);
            }
        }
    }
    emails
}

fn license_company_name(license: &PgEnterpriseLicense) -> String {
    let name = license.company_name.trim();
    if name.is_empty() {
        "your company".to_string()
    } else {
        license.company_name.clone()
    }
}

/// A date as a license email writes it: `Nov 5, 2025` (Node's `getDateAsFormattedString` with
/// `onlyShowDate`, on a server in UTC).
pub fn format_license_email_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y").to_string()
}

/// What every license email says about the license (Node's `getLicenseVars`): never the key,
/// only its masked form.
pub fn license_email_vars(
    license: &PgEnterpriseLicense,
) -> serde_json::Map<String, serde_json::Value> {
    let mut vars = serde_json::Map::new();
    vars.insert(
        "companyName".to_string(),
        serde_json::json!(license_company_name(license)),
    );
    vars.insert(
        "licenseKey".to_string(),
        serde_json::json!(mask_license_key(&license.license_key)),
    );
    vars.insert(
        "expiresAt".to_string(),
        serde_json::json!(format_license_email_date(license.expires_at)),
    );
    vars.insert(
        "licenseType".to_string(),
        serde_json::json!(if license.is_evaluation {
            "Evaluation"
        } else {
            "Production"
        }),
    );
    vars.insert(
        "userLimit".to_string(),
        serde_json::json!(match license.user_limit.filter(|limit| *limit > 0) {
            Some(limit) => format!("{limit} users"),
            None => "No limit".to_string(),
        }),
    );
    vars.insert(
        "linkValidDays".to_string(),
        serde_json::json!(LICENSE_PAGE_LINK_VALID_FOR_DAYS.to_string()),
    );
    vars
}

/// What a license needs now (Node's `CustomerLicenseEmailAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomerLicenseEmailAction {
    /// A new license, with a contact: its license email.
    SendLicenseEmail,
    /// A new license with no contact yet: it waits.
    WaitForContacts,
    /// Its expiry moved on by more than a day: a renewal.
    SendRenewalEmail,
    /// A license the job has not seen: it starts from the expiry it has, telling nobody.
    StartFromExpiry,
    /// Its expiry moved earlier, or by less than a day: taken as it is, without an email.
    MoveToExpiry,
    /// Nothing.
    Nothing,
}

/// Node's `decideCustomerLicenseEmail`.
pub fn decide_customer_license_email(
    is_license_email_pending: bool,
    customer_notified_expires_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
    contact_count: usize,
) -> CustomerLicenseEmailAction {
    if is_license_email_pending {
        return if contact_count > 0 {
            CustomerLicenseEmailAction::SendLicenseEmail
        } else {
            CustomerLicenseEmailAction::WaitForContacts
        };
    }
    let Some(told) = customer_notified_expires_at else {
        return CustomerLicenseEmailAction::StartFromExpiry;
    };
    let moved = expires_at.timestamp_millis() - told.timestamp_millis();
    if moved > LICENSE_RENEWAL_THRESHOLD_MS {
        CustomerLicenseEmailAction::SendRenewalEmail
    } else if moved != 0 {
        CustomerLicenseEmailAction::MoveToExpiry
    } else {
        CustomerLicenseEmailAction::Nothing
    }
}

/// The key a license or renewal email is claimed with: what it is, for which expiry, and the
/// quarter hour it is sent in (Node's `getCustomerLicenseEmailDedupKey`).
pub fn customer_license_email_dedup_key(
    is_renewal: bool,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> String {
    let bucket = now
        .timestamp_millis()
        .div_euclid(LICENSE_EMAIL_RETRY_BUCKET_MS);
    format!(
        "{}:{}:{bucket}",
        if is_renewal {
            "RenewalEmail"
        } else {
            "LicenseEmail"
        },
        expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    )
}

/// One key per day since the epoch: the user limit email, once a day at most (Node's
/// `getUserLimitDedupKey`).
pub fn user_limit_dedup_key(now: DateTime<Utc>) -> String {
    format!(
        "UserLimit:{}",
        now.timestamp_millis().div_euclid(24 * 60 * 60 * 1000)
    )
}

/// What the expiry reminder says about where a license stands (Node's
/// `LicenseExpiryReminderCopy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseExpiryReminderCopy {
    /// The email's subject.
    pub subject: String,
    /// Its title.
    pub email_title: String,
    /// The status line.
    pub expiry_status: String,
    /// What happens, and when.
    pub expiry_status_message: String,
    /// What the list of what stops says first: since when, or from when.
    pub what_stops_when: String,
}

/// The last OneUptime release where single sign-on stops with the license (Node's
/// `LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE`).
pub const LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE: &str = "14.0.10";

/// What stops with a feature when the grace period ends without a renewed license, as the guide
/// lists it ("What stops when a license lapses"): its name, and what that means. `None` for a
/// feature whose settings go on applying and can only no longer be changed.
fn what_stops(feature: EnterpriseFeature) -> Option<(&'static str, &'static str)> {
    use EnterpriseFeature as Feature;
    Some(match feature {
        Feature::CustomNotificationChannels => (
            "Custom channels",
            "Nobody is paged or notified over one. Everybody on call who is paged that way needs another one.",
        ),
        Feature::Backups => (
            "Scheduled backups",
            "No new backup is made, and no restore drill runs. The backups you have can still be restored.",
        ),
        Feature::Scim => (
            "SCIM provisioning",
            "Your identity provider can no longer provision or deprovision users.",
        ),
        Feature::AuditLogs => ("Audit logging", "Nothing new is recorded."),
        Feature::InstanceHealth => (
            "PostgreSQL and Valkey health alerts",
            "Your master admins are no longer emailed what is wrong with these databases. The enterprise OneUptime Health dashboards and the Query Console are locked.",
        ),
        Feature::TelemetryRetention => (
            "Retention overrides",
            "New telemetry is kept for the default retention of its project.",
        ),
        Feature::StatusPageBranding => (
            "Hiding \"Powered by OneUptime\"",
            "Status pages show this line again.",
        ),
        Feature::HelpAndSupport => (
            "Help and Support",
            "Links and messages lead to OneUptime again, not to your own team.",
        ),
        Feature::All
        | Feature::TeamCompliance
        | Feature::CustomRoles
        | Feature::IpAllowlists
        | Feature::StatusPageAccessControls
        | Feature::SessionLength => return None,
    })
}

/// The list of what stops, as the reminder's template draws it.
fn what_stops_with_the_license() -> serde_json::Value {
    EnterpriseFeature::EACH
        .into_iter()
        .filter_map(what_stops)
        .map(|(name, effect)| serde_json::json!({ "name": name, "effect": effect }))
        .collect()
}

/// What stops, in short, for a sentence.
const WHAT_STOPS_IN_SHORT: &str =
    "pages over custom channels, scheduled backups, SCIM provisioning, audit logging and more";

/// Node's `getLicenseExpiryReminderCopy`: it says what actually happens - the instances keep
/// running; at the end of the grace period what [`what_stops`] names stops, and enterprise
/// configuration becomes read-only.
pub fn license_expiry_reminder_copy(
    company_name: &str,
    expires_at: DateTime<Utc>,
    now: DateTime<Utc>,
    is_evaluation: bool,
) -> LicenseExpiryReminderCopy {
    // From date to date, as the email names the day it expires on.
    let days_until_expiry = (expires_at.date_naive() - now.date_naive()).num_days();
    let is_expired = expires_at <= now;
    let grace_ends_at = expires_at + ChronoDuration::days(GRACE_PERIOD_DAYS);
    let grace_ends_on = format_license_email_date(grace_ends_at);
    let grace_period = format!("{GRACE_PERIOD_DAYS}-day grace period");
    let older_releases =
        format!("On OneUptime {LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE} and earlier");
    let days = |n: i64| format!("{n} day{}", if n == 1 { "" } else { "s" });
    let stops_on = format!("Stops on {grace_ends_on}, until a renewed license is activated:");

    if is_expired {
        let days_ago = days_until_expiry.abs();
        let days_ago_text = if days_ago == 0 {
            "today".to_string()
        } else {
            format!("{} ago", days(days_ago))
        };
        let in_grace = now <= grace_ends_at;
        return LicenseExpiryReminderCopy {
            what_stops_when: if in_grace {
                stops_on
            } else {
                format!("Stopped since {grace_ends_on}, until a renewed license is activated:")
            },
            subject: format!(
                "[Action Required] OneUptime Enterprise license for {company_name} has expired"
            ),
            email_title: "Your OneUptime Enterprise license has expired".to_string(),
            expiry_status: format!("Expired {days_ago_text}"),
            expiry_status_message: if in_grace {
                format!("Your OneUptime Enterprise license expired {days_ago_text}. Your self-hosted OneUptime instances keep running, and every enterprise feature stays on until its {grace_period} ends on {grace_ends_on}. Please renew it before then: when the grace period ends, {WHAT_STOPS_IN_SHORT} stop and enterprise configuration becomes read-only until a renewed license is activated. {older_releases}, single sign-on (SSO) stops then too. Here are the details:")
            } else {
                format!("Your OneUptime Enterprise license expired {days_ago_text}, and its {grace_period} ended on {grace_ends_on}. Your self-hosted OneUptime instances keep running, but {WHAT_STOPS_IN_SHORT} have stopped and enterprise configuration is read-only. {older_releases}, single sign-on (SSO) has stopped too. Please renew the license: everything resumes as soon as the renewed license is activated. Here are the details:")
            },
        };
    }

    let days_left_text = if days_until_expiry == 0 {
        "today".to_string()
    } else {
        format!("in {}", days(days_until_expiry))
    };
    if is_evaluation {
        return LicenseExpiryReminderCopy {
            subject: format!(
                "[Reminder] OneUptime Enterprise evaluation for {company_name} ends {days_left_text}"
            ),
            email_title: format!("Your OneUptime Enterprise evaluation ends {days_left_text}"),
            expiry_status: format!("Evaluation ends {days_left_text}"),
            expiry_status_message: format!("Your OneUptime Enterprise evaluation license expires {days_left_text}. To keep using the Enterprise features, talk to us about a license before then: reply to this email or write to sales@oneuptime.com. Your self-hosted OneUptime instances keep running either way, but without a license, {WHAT_STOPS_IN_SHORT} stop and enterprise configuration becomes read-only when the {grace_period} after the expiry ends, on {grace_ends_on}. Here are the details:"),
            what_stops_when: stops_on,
        };
    }
    LicenseExpiryReminderCopy {
        subject: format!(
            "[Reminder] OneUptime Enterprise license for {company_name} expires {days_left_text}"
        ),
        email_title: format!("Your OneUptime Enterprise license expires {days_left_text}"),
        expiry_status: format!("Expires {days_left_text}"),
        expiry_status_message: format!("Your OneUptime Enterprise license expires {days_left_text}. Please renew it before then. Your self-hosted OneUptime instances keep running either way, but without a renewal, {WHAT_STOPS_IN_SHORT} stop and enterprise configuration becomes read-only when the {grace_period} after the expiry ends, on {grace_ends_on}. {older_releases}, single sign-on (SSO) stops then too. Here are the details:"),
        what_stops_when: stops_on,
    }
}

#[async_trait]
impl LicenseInputsLoader for PgLicenseStore {
    async fn load_inputs(&self) -> Result<LicenseInputs, String> {
        self.load_license_inputs_at(Utc::now())
            .await
            .map_err(|err| err.to_string())
    }

    fn marketplace_snapshot(&self, now: DateTime<Utc>) -> Option<LicenseSnapshot> {
        let configured = self.env_cfg.read().configured_marketplace?;
        let state = self.marketplace_state.read();
        let billing = state.as_ref().filter(|s| s.marketplace() == configured)?;
        Some(classify_marketplace_license(billing, now))
    }
}

pub(super) fn parse_configured_marketplace(raw: &str) -> Option<CloudMarketplace> {
    CloudMarketplace::parse(raw.trim()).or_else(|| match raw.trim().to_ascii_lowercase().as_str() {
        "aws" => Some(CloudMarketplace::Aws),
        "azure" => Some(CloudMarketplace::Azure),
        "google-cloud" | "gcp" | "googlecloud" => Some(CloudMarketplace::GoogleCloud),
        _ => None,
    })
}

/// Converts an internal `ou-ee` [`LicenseSnapshot`] into `ou-app`'s Community-typed
/// [`EnterpriseLicenseSnapshot`] served by `GET /api/global-config/license`.
pub fn to_app_license_snapshot(
    snapshot: &LicenseSnapshot,
    marketplace: Option<CloudMarketplace>,
) -> EnterpriseLicenseSnapshot {
    let (status, grace_reason) = match snapshot.status {
        LicenseStatus::Valid => (EnterpriseLicenseStatus::Valid, None),
        LicenseStatus::Grace => (
            EnterpriseLicenseStatus::Grace,
            Some(EnterpriseLicenseGraceReason::Expired),
        ),
        LicenseStatus::Trial => (
            EnterpriseLicenseStatus::Grace,
            Some(EnterpriseLicenseGraceReason::Unlicensed),
        ),
        LicenseStatus::Expired => (EnterpriseLicenseStatus::Expired, None),
        LicenseStatus::Invalid => (EnterpriseLicenseStatus::Invalid, None),
        LicenseStatus::Missing => (EnterpriseLicenseStatus::Missing, None),
    };
    let verification = match snapshot.verification {
        LicenseVerification::Verified => EnterpriseLicenseVerification::Verified,
        LicenseVerification::UnverifiedLegacy => EnterpriseLicenseVerification::Unverified,
        LicenseVerification::None => EnterpriseLicenseVerification::None,
    };
    let token_source = match snapshot.source {
        LicenseTokenSource::Database => Some(EnterpriseLicenseTokenSource::Database),
        LicenseTokenSource::Env => Some(EnterpriseLicenseTokenSource::Env),
        LicenseTokenSource::File => Some(EnterpriseLicenseTokenSource::File),
        LicenseTokenSource::None => None,
    };
    let features = if snapshot.features.contains(&EnterpriseFeature::All) {
        EnterpriseLicenseFeatures::All
    } else {
        EnterpriseLicenseFeatures::Listed(
            snapshot
                .features
                .iter()
                .map(|f| f.as_str().to_string())
                .collect(),
        )
    };
    let is_marketplace = matches!(
        snapshot.reason.as_deref(),
        Some("marketplace" | "marketplace-refused")
    );
    let environment = snapshot.environment.map(|e| match e {
        LicenseEnvironment::Production => EnterpriseLicenseEnvironment::Production,
        LicenseEnvironment::NonProduction => EnterpriseLicenseEnvironment::NonProduction,
    });
    EnterpriseLicenseSnapshot {
        status,
        verification,
        grace_reason,
        company_name: snapshot.company_name.clone(),
        expires_at: snapshot.expires_at,
        grace_ends_at: snapshot.grace_ends_at,
        user_limit: snapshot.user_limit,
        is_evaluation: snapshot.is_evaluation,
        features,
        environment,
        token_source,
        message: snapshot
            .message
            .clone()
            .or_else(|| license_reason_message(snapshot.reason.as_deref(), snapshot.status)),
        marketplace: is_marketplace.then_some(marketplace).flatten(),
    }
}

/// Production [`EnterpriseLicensing`] and [`SeatLimitChecker`] adapter wired into
/// [`crate::server::OneUptimeEnterprise::licensing`] (`#14242`, `#13938`).
#[derive(Clone, Debug)]
pub struct PgEnterpriseLicensing {
    store: Arc<PgLicenseStore>,
    provider: Arc<LicenseProvider>,
}

impl PgEnterpriseLicensing {
    /// Wraps `store` and `provider` to expose `EnterpriseLicensing` and `SeatLimitChecker`.
    pub fn new(store: Arc<PgLicenseStore>, provider: Arc<LicenseProvider>) -> Self {
        Self { store, provider }
    }
}

/// How many of the license's seats are taken, on this server and on the others that share it
/// (`EnterpriseLicenseSeatUtil.getSeatUsageForLicense`); `None` where a license limits nobody:
/// on OneUptime Cloud, whose subscriptions do, and while the license is not usable.
async fn evaluate_enterprise_seat_usage(
    store: &PgLicenseStore,
    provider: &LicenseProvider,
    is_billing_enabled: bool,
) -> Result<Option<SeatUsage>, sqlx::Error> {
    if is_billing_enabled {
        return Ok(None);
    }
    let snap = provider.get_snapshot(Utc::now()).await;
    if !snap.status.is_usable() {
        return Ok(None);
    }
    let (instance_id, aggregated, instances) = store.read_seat_inputs().await?;
    let local_users = if snap.user_limit.is_some_and(|l| l > 0) {
        store.count_local_users().await?
    } else {
        0
    };
    let check = evaluate_seat_limit(
        false,
        &snap,
        instance_id.as_deref().unwrap_or(""),
        local_users,
        aggregated,
        &instances,
    );
    Ok(Some(SeatUsage {
        is_enforced: check.enforced,
        user_limit: check.user_limit,
        seats_in_use: check.seats_in_use,
        seats_remaining: check
            .user_limit
            .map(|l| l.saturating_sub(check.seats_in_use)),
        has_seat_for_new_user: check.has_seat_for_new_user,
        seats_used_by_other_instances: check.other_instance_seats.unwrap_or(0),
    }))
}

/// Why the license lets nobody else onto this server, if it does not: all its seats are taken
/// (`EnterpriseLicenseSeatUtil.assertSeatAvailableForNewUser`). Asked for each account about to
/// be made, whichever door its person comes through; somebody who has one has a seat already.
pub(crate) async fn seat_refusal(
    store: &PgLicenseStore,
    provider: &LicenseProvider,
    is_billing_enabled: bool,
) -> Result<Option<String>, sqlx::Error> {
    let usage = evaluate_enterprise_seat_usage(store, provider, is_billing_enabled).await?;
    let full = usage.filter(|usage| usage.is_enforced && !usage.has_seat_for_new_user);
    Ok(full.map(|usage| {
        format_seat_limit_reached_message(usage.seats_in_use, usage.user_limit.unwrap_or_default())
    }))
}

#[async_trait]
impl EnterpriseLicensing for PgEnterpriseLicensing {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        let snap = self.provider.get_snapshot(Utc::now()).await;
        if snap.reason.as_deref() == Some("inputs-unavailable") {
            return Err(DbError::Database(
                "Enterprise license inputs are unavailable".to_string(),
            ));
        }
        Ok(to_app_license_snapshot(
            &snap,
            self.store.active_marketplace(),
        ))
    }

    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        self.provider
            .cached_snapshot()
            .map(|snap| to_app_license_snapshot(&snap, self.store.active_marketplace()))
    }

    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        evaluate_enterprise_seat_usage(&self.store, &self.provider, self.store.is_billing_enabled())
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        let refusal = seat_refusal(&self.store, &self.provider, self.store.is_billing_enabled())
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        refusal.map_or(Ok(()), |words| Err(DbError::BadData(words)))
    }
}

#[async_trait]
impl SeatLimitChecker for PgEnterpriseLicensing {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError> {
        EnterpriseLicensing::assert_seat_available_for_new_user(self)
            .await
            .map_err(|err| AuthError::BadData(err.to_string()))
    }
}

pub(super) fn classify_delivery_status(succeeded: usize, total: usize) -> &'static str {
    if total == 0 {
        DELIVERY_NO_RECIPIENTS
    } else if succeeded == total {
        DELIVERY_SENT
    } else if succeeded > 0 {
        DELIVERY_PARTLY_SENT
    } else {
        DELIVERY_FAILED
    }
}

pub(super) fn instances_to_usage_records(
    instances: &[PgLicenseInstance],
) -> Vec<LicenseInstanceUsageRecord> {
    instances
        .iter()
        .map(|inst| LicenseInstanceUsageRecord {
            created_at: inst.created_at,
            user_count: Some(inst.user_count),
            user_email_hashes: inst.user_email_hashes.iter().cloned().collect(),
            last_reported_at: inst.last_reported_at,
        })
        .collect()
}

pub(super) fn build_instance_summaries(
    instances: &[PgLicenseInstance],
    now: DateTime<Utc>,
) -> Vec<serde_json::Value> {
    let usage_records = instances_to_usage_records(instances);
    instances
        .iter()
        .zip(usage_records.iter())
        .map(|(inst, rec)| {
            let active = is_instance_counted_towards_usage(rec, now);
            serde_json::json!({
                "instanceId": inst.instance_id,
                "userCount": inst.user_count,
                "isActive": active,
                "isCountedTowardsUsage": active,
                "lastReportedAt": inst.last_reported_at,
                "lastSeenAt": inst.last_reported_at.or(inst.created_at),
                "host": inst.host,
                "version": inst.oneuptime_version,
            })
        })
        .collect()
}

pub(super) fn row_to_license(row: EnterpriseLicenseRow) -> PgEnterpriseLicense {
    PgEnterpriseLicense {
        id: row.0,
        company_name: row.1,
        license_key: row.2,
        expires_at: row.3,
        user_limit: row.4.and_then(|n| u64::try_from(n).ok()),
        is_evaluation: row.5,
        can_be_white_labelled: row.6,
        email: row.7,
        other_contact_emails: row.8,
        current_user_count: row.9.and_then(|n| u64::try_from(n).ok()),
        user_count_updated_at: row.10,
        user_count_source: row.11,
        legacy_user_count: row.12.and_then(|n| u64::try_from(n).ok()),
        legacy_user_count_updated_at: row.13,
        customer_notified_expires_at: row.14,
    }
}

pub(super) fn pg_license_claims(
    rec: &PgEnterpriseLicense,
    instance_id: Option<String>,
    environment: Option<LicenseEnvironment>,
    now: DateTime<Utc>,
) -> LicenseTokenClaims {
    LicenseTokenClaims {
        iss: LICENSE_TOKEN_ISSUER.to_string(),
        aud: LICENSE_TOKEN_AUDIENCE.to_string(),
        sub: rec.id.to_string(),
        license_key: rec.license_key.clone(),
        company_name: rec.company_name.clone(),
        user_limit: rec.user_limit,
        is_evaluation: rec.is_evaluation,
        features: vec!["*".to_string()],
        exp: rec.expires_at.timestamp(),
        iat: Some(now.timestamp()),
        instance_id,
        environment,
        can_be_white_labelled: rec.can_be_white_labelled.then_some(true),
    }
}

const UNSIGNED_LICENSE_RESPONSE_MSG: &str = "ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY is missing or unreadable; returning unsigned license response without token";

pub(super) fn sign_pg_license_token(
    signing_key: Option<&Ed25519KeyPair>,
    rec: &PgEnterpriseLicense,
    instance_id: Option<String>,
    now: DateTime<Utc>,
) -> Option<String> {
    if !is_license_live(rec.expires_at, now) {
        return None;
    }
    let Some(kp) = signing_key else {
        tracing::error!(license_id = %rec.id, "{UNSIGNED_LICENSE_RESPONSE_MSG}");
        return None;
    };
    Some(sign_license_token(kp, pg_license_claims(rec, instance_id, None, now)).1)
}

pub(super) fn pg_error_response(err: sqlx::Error) -> Response {
    tracing::error!(%err, "license store query failed");
    thrown(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Database error while accessing license state",
    )
}
