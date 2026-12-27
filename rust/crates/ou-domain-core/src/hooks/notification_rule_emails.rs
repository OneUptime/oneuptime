//! The email to somebody whose on-call notification rules another person changed (Node's
//! `UserNotificationRuleAdminService.notifyOwnerOfAdminChange`).
//!
//! An administrator who repairs a colleague's rules and somebody who turns their pages away make
//! the same request, and only the person the rules belong to knows which of the two it was. So
//! they are told: once for a request, however many of their rules it wrote. Whose a rule is, the
//! database says, never the request. The audit log is told by `ou-model-hooks`, rule by rule.

use super::*;
use ou_auth::account_mail::PRODUCT_NAME;
use ou_markdown::escape::safe_html_escape;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_service::OutgoingEmail;
use ou_notifications::email_templates::EmailEnvelope;

/// What a request did to somebody's rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Added,
    Changed,
    Deleted,
}

impl Change {
    fn word(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Changed => "changed",
            Self::Deleted => "deleted",
        }
    }
}

/// A rule a request wrote: whose it is, in which project.
struct Rule {
    id: Uuid,
    owner: Uuid,
    project: Option<Uuid>,
}

impl Rule {
    /// The rule a row read with [`rule_columns`] holds.
    fn of(row: &PgRow) -> Option<Self> {
        let id = |column: &str| {
            let id = row.get(column).and_then(relation_id::read)?;
            Uuid::parse_str(id.trim()).ok()
        };
        Some(Self {
            id: id("_id")?,
            owner: id("userId")?,
            project: id("projectId"),
        })
    }
}

fn rule_columns() -> Map<String, Value> {
    Map::from_iter(["_id", "userId", "projectId"].map(|name| (name.to_string(), json!(true))))
}

/// The rules carried to the end of a write that it did write.
fn rules_written(carried: &mut CarryForward, written: &[Uuid]) -> Vec<Rule> {
    let written: HashSet<Uuid> = written.iter().copied().collect();
    let mut rules = carried.take::<Vec<Rule>>().unwrap_or_default();
    rules.retain(|rule| written.contains(&rule.id));
    rules
}

/// Tells people of what somebody else did to their on-call notification rules.
#[derive(Debug, Clone, Default)]
pub struct UserNotificationRuleAdminEmailHooks {
    mail: HookMail,
}

impl UserNotificationRuleAdminEmailHooks {
    /// Hooks that send with `mail`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_mail_service(mail: Arc<MailService>) -> Self {
        Self {
            mail: HookMail::given(mail),
        }
    }

    /// Sends the emails with what `mail` names.
    pub(super) fn with_hook_mail(mut self, mail: HookMail) -> Self {
        self.mail = mail;
        self
    }

    /// Tells whom `rules` belong to, but for the person who wrote them. The request goes on
    /// meanwhile: it neither waits for an email nor fails when one is not sent. What OneUptime
    /// or an API key does is no person's doing, and nobody is told of it.
    fn tell_owners(
        &self,
        service: &PgService,
        change: Change,
        props: &InteractionProps,
        rules: Vec<Rule>,
    ) {
        let person = props.user_id.as_deref();
        let Some(person) = person.and_then(|id| Uuid::parse_str(id.trim()).ok()) else {
            return;
        };
        let mut told = HashSet::from([person]);
        let rules: Vec<Rule> = rules
            .into_iter()
            .filter(|rule| told.insert(rule.owner))
            .collect();
        let Some(pool) = service.primary_pool().filter(|_| !rules.is_empty()) else {
            return;
        };
        let env = EnvSource::from_process_env().unwrap_or_default();
        let home_url = hook_home_url(&env);
        let is_billing_enabled = service.rbac().is_billing_enabled;
        let mail = self
            .mail
            .service(service, is_billing_enabled, &env, &home_url);
        let Some(mail) = mail else {
            return;
        };
        let notice = Notice {
            pool: pool.clone(),
            mail,
            home_url,
            dashboard: DashboardUrl::from_env(&env),
            change,
            person,
        };
        ou_runtime::requests::spawn(async move {
            for rule in rules {
                if let Err(error) = notice.send(&rule).await {
                    tracing::error!(
                        user_id = %rule.owner,
                        "somebody was not told that another person {} their on-call notification rules: {error}",
                        change.word()
                    );
                }
            }
        });
    }
}

/// What one request has to tell.
struct Notice {
    pool: PgPool,
    mail: Arc<MailService>,
    home_url: String,
    dashboard: DashboardUrl,
    change: Change,
    /// Who changed the rules.
    person: Uuid,
}

impl Notice {
    /// Sends it to the owner of `rule`; to nobody when they have no address.
    async fn send(&self, rule: &Rule) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let people: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "name", "email" FROM "User"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(vec![rule.owner, self.person])
        .fetch_all(&self.pool)
        .await?;
        let of = |id: Uuid| people.iter().find(|(person, ..)| *person == id);
        let Some(to_email) = of(rule.owner).and_then(|(_, _, email)| said(email.as_deref())) else {
            return Ok(());
        };
        let person = of(self.person);
        // By address as well as by name, which anybody may choose for themselves.
        let person = format!(
            "{} ({})",
            person
                .and_then(|(_, name, _)| said(name.as_deref()))
                .unwrap_or_else(|| "A Project Admin".to_string()),
            person
                .and_then(|(_, _, email)| said(email.as_deref()))
                .unwrap_or_else(|| self.person.to_string()),
        );
        let project: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(rule.project)
        .fetch_optional(&self.pool)
        .await?;
        let subject = format!(
            "Your on-call notification rules were {} by an administrator",
            self.change.word()
        );
        let message = self.message(rule.project, &person, project.flatten().as_deref());
        let vars = [
            ("homeURL", &self.home_url),
            ("homeUrl", &self.home_url),
            ("subject", &subject),
            ("message", &message),
        ]
        .map(|(name, value)| (name.to_string(), json!(value)));
        let mut vars = Map::from_iter(vars);
        vars.insert("productName".to_string(), json!(PRODUCT_NAME));
        let email = OutgoingEmail {
            to_email,
            envelope: EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: rule.project.map(|project| project.to_string()),
            about: EmailAbout {
                user_id: Some(rule.owner.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        self.mail.send(&email, &options).await?;
        Ok(())
    }

    /// The email's words, as HTML: the template shows them as they are, and people name
    /// themselves and their projects as they like.
    fn message(&self, project: Option<Uuid>, person: &str, project_name: Option<&str>) -> String {
        let who_reaches_you = format!(
            "Your notification rules decide how {PRODUCT_NAME} reaches you when you are paged."
        );
        let what_to_do = if self.change == Change::Deleted {
            "With them removed you may no longer be notified when you are on call, so add new rules if this was not what you expected, and tell your Project Owners."
        } else {
            "If you were not expecting this change, review your rules now and tell your Project Owners."
        };
        let link = project.map(|project| {
            let page = format!("/{project}/user-settings/on-call-rules");
            format!(
                r#"<br/><br/><a href="{}">Review your notification rules</a>"#,
                safe_html_escape(&self.dashboard.add_route(&page))
            )
        });
        format!(
            "{} {} your on-call notification rules in {}.<br/><br/>{who_reaches_you} {what_to_do}{}",
            safe_html_escape(person),
            self.change.word(),
            safe_html_escape(&said(project_name).unwrap_or_else(|| "your project".to_string())),
            link.unwrap_or_default()
        )
    }
}

/// A text that says something.
fn said(text: Option<&str>) -> Option<String> {
    let text = text?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[async_trait]
impl ModelHooks for UserNotificationRuleAdminEmailHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let rules = Rule::of(&created).into_iter().collect();
        let props = &on_create.create_by.props;
        self.tell_owners(ctx.service, Change::Added, props, rules);
        Ok(created)
    }

    /// Whose the rules are, as they are stored before the update, with the update held to them.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.user_id.is_none() {
            return Ok(OnUpdate::new(update_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &rule_columns())
            .await?;
        let rules: Vec<Rule> = rows.iter().filter_map(Rule::of).collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(rules),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let rules = rules_written(&mut on_update.carry_forward, updated_ids);
        let props = &on_update.update_by.props;
        self.tell_owners(ctx.service, Change::Changed, props, rules);
        Ok(())
    }

    /// Whose the rules are, read while they are there, with the delete held to them. OneUptime
    /// deletes rules too, with the way of reaching people they used, and reads none for this.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.user_id.is_none() {
            return Ok(OnDelete::new(delete_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &rule_columns())
            .await?;
        let rules: Vec<Rule> = rows.iter().filter_map(Rule::of).collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(rules),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let rules = rules_written(&mut on_delete.carry_forward, deleted_ids);
        let props = &on_delete.delete_by.props;
        self.tell_owners(ctx.service, Change::Deleted, props, rules);
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}
