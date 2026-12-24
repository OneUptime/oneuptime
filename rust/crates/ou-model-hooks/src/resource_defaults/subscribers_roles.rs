//! StatusPageSubscriberHooks and CustomRoleHooks.

use super::*;

// ============================================================================
// StatusPageSubscriberHooks (#14445 Finding 3)
// ============================================================================

pub const SUBSCRIBER_SUPPORTED_LANGUAGES: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
    "hi", "fa", "ar",
];
pub const SUBSCRIBER_FREE_PLAN_LIMIT: u64 = 100;
pub(super) const SUBSCRIBER_CONFIRMATION_TTL_HOURS: i64 = 24;

/// Normalizes a `StatusPageSubscriber.language` value against Node's exact 18
/// `READER_LANGUAGE_CODES`, rejecting unknown codes.
pub fn normalize_subscriber_hook_language(
    value: Option<&Value>,
) -> Result<Option<String>, DbError> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = val.as_str() else {
        return Err(DbError::BadData(
            "Unsupported subscriber language.".to_string(),
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = trimmed.replace('_', "-").to_ascii_lowercase();
    if normalized == "zh-tw"
        || normalized == "zh-hk"
        || normalized == "zh-mo"
        || normalized.starts_with("zh-hant")
    {
        return Ok(Some("zh-TW".to_string()));
    }
    if normalized == "zh" || normalized.starts_with("zh-") {
        return Ok(Some("zh-CN".to_string()));
    }
    let primary = normalized.split('-').next().unwrap_or_default();
    let canonical = match primary {
        "nb" | "nn" | "no" => "no",
        other => other,
    };
    if SUBSCRIBER_SUPPORTED_LANGUAGES.contains(&canonical) {
        Ok(Some(canonical.to_string()))
    } else {
        Err(DbError::BadData(
            "Unsupported subscriber language.".to_string(),
        ))
    }
}

pub(super) fn is_valid_subscriber_phone(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < 7 || trimmed.len() > 30 {
        return false;
    }
    let digits = trimmed.chars().filter(|c| c.is_ascii_digit()).count();
    digits >= 7
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'))
}

pub(super) fn is_valid_subscriber_slack_webhook(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("hooks.slack.com"))
        && url.path().starts_with("/services/")
        && url.path().len() > "/services/".len()
}

pub(super) fn is_valid_subscriber_teams_webhook(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host.ends_with(".webhook.office.com")
        || host.ends_with(".logic.azure.com")
        || host.ends_with(".environment.api.powerplatform.com")
        || host.ends_with(".office365.com")
}

pub(super) fn subscriber_holds_contact(row: &PgRow, now: DateTime<Utc>) -> bool {
    if row.get("isUnsubscribed").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    if row.get("isSubscriptionConfirmed").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    match parse_timestamp(row.get("createdAt")) {
        Some(created_at) => {
            created_at + ChronoDuration::hours(SUBSCRIBER_CONFIRMATION_TTL_HOURS) > now
        }
        None => true,
    }
}

#[derive(Debug, Clone)]
pub(super) struct SubscriberCreateCarry {
    pub(super) replaced_ids: Vec<String>,
}

/// `StatusPageSubscriber` CRUD model hooks (`StatusPageSubscriberService`, `#14445 Finding 3`):
/// - Validates status page existence, archived/blocked status, channel formats,
///   `limitSubscribersToPrivateUsers`, `allowedSubscriberEmailDomains`, resource ownership,
///   language normalization, billing limits, and active/pending duplicate contacts.
/// - Mints 64-hex `unsubscribeToken` and `subscriptionConfirmationToken` on create, applies
///   auto-confirm defaults for team-added / non-email subscribers, defaults
///   `sendYouHaveSubscribedMessage = true`, and soft-deletes replaced stale rows on create success.
#[derive(Debug, Clone, Default)]
pub struct StatusPageSubscriberHooks {
    pub(super) billing_enabled: bool,
    /// The app's PostgreSQL, where the hooks write when a subscription was cancelled.
    pub(super) postgres: Option<PgPool>,
    /// What sends a new subscriber its confirmation or its welcome (`onCreateSuccess`).
    pub(super) messages: StatusPageSubscriberMessagesRelay,
    /// Where a subscriber's webhook may be.
    pub(super) webhook_addresses: WebhookAddresses,
}

/// What an update that turns a cancelled subscription back on is told when another subscription
/// of its page has its contact (`CONTACT_ALREADY_SUBSCRIBED_MESSAGE`).
pub const CONTACT_ALREADY_SUBSCRIBED_MESSAGE: &str = "This status page already has a subscriber with this contact. A phone number, email address or webhook can be subscribed to a status page once, however it is written.";

/// The columns a subscriber is reached at (`SUBSCRIBER_CONTACT_COLUMNS`).
pub(super) const SUBSCRIBER_CONTACT_COLUMNS: [&str; 5] = [
    "subscriberEmail",
    "subscriberPhone",
    "slackIncomingWebhookUrl",
    "microsoftTeamsIncomingWebhookUrl",
    "subscriberWebhook",
];

/// What an update hands from before its write to after (`UnsubscribedAtCarryForward`): the
/// value it writes to `isUnsubscribed`, and the subscriptions it cancels - those that were on.
#[derive(Debug, Clone)]
pub(super) struct SubscriberUpdateCarry {
    pub(super) is_unsubscribed: bool,
    pub(super) being_unsubscribed: Vec<String>,
}

/// Whether `row` is a subscription of one of `contacts` (a column and its value), however either
/// is written (`findSubscriptionsOfContacts`, `SubscriberContactKey`): an email address whatever
/// its case, a phone number by its line (`+1 415 555 0100` and `0014155550100` ring one phone),
/// and a webhook - a subscriber's own, a Slack or a Microsoft Teams channel's - by the address it
/// is sent to.
pub(super) fn has_one_of_contacts(row: &PgRow, contacts: &[(&str, String)]) -> bool {
    contacts.iter().any(|(column, contact)| {
        extract_str(row.get(*column)).is_some_and(|held| match *column {
            "subscriberEmail" => held.eq_ignore_ascii_case(contact),
            "subscriberPhone" => {
                let line = phone_line(contact);
                !line.is_empty() && phone_line(&held) == line
            }
            _ => webhook_address(&held) == webhook_address(contact),
        })
    })
}

/// The list a subscription names its resources in, and what refusals call it.
const SUBSCRIBED_RESOURCES: &str = "statusPageResources";
const SUBSCRIBED_RESOURCES_TITLE: &str = "Subscribed to Resources";

/// A resource and the status page it is asked about or on, by their ids in lower case.
type ResourceOfPage = (Option<String>, String);

/// A subscriber's status page and the resources of it that the subscriber holds, by their ids
/// in lower case.
struct SubscribedResources {
    status_page_id: Option<String>,
    held: HashSet<String>,
}

/// The ids a list of a subscriber's resources names, each once, as written (`getNamedIds`).
fn resources_named(list: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    list.map(resolve_reference_ids)
        .unwrap_or_default()
        .iter()
        .map(|id| js::trim(id).to_string())
        .filter(|id| !id.is_empty() && seen.insert(id.to_lowercase()))
        .collect()
}

impl StatusPageSubscriberHooks {
    pub fn new(billing_enabled: bool, postgres: Option<PgPool>) -> Self {
        Self {
            billing_enabled,
            postgres,
            messages: StatusPageSubscriberMessagesRelay::default(),
            webhook_addresses: WebhookAddresses::default(),
        }
    }

    /// The same, a new subscriber's confirmation or welcome sent through `messages`.
    pub fn with_messages(mut self, messages: StatusPageSubscriberMessagesRelay) -> Self {
        self.messages = messages;
        self
    }

    /// The same, a webhook allowed where `webhook_addresses` says.
    pub fn with_webhook_addresses(mut self, webhook_addresses: WebhookAddresses) -> Self {
        self.webhook_addresses = webhook_addresses;
        self
    }

    /// Node's `checkWebhookTargetsAllowed`: a webhook an update writes is one that each of its
    /// subscribers may have, whoever makes the update. One the team added may be where the
    /// team's own webhooks may; one who signed up on the status page is told of nothing but the
    /// public internet. The subscribers are the rows the update writes, and it is held to them.
    async fn check_webhook_on_update(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let Some(webhook) = extract_str(update_by.data.get("subscriberWebhook")) else {
            return Ok(());
        };
        let select = object_of([("_id", json!(true)), ("isAddedByTeam", json!(true))]);
        let subscribers = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        let is_the_teams =
            |subscriber: &PgRow| subscriber.get("isAddedByTeam") == Some(&Value::Bool(true));
        if !subscribers.iter().all(is_the_teams) {
            self.webhook_addresses
                .check_a_signed_up_subscribers(&webhook)
                .await?;
        }
        if subscribers.iter().any(is_the_teams) {
            self.webhook_addresses.check_a_teams(&webhook).await?;
        }
        Ok(())
    }

    /// Node's `checkContactsNotTakenWhenSubscribedAgain`: an update that turns cancelled
    /// subscriptions back on may not leave their page with two subscriptions of one contact
    /// that are on. A cancelled subscription whose contact another subscription of its page
    /// has taken since, or one the same update turns on, stays cancelled, and the update is
    /// refused. One that is on already is left alone. The subscribers are the rows the update
    /// writes, and the update is held to them.
    pub(super) async fn check_contacts_not_taken_when_subscribed_again(
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let mut select: Map<String, Value> = ["_id", "statusPageId", "projectId", "isUnsubscribed"]
            .iter()
            .chain(SUBSCRIBER_CONTACT_COLUMNS.iter())
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let subscribers = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        // Every one the update writes is on once it is written.
        let turned_on: HashSet<String> = subscribers
            .iter()
            .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
            .map(|id| id.to_ascii_lowercase())
            .collect();
        select.remove("statusPageId");
        select.remove("projectId");
        for subscriber in &subscribers {
            let read = |column: &str| subscriber.get(column).and_then(ou_db_pg::relation_id::read);
            let was_cancelled = subscriber.get("isUnsubscribed") == Some(&Value::Bool(true));
            let (Some(id), Some(page), Some(project), true) = (
                read("_id"),
                read("statusPageId"),
                read("projectId"),
                was_cancelled,
            ) else {
                continue;
            };
            // Its contacts as the update leaves them.
            let contacts: Vec<(&str, String)> = SUBSCRIBER_CONTACT_COLUMNS
                .iter()
                .filter_map(|column| {
                    extract_str(update_by.data.get(*column))
                        .or_else(|| extract_str(subscriber.get(*column)))
                        .map(|contact| (*column, contact))
                })
                .collect();
            if contacts.is_empty() {
                continue;
            }
            let page_query = Map::from_iter([
                ("statusPageId".to_string(), Value::String(page)),
                ("projectId".to_string(), Value::String(project)),
            ]);
            let others = ctx
                .service
                .find_by(
                    ctx.table,
                    page_query,
                    Some(&select),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            let is_taken = others.iter().any(|other| {
                let other_id = other
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let is_on = other.get("isUnsubscribed") != Some(&Value::Bool(true))
                    || turned_on.contains(&other_id);
                other_id != id.to_ascii_lowercase()
                    && is_on
                    && has_one_of_contacts(other, &contacts)
            });
            if is_taken {
                return Err(DbError::BadData(
                    CONTACT_ALREADY_SUBSCRIBED_MESSAGE.to_string(),
                ));
            }
        }
        Ok(())
    }

    /// The resources a subscription names are its own status page's
    /// (`StatusPageSubscriberResources`). Of `named`, those one of `subscribers` does not hold
    /// yet and that are no resource of its page are refused, all in one answer and as an id
    /// that names nothing is. What a subscriber holds already it keeps: the dashboard sends the
    /// whole list back on every save, and a resource may have left the page since.
    async fn check_resources_are_of_their_pages(
        ctx: HookContext<'_>,
        subscribers: &[SubscribedResources],
        named: &[String],
    ) -> Result<(), DbError> {
        let added: HashSet<ResourceOfPage> = subscribers
            .iter()
            .flat_map(|subscriber| {
                named
                    .iter()
                    .map(|id| id.to_lowercase())
                    .filter(|id| !subscriber.held.contains(id))
                    .map(|id| (subscriber.status_page_id.clone(), id))
            })
            .collect();
        let on_pages = Self::resources_on_their_pages(ctx, &added).await?;
        let refused: HashSet<&str> = added
            .difference(&on_pages)
            .map(|(_, id)| id.as_str())
            .collect();
        let refused: Vec<ProjectScopedReference> = named
            .iter()
            .filter(|id| refused.contains(id.to_lowercase().as_str()))
            .map(|id| {
                ProjectScopedReference::new(SUBSCRIBED_RESOURCES_TITLE, id, "StatusPageResource")
            })
            .collect();
        if refused.is_empty() {
            return Ok(());
        }
        Err(DbError::BadData(refusal_message(
            Some("status page subscriber"),
            &describe_references(&refused),
        )))
    }

    /// Those of `asked` that are resources of the status page they are asked about.
    async fn resources_on_their_pages(
        ctx: HookContext<'_>,
        asked: &HashSet<ResourceOfPage>,
    ) -> Result<HashSet<ResourceOfPage>, DbError> {
        let mut pages = HashSet::new();
        let mut ids = HashSet::new();
        for (page, id) in asked {
            // What is no id names no resource, and a subscriber on no page has none to add.
            if let (Some(page), Ok(_)) = (page, Uuid::parse_str(id)) {
                pages.insert(page.as_str());
                ids.insert(id.as_str());
            }
        }
        let pages: Vec<&str> = pages.into_iter().collect();
        let ids: Vec<&str> = ids.into_iter().collect();
        let mut on_pages = HashSet::new();
        for ids in ids.chunks(LIMIT_PER_PROJECT as usize) {
            let found = ctx
                .service
                .find_by(
                    table_named("StatusPageResource")?,
                    object_of([
                        ("_id", json!({ "_type": "Includes", "value": ids })),
                        (
                            "statusPageId",
                            json!({ "_type": "Includes", "value": pages }),
                        ),
                    ]),
                    Some(&object_of([
                        ("_id", json!(true)),
                        ("statusPageId", json!(true)),
                    ])),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?;
            on_pages.extend(found.rows.iter().filter_map(|row| {
                let id = row.get("_id").and_then(relation_id::read)?;
                let page = row.get("statusPageId").and_then(relation_id::read)?;
                Some((Some(page.to_lowercase()), id.to_lowercase()))
            }));
        }
        Ok(on_pages)
    }

    /// The same for an update: of the subscribers it writes, and it writes only those.
    async fn check_resources_on_update(
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let named = resources_named(update_by.data.get(SUBSCRIBED_RESOURCES));
        if named.is_empty() {
            return Ok(());
        }
        let select = object_of([
            ("_id", json!(true)),
            ("statusPageId", json!(true)),
            (SUBSCRIBED_RESOURCES, json!({ "_id": true })),
        ]);
        let subscribers: Vec<SubscribedResources> = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?
            .iter()
            .map(|row| SubscribedResources {
                status_page_id: row
                    .get("statusPageId")
                    .and_then(relation_id::read)
                    .map(|page| page.to_lowercase()),
                held: resources_named(row.get(SUBSCRIBED_RESOURCES))
                    .iter()
                    .map(|id| id.to_lowercase())
                    .collect(),
            })
            .collect();
        Self::check_resources_are_of_their_pages(ctx, &subscribers, &named).await
    }
}

#[async_trait]
impl ModelHooks for StatusPageSubscriberHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (_, status_page_id) = read_consistent_relation_into(
            &mut create_by.data,
            "statusPageId",
            "statusPage",
            "Status Page",
        )?;
        let Some(status_page_id) = status_page_id else {
            return Err(DbError::BadData("Status Page ID is required.".to_string()));
        };

        // Validate language if present.
        if create_by.data.contains_key("language") {
            let lang = normalize_subscriber_hook_language(create_by.data.get("language"))?;
            match lang {
                Some(code) => {
                    create_by
                        .data
                        .insert("language".to_string(), Value::String(code));
                }
                None => {
                    create_by.data.insert("language".to_string(), Value::Null);
                }
            }
        }

        let subscriber = SubscribedResources {
            status_page_id: Some(status_page_id.to_lowercase()),
            held: HashSet::new(),
        };
        let named = resources_named(create_by.data.get(SUBSCRIBED_RESOURCES));
        Self::check_resources_are_of_their_pages(ctx, &[subscriber], &named).await?;

        let (status_page, project_id, is_free_plan, is_unpaid) =
            load_subscriber_page_and_project_policy(ctx, &status_page_id, &mut create_by).await?;

        let contacts = extract_and_validate_subscriber_contacts(
            ctx,
            &status_page,
            &status_page_id,
            &mut create_by,
        )
        .await?;

        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;
        if billing_enabled && !create_by.props.is_root && !create_by.props.is_master_admin {
            if is_unpaid {
                return Err(DbError::BadData(
                    "Your subscription is unpaid. Please update your payment method and to add subscribers."
                        .to_string(),
                ));
            }
            if is_free_plan {
                let mut cq = Map::new();
                cq.insert("projectId".to_string(), Value::String(project_id.clone()));
                let count = ctx
                    .service
                    .count_by(
                        ctx.table,
                        cq,
                        None,
                        &InteractionProps::root_no_hooks(),
                        false,
                    )
                    .await?
                    .count;
                if count >= SUBSCRIBER_FREE_PLAN_LIMIT {
                    return Err(DbError::BadData(
                        "You have reached the maximum allowed subscriber limit for the free plan. Please upgrade your plan to add more subscribers."
                            .to_string(),
                    ));
                }
            }
        }

        let replaced_ids =
            collect_duplicate_or_replaced_subscribers(ctx, &status_page_id, &contacts).await?;
        if let Some((_, webhook)) = contacts.iter().find(|(col, _)| *col == "subscriberWebhook") {
            self.webhook_addresses.check_a_teams(webhook).await?;
        }

        // Whoever signs up on a status page is written by its own route. Every other create is
        // the team's: in the Dashboard, with an API key or by a workflow, which only the first
        // of leaves a Created By (Node's `onBeforeCreate`).
        create_by
            .data
            .insert("isAddedByTeam".to_string(), Value::Bool(true));

        // Confirmation default (matches StatusPageSubscriberService.ts):
        // Email subscribers start unconfirmed unless explicitly confirmed already;
        // team-added SMS, Slack, Teams, and Webhook subscribers start confirmed.
        let explicit_confirmed = create_by
            .data
            .get("isSubscriptionConfirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_email = contacts.iter().any(|(col, _)| *col == "subscriberEmail");
        let final_confirmed = !has_email || explicit_confirmed;
        create_by.data.insert(
            "isSubscriptionConfirmed".to_string(),
            Value::Bool(final_confirmed),
        );

        if create_by
            .data
            .get("sendYouHaveSubscribedMessage")
            .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "sendYouHaveSubscribedMessage".to_string(),
                Value::Bool(true),
            );
        }

        if is_missing_str(create_by.data.get("unsubscribeToken")) {
            create_by.data.insert(
                "unsubscribeToken".to_string(),
                Value::String(generate_password_salt()),
            );
        }
        if is_missing_str(create_by.data.get("subscriptionConfirmationToken")) {
            create_by.data.insert(
                "subscriptionConfirmationToken".to_string(),
                Value::String(generate_password_salt()),
            );
        }

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(SubscriberCreateCarry { replaced_ids }),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(carry) = on_create.carry_forward.take::<SubscriberCreateCarry>() {
            for old_id in &carry.replaced_ids {
                let mut dq = Map::new();
                dq.insert("_id".to_string(), Value::String(old_id.clone()));
                let _ = ctx
                    .service
                    .delete_by(
                        ctx.table,
                        DeleteBy::new(dq, InteractionProps::root_no_hooks()),
                    )
                    .await;
            }
        }
        // `onCreateSuccess`: the new subscriber is sent its confirmation, or its welcome - not
        // waited for, as Node's create did not wait for the mail and the posts to go out.
        if let (Some(messages), Some(subscriber_id)) = (
            self.messages.get(),
            created.get("_id").and_then(ou_db_pg::relation_id::read),
        ) {
            let messages = Arc::clone(messages);
            ou_runtime::requests::spawn(async move {
                messages.subscriber_created(&subscriber_id).await;
            });
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("language") {
            let lang = normalize_subscriber_hook_language(update_by.data.get("language"))?;
            match lang {
                Some(code) => {
                    update_by
                        .data
                        .insert("language".to_string(), Value::String(code));
                }
                None => {
                    update_by.data.insert("language".to_string(), Value::Null);
                }
            }
        }
        if let Some(e) = extract_str(update_by.data.get("subscriberEmail")) {
            let norm = e.trim().to_ascii_lowercase();
            if !is_valid_email_str(&norm) {
                return Err(DbError::BadData("Invalid email address.".to_string()));
            }
            update_by
                .data
                .insert("subscriberEmail".to_string(), Value::String(norm));
        }
        if let Some(p) = extract_str(update_by.data.get("subscriberPhone")) {
            if !is_valid_subscriber_phone(&p) {
                return Err(DbError::BadData("Invalid phone number.".to_string()));
            }
        }
        if let Some(s) = extract_str(update_by.data.get("slackIncomingWebhookUrl")) {
            if !is_valid_subscriber_slack_webhook(&s) {
                return Err(DbError::BadData(
                    "Invalid Slack Incoming Webhook URL.".to_string(),
                ));
            }
        }
        if let Some(t) = extract_str(update_by.data.get("microsoftTeamsIncomingWebhookUrl")) {
            if !is_valid_subscriber_teams_webhook(&t) {
                return Err(DbError::BadData(
                    "Invalid Microsoft Teams Incoming Webhook URL.".to_string(),
                ));
            }
        }

        Self::check_resources_on_update(ctx, &mut update_by).await?;
        self.check_webhook_on_update(ctx, &mut update_by).await?;

        // A cancelled subscription turned back on, where its contact is taken.
        if update_by.data.get("isUnsubscribed") == Some(&Value::Bool(false)) {
            Self::check_contacts_not_taken_when_subscribed_again(ctx, &mut update_by).await?;
        }

        // Which subscriptions the update cancels is known only before it runs: afterwards
        // every row it wrote reads cancelled, one cancelled long ago among them.
        let Some(is_unsubscribed) = update_by
            .data
            .get("isUnsubscribed")
            .and_then(Value::as_bool)
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let mut being_unsubscribed = Vec::new();
        if is_unsubscribed {
            let select = Map::from_iter(
                ["_id", "isUnsubscribed"].map(|column| (column.to_string(), Value::Bool(true))),
            );
            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            being_unsubscribed = matched
                .iter()
                .filter(|row| row.get("isUnsubscribed") != Some(&Value::Bool(true)))
                .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
                .collect();
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(SubscriberUpdateCarry {
                is_unsubscribed,
                being_unsubscribed,
            }),
        ))
    }

    /// Node's `onUpdateSuccess`: Unsubscribed At follows Is Unsubscribed on every write that
    /// sets it - the team's Status or Unsubscribe in the dashboard, the API, a workflow. The
    /// subscriptions the update cancelled are stamped now; those it turned back on lose the
    /// old date, which no longer describes them. Written with a statement of its own, as Node
    /// wrote it, so the row is not updated a second time.
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<SubscriberUpdateCarry>() else {
            return Ok(());
        };
        let (Some(pool), false) = (&self.postgres, updated_ids.is_empty()) else {
            return Ok(());
        };
        let written = if carry.is_unsubscribed {
            let cancelled: Vec<Uuid> = carry
                .being_unsubscribed
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .filter(|id| updated_ids.contains(id))
                .collect();
            if cancelled.is_empty() {
                return Ok(());
            }
            sqlx::query(
                r#"UPDATE "StatusPageSubscriber" SET "unsubscribedAt" = $1
                   WHERE "_id" = ANY($2) AND "isUnsubscribed" = true AND "unsubscribedAt" IS NULL"#,
            )
            .bind(Utc::now())
            .bind(&cancelled)
            .execute(pool)
            .await
        } else {
            sqlx::query(
                r#"UPDATE "StatusPageSubscriber" SET "unsubscribedAt" = NULL
                   WHERE "_id" = ANY($1) AND "isUnsubscribed" = false AND "unsubscribedAt" IS NOT NULL"#,
            )
            .bind(updated_ids)
            .execute(pool)
            .await
        };
        written
            .map(|_| ())
            .map_err(|error| DbError::Database(error.to_string()))
    }
}

pub(super) fn name_workflows(workflow_names: &[String], workflow_count: usize) -> String {
    let shown: Vec<String> = workflow_names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .take(5)
        .map(|name| format!("\"{name}\""))
        .collect();
    let more = workflow_count.saturating_sub(shown.len());

    if shown.is_empty() {
        return if workflow_count == 1 {
            "A workflow".to_string()
        } else {
            format!("{workflow_count} workflows")
        };
    }

    let mut listed = shown;
    if more > 0 {
        listed.push(format!("{more} more"));
    }
    let list = match listed.as_slice() {
        [only] => only.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
        [] => String::new(),
    };

    if workflow_count == 1 {
        format!("The workflow {list}")
    } else {
        format!("The workflows {list}")
    }
}

pub(super) fn custom_role_delete_workflows_message(
    role_names: &[String],
    workflow_names: &[String],
    workflow_count: usize,
) -> String {
    let is_one = workflow_count == 1;
    let role_name = if role_names.len() == 1 {
        role_names[0].trim()
    } else {
        ""
    };
    let role = if role_names.len() > 1 {
        "the custom roles being deleted".to_string()
    } else if !role_name.is_empty() {
        format!("the custom role \"{role_name}\"")
    } else {
        "this custom role".to_string()
    };
    let deleting = if role_names.len() > 1 {
        "Deleting them"
    } else {
        "Deleting the role"
    };
    let runs = if is_one { "runs" } else { "run" };
    let pronoun = if is_one { "it" } else { "them" };
    let it_runs = if is_one { "it runs" } else { "they run" };

    format!(
        "{} {runs} as {role}. {deleting} would stop {pronoun} until someone changes what {it_runs} as, so say what {it_runs} as instead: choose it as you delete the role in the Dashboard, or send miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_KEY} as \"Default\", or as \"CustomRole\" with miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY} naming another custom role you could give a team.",
        name_workflows(workflow_names, workflow_count),
    )
}

#[derive(Debug, Clone)]
pub(super) struct DeletedRoleWorkflowsPlan {
    pub(super) workflow_ids: Vec<Uuid>,
    pub(super) run_as: String,
    pub(super) custom_role_id: Option<Uuid>,
}

/// `CustomRole` hooks (`CustomRoleService` / `WorkflowsOfDeletedRoles`):
/// before deleting a custom role that workflows run as, validates the delete's
/// `miscDataProps.workflowsRunAs` (`"Default"` or `"CustomRole"` +
/// `workflowsRunAsCustomRoleId`) and switches those workflows once the role is
/// deleted.
#[derive(Debug, Clone, Default)]
pub struct CustomRoleHooks {
    pub(super) pool: Option<PgPool>,
}

impl CustomRoleHooks {
    pub fn new(pool: Option<PgPool>) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ModelHooks for CustomRoleHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }

        // The roles the delete removes, and the delete held to them.
        let select = object_of([
            ("_id", json!(true)),
            ("projectId", json!(true)),
            ("name", json!(true)),
        ]);
        let roles = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let mut role_ids: Vec<Uuid> = Vec::new();
        let mut role_names: Vec<String> = Vec::new();
        for row in &roles {
            if let Some(id_str) = row.get("_id").and_then(Value::as_str) {
                if let Ok(uuid) = Uuid::parse_str(id_str) {
                    role_ids.push(uuid);
                }
            }
            if let Some(name) = row.get("name").and_then(Value::as_str) {
                if !name.trim().is_empty() {
                    role_names.push(name.trim().to_string());
                }
            }
        }
        if role_ids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        let workflow_table = find_table("Workflow")
            .ok_or_else(|| DbError::Database("Workflow table metadata missing.".to_string()))?;

        // Find all workflows running as any of the roles being deleted.
        let mut wf_rows: Vec<PgRow> = Vec::new();
        let mut wf_select = Map::new();
        wf_select.insert("_id".to_string(), Value::Bool(true));
        wf_select.insert("projectId".to_string(), Value::Bool(true));
        wf_select.insert("name".to_string(), Value::Bool(true));
        for role_id in &role_ids {
            let mut wq = Map::new();
            wq.insert(
                "runAsCustomRoleId".to_string(),
                Value::String(role_id.to_string()),
            );
            let matched = ctx
                .service
                .find_by(
                    workflow_table,
                    wq,
                    Some(&wf_select),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_props(),
                    false,
                )
                .await?
                .rows;
            wf_rows.extend(matched);
        }

        let mut workflow_ids: Vec<Uuid> = Vec::new();
        let mut workflow_names: Vec<String> = Vec::new();
        let mut workflow_projects: HashSet<String> = HashSet::new();
        let mut seen_wf: HashSet<Uuid> = HashSet::new();
        for row in &wf_rows {
            if let Some(id_str) = row.get("_id").and_then(Value::as_str) {
                if let Ok(uuid) = Uuid::parse_str(id_str) {
                    if seen_wf.insert(uuid) {
                        workflow_ids.push(uuid);
                        if let Some(name) = row
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            workflow_names.push(name.to_string());
                        }
                    }
                }
            }
            if let Some(pid) = row.get("projectId").and_then(ou_db_pg::relation_id::read) {
                workflow_projects.insert(pid.to_ascii_lowercase());
            }
        }

        if workflow_ids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        let raw_instead = delete_by
            .misc_data_props
            .get(WORKFLOWS_RUN_AS_INSTEAD_KEY)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let Some(instead) = raw_instead else {
            return Err(DbError::BadData(custom_role_delete_workflows_message(
                &role_names,
                &workflow_names,
                workflow_ids.len(),
            )));
        };

        let plan = match instead {
            "Default" => DeletedRoleWorkflowsPlan {
                workflow_ids,
                run_as: "Default".to_string(),
                custom_role_id: None,
            },
            "CustomRole" => {
                let raw_target = delete_by
                    .misc_data_props
                    .get(WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let target_uuid = Uuid::parse_str(raw_target).map_err(|_| {
                    DbError::BadData(format!(
                        "Name the custom role the workflows run as instead in miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY}."
                    ))
                })?;
                if role_ids.contains(&target_uuid) {
                    return Err(DbError::BadData(
                        "The workflows can't run as a custom role that is being deleted. Choose Default or another custom role."
                            .to_string(),
                    ));
                }
                // Verify the replacement custom role exists in each affected workflow's project.
                for pid in &workflow_projects {
                    let mut rq = Map::new();
                    rq.insert("_id".to_string(), Value::String(target_uuid.to_string()));
                    rq.insert("projectId".to_string(), Value::String(pid.clone()));
                    let mut rsel = Map::new();
                    rsel.insert("_id".to_string(), Value::Bool(true));
                    if ctx
                        .service
                        .find_by(ctx.table, rq, Some(&rsel), None, 0, 1, &root_props(), false)
                        .await?
                        .rows
                        .is_empty()
                    {
                        return Err(DbError::BadData(
                            "The replacement custom role was not found in this project."
                                .to_string(),
                        ));
                    }
                }
                DeletedRoleWorkflowsPlan {
                    workflow_ids,
                    run_as: "CustomRole".to_string(),
                    custom_role_id: Some(target_uuid),
                }
            }
            _ => {
                return Err(DbError::BadData(format!(
                    "miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_KEY} says what the workflows that run as a deleted custom role run as instead: \"Default\", or \"CustomRole\" with miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY}."
                )));
            }
        };

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(plan),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(plan) = on_delete.carry_forward.take::<DeletedRoleWorkflowsPlan>() else {
            return Ok(());
        };
        if let Some(pool) = &self.pool {
            for wf_id in &plan.workflow_ids {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "Workflow"
                       SET "runAs" = $1,
                           "runAsCustomRoleId" = $2,
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $3
                         AND "deletedAt" IS NULL"#,
                )
                .bind(&plan.run_as)
                .bind(plan.custom_role_id)
                .bind(*wf_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        workflow_id = %wf_id,
                        error = %err,
                        "Could not switch workflow to what it runs as once its custom role was deleted"
                    );
                }
            }
            return Ok(());
        }
        if let Some(workflow_table) = find_table("Workflow") {
            for wf_id in &plan.workflow_ids {
                let mut data = Map::new();
                data.insert("runAs".to_string(), Value::String(plan.run_as.clone()));
                data.insert(
                    "runAsCustomRoleId".to_string(),
                    plan.custom_role_id
                        .map(|id| Value::String(id.to_string()))
                        .unwrap_or(Value::Null),
                );
                if let Err(err) = ctx
                    .service
                    .update_one_by_id(workflow_table, *wf_id, data, None, &root_props())
                    .await
                {
                    tracing::error!(
                        workflow_id = %wf_id,
                        error = %err,
                        "Could not switch workflow to what it runs as once its custom role was deleted"
                    );
                }
            }
        }
        Ok(())
    }
}

async fn load_subscriber_page_and_project_policy(
    ctx: HookContext<'_>,
    status_page_id: &str,
    create_by: &mut CreateBy,
) -> Result<(PgRow, String, bool, bool), DbError> {
    let Some(sp_table) = find_table("StatusPage") else {
        return Err(DbError::BadData("Status Page not found".to_string()));
    };
    let mut spq = Map::new();
    spq.insert("_id".to_string(), Value::String(status_page_id.to_string()));
    let mut spsel = Map::new();
    for col in [
        "_id",
        "projectId",
        "isArchived",
        "limitSubscribersToPrivateUsers",
        "allowedSubscriberEmailDomains",
    ] {
        spsel.insert(col.to_string(), Value::Bool(true));
    }
    let status_page = ctx
        .service
        .find_by(
            sp_table,
            spq,
            Some(&spsel),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| DbError::BadData("Status Page not found".to_string()))?;

    if status_page.get("isArchived").and_then(Value::as_bool) == Some(true) {
        return Err(DbError::BadData(
            "This status page is archived and cannot accept new subscribers.".to_string(),
        ));
    }

    let project_id = status_page
        .get("projectId")
        .and_then(ou_db_pg::relation_id::read)
        .or_else(|| project_id_of(&create_by.data, &create_by.props))
        .ok_or_else(|| DbError::BadData("Status Page has no project.".to_string()))?;
    create_by
        .data
        .insert("projectId".to_string(), Value::String(project_id.clone()));

    let mut is_free_plan = create_by.props.current_plan == Some(PlanType::Free);
    let mut is_unpaid = false;
    if let Some(proj_table) = find_table("Project") {
        let mut pq = Map::new();
        pq.insert("_id".to_string(), Value::String(project_id.clone()));
        let mut psel = Map::new();
        psel.insert("isBlocked".to_string(), Value::Bool(true));
        psel.insert("planName".to_string(), Value::Bool(true));
        psel.insert(
            "paymentProviderSubscriptionStatus".to_string(),
            Value::Bool(true),
        );
        if let Some(proj) = ctx
            .service
            .find_by(
                proj_table,
                pq,
                Some(&psel),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
        {
            if proj.get("isBlocked").and_then(Value::as_bool) == Some(true) {
                return Err(DbError::BadData(
                    "This project cannot accept new status page subscribers.".to_string(),
                ));
            }
            if proj
                .get("planName")
                .and_then(Value::as_str)
                .is_some_and(|p| p.eq_ignore_ascii_case("Free"))
            {
                is_free_plan = true;
            }
            if proj
                .get("paymentProviderSubscriptionStatus")
                .and_then(Value::as_str)
                .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "unpaid" | "past_due"))
            {
                is_unpaid = true;
            }
        }
    }

    Ok((status_page, project_id, is_free_plan, is_unpaid))
}

async fn extract_and_validate_subscriber_contacts(
    ctx: HookContext<'_>,
    status_page: &PgRow,
    status_page_id: &str,
    create_by: &mut CreateBy,
) -> Result<Vec<(&'static str, String)>, DbError> {
    let email =
        extract_str(create_by.data.get("subscriberEmail")).map(|e| e.trim().to_ascii_lowercase());
    if let Some(ref e) = email {
        if !is_valid_email_str(e) {
            return Err(DbError::BadData("Invalid email address.".to_string()));
        }
        create_by
            .data
            .insert("subscriberEmail".to_string(), Value::String(e.clone()));
    }
    let phone = extract_str(create_by.data.get("subscriberPhone"));
    if let Some(ref p) = phone {
        if !is_valid_subscriber_phone(p) {
            return Err(DbError::BadData("Invalid phone number.".to_string()));
        }
    }
    let slack = extract_str(create_by.data.get("slackIncomingWebhookUrl"));
    if let Some(ref s) = slack {
        if !is_valid_subscriber_slack_webhook(s) {
            return Err(DbError::BadData(
                "Invalid Slack Incoming Webhook URL.".to_string(),
            ));
        }
    }
    let teams = extract_str(create_by.data.get("microsoftTeamsIncomingWebhookUrl"));
    if let Some(ref t) = teams {
        if !is_valid_subscriber_teams_webhook(t) {
            return Err(DbError::BadData(
                "Invalid Microsoft Teams Incoming Webhook URL.".to_string(),
            ));
        }
    }
    let webhook = extract_str(create_by.data.get("subscriberWebhook"));

    if email.is_none() && phone.is_none() && slack.is_none() && teams.is_none() && webhook.is_none()
    {
        return Err(DbError::BadData(
            "Please provide an email address, phone number, Slack webhook, Microsoft Teams webhook, or webhook URL."
                .to_string(),
        ));
    }

    // Private-user restriction & allowed email domains.
    let limit_to_private = status_page
        .get("limitSubscribersToPrivateUsers")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if limit_to_private {
        if phone.is_some()
            || slack.is_some()
            || teams.is_some()
            || webhook.is_some()
            || email.is_none()
        {
            return Err(DbError::BadData(
                "Only private users with an email address can subscribe to this status page."
                    .to_string(),
            ));
        }
        if let (Some(ref addr), Some(pu_table)) = (&email, find_table("StatusPagePrivateUser")) {
            let mut puq = Map::new();
            puq.insert(
                "statusPageId".to_string(),
                Value::String(status_page_id.to_string()),
            );
            let mut pusel = Map::new();
            pusel.insert("email".to_string(), Value::Bool(true));
            let private_users = ctx
                .service
                .find_by(
                    pu_table,
                    puq,
                    Some(&pusel),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            let found = private_users.iter().any(|u| {
                extract_str(u.get("email")).is_some_and(|e| e.trim().eq_ignore_ascii_case(addr))
            });
            if !found {
                return Err(DbError::BadData(
                    "Only private users of this status page can subscribe.".to_string(),
                ));
            }
        }
    }

    if let Some(ref addr) = email {
        if let Some(allowed_raw) = status_page
            .get("allowedSubscriberEmailDomains")
            .and_then(Value::as_str)
        {
            let allowed: Vec<String> = allowed_raw
                .split(['\n', ',', ';'])
                .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            if !allowed.is_empty() {
                let domain = addr
                    .rsplit_once('@')
                    .map(|(_, d)| d.to_ascii_lowercase())
                    .unwrap_or_default();
                if !allowed.iter().any(|a| a == &domain) {
                    return Err(DbError::BadData(format!(
                        "Only email addresses from allowed domains ({}) can subscribe to this status page.",
                        allowed.join(", ")
                    )));
                }
            }
        }
    }

    Ok(SUBSCRIBER_CONTACT_COLUMNS
        .into_iter()
        .zip([&email, &phone, &slack, &teams, &webhook])
        .filter_map(|(column, contact)| Some((column, contact.as_deref()?.trim().to_string())))
        .collect())
}

async fn collect_duplicate_or_replaced_subscribers(
    ctx: HookContext<'_>,
    status_page_id: &str,
    contacts: &[(&str, String)],
) -> Result<Vec<String>, DbError> {
    let mut exq = Map::new();
    exq.insert(
        "statusPageId".to_string(),
        Value::String(status_page_id.to_string()),
    );
    let mut exsel = Map::new();
    for col in [
        "_id",
        "subscriberEmail",
        "subscriberPhone",
        "slackIncomingWebhookUrl",
        "microsoftTeamsIncomingWebhookUrl",
        "subscriberWebhook",
        "isUnsubscribed",
        "isSubscriptionConfirmed",
        "createdAt",
    ] {
        exsel.insert(col.to_string(), Value::Bool(true));
    }
    let existing_rows = ctx
        .service
        .find_by(
            ctx.table,
            exq,
            Some(&exsel),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?
        .rows;
    let now = Utc::now();
    let mut replaced_ids: Vec<String> = Vec::new();
    for row in &existing_rows {
        if has_one_of_contacts(row, contacts) {
            if subscriber_holds_contact(row, now) {
                return Err(DbError::BadData(
                    "You are already subscribed to this status page.".to_string(),
                ));
            }
            if let Some(old_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
                replaced_ids.push(old_id);
            }
        }
    }
    Ok(replaced_ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn subscriber_contact_and_webhook_validators_cover_all_branches() {
        assert!(is_valid_subscriber_phone("+1 (415) 555-2671"));
        assert!(!is_valid_subscriber_phone("12345"));
        assert!(!is_valid_subscriber_phone(
            "1234567890123456789012345678901"
        ));
        assert!(!is_valid_subscriber_phone("123-abc-4567"));

        assert!(is_valid_subscriber_slack_webhook(
            "https://hooks.slack.com/services/T000/B000/XXXX"
        ));
        assert!(!is_valid_subscriber_slack_webhook(
            "http://hooks.slack.com/services/T/B/X"
        ));
        assert!(!is_valid_subscriber_slack_webhook(
            "https://evil.example/services/T/B/X"
        ));
        assert!(!is_valid_subscriber_slack_webhook(
            "https://hooks.slack.com/services/"
        ));
        assert!(!is_valid_subscriber_slack_webhook("not-a-url"));

        assert!(is_valid_subscriber_teams_webhook(
            "https://org.webhook.office.com/webhookb2/abc"
        ));
        assert!(is_valid_subscriber_teams_webhook(
            "https://prod.logic.azure.com/workflows/abc"
        ));
        assert!(is_valid_subscriber_teams_webhook(
            "https://x.environment.api.powerplatform.com/invoke"
        ));
        assert!(is_valid_subscriber_teams_webhook(
            "https://outlook.office365.com/webhook/abc"
        ));
        assert!(!is_valid_subscriber_teams_webhook(
            "http://org.webhook.office.com/webhookb2/abc"
        ));
        assert!(!is_valid_subscriber_teams_webhook(
            "https://evil.example/webhook"
        ));
        assert!(!is_valid_subscriber_teams_webhook("not-a-url"));

        let now = Utc::now();
        let unsub = json!({ "isUnsubscribed": true })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(!subscriber_holds_contact(&unsub, now));
        let confirmed = json!({ "isSubscriptionConfirmed": true })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(subscriber_holds_contact(&confirmed, now));
        let fresh = json!({ "createdAt": (now - ChronoDuration::hours(1)).to_rfc3339() })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(subscriber_holds_contact(&fresh, now));
        let expired = json!({ "createdAt": (now - ChronoDuration::hours(SUBSCRIBER_CONFIRMATION_TTL_HOURS + 5)).to_rfc3339() })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(!subscriber_holds_contact(&expired, now));
        assert!(subscriber_holds_contact(&Map::new(), now));
    }
}
