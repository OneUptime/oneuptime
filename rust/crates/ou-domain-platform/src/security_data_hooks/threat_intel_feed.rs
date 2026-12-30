//! `ThreatIntelFeed` model hooks (`ThreatIntelFeedService.ts`): a feed that saves is one the
//! poller can read. Each source has its own fields, said in the words the feed form shows: a
//! TAXII feed reads a collection, a list feed a list's https address, a Google SecOps feed a
//! Google SecOps connection of the project, a CrowdSec feed its Local API with a bouncer's key.
//! Fields of another source are refused rather than kept, so a feed never holds a credential it
//! does not use; an address typed in a feed is held to what the server may reach; a feed takes
//! an API token or a user name and password, never both; its source is fixed once it is made;
//! and a feed pointed at another collection, list, connection or Local API, or a CrowdSec feed
//! given another bouncer's key, starts reading again from the start of its new source. So does a
//! feed whose **Minimum Confidence** or **Confidence** changes, for what it has read already.

use super::common::{id_of, select, text_of};
use super::egress::Egress;
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use ou_security_connectors::catalog::Provider;
use ou_security_connectors::crowdsec::normalize_lapi_url;
use serde_json::{json, Map, Value};
use url::Url;
use uuid::Uuid;

/// Where a feed's indicators come from (`ThreatIntelFeedType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Taxii,
    List,
    GoogleSecOps,
    CrowdSec,
}

impl Source {
    /// `isThreatIntelFeedType`.
    fn parse(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "taxii" => Self::Taxii,
            "list" => Self::List,
            "google-secops" => Self::GoogleSecOps,
            "crowdsec" => Self::CrowdSec,
            _ => return None,
        })
    }

    /// `readThreatIntelFeedType`: a feed saved before there were sources is a TAXII collection.
    fn read(value: Option<&Value>) -> Self {
        value.and_then(Self::parse).unwrap_or(Self::Taxii)
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Taxii => "taxii",
            Self::List => "list",
            Self::GoogleSecOps => "google-secops",
            Self::CrowdSec => "crowdsec",
        }
    }

    /// The field with the confidence that decides what a feed of this source keeps, or that each
    /// of its indicators gets.
    fn confidence_field(self) -> &'static str {
        match self {
            Self::Taxii | Self::GoogleSecOps => "minimumConfidence",
            Self::List | Self::CrowdSec => "indicatorConfidence",
        }
    }

    /// What a source is called in a message that says a field is not its own (`sourceName`).
    fn name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::CrowdSec => "CrowdSec",
            Self::GoogleSecOps => "Google SecOps",
            Self::Taxii => "TAXII",
        }
    }
}

/// The poll interval's bounds (`THREAT_INTEL_POLL_INTERVAL_*_IN_MINUTES`).
const POLL_INTERVAL_MINUTES: (i64, i64) = (1, 1440);
/// A list's shortest poll interval (`THREAT_INTEL_LIST_MIN_POLL_INTERVAL_IN_MINUTES`).
const LIST_MIN_POLL_INTERVAL_MINUTES: f64 = 15.0;
/// The minimum confidence's bounds (`THREAT_INTEL_MINIMUM_CONFIDENCE_*`).
const MINIMUM_CONFIDENCE: (i64, i64) = (0, 100);
/// The longest list address (`THREAT_INTEL_LIST_URL_MAX_LENGTH`).
const LIST_URL_MAX_LENGTH: usize = 500;
/// The command that adds OneUptime's bouncer and prints its key
/// (`THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND`).
const ADD_BOUNCER_COMMAND: &str = "sudo cscli bouncers add oneuptime-threat-intel";

/// What a feed asked to read from no source of the four is told.
pub const SOURCE_REFUSED: &str = "Source must be a TAXII collection (taxii), a list of indicators (list), Google SecOps (google-secops) or CrowdSec decisions (crowdsec).";
/// What an update naming another source is told.
pub const SOURCE_FIXED: &str =
    "A feed's source cannot be changed. Add a new feed with the other source, then delete this one.";
/// What a feed given a token and a password is told.
pub const ONE_CREDENTIAL: &str =
    "Configure either an API token or basic-auth credentials, not both.";

/// A TAXII collection's fields: refused on a feed of another source.
const TAXII_ONLY_FIELDS: [(&str, &str); 3] = [
    ("apiRootUrl", "TAXII API root URL"),
    ("collectionId", "Collection ID"),
    ("apiToken", "API token"),
];
/// A user name and password, which a TAXII collection and a list behind a sign-in take.
const BASIC_AUTH_FIELDS: [(&str, &str); 2] = [
    ("basicAuthUsername", "Basic auth username"),
    ("basicAuthPassword", "Basic auth password"),
];
/// The fields that say where a feed reads from: changing one repoints it.
const ADDRESS_FIELDS: [&str; 4] = [
    "apiRootUrl",
    "collectionId",
    "listUrl",
    "securityEventConnectionId",
];
/// The credential fields whose rules depend on the feed's source.
const CREDENTIAL_FIELDS: [&str; 3] = ["apiToken", "basicAuthUsername", "basicAuthPassword"];
/// Every field whose rules depend on the feed's source.
const SOURCE_FIELDS: [&str; 8] = [
    "apiRootUrl",
    "collectionId",
    "listUrl",
    "securityEventConnectionId",
    "apiToken",
    "basicAuthUsername",
    "basicAuthPassword",
    "pollIntervalInMinutes",
];
/// The fields of a feed an update compares what it sends with.
const STORED_FIELDS: [&str; 6] = [
    "apiRootUrl",
    "collectionId",
    "basicAuthUsername",
    "listUrl",
    "pollIntervalInMinutes",
    "securityEventConnectionId",
];

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// `hasValue`: neither absent, `null` nor empty text.
fn has_value(value: Option<&Value>) -> bool {
    !matches!(value, None | Some(Value::Null)) && value.and_then(Value::as_str) != Some("")
}

/// JavaScript's `String(value)`, for the values a feed's fields hold.
fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `isSameValue`: a value sent back as stored, an id as its text, empty as empty.
fn is_same_value(sent: Option<&Value>, stored: Option<&Value>) -> bool {
    if !has_value(sent) || !has_value(stored) {
        return !has_value(sent) && !has_value(stored);
    }
    match (sent, stored) {
        (Some(sent), Some(stored)) => text(sent).trim() == text(stored).trim(),
        _ => false,
    }
}

/// `writtenConnectionId`: the connection a write names, under the id column or the relation an
/// edit form's dropdown sends; `None` when it names none, `null` when it clears it.
fn written_connection_id(data: &PgRow) -> Option<Value> {
    if let Some(id) = data.get("securityEventConnectionId") {
        return Some(id.clone());
    }
    let relation = data.get("securityEventConnection")?;
    Some(
        ou_db_pg::relation_id::read(relation)
            .map(Value::String)
            .unwrap_or(Value::Null),
    )
}

/// A whole number `value` holds, as `Number.isInteger` reads one.
fn whole_number(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && number.is_finite()).then_some(number as i64)
}

/// `TaxiiClient.validateApiRootUrl`.
fn validate_api_root_url(url: &str) -> Result<(), DbError> {
    let parsed = Url::parse(url).map_err(|_| {
        bad_data("TAXII API root must be a valid URL, e.g. https://taxii.example.com/api1/")
    })?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err(bad_data("TAXII API root must be an http(s) URL."));
    }
    if parsed.query().is_some_and(|query| !query.is_empty())
        || parsed
            .fragment()
            .is_some_and(|fragment| !fragment.is_empty())
    {
        return Err(bad_data(
            "TAXII API root must not carry a query string or fragment.",
        ));
    }
    Ok(())
}

/// `TaxiiClient.validateCollectionId`.
fn validate_collection_id(id: &str) -> Result<(), DbError> {
    let is_plain = (1..=256).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._~-".contains(c));
    if is_plain {
        Ok(())
    } else {
        Err(bad_data("Collection ID must be a plain TAXII collection identifier (letters, digits, dot, dash, underscore)."))
    }
}

/// `ThreatIntelListSource.validateListUrl`.
fn validate_list_url(url: &str) -> Result<(), DbError> {
    let parsed = Url::parse(url).map_err(|_| {
        bad_data("List URL must be a valid address, e.g. https://feodotracker.abuse.ch/downloads/ipblocklist_recommended.txt")
    })?;
    if parsed.scheme() != "https" {
        return Err(bad_data("List URL must start with https://."));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(bad_data("List URL must not hold a user name or password: everyone who can see the feed can see its address."));
    }
    if url.encode_utf16().count() > LIST_URL_MAX_LENGTH {
        return Err(bad_data(format!(
            "List URL must be at most {LIST_URL_MAX_LENGTH} characters."
        )));
    }
    Ok(())
}

/// `validateFeed`: the fields a write sets, each as its kind is checked.
fn validate_feed(data: &PgRow) -> Result<(), DbError> {
    let given = |key: &str| data.get(key).filter(|value| !value.is_null());
    if let Some(id) = given("collectionId") {
        validate_collection_id(&text(id))?;
    }
    if let Some(url) = given("listUrl") {
        validate_list_url(&text(url))?;
    }
    if let Some(interval) = data.get("pollIntervalInMinutes") {
        let (low, high) = POLL_INTERVAL_MINUTES;
        if !whole_number(interval).is_some_and(|minutes| (low..=high).contains(&minutes)) {
            return Err(bad_data(format!(
                "Poll interval must be a whole number of minutes between {low} and {high}."
            )));
        }
    }
    if let Some(confidence) = data.get("minimumConfidence") {
        let (low, high) = MINIMUM_CONFIDENCE;
        if !whole_number(confidence).is_some_and(|value| (low..=high).contains(&value)) {
            return Err(bad_data(format!(
                "Minimum confidence must be a whole number between {low} and {high}."
            )));
        }
    }
    if let Some(confidence) = given("indicatorConfidence") {
        if !whole_number(confidence).is_some_and(|value| (1..=100).contains(&value)) {
            return Err(bad_data(
                "Confidence must be a whole number between 1 and 100.",
            ));
        }
    }
    Ok(())
}

/// `readFeedType`: a source the write names is one of the four.
fn read_source(value: Option<&Value>) -> Result<Source, DbError> {
    match value {
        None | Some(Value::Null) => Ok(Source::Taxii),
        Some(value) => Source::parse(value).ok_or_else(|| bad_data(SOURCE_REFUSED)),
    }
}

/// JavaScript's `Boolean(value)`, for a credential a write sets or a feed holds.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(_) => true,
    }
}

/// What an update carries to its success: the feeds that read their source from the start again,
/// and whether it writes a key.
struct StartsAgain {
    feeds: Vec<Uuid>,
    token_written: bool,
}

/// Model hooks for `ThreatIntelFeed` (`ThreatIntelFeedService`).
#[derive(Debug, Clone, Default)]
pub struct ThreatIntelFeedHooks {
    /// What the addresses a feed names are held to.
    egress: Egress,
}

impl ThreatIntelFeedHooks {
    /// The hooks, holding the addresses a feed names to `egress`: a test's.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_egress(egress: Egress) -> Self {
        Self { egress }
    }

    async fn assert_url_allowed(&self, url: &str, label: &str) -> Result<(), DbError> {
        self.egress
            .assert_url_allowed(url, label)
            .await
            .map_err(bad_data)
    }

    /// `validateSource`: the rules a feed's source holds it to, `feed` being the feed as it will
    /// be once written and `written` the fields the write sets.
    async fn validate_source(
        &self,
        ctx: &HookContext<'_>,
        source: Source,
        project_id: Option<&str>,
        feed: &PgRow,
        written: &PgRow,
        is_create: bool,
    ) -> Result<(), DbError> {
        if source == Source::Taxii {
            // A TAXII feed keeps its collection: a write may change it, not clear it.
            if let Some(url) = written.get("apiRootUrl") {
                if url.is_null() {
                    return Err(bad_data("TAXII API root URL is required."));
                }
                validate_api_root_url(&text(url))?;
            }
            if written.contains_key("collectionId") && !has_value(feed.get("collectionId")) {
                return Err(bad_data("Collection ID is required."));
            }
            return Ok(());
        }
        if source == Source::CrowdSec {
            return self
                .validate_crowdsec_source(feed, written, is_create)
                .await;
        }
        for (key, title) in TAXII_ONLY_FIELDS {
            if has_value(written.get(key)) {
                return Err(bad_data(format!(
                    "{title} is for a TAXII collection. A {} feed does not use it: leave it empty.",
                    source.name()
                )));
            }
        }
        if source != Source::List {
            for (key, title) in BASIC_AUTH_FIELDS {
                if has_value(written.get(key)) {
                    return Err(bad_data(format!(
                        "{title} is for a TAXII collection or a list behind a sign-in. A {} feed does not use it: leave it empty.",
                        source.name()
                    )));
                }
            }
        }
        if source == Source::List {
            if !has_value(feed.get("listUrl")) {
                return Err(bad_data("List URL is required."));
            }
            if feed
                .get("pollIntervalInMinutes")
                .and_then(Value::as_f64)
                .is_some_and(|minutes| minutes < LIST_MIN_POLL_INTERVAL_MINUTES)
            {
                return Err(bad_data(format!(
                    "A list is downloaded whole on every poll, so it is polled at most every {0} minutes. Set the poll interval to {0} minutes or more.",
                    LIST_MIN_POLL_INTERVAL_MINUTES as i64
                )));
            }
            if let Some(url) = written.get("listUrl").and_then(Value::as_str) {
                // A form error, not a poll that fails forever.
                self.assert_url_allowed(url.trim(), "Threat intel list")
                    .await?;
            }
            return Ok(());
        }
        if has_value(written.get("listUrl")) {
            return Err(bad_data(
                "List URL is for a list feed. A Google SecOps feed does not use it: leave it empty.",
            ));
        }
        let Some(connection_id) = feed
            .get("securityEventConnectionId")
            .filter(|id| has_value(Some(id)))
        else {
            return Err(bad_data(
                "Choose the Google SecOps connection this feed reads through.",
            ));
        };
        if !has_value(written.get("securityEventConnectionId")) {
            return Ok(());
        }
        let connection = match ou_db_pg::relation_id::read(connection_id)
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
        {
            Some(id) => {
                ctx.service
                    .find_one_by_id(
                        super::common::table("SecurityEventConnection")?,
                        id,
                        Some(&select(&["_id", "projectId", "provider"])),
                        &InteractionProps::root(),
                    )
                    .await?
            }
            None => None,
        };
        let is_project_s_secops = connection.is_some_and(|connection| {
            project_id.is_some_and(|project| {
                id_of(&connection, "projectId")
                    .is_some_and(|owner| owner.eq_ignore_ascii_case(project))
            }) && text_of(&connection, "provider").and_then(Provider::parse)
                == Some(Provider::GoogleSecOps)
        });
        if is_project_s_secops {
            Ok(())
        } else {
            Err(bad_data("Choose a Google SecOps connection of this project. Connect Google SecOps under Security Events > Connections first."))
        }
    }

    /// `validateCrowdSecSource`: the Local API's address, read by every poll, and a bouncer's key,
    /// required when the feed is made and replaced, never cleared, after.
    async fn validate_crowdsec_source(
        &self,
        feed: &PgRow,
        written: &PgRow,
        is_create: bool,
    ) -> Result<(), DbError> {
        for (key, title) in [
            ("collectionId", "Collection ID"),
            ("listUrl", "List URL"),
            BASIC_AUTH_FIELDS[0],
            BASIC_AUTH_FIELDS[1],
        ] {
            if has_value(written.get(key)) {
                return Err(bad_data(format!(
                    "{title} is not a CrowdSec feed's: it reads its Local API with a bouncer's key. Leave it empty."
                )));
            }
        }
        if has_value(written.get("securityEventConnectionId")) {
            return Err(bad_data("A CrowdSec feed reads its Local API itself, with a bouncer's key: it reads through no connection. Leave the connection empty."));
        }
        if !has_value(feed.get("apiRootUrl")) {
            return Err(bad_data("Local API URL is required: where OneUptime reaches CrowdSec's Local API, as a bouncer's api_url, such as http://127.0.0.1:8080."));
        }
        if let Some(url) = written.get("apiRootUrl").filter(|url| has_value(Some(url))) {
            let lapi_url = normalize_lapi_url(&text(url)).map_err(bad_data)?;
            // A form error, not a poll that fails forever.
            self.assert_url_allowed(&lapi_url, "CrowdSec Local API")
                .await?;
        }
        if (is_create && !has_value(written.get("apiToken")))
            || (written.contains_key("apiToken") && !has_value(written.get("apiToken")))
        {
            return Err(bad_data(format!(
                "Bouncer API key is required: the key `{ADD_BOUNCER_COMMAND}` prints on the CrowdSec host."
            )));
        }
        Ok(())
    }

    /// `validateSourceOnUpdate`: an update is held to the rules of the source of each feed it
    /// writes, the feed as it will be with the update applied - read only when the update names
    /// a source field or a confidence. A value sent back as it is stored is no change: neither
    /// checked again nor a repoint. The feeds that the update repoints, and those whose source
    /// is read by another confidence with it.
    async fn validate_source_on_update(
        &self,
        ctx: &HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<Vec<Uuid>, DbError> {
        let mut data = update_by.data.clone();
        match written_connection_id(&update_by.data) {
            Some(id) => {
                data.insert("securityEventConnectionId".to_string(), id);
            }
            None => {
                data.remove("securityEventConnectionId");
            }
        }
        let names_source = data.contains_key("feedType")
            || ADDRESS_FIELDS.iter().any(|key| data.contains_key(*key))
            || CREDENTIAL_FIELDS.iter().any(|key| data.contains_key(*key))
            || data
                .get("pollIntervalInMinutes")
                .and_then(Value::as_f64)
                .is_some_and(|minutes| minutes < LIST_MIN_POLL_INTERVAL_MINUTES);
        let names_confidence =
            data.contains_key("minimumConfidence") || data.contains_key("indicatorConfidence");
        if !names_source && !names_confidence {
            return Ok(Vec::new());
        }
        let named_source = match data.get("feedType") {
            Some(value) => Some(read_source(Some(value))?),
            None => None,
        };
        let feeds = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                update_by,
                &select(&[
                    "_id",
                    "projectId",
                    "feedType",
                    "apiRootUrl",
                    "collectionId",
                    "basicAuthUsername",
                    "listUrl",
                    "pollIntervalInMinutes",
                    "securityEventConnectionId",
                    "minimumConfidence",
                    "indicatorConfidence",
                ]),
            )
            .await?;
        let mut start_again = Vec::new();
        for feed in &feeds {
            let source = Source::read(feed.get("feedType"));
            if named_source.is_some_and(|named| named != source) {
                return Err(bad_data(SOURCE_FIXED));
            }
            let confidence = source.confidence_field();
            let mut starts_again = data.get(confidence).is_some_and(|sent| {
                whole_number(sent) != feed.get(confidence).and_then(whole_number)
            });
            let stored: PgRow = STORED_FIELDS
                .iter()
                .map(|key| {
                    (
                        (*key).to_string(),
                        feed.get(*key).cloned().unwrap_or(Value::Null),
                    )
                })
                .collect();
            let mut written = PgRow::new();
            for key in SOURCE_FIELDS {
                let Some(value) = data.get(key) else {
                    continue;
                };
                if stored.contains_key(key) && is_same_value(Some(value), stored.get(key)) {
                    continue;
                }
                written.insert(key.to_string(), value.clone());
            }
            starts_again |= ADDRESS_FIELDS.iter().any(|key| written.contains_key(*key));
            if starts_again {
                start_again.extend(id_of(feed, "_id").and_then(|id| Uuid::parse_str(&id).ok()));
            }
            if !names_source {
                continue;
            }
            let mut will_be = stored.clone();
            will_be.extend(written.clone());
            let project_id = id_of(feed, "projectId");
            self.validate_source(
                ctx,
                source,
                project_id.as_deref(),
                &will_be,
                &written,
                false,
            )
            .await?;
        }
        Ok(start_again)
    }

    /// `validateCredentialExclusivity`: a feed takes a token or a user name and password, never
    /// both - also against what it already stores, since the API updates secrets one at a time.
    async fn validate_credential_exclusivity(
        &self,
        ctx: &HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let setting_token = truthy(update_by.data.get("apiToken"));
        let setting_password = truthy(update_by.data.get("basicAuthPassword"));
        if setting_token && setting_password {
            return Err(bad_data(ONE_CREDENTIAL));
        }
        if !setting_token && !setting_password {
            return Ok(());
        }
        let other_untouched = if setting_token {
            !update_by.data.contains_key("basicAuthPassword")
        } else {
            !update_by.data.contains_key("apiToken")
        };
        if !other_untouched {
            return Ok(());
        }
        let feeds = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                update_by,
                &select(&["_id", "apiToken", "basicAuthPassword"]),
            )
            .await?;
        for feed in &feeds {
            let stores_other = if setting_token {
                truthy(feed.get("basicAuthPassword"))
            } else {
                truthy(feed.get("apiToken"))
            };
            if stores_other {
                return Err(bad_data(if setting_token {
                    "This feed uses basic auth. Clear the basic-auth password in the same update (or use the Update Credentials action, which switches automatically) before setting an API token."
                } else {
                    "This feed uses an API token. Clear the API token in the same update (or use the Update Credentials action, which switches automatically) before setting a basic-auth password."
                }));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for ThreatIntelFeedHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let source = read_source(create_by.data.get("feedType"))?;
        create_by
            .data
            .insert("feedType".to_string(), json!(source.as_str()));
        let data = &create_by.data;
        if truthy(data.get("apiToken")) && truthy(data.get("basicAuthPassword")) {
            return Err(bad_data(ONE_CREDENTIAL));
        }
        validate_feed(data)?;
        let mut written: PgRow = [
            "apiRootUrl",
            "collectionId",
            "apiToken",
            "basicAuthUsername",
            "basicAuthPassword",
            "listUrl",
            "pollIntervalInMinutes",
        ]
        .iter()
        .map(|key| {
            (
                (*key).to_string(),
                data.get(*key).cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
        written.insert(
            "securityEventConnectionId".to_string(),
            written_connection_id(data).unwrap_or(Value::Null),
        );
        let project_id =
            id_of(data, "projectId").or_else(|| create_by.props.normalized_tenant_id());
        self.validate_source(
            &ctx,
            source,
            project_id.as_deref(),
            &written,
            &written,
            true,
        )
        .await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_feed(&update_by.data)?;
        // Repointing a feed invalidates its poll position: the cursor and page token are a place
        // in one collection, list or connection's timeline, so they are reset once the update is
        // saved (they are OneUptime's to write). So they are for a feed given another confidence:
        // what it has read already is read again.
        let feeds = self.validate_source_on_update(&ctx, &mut update_by).await?;
        self.validate_credential_exclusivity(&ctx, &mut update_by)
            .await?;
        // A new key is another bouncer of a CrowdSec feed's Local API, at another place in its
        // decision stream.
        let token_written = !matches!(update_by.data.get("apiToken"), None | Some(Value::Null));
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(StartsAgain {
                feeds,
                token_written,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_update.carry_forward.take::<StartsAgain>() else {
            return Ok(());
        };
        let mut start_again: Vec<Uuid> = updated_ids
            .iter()
            .copied()
            .filter(|id| carried.feeds.contains(id))
            .collect();
        if carried.token_written {
            // The feeds a new key repoints: CrowdSec's, whose key is a bouncer.
            for id in updated_ids {
                if start_again.contains(id) {
                    continue;
                }
                let feed = ctx
                    .service
                    .find_one_by_id(
                        ctx.table,
                        *id,
                        Some(&select(&["_id", "feedType"])),
                        &InteractionProps::root(),
                    )
                    .await?;
                if feed.is_some_and(|feed| Source::read(feed.get("feedType")) == Source::CrowdSec) {
                    start_again.push(*id);
                }
            }
        }
        for id in start_again {
            // Names no source field, no confidence and no key: its own update starts nothing
            // again.
            ctx.service
                .update_one_by_id(
                    ctx.table,
                    id,
                    Map::from_iter([
                        ("cursor".to_string(), Value::Null),
                        ("nextPageToken".to_string(), Value::Null),
                        ("lastPolledAt".to_string(), Value::Null),
                    ]),
                    None,
                    &InteractionProps::root(),
                )
                .await?;
        }
        Ok(())
    }
}
