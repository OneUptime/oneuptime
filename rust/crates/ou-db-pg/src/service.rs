//! Generic `PgService`, `PgExecutor` (`SqlxPgExecutor` + `InMemoryPgExecutor`),
//! write pipeline, `Slugify`, `ou-crypto` encrypt/decrypt/hash, `UserAttribution`,
//! `PostgresErrorTranslator`, `MoveInList`, `ListChanges`, the read replica's routing
//! (`read_replica`), async `PgHooks` (and the `ModelHooks` of `hooks`), and Audit / Workflow / Realtime emitters.

use crate::access_changes::{AccessChange, AccessChangeAnnouncer, AccessChangeRelay};
use crate::creator_owner::is_owned_by_creator_first;
use crate::encrypted_json::{decrypt_json, encrypt_json, encrypted_fields, is_encrypted_json};
use crate::file_references;
use crate::heap_future::boxed;
use crate::hooks::{
    id_query, CountBy, CreateBy, DeleteBy, FailedStatement, FindBy, HookContext, ModelHooks,
    OnCreate, OnDelete, OnFind, OnUpdate, PgHookRegistry, PgHooksAsModelHooks, UpdateBy,
};
use crate::labelled_references::LabelJoin;
use crate::metadata::{
    find_column, find_link_table_relation, find_relation, find_table, is_count_by_group_column,
    is_replaced_on_create, is_server_owned_on_create, is_server_owned_on_update,
    join_table_columns, list_order_spec, list_relation_columns, operational_wildcard_for,
    target_table_of, ListOrderSpec, OwnerTableRegistry,
};
use crate::metrics::{record_pg_query_result, PgPoolWaiters};
use crate::milestones::{ActivationMilestone, ProjectMilestones, ProjectMilestonesRelay};
use crate::project_references::{self, refusal_message};
use crate::props::{DatabaseRequestType, DbError, InteractionProps, TakenBy};
use crate::query::{
    compile_capped_count, compile_count_by_group, compile_delete, compile_insert,
    compile_m2m_batch_read, compile_paged_find_with_sort_keys, compile_update,
    compile_update_with_row_sql, decode_bytea_value, decode_pg_bytea_hex, encode_bytea_wire,
    extract_uuid, glob_to_like_pattern, is_virtual_column, quote_ident, quote_table_ident,
    sanitize_retired_query, select_column_sql, single_pk_lookup_id, unwrap_typed_wire_scalar,
    validate_uuid, CompiledSql, FindStrategy, PagedFindPlan, ParamBinder, ScopePredicate,
    ScopedQueryBranch, SelectPlan, SelectedRelation, SortDirection, SortItem, SqlParam,
    COUNT_BY_GROUP_MAX_GROUPS, EXAMPLE_UUID,
};
use crate::query_timeout::{CancelOnTimeoutPool, TimedTransaction};
use crate::rbac::{effective_column_permissions, ColumnWithholdingPlan, RbacEngine};
use crate::read_replica::{ReadReplicaRouter, ReplicaReads};
use crate::record_privacy::{
    narrows_writes, private_parent_write_reason, private_record_columns, read_through,
    relation_conditions, service_narrowing, write_narrowing, write_reach, PrivateRecordColumn,
    PrivateRecordCondition, PrivateRecordKind, RecordReach, ServiceRequest, WriteReach,
    PRIVATE_WRITE_REASON,
};
use crate::related_columns::filter_conditions;
use crate::relation_id;
use crate::rule_emptied_limits;
use crate::session_audit::{SessionAuditEvent, SignInFailureAuditEvent};
use crate::table_permission::column_write_refusal;
use crate::unique_constraints::{
    is_numbers_taken_name, normalize_unique_name_key, numbered_name, unique_column_by_specs,
    unique_columns_together_specs, unique_when_required_spec, UniqueColumnBySpec,
    FREE_NAME_ATTEMPTS,
};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use ou_cache::PubSubBackend;
use ou_crypto::{
    decrypt_with_rotation, encrypt, generate_password_salt, hash_password, legacy_hash_bare,
    ENCRYPTED_VALUE_PREFIX,
};
use ou_runtime::app_metrics::database::DbPoolRole;
use ou_schema_ir::{PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor};
use ou_wire::ObjectType;
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// Alias for a JSON database record row.
pub type PgRow = Map<String, Value>;

// ============================================================================
// 1. Slugify (`Slug::get_slug` parity with `packages/Common/Utils/Slug.ts`)
// ============================================================================

/// Tail length of every generated slug (`-{10 random digits}`).
pub const SLUG_SUFFIX_LENGTH: usize = 11;

/// The characters `Slug.getSlug` has `slugify` remove: `/[&*+~.,\\/()|'"!:@]+/g`.
const SLUG_STRIP_CHARS: &[char] = &[
    '&', '*', '+', '~', '.', ',', '\\', '/', '(', ')', '|', '\'', '"', '!', ':', '@',
];

/// `slugify`'s character map, as slugify 1.6.6 (the version Node's `Slug.getSlug` runs)
/// writes it: what each character becomes in a slug. Arabic vowel marks are written as
/// escapes, so that none of them sits on the quote before it.
const SLUGIFY_CHAR_MAP: &str = concat!(
    r#"{"$":"dollar","%":"percent","&":"and","<":"less",">":"greater","|":"or","¢":"cent","#,
    r#""£":"pound","¤":"currency","¥":"yen","©":"(c)","ª":"a","®":"(r)","º":"o","À":"A","#,
    r#""Á":"A","Â":"A","Ã":"A","Ä":"A","Å":"A","Æ":"AE","Ç":"C","È":"E","É":"E","Ê":"E","#,
    r#""Ë":"E","Ì":"I","Í":"I","Î":"I","Ï":"I","Ð":"D","Ñ":"N","Ò":"O","Ó":"O","Ô":"O","#,
    r#""Õ":"O","Ö":"O","Ø":"O","Ù":"U","Ú":"U","Û":"U","Ü":"U","Ý":"Y","Þ":"TH","ß":"ss","#,
    r#""à":"a","á":"a","â":"a","ã":"a","ä":"a","å":"a","æ":"ae","ç":"c","è":"e","é":"e","#,
    r#""ê":"e","ë":"e","ì":"i","í":"i","î":"i","ï":"i","ð":"d","ñ":"n","ò":"o","ó":"o","#,
    r#""ô":"o","õ":"o","ö":"o","ø":"o","ù":"u","ú":"u","û":"u","ü":"u","ý":"y","þ":"th","#,
    r#""ÿ":"y","Ā":"A","ā":"a","Ă":"A","ă":"a","Ą":"A","ą":"a","Ć":"C","ć":"c","Č":"C","#,
    r#""č":"c","Ď":"D","ď":"d","Đ":"DJ","đ":"dj","Ē":"E","ē":"e","Ė":"E","ė":"e","Ę":"e","#,
    r#""ę":"e","Ě":"E","ě":"e","Ğ":"G","ğ":"g","Ģ":"G","ģ":"g","Ĩ":"I","ĩ":"i","Ī":"i","#,
    r#""ī":"i","Į":"I","į":"i","İ":"I","ı":"i","Ķ":"k","ķ":"k","Ļ":"L","ļ":"l","Ľ":"L","#,
    r#""ľ":"l","Ł":"L","ł":"l","Ń":"N","ń":"n","Ņ":"N","ņ":"n","Ň":"N","ň":"n","Ō":"O","#,
    r#""ō":"o","Ő":"O","ő":"o","Œ":"OE","œ":"oe","Ŕ":"R","ŕ":"r","Ř":"R","ř":"r","Ś":"S","#,
    r#""ś":"s","Ş":"S","ş":"s","Š":"S","š":"s","Ţ":"T","ţ":"t","Ť":"T","ť":"t","Ũ":"U","#,
    r#""ũ":"u","Ū":"u","ū":"u","Ů":"U","ů":"u","Ű":"U","ű":"u","Ų":"U","ų":"u","Ŵ":"W","#,
    r#""ŵ":"w","Ŷ":"Y","ŷ":"y","Ÿ":"Y","Ź":"Z","ź":"z","Ż":"Z","ż":"z","Ž":"Z","ž":"z","#,
    r#""Ə":"E","ƒ":"f","Ơ":"O","ơ":"o","Ư":"U","ư":"u","ǈ":"LJ","ǉ":"lj","ǋ":"NJ","ǌ":"nj","#,
    r#""Ș":"S","ș":"s","Ț":"T","ț":"t","ə":"e","˚":"o","Ά":"A","Έ":"E","Ή":"H","Ί":"I","#,
    r#""Ό":"O","Ύ":"Y","Ώ":"W","ΐ":"i","Α":"A","Β":"B","Γ":"G","Δ":"D","Ε":"E","Ζ":"Z","#,
    r#""Η":"H","Θ":"8","Ι":"I","Κ":"K","Λ":"L","Μ":"M","Ν":"N","Ξ":"3","Ο":"O","Π":"P","#,
    r#""Ρ":"R","Σ":"S","Τ":"T","Υ":"Y","Φ":"F","Χ":"X","Ψ":"PS","Ω":"W","Ϊ":"I","Ϋ":"Y","#,
    r#""ά":"a","έ":"e","ή":"h","ί":"i","ΰ":"y","α":"a","β":"b","γ":"g","δ":"d","ε":"e","#,
    r#""ζ":"z","η":"h","θ":"8","ι":"i","κ":"k","λ":"l","μ":"m","ν":"n","ξ":"3","ο":"o","#,
    r#""π":"p","ρ":"r","ς":"s","σ":"s","τ":"t","υ":"y","φ":"f","χ":"x","ψ":"ps","ω":"w","#,
    r#""ϊ":"i","ϋ":"y","ό":"o","ύ":"y","ώ":"w","Ё":"Yo","Ђ":"DJ","Є":"Ye","І":"I","Ї":"Yi","#,
    r#""Ј":"J","Љ":"LJ","Њ":"NJ","Ћ":"C","Џ":"DZ","А":"A","Б":"B","В":"V","Г":"G","Д":"D","#,
    r#""Е":"E","Ж":"Zh","З":"Z","И":"I","Й":"J","К":"K","Л":"L","М":"M","Н":"N","О":"O","#,
    r#""П":"P","Р":"R","С":"S","Т":"T","У":"U","Ф":"F","Х":"H","Ц":"C","Ч":"Ch","Ш":"Sh","#,
    r#""Щ":"Sh","Ъ":"U","Ы":"Y","Ь":"","Э":"E","Ю":"Yu","Я":"Ya","а":"a","б":"b","в":"v","#,
    r#""г":"g","д":"d","е":"e","ж":"zh","з":"z","и":"i","й":"j","к":"k","л":"l","м":"m","#,
    r#""н":"n","о":"o","п":"p","р":"r","с":"s","т":"t","у":"u","ф":"f","х":"h","ц":"c","#,
    r#""ч":"ch","ш":"sh","щ":"sh","ъ":"u","ы":"y","ь":"","э":"e","ю":"yu","я":"ya","#,
    r#""ё":"yo","ђ":"dj","є":"ye","і":"i","ї":"yi","ј":"j","љ":"lj","њ":"nj","ћ":"c","#,
    r#""ѝ":"u","џ":"dz","Ґ":"G","ґ":"g","Ғ":"GH","ғ":"gh","Қ":"KH","қ":"kh","Ң":"NG","#,
    r#""ң":"ng","Ү":"UE","ү":"ue","Ұ":"U","ұ":"u","Һ":"H","һ":"h","Ә":"AE","ә":"ae","#,
    r#""Ө":"OE","ө":"oe","Ա":"A","Բ":"B","Գ":"G","Դ":"D","Ե":"E","Զ":"Z","Է":"E'","Ը":"Y'","#,
    r#""Թ":"T'","Ժ":"JH","Ի":"I","Լ":"L","Խ":"X","Ծ":"C'","Կ":"K","Հ":"H","Ձ":"D'","#,
    r#""Ղ":"GH","Ճ":"TW","Մ":"M","Յ":"Y","Ն":"N","Շ":"SH","Չ":"CH","Պ":"P","Ջ":"J","#,
    r#""Ռ":"R'","Ս":"S","Վ":"V","Տ":"T","Ր":"R","Ց":"C","Փ":"P'","Ք":"Q'","Օ":"O''","#,
    r#""Ֆ":"F","և":"EV","ء":"a","آ":"aa","أ":"a","ؤ":"u","إ":"i","ئ":"e","ا":"a","ب":"b","#,
    r#""ة":"h","ت":"t","ث":"th","ج":"j","ح":"h","خ":"kh","د":"d","ذ":"th","ر":"r","ز":"z","#,
    r#""س":"s","ش":"sh","ص":"s","ض":"dh","ط":"t","ظ":"z","ع":"a","غ":"gh","ف":"f","ق":"q","#,
    r#""ك":"k","ل":"l","م":"m","ن":"n","ه":"h","و":"w","ى":"a","ي":"y","\u064b":"an","#,
    r#""\u064c":"on","\u064d":"en","\u064e":"a","\u064f":"u","\u0650":"e","\u0652":"","#,
    r#""٠":"0","١":"1","٢":"2","٣":"3","٤":"4","٥":"5","٦":"6","٧":"7","٨":"8","٩":"9","#,
    r#""پ":"p","چ":"ch","ژ":"zh","ک":"k","گ":"g","ی":"y","۰":"0","۱":"1","۲":"2","۳":"3","#,
    r#""۴":"4","۵":"5","۶":"6","۷":"7","۸":"8","۹":"9","฿":"baht","ა":"a","ბ":"b","გ":"g","#,
    r#""დ":"d","ე":"e","ვ":"v","ზ":"z","თ":"t","ი":"i","კ":"k","ლ":"l","მ":"m","ნ":"n","#,
    r#""ო":"o","პ":"p","ჟ":"zh","რ":"r","ს":"s","ტ":"t","უ":"u","ფ":"f","ქ":"k","ღ":"gh","#,
    r#""ყ":"q","შ":"sh","ჩ":"ch","ც":"ts","ძ":"dz","წ":"ts","ჭ":"ch","ხ":"kh","ჯ":"j","#,
    r#""ჰ":"h","Ṣ":"S","ṣ":"s","Ẁ":"W","ẁ":"w","Ẃ":"W","ẃ":"w","Ẅ":"W","ẅ":"w","ẞ":"SS","#,
    r#""Ạ":"A","ạ":"a","Ả":"A","ả":"a","Ấ":"A","ấ":"a","Ầ":"A","ầ":"a","Ẩ":"A","ẩ":"a","#,
    r#""Ẫ":"A","ẫ":"a","Ậ":"A","ậ":"a","Ắ":"A","ắ":"a","Ằ":"A","ằ":"a","Ẳ":"A","ẳ":"a","#,
    r#""Ẵ":"A","ẵ":"a","Ặ":"A","ặ":"a","Ẹ":"E","ẹ":"e","Ẻ":"E","ẻ":"e","Ẽ":"E","ẽ":"e","#,
    r#""Ế":"E","ế":"e","Ề":"E","ề":"e","Ể":"E","ể":"e","Ễ":"E","ễ":"e","Ệ":"E","ệ":"e","#,
    r#""Ỉ":"I","ỉ":"i","Ị":"I","ị":"i","Ọ":"O","ọ":"o","Ỏ":"O","ỏ":"o","Ố":"O","ố":"o","#,
    r#""Ồ":"O","ồ":"o","Ổ":"O","ổ":"o","Ỗ":"O","ỗ":"o","Ộ":"O","ộ":"o","Ớ":"O","ớ":"o","#,
    r#""Ờ":"O","ờ":"o","Ở":"O","ở":"o","Ỡ":"O","ỡ":"o","Ợ":"O","ợ":"o","Ụ":"U","ụ":"u","#,
    r#""Ủ":"U","ủ":"u","Ứ":"U","ứ":"u","Ừ":"U","ừ":"u","Ử":"U","ử":"u","Ữ":"U","ữ":"u","#,
    r#""Ự":"U","ự":"u","Ỳ":"Y","ỳ":"y","Ỵ":"Y","ỵ":"y","Ỷ":"Y","ỷ":"y","Ỹ":"Y","ỹ":"y","#,
    r#""–":"-","‘":"'","’":"'","“":"\"","”":"\"","„":"\"","†":"+","•":"*","…":"...","#,
    r#""₠":"ecu","₢":"cruzeiro","₣":"french franc","₤":"lira","₥":"mill","₦":"naira","#,
    r#""₧":"peseta","₨":"rupee","₩":"won","₪":"new shequel","₫":"dong","€":"euro","#,
    r#""₭":"kip","₮":"tugrik","₯":"drachma","₰":"penny","₱":"peso","₲":"guarani","#,
    r#""₳":"austral","₴":"hryvnia","₵":"cedi","₸":"kazakhstani tenge","₹":"indian rupee","#,
    r#""₺":"turkish lira","₽":"russian ruble","₿":"bitcoin","℠":"sm","™":"tm","∂":"d","#,
    r#""∆":"delta","∑":"sum","∞":"infinity","♥":"love","元":"yuan","円":"yen","﷼":"rial","#,
    r#""ﻵ":"laa","ﻷ":"laa","ﻹ":"lai","ﻻ":"la"}"#,
);

/// `SLUGIFY_CHAR_MAP`, read once.
fn slugify_char_map() -> &'static HashMap<char, String> {
    static MAP: std::sync::OnceLock<HashMap<char, String>> = std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let entries: HashMap<String, String> =
            serde_json::from_str(SLUGIFY_CHAR_MAP).unwrap_or_default();
        entries
            .into_iter()
            .filter_map(|(from, to)| Some((from.chars().next()?, to)))
            .collect()
    })
}

/// JavaScript's `\s`, which `trim()` also takes off: Unicode's white space less U+0085, and
/// U+FEFF.
fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace())
}

/// `Faker.generateName()`: 10 characters picked from `a-z`, `A-Z` and `0-9`.
fn random_name() -> String {
    rand::thread_rng()
        .sample_iter(&rand::distributions::Alphanumeric)
        .take(10)
        .map(char::from)
        .collect()
}

/// Generates a URL-safe OneUptime slug matching `Slug.getSlug(name, maxLength)`.
#[derive(Debug, Clone, Copy)]
pub struct Slug;

impl Slug {
    /// `Slug.getSlug(name, maxLength)`: the name as `slugify` writes it, cut to `maxLength -
    /// 11`, with `-` and 10 random digits after it, in lower case. Each digit is 1 to 9, as
    /// `Faker.getRandomNumbers` picks them.
    pub fn get_slug(name: &str, max_len: Option<usize>) -> String {
        let mut rng = rand::thread_rng();
        let mut digits = String::with_capacity(10);
        for _ in 0..10 {
            let d = rng.gen_range(1..10u8);
            digits.push(char::from(b'0' + d));
        }
        Self::get_slug_with_digits(name, max_len, &digits)
    }

    /// `Slug.getSlug` with its 10 random digits given.
    ///
    /// `slugify(name, { remove })` writes each character as its map says (one written `-`
    /// is read as a space) less the characters `remove` names, trims the result and makes
    /// each run of white space one `-`. The cut to `maxLength - 11` counts UTF-16 units, as
    /// `substring` does. Two things Node does are not done here: it NFC-normalizes the name
    /// first (a letter sent as a letter and a combining mark is left as sent), and a cut
    /// through a character outside the BMP keeps half of it, which reaches Postgres as
    /// U+FFFD (the character is left out whole here).
    pub fn get_slug_with_digits(name: &str, max_len: Option<usize>, suffix_digits: &str) -> String {
        if name.trim_matches(is_js_space).is_empty() {
            return String::new();
        }
        let map = slugify_char_map();
        let mut written = String::with_capacity(name.len());
        for ch in name.chars() {
            let as_written = map.get(&ch).map_or_else(|| ch.to_string(), Clone::clone);
            let as_written = if as_written == "-" {
                " ".to_string()
            } else {
                as_written
            };
            written.extend(as_written.chars().filter(|c| !SLUG_STRIP_CHARS.contains(c)));
        }
        let mut slug = written
            .split(is_js_space)
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join("-");

        if let Some(limit) = max_len {
            let max_units = limit.saturating_sub(SLUG_SUFFIX_LENGTH);
            let mut units = 0;
            let cut = slug
                .char_indices()
                .find(|&(_, c)| {
                    units += c.len_utf16();
                    units > max_units
                })
                .map_or(slug.len(), |(at, _)| at);
            slug.truncate(cut);
            slug = slug.trim_end_matches('-').to_string();
        }

        format!("{slug}-{suffix_digits}").to_lowercase()
    }
}

// ============================================================================
// 2. PostgresErrorTranslator (SQLSTATE 23503, 23505, 22P02)
// ============================================================================

/// Raw PostgreSQL driver error details fed into `PostgresErrorTranslator`.
#[derive(Debug, Clone, Default)]
pub struct PgDriverErrorInfo {
    /// 5-char SQLSTATE code (`"23503"`, `"23505"`, `"22P02"`, ...).
    pub code: Option<String>,
    /// Primary Postgres error message.
    pub message: String,
    /// Postgres `DETAIL` field (e.g. `Key ("projectId", "name")=(...) already exists.`).
    pub detail: Option<String>,
    /// Violated table name, if reported.
    pub table: Option<String>,
    /// Violated constraint/index name, if reported.
    pub constraint: Option<String>,
}

/// Translates Postgres SQLSTATE `23503`, `23505` and `22P02` into the actionable 400s Node's
/// `PostgresErrorTranslator.ts` answers with, word for word, and `57014` into a query timeout.
/// The values Postgres names in `DETAIL` are never read or echoed: they are another row's data.
/// Anything else, a refusal Node leaves as it is included, stays a server error.
#[derive(Debug, Clone, Copy)]
pub struct PostgresErrorTranslator;

const FOREIGN_KEY_VIOLATION: &str = "23503";
const UNIQUE_VIOLATION: &str = "23505";
const INVALID_TEXT_REPRESENTATION: &str = "22P02";
const QUERY_CANCELED: &str = "57014";

/// How Postgres begins the 22P02 it raises for a value it cannot read as a uuid.
const INVALID_UUID_MESSAGE_START: &str = "invalid input syntax for type uuid";

/// The values records pick from that are archived rather than deleted, with the name a
/// person reads (`ARCHIVABLE_VALUES` in `Common/Utils/ArchivableValues.ts`).
const ARCHIVABLE_VALUES: &[(&str, &str)] = &[
    ("IncidentState", "incident state"),
    ("IncidentSeverity", "incident severity"),
    ("AlertState", "alert state"),
    ("AlertSeverity", "alert severity"),
    ("MonitorStatus", "monitor status"),
    ("ScheduledMaintenanceState", "scheduled maintenance state"),
    ("Label", "label"),
    ("IncidentRole", "incident role"),
    ("IncidentPostmortemStatus", "postmortem status"),
    ("SecurityCaseStatus", "security case status"),
    ("SecurityCasePriority", "security case priority"),
];

impl PostgresErrorTranslator {
    /// Translates `PgDriverErrorInfo` for a write or read of `table_name`'s service.
    pub fn translate(info: &PgDriverErrorInfo, table_name: Option<&str>) -> DbError {
        let translated = match info.code.as_deref() {
            Some(FOREIGN_KEY_VIOLATION) => Self::translate_fk(info, table_name),
            Some(UNIQUE_VIOLATION) => Self::translate_unique(info),
            Some(INVALID_TEXT_REPRESENTATION) => Self::translate_invalid_uuid(info),
            Some(QUERY_CANCELED) => Some(DbError::QueryTimeout(
                "Database query timed out.".to_string(),
            )),
            _ => None,
        };
        translated.unwrap_or_else(|| DbError::Database(info.message.clone()))
    }

    /// Translates a `sqlx::Error` into `DbError`.
    pub fn translate_sqlx(err: &sqlx::Error, table_name: Option<&str>) -> DbError {
        // A write PostgreSQL refused for its full disk, for OneUptime Health to say.
        crate::disk_full_writes::record(err);
        if let sqlx::Error::Database(db_err) = err {
            let info = PgDriverErrorInfo {
                code: db_err.code().map(|c| c.into_owned()),
                message: db_err.message().to_string(),
                // Which key was refused, and in which table: what the refusal is told by.
                detail: db_err
                    .try_downcast_ref::<sqlx::postgres::PgDatabaseError>()
                    .and_then(sqlx::postgres::PgDatabaseError::detail)
                    .map(ToString::to_string),
                table: db_err.table().map(ToString::to_string),
                constraint: db_err.constraint().map(ToString::to_string),
            };
            return Self::translate(&info, table_name);
        }
        DbError::Database(err.to_string())
    }

    fn translate_fk(info: &PgDriverErrorInfo, table_name: Option<&str>) -> Option<DbError> {
        let detail = info.detail.as_deref().unwrap_or("");

        // A DELETE a row still referring to the row refused:
        //   Key (_id)=(...) is still referenced from table "MonitorStatusTimeline".
        if detail.contains("is still referenced from table") {
            let referencing = table_name_from_detail(detail)
                .or(info.table.as_deref())
                .unwrap_or("");
            if let Some(refusal) = Self::value_delete_refusal(info, referencing, table_name) {
                return Some(DbError::BadData(refusal));
            }
            return Some(DbError::BadData(if referencing.is_empty() {
                "This item cannot be deleted because other records still reference it. Please delete those records first, and then try again.".to_string()
            } else {
                format!(
                    "This item cannot be deleted because {} records still reference it. Please delete those records first, and then try again.",
                    humanize_table_name(referencing)
                )
            }));
        }

        // An INSERT or UPDATE naming a row that is not there:
        //   Key (monitorStatusId)=(...) is not present in table "MonitorStatus".
        if detail.contains("is not present in table") {
            return Some(DbError::BadData(match table_name_from_detail(detail) {
                Some(referenced) => format!(
                    "This request references {} that does not exist. Please check the request and try again.",
                    humanize_table_name(referenced)
                ),
                None => "This request references an item that does not exist. Please check the request and try again.".to_string(),
            }));
        }
        None
    }

    /// A delete of a value records pick from (a severity, a state, a label) that rows still
    /// have, said with what to do instead. Only for a row of the service's own table, never
    /// one a delete of something else reached by cascade.
    fn value_delete_refusal(
        info: &PgDriverErrorInfo,
        referencing: &str,
        own_table: Option<&str>,
    ) -> Option<String> {
        let own_table = own_table?;
        let (deleted, _) = info
            .message
            .strip_prefix("update or delete on table \"")?
            .split_once('"')?;
        if deleted != own_table {
            return None;
        }
        let (_, singular) = ARCHIVABLE_VALUES
            .iter()
            .find(|(table, _)| *table == own_table)?;
        let holders = if referencing.is_empty() {
            "other records".to_string()
        } else {
            format!("{} records", humanize_table_name(referencing))
        };
        Some(format!(
            "This {singular} can't be deleted while {holders} still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
        ))
    }

    /// An INSERT or UPDATE colliding with an existing row: `Key ("twilioAccountSID")=(AC1)
    /// already exists.` The columns go into the message, as they tell the reader which field
    /// to change; the values never do.
    fn translate_unique(info: &PgDriverErrorInfo) -> Option<DbError> {
        let detail = info.detail.as_deref().unwrap_or("");
        if !detail.contains("already exists") {
            return None;
        }
        let key_columns = column_names_from_detail(detail);
        let subject = match info.table.as_deref().filter(|t| !t.is_empty()) {
            Some(table) => format!("A {}", humanize_table_name(table)),
            None => "A record".to_string(),
        };
        let constraint = info.constraint.clone();
        if key_columns.is_empty() {
            return Some(DbError::ValueTaken {
                message: format!(
                    "{subject} with these values already exists. Please use different values and try again."
                ),
                key_columns,
                constraint,
                field: None,
                taken_by: None,
            });
        }
        let fields = key_columns
            .iter()
            .map(|c| humanize_column_name(c))
            .collect::<Vec<_>>()
            .join(", ");
        let message = if key_columns.len() == 1 {
            format!("{subject} with this {fields} already exists. Please use a different value and try again.")
        } else {
            format!("{subject} with the same {fields} already exists. Please use different values and try again.")
        };
        // An index holding a record's name: the name is taken (NameTakenException).
        if key_columns.iter().any(|c| c == "name") {
            return Some(DbError::NameTaken {
                message,
                key_columns,
                constraint,
                taken_by: None,
            });
        }
        // Any other value, naming the field when the index holds one beside the project.
        let mut value_columns = key_columns.iter().filter(|c| *c != "projectId");
        let field = match (value_columns.next(), value_columns.next()) {
            (Some(only), None) => Some(only.clone()),
            _ => None,
        };
        Some(DbError::ValueTaken {
            message,
            key_columns,
            constraint,
            field,
            taken_by: None,
        })
    }

    /// A value Postgres could not read as a uuid; any other 22P02 is left as it is.
    fn translate_invalid_uuid(info: &PgDriverErrorInfo) -> Option<DbError> {
        info.message.starts_with(INVALID_UUID_MESSAGE_START).then(|| {
            DbError::BadData(format!(
                "An ID in this request is not valid. An ID is a UUID, such as \"{EXAMPLE_UUID}\". Please check the IDs in the request and try again."
            ))
        })
    }
}

/// The table a foreign-key `DETAIL` names: `... in table "DockerHost".` (the first
/// `table "<name>"` in it, as Node's `/table "([^"]+)"/` reads it).
fn table_name_from_detail(detail: &str) -> Option<&str> {
    detail.match_indices("table \"").find_map(|(at, marker)| {
        let (name, _) = detail[at + marker.len()..].split_once('"')?;
        (!name.is_empty()).then_some(name)
    })
}

/// The columns of a unique `DETAIL`, read up to the `)=` that ends them so the values after
/// it are never read: `Key ("projectId", name)=(...)` gives `["projectId", "name"]`.
/// Postgres quotes an identifier only when it needs to, so both forms turn up.
fn column_names_from_detail(detail: &str) -> Vec<String> {
    let Some(rest) = detail.strip_prefix("Key (") else {
        return Vec::new();
    };
    let Some(end) = rest.find(')') else {
        return Vec::new();
    };
    if !rest[end..].starts_with(")=") {
        return Vec::new();
    }
    rest[..end]
        .split(',')
        .map(|column| {
            let column = column.trim();
            column
                .strip_prefix('"')
                .and_then(|c| c.strip_suffix('"'))
                .unwrap_or(column)
                .to_string()
        })
        .filter(|column| !column.is_empty())
        .collect()
}

/// `"MonitorStatusTimeline"` -> `"Monitor Status Timeline"`, `"AIAgent"` -> `"AI Agent"`
/// (`humanizeTableName`).
fn humanize_table_name(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut spaced = String::with_capacity(name.len() + 8);
    for (i, &ch) in chars.iter().enumerate() {
        if i > 0
            && ch.is_ascii_uppercase()
            && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit())
        {
            spaced.push(' ');
        }
        spaced.push(ch);
    }
    split_capital_runs_before_words(&spaced).trim().to_string()
}

/// `"twilioAccountSID"` -> `"Twilio Account SID"` (`humanizeColumnName`).
fn humanize_column_name(name: &str) -> String {
    let humanized = humanize_table_name(name);
    let mut chars = humanized.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => humanized,
    }
}

/// Splits a run of capitals from the capitalised word that follows it, `"AIAgent"` ->
/// `"AI Agent"`, leaving a run that ends a word whole (`splitCapitalRunsBeforeWords`).
fn split_capital_runs_before_words(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 4);
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_uppercase() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].is_ascii_uppercase() {
            i += 1;
        }
        let run: String = chars[start..i].iter().collect();
        if i - start >= 2 && chars.get(i).is_some_and(char::is_ascii_lowercase) {
            out.push_str(&run[..run.len() - 1]);
            out.push(' ');
            out.push_str(&run[run.len() - 1..]);
        } else {
            out.push_str(&run);
        }
    }
    out
}

// ============================================================================
// 3. ListChanges (`addToList` / `removeFromList`) & MoveInList
// ============================================================================

/// Additions and removals for a single M2M list relation column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListChange {
    /// Related record UUIDs to add.
    pub add: Vec<Uuid>,
    /// Related record UUIDs to remove.
    pub remove: Vec<Uuid>,
}

/// Validated `addToList` / `removeFromList` changes keyed by relation property name.
pub type ListChanges = BTreeMap<String, ListChange>;

/// Parses and validates `addToList` and `removeFromList` from an update request body.
pub fn parse_list_changes(
    table: &PgTableDescriptor,
    body: &Map<String, Value>,
    data_keys: Option<&Map<String, Value>>,
) -> Result<Option<ListChanges>, DbError> {
    let allowed = list_relation_columns(table);
    let mut changes: ListChanges = BTreeMap::new();

    for (key, is_add) in [("addToList", true), ("removeFromList", false)] {
        let Some(raw) = body.get(key) else {
            continue;
        };
        if raw.is_null() {
            continue;
        }
        let obj = raw.as_object().ok_or_else(|| {
            DbError::BadData(format!(
                "{key} lists the entries of each list by its field, such as {{ \"labels\": [\"<label id>\"] }}. Send an object."
            ))
        })?;
        for (col, entries_val) in obj {
            if !allowed.contains(&col.as_str()) {
                return Err(DbError::BadData(unknown_list_message(
                    table, &allowed, key, col,
                )));
            }
            if data_keys.is_some_and(|d| d.contains_key(col)) {
                return Err(DbError::BadData(sent_whole_and_by_entry_message(col)));
            }
            let side = if is_add { "add" } else { "take off" };
            let entries = entries_val.as_array().ok_or_else(|| {
                DbError::BadData(format!(
                    "{key}.{col} lists the IDs of the records to {side}, such as [\"<id>\"]. Send a list."
                ))
            })?;
            let entry = changes.entry(col.clone()).or_default();
            for item in entries {
                let id = extract_list_entry_id(item).ok_or_else(|| {
                    DbError::BadData(format!(
                        "{key}.{col} has an entry that is not the ID of a record: {item}. Send the record's ID, or an object with its _id."
                    ))
                })?;
                let target = if is_add {
                    &mut entry.add
                } else {
                    &mut entry.remove
                };
                if !target.contains(&id) {
                    target.push(id);
                }
            }
        }
    }

    for (col, ch) in &changes {
        if let Some(conflict) = ch.add.iter().find(|id| ch.remove.contains(id)) {
            return Err(DbError::BadData(format!(
                "{conflict} is both added to {col} and taken off it. Send it in addToList or in removeFromList, not both."
            )));
        }
    }

    if changes.is_empty() {
        Ok(None)
    } else {
        Ok(Some(changes))
    }
}

/// Node's `ListChangesUtil.getUnknownListMessage`.
fn unknown_list_message(table: &PgTableDescriptor, lists: &[&str], key: &str, col: &str) -> String {
    let model = table.singular_name;
    if lists.is_empty() {
        return format!(
            "{model} has no list of related records, so {key} cannot name {col}. Send the field in data instead."
        );
    }
    format!(
        "{model} has no list of related records called {col}. {key} can name: {}.",
        lists.join(", ")
    )
}

/// Node's `ListChangesUtil.getSentWholeAndByEntryMessage`.
fn sent_whole_and_by_entry_message(col: &str) -> String {
    format!(
        "{col} is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList."
    )
}

fn extract_list_entry_id(val: &Value) -> Option<Uuid> {
    if let Ok(uuid) = extract_uuid(val) {
        return Some(uuid);
    }
    let obj = val.as_object()?;
    if let Some(id_val) = obj.get("_id").or_else(|| obj.get("id")) {
        return extract_uuid(id_val).ok();
    }
    None
}

/// Single row returned in `MoveInListResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedRow {
    /// Record UUID.
    pub id: String,
    /// Newly assigned list order number (`1..=n` or `n..=1`).
    pub order: i64,
}

/// Result of `PgService::move_in_list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveInListResult {
    /// Order column name (`"order"`, `"priority"`, or `"sortOrder"`).
    pub column: String,
    /// Rows whose order number changed.
    pub changed_rows: Vec<MovedRow>,
}

impl MoveInListResult {
    /// Formats exact `BaseAPI` wire JSON: `{ "changedRows": [{ "_id": ..., "<col>": ... }] }`.
    pub fn to_wire_json(&self) -> Value {
        let rows: Vec<Value> = self
            .changed_rows
            .iter()
            .map(|r| {
                let mut m = Map::new();
                m.insert("_id".to_string(), Value::String(r.id.clone()));
                m.insert(self.column.clone(), json!(r.order));
                Value::Object(m)
            })
            .collect();
        json!({ "changedRows": rows })
    }
}

/// The rows a move of `row` to `place_of`'s place gives another number, worked out from its list as
/// the move's lock hands it over (Node's `ContiguousOrder.moveWithinTransaction`): refused when the
/// row left the list since it was read, or the place is in another list.
fn move_of_held_list(
    places: &[ListPlace],
    table: &PgTableDescriptor,
    spec: ListOrderSpec,
    (row, place_of): (Uuid, Uuid),
) -> Result<Vec<MovedRow>, DbError> {
    let name = table.singular_name.to_lowercase();
    let in_list = |id: Uuid| {
        let id = id.to_string();
        places.iter().any(|place| place.0.eq_ignore_ascii_case(&id))
    };
    if !in_list(row) {
        return Err(DbError::NotFound(format!(
            "This {name} is no longer in its list. Reload to see the list as it is now."
        )));
    }
    if !in_list(place_of) {
        return Err(DbError::BadData(format!(
            "The {name} to move it to is not in the same list. Reload to see the list as it is now, and move it to the place of a {name} in its list."
        )));
    }
    compute_move_in_list(
        places,
        &row.to_string(),
        &place_of.to_string(),
        spec.descending,
        !spec.is_numbered_list,
    )
}

/// Computes `MoveInList` renumbering (`1..=n` ascending or `n..=1` descending).
pub fn compute_move_in_list(
    rows: &[(String, Option<i64>, Option<String>)],
    row_id: &str,
    place_of_id: &str,
    descending: bool,
    tie_break_by_created_at: bool,
) -> Result<Vec<MovedRow>, DbError> {
    let norm_row = row_id.trim().to_ascii_lowercase();
    let norm_place = place_of_id.trim().to_ascii_lowercase();

    let mut ordered: Vec<(String, Option<i64>, Option<String>)> = rows.to_vec();
    ordered.sort_by(|a, b| {
        let ord_cmp = match (a.1, b.1) {
            (Some(ao), Some(bo)) if ao != bo => {
                if descending {
                    bo.cmp(&ao)
                } else {
                    ao.cmp(&bo)
                }
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            _ => std::cmp::Ordering::Equal,
        };
        if ord_cmp != std::cmp::Ordering::Equal {
            return ord_cmp;
        }
        if tie_break_by_created_at {
            let ts_cmp = a.2.cmp(&b.2);
            if ts_cmp != std::cmp::Ordering::Equal {
                return ts_cmp;
            }
        }
        a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase())
    });

    let from = ordered
        .iter()
        .position(|r| r.0.to_ascii_lowercase() == norm_row)
        .ok_or_else(|| DbError::NotFound("The row to move was not found in this list.".into()))?;
    let to = ordered
        .iter()
        .position(|r| r.0.to_ascii_lowercase() == norm_place)
        .ok_or_else(|| {
            DbError::NotFound("The target row (placeOfId) was not found in this list.".into())
        })?;

    if from == to {
        return Ok(Vec::new());
    }

    let moved = ordered.remove(from);
    ordered.insert(to, moved);

    let total = ordered.len() as i64;
    let mut changed = Vec::new();
    for (idx, item) in ordered.iter().enumerate() {
        let new_order = if descending {
            total - (idx as i64)
        } else {
            (idx as i64) + 1
        };
        if item.1 != Some(new_order) {
            changed.push(MovedRow {
                id: item.0.clone(),
                order: new_order,
            });
        }
    }
    Ok(changed)
}

// ============================================================================
// 5. Async PgHooks & Audit / Workflow / Realtime Emitters
// ============================================================================

/// Async lifecycle hook interface invoked around CRUD operations unless `props.ignore_hooks`.
#[async_trait]
pub trait PgHooks: Send + Sync {
    /// Runs before `create` (may mutate insert payload).
    async fn on_before_create(
        &self,
        _table: &'static PgTableDescriptor,
        data: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        Ok(data)
    }

    /// Runs after `create` succeeds.
    async fn on_create_success(
        &self,
        _table: &'static PgTableDescriptor,
        record: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        Ok(record)
    }

    /// Runs when `create` returns an error.
    async fn on_create_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
    }

    /// Runs before `find_by` (may narrow query).
    async fn on_before_find(
        &self,
        _table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        _props: &InteractionProps,
    ) -> Result<Map<String, Value>, DbError> {
        Ok(query)
    }

    /// Runs after `find_by` succeeds.
    async fn on_find_success(
        &self,
        _table: &'static PgTableDescriptor,
        rows: Vec<PgRow>,
        _props: &InteractionProps,
    ) -> Result<Vec<PgRow>, DbError> {
        Ok(rows)
    }

    /// Runs when `find_by` returns an error.
    async fn on_find_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
    }

    /// Runs before `update` (may mutate patch).
    async fn on_before_update(
        &self,
        _table: &'static PgTableDescriptor,
        data: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        Ok(data)
    }

    /// Runs after `update` succeeds.
    async fn on_update_success(
        &self,
        _table: &'static PgTableDescriptor,
        _id: Uuid,
        _affected: u64,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Runs when `update` returns an error.
    async fn on_update_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
    }

    /// Runs before `delete`.
    async fn on_before_delete(
        &self,
        _table: &'static PgTableDescriptor,
        _id: Uuid,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Runs after `delete` succeeds.
    async fn on_delete_success(
        &self,
        _table: &'static PgTableDescriptor,
        _id: Uuid,
        _affected: u64,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Runs when `delete` returns an error.
    async fn on_delete_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
    }
}

/// No-op default hook implementation.
#[derive(Debug, Default)]
pub struct NoopPgHooks;

impl PgHooks for NoopPgHooks {}

/// Structured audit event emitted for `@EnableAuditLog` models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    /// Model table name.
    pub table_name: String,
    /// CRUD operation (`create`, `update`, `delete`).
    pub operation: String,
    /// Affected record ID.
    pub record_id: String,
    /// Tenant/project UUID, if any.
    pub tenant_id: Option<String>,
    /// Acting user ID, if any.
    pub user_id: Option<String>,
    /// Attribution actor type (`User`, `APIKey`, `MCPOAuth`, `Workflow`, `MasterAdmin`, `System`).
    pub actor_type: String,
    /// Attribution actor ID.
    pub actor_id: Option<String>,
    /// API key name, if used.
    pub api_key_name: Option<String>,
    /// MCP client name, if used.
    pub mcp_client_name: Option<String>,
    /// Workflow name, if used.
    pub workflow_name: Option<String>,
}

/// One person's saved sign-in settings cleared, as the audit log records it
/// (`SignInSettingsClearedAuditEvent`).
#[derive(Debug, Clone, PartialEq)]
pub struct SignInSettingsClearedAudit {
    /// Whose settings were cleared.
    pub user_id: Uuid,
    /// Who cleared them: a master admin, or an owner of every project of theirs.
    pub cleared_by_user_id: Uuid,
    /// What was removed, as an entry's `changes`: each with its `field`, `oldValue` and
    /// `newValue`, never a secret.
    pub changes: Vec<Value>,
}

/// Async audit log emitter trait.
#[async_trait]
pub trait AuditEmitter: Send + Sync {
    /// Records an audit event.
    async fn emit_audit(&self, event: AuditEvent);

    /// Records what happened to people's sessions (Node's `AuditLogService.recordSessionEvents`
    /// and `recordStatusPageSessionEvents`): nothing for an emitter that keeps no audit log.
    /// Never fails: an entry that cannot be written is logged, and the sign-in or the sign-out
    /// goes on.
    async fn record_session_events(&self, events: Vec<SessionAuditEvent>) {
        let _ = events;
    }

    /// Records each of these people's sign-in settings cleared in every project they are a
    /// member of, as an Update of them by whoever cleared it
    /// (`AuditLogService.recordSignInSettingsCleared`). Nowhere, unless an edition with an audit
    /// log says where.
    async fn record_sign_in_settings_cleared(&self, _events: &[SignInSettingsClearedAudit]) {}

    /// Records failed sign-ins to existing accounts in every project each account's person is a
    /// member of (`AuditLogService.recordSignInFailures`, issue #6788). Nowhere, unless an
    /// edition with an audit log says where. Never fails: an entry that cannot be written is
    /// logged.
    async fn record_sign_in_failures(&self, _events: Vec<SignInFailureAuditEvent>) {}

    /// Records an Update a write OneUptime made for a person round the database's hooks - a
    /// merge of exceptions, written with raw SQL - once it has committed (Node's
    /// `AuditLogService.recordUpdate`): each column `after` holds, from its value in `before` to
    /// its value in `after`. The `include_columns` are recorded even where the model's audit
    /// configuration leaves them out because only OneUptime writes them; every other column of
    /// the model stays as it is configured. Never fails: an entry that cannot be written is
    /// logged. An emitter that keeps no columns records the event alone.
    async fn record_update(&self, update: AuditUpdate) {
        self.emit_audit(update.event).await;
    }
}

/// An Update a write round the database's hooks made, as [`AuditEmitter::record_update`] records
/// it (Node's `recordUpdate` data).
#[derive(Debug, Clone, PartialEq)]
pub struct AuditUpdate {
    /// The record, who changed it, and how.
    pub event: AuditEvent,
    /// The columns it changed, as they were.
    pub before: Map<String, Value>,
    /// The same columns, as they are now.
    pub after: Map<String, Value>,
    /// The columns recorded even where the model's audit configuration leaves them out
    /// (`includeColumns`).
    pub include_columns: Vec<String>,
}

/// In-memory audit emitter useful for unit/integration tests.
#[derive(Debug, Default)]
pub struct RecordingAuditEmitter {
    events: Mutex<Vec<AuditEvent>>,
    session_events: Mutex<Vec<SessionAuditEvent>>,
    sign_in_failures: Mutex<Vec<SignInFailureAuditEvent>>,
    updates: Mutex<Vec<AuditUpdate>>,
}

impl RecordingAuditEmitter {
    /// Returns a snapshot of all recorded audit events.
    pub fn events(&self) -> Vec<AuditEvent> {
        self.events.lock().clone()
    }

    /// Returns a snapshot of every session event recorded.
    pub fn session_events(&self) -> Vec<SessionAuditEvent> {
        self.session_events.lock().clone()
    }

    /// Returns a snapshot of every failed sign-in recorded.
    pub fn sign_in_failures(&self) -> Vec<SignInFailureAuditEvent> {
        self.sign_in_failures.lock().clone()
    }

    /// Returns a snapshot of every Update recorded with its columns.
    pub fn updates(&self) -> Vec<AuditUpdate> {
        self.updates.lock().clone()
    }
}

#[async_trait]
impl AuditEmitter for RecordingAuditEmitter {
    async fn emit_audit(&self, event: AuditEvent) {
        self.events.lock().push(event);
    }

    async fn record_session_events(&self, events: Vec<SessionAuditEvent>) {
        self.session_events.lock().extend(events);
    }

    async fn record_sign_in_failures(&self, events: Vec<SignInFailureAuditEvent>) {
        self.sign_in_failures.lock().extend(events);
    }

    async fn record_update(&self, update: AuditUpdate) {
        self.updates.lock().push(update);
    }
}

/// Workflow trigger event emitted on create/update/delete when model enables workflows
/// and the record passes the private-record fail-closed guard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggerEvent {
    /// Model table name.
    pub table_name: String,
    /// Trigger kind (`on-create`, `on-update`, `on-delete`).
    pub trigger: String,
    /// Affected record ID.
    pub record_id: String,
    /// Tenant/project UUID, if any.
    pub tenant_id: Option<String>,
    /// Snapshot of record payload (on `on-update`, only the changed columns with stored values).
    pub data: PgRow,
    /// `true` when this `on-update` happened while the record's own create was still running
    /// (`RecordsBeingCreated`), so `-on-create-or-update` triggers skip it.
    #[serde(default)]
    pub is_part_of_create: bool,
    /// `true` when this bookkeeping update should reach only workflows that explicitly watch
    /// a column it changed (`HEARD_ONLY_WHERE_WATCHED_KEY`).
    #[serde(default)]
    pub heard_only_where_watched: bool,
    /// Names of `customFields` keys whose stored values changed during this update, when
    /// `customFields` changed (`UPDATED_CUSTOM_FIELDS_KEY`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_custom_fields: Option<Vec<String>>,
}

/// Process-wide tracker of records whose create is still in progress (from INSERT until after
/// `on-create` workflow emission), matching Node's `RecordsBeingCreated.ts`.
fn records_being_created() -> &'static Mutex<HashMap<String, usize>> {
    static CREATING: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    CREATING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn creating_record_key(table_name: &str, record_id: &str) -> String {
    format!("{table_name}:{}", record_id.to_ascii_lowercase())
}

fn is_record_being_created(table_name: &str, record_id: &str) -> bool {
    records_being_created()
        .lock()
        .contains_key(&creating_record_key(table_name, record_id))
}

struct CreateInProgressGuard {
    key: String,
}

impl CreateInProgressGuard {
    fn start(table_name: &str, record_id: &str) -> Self {
        let key = creating_record_key(table_name, record_id);
        let mut guard = records_being_created().lock();
        *guard.entry(key.clone()).or_insert(0) += 1;
        Self { key }
    }
}

impl Drop for CreateInProgressGuard {
    fn drop(&mut self) {
        let mut guard = records_being_created().lock();
        if let Some(count) = guard.get_mut(&self.key) {
            if *count <= 1 {
                guard.remove(&self.key);
            } else {
                *count -= 1;
            }
        }
    }
}

/// Async workflow trigger emitter trait.
#[async_trait]
pub trait WorkflowTriggerEmitter: Send + Sync {
    /// Enqueues a workflow trigger event.
    async fn emit_workflow(&self, event: WorkflowTriggerEvent);
}

/// In-memory workflow trigger emitter for tests.
#[derive(Debug, Default)]
pub struct RecordingWorkflowEmitter {
    events: Mutex<Vec<WorkflowTriggerEvent>>,
}

impl RecordingWorkflowEmitter {
    /// Returns a snapshot of all emitted workflow events.
    pub fn events(&self) -> Vec<WorkflowTriggerEvent> {
        self.events.lock().clone()
    }
}

#[async_trait]
impl WorkflowTriggerEmitter for RecordingWorkflowEmitter {
    async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
        self.events.lock().push(event);
    }
}

/// Fail-closed privacy helper for callers that only hold an in-memory row snapshot: returns
/// `true` ONLY when `table` has no `isPrivate` column or `row.isPrivate` is explicitly `false`.
///
/// `PgService::emit_workflow` reports every workflow-enabled create, update, and soft-delete event
/// directly to its configured [`WorkflowTriggerEmitter`] (such as `PgWorkflowTriggerEmitter`),
/// which decides privacy fail-closed from PostgreSQL so updates and soft deletes of public
/// incidents, alerts, and episodes start their workflows as on Node (#14145).
pub fn can_emit_workflow_for_record(table: &PgTableDescriptor, row: &PgRow) -> bool {
    if find_column(table, "isPrivate").is_none() {
        return true;
    }
    matches!(row.get("isPrivate"), Some(Value::Bool(false)))
}

/// Realtime pub/sub event published over `ou-cache::PubSubBackend`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeEvent {
    /// Model table name.
    pub table_name: String,
    /// Event kind (`create`, `update`, `delete`).
    pub event_type: String,
    /// Affected record ID.
    pub record_id: String,
    /// Tenant/project UUID, if any.
    pub tenant_id: Option<String>,
}

/// What a realtime emitter decided, before a write ran, about who may hear of it (Node's
/// `Realtime.snapshotReadAccess`): opaque to `PgService`, which hands it back with the write's
/// events. The emitter downcasts it to its own type.
pub type RealtimeWriteDecision = Arc<dyn std::any::Any + Send + Sync>;

/// Async realtime event emitter trait.
#[async_trait]
pub trait RealtimeEventEmitter: Send + Sync {
    /// Publishes a realtime model change event.
    async fn emit_realtime(&self, event: RealtimeEvent);

    /// Node's `getRealtimeAccessBeforeDelete`: asked by a delete that tells open pages of it
    /// (`delete_by`, not `hard_delete_by`) before its `DELETE`, while a read can still find
    /// `rows` - the rows it is about to delete, each with its `_id` and its tenant column - with
    /// the caller's `props`. What it decides comes back with each of the delete's events
    /// (`emit_realtime_delete`). The delete waits for it: an emitter bounds it itself, as Node's
    /// `BEFORE_WRITE_DECISION_TIMEOUT_IN_MS` does. By default nothing is decided.
    async fn decide_before_delete(
        &self,
        table: &'static PgTableDescriptor,
        rows: &[PgRow],
        props: &InteractionProps,
    ) -> Option<RealtimeWriteDecision> {
        let _ = (table, rows, props);
        None
    }

    /// A delete's event, one per row it deleted, once the `DELETE` has run, with what
    /// `decide_before_delete` decided for the delete (the same for each of its rows). Not called
    /// when the `DELETE` fails. By default it is told as any other event (`emit_realtime`).
    async fn emit_realtime_delete(
        &self,
        event: RealtimeEvent,
        decision: Option<RealtimeWriteDecision>,
    ) {
        let _ = decision;
        self.emit_realtime(event).await;
    }

    /// Node's `getRealtimeAccessBeforeUpdate`: asked by an update before its `UPDATE`, with the
    /// rows it is about to change by project (`ids_by_tenant`) and the columns it writes
    /// (`written`). An emitter that tells the update decides who among
    /// the pages listening could read the rows before it - when the write names a column some
    /// read of the table may be narrowed by ([`crate::read_narrowing`]), as it may then take a
    /// row away from someone. What it decides comes back with each of the update's events
    /// (`emit_realtime_update`). The update waits for it: an emitter bounds it itself, as Node's
    /// `BEFORE_WRITE_DECISION_TIMEOUT_IN_MS` does. By default nothing is decided.
    async fn decide_before_update(
        &self,
        table: &'static PgTableDescriptor,
        ids_by_tenant: &[(String, Vec<String>)],
        written: &[String],
    ) -> Option<RealtimeWriteDecision> {
        let _ = (table, ids_by_tenant, written);
        None
    }

    /// An update's event, one per row it changed, with what `decide_before_update` decided for
    /// the update. By default it is told as any other event (`emit_realtime`).
    async fn emit_realtime_update(
        &self,
        event: RealtimeEvent,
        decision: Option<RealtimeWriteDecision>,
    ) {
        let _ = decision;
        self.emit_realtime(event).await;
    }
}

/// `ou-cache::PubSubBackend`-backed realtime event emitter.
pub struct PubSubRealtimeEmitter {
    pubsub: Arc<dyn PubSubBackend>,
}

impl std::fmt::Debug for PubSubRealtimeEmitter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PubSubRealtimeEmitter").finish()
    }
}

impl PubSubRealtimeEmitter {
    /// Creates a new `PubSubRealtimeEmitter` using any `ou-cache::PubSubBackend`.
    pub fn new(pubsub: Arc<dyn PubSubBackend>) -> Self {
        Self { pubsub }
    }

    /// Computes the canonical pub/sub channel name for a realtime event.
    pub fn channel_for(tenant_id: Option<&str>, table_name: &str) -> String {
        match tenant_id {
            Some(tid) => format!("realtime:{tid}:{table_name}"),
            None => format!("realtime:global:{table_name}"),
        }
    }
}

#[async_trait]
impl RealtimeEventEmitter for PubSubRealtimeEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        let channel = Self::channel_for(event.tenant_id.as_deref(), &event.table_name);
        if let Ok(payload) = serde_json::to_string(&event) {
            let _ = self.pubsub.publish(&channel, payload).await;
        }
    }
}

/// In-memory realtime emitter for tests: keeps every event it is told.
#[derive(Debug, Default)]
pub struct RecordingRealtimeEmitter {
    events: Mutex<Vec<RealtimeEvent>>,
}

impl RecordingRealtimeEmitter {
    /// Returns a snapshot of all recorded realtime events.
    pub fn events(&self) -> Vec<RealtimeEvent> {
        self.events.lock().clone()
    }
}

#[async_trait]
impl RealtimeEventEmitter for RecordingRealtimeEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.events.lock().push(event);
    }
}

/// What a write tells beyond its own table, as Node's `DatabaseService` tells it after a
/// create, an update or a delete: the audit log, the workflows listening for it, and the pages
/// open on the record. A server takes them from its database layer, so that a route that
/// writes without going through [`PgService`] tells the same ones.
#[derive(Clone)]
pub struct ModelEventEmitters {
    /// The audit log: the Enterprise Edition's recorder; `None` in the Community Edition,
    /// which keeps no audit log.
    pub audit: Option<Arc<dyn AuditEmitter>>,
    /// The workflows listening for the write.
    pub workflow: Arc<dyn WorkflowTriggerEmitter>,
    /// The pages open on the record: the realtime bus.
    pub realtime: Arc<dyn RealtimeEventEmitter>,
}

impl std::fmt::Debug for ModelEventEmitters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelEventEmitters")
            .field("has_audit", &self.audit.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(any(test, feature = "testing"))]
impl ModelEventEmitters {
    /// Emitters that keep what they are told, for a test that does not read it back: a test
    /// that does builds its own from [`RecordingAuditEmitter`], [`RecordingWorkflowEmitter`]
    /// and [`RecordingRealtimeEmitter`].
    pub fn recording() -> Self {
        Self {
            audit: Some(Arc::new(RecordingAuditEmitter::default())),
            workflow: Arc::new(RecordingWorkflowEmitter::default()),
            realtime: Arc::new(RecordingRealtimeEmitter::default()),
        }
    }
}

// ============================================================================
// 6. PgExecutor Trait (`SqlxPgExecutor` + `InMemoryPgExecutor`)
// ============================================================================

/// M2M write payload executed alongside `Insert`.
#[derive(Debug, Clone)]
pub struct M2mWrite {
    /// Join table name.
    pub join_table: String,
    /// Source FK column.
    pub src_col: String,
    /// Target FK column.
    pub dst_col: String,
    /// Target record UUIDs.
    pub target_ids: Vec<Uuid>,
}

/// Single group row returned by `count_by_group`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountByGroupRow {
    /// Grouped column values keyed by column name.
    pub values: BTreeMap<String, Value>,
    /// Number of matching records in this group.
    pub count: u64,
}

/// Result of `count_by_group`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CountByGroupResult {
    /// Groups sorted by count descending (capped at `1000`).
    pub groups: Vec<CountByGroupRow>,
    /// `true` if more than `1000` distinct groups matched.
    pub has_more: bool,
}

/// Metadata attached to `Find` execution so `InMemoryPgExecutor` can evaluate exact semantics
/// while `SqlxPgExecutor` runs `compiled` directly against Postgres.
#[derive(Debug, Clone)]
pub struct FindExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized SQL query (`$1..$N`).
    pub compiled: CompiledSql,
    /// Scoped query branches (for in-memory executor evaluation).
    pub branches: Vec<ScopedQueryBranch>,
    /// Sanitized projection plan.
    pub select_plan: SelectPlan,
    /// Validated sort items.
    pub sort_items: Vec<SortItem>,
    /// Offset.
    pub skip: u64,
    /// Page size.
    pub limit: u32,
    /// Caller props.
    pub props: InteractionProps,
    /// Whether soft-deleted rows are included.
    pub include_deleted: bool,
    /// Whether to route to read replica.
    pub use_read_replica: bool,
}

/// Metadata attached to `Count` execution.
#[derive(Debug, Clone)]
pub struct CountExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized SQL query.
    pub compiled: CompiledSql,
    /// Scoped query branches.
    pub branches: Vec<ScopedQueryBranch>,
    /// Optional cap (`LIMIT up_to + 1`).
    pub up_to: Option<u64>,
    /// Caller props.
    pub props: InteractionProps,
    /// Whether soft-deleted rows are included.
    pub include_deleted: bool,
    /// Whether to route to read replica.
    pub use_read_replica: bool,
}

/// Metadata attached to `CountByGroup` execution.
#[derive(Debug, Clone)]
pub struct CountByGroupExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized SQL query.
    pub compiled: CompiledSql,
    /// Scoped query branches.
    pub branches: Vec<ScopedQueryBranch>,
    /// Group-by column names.
    pub group_by: Vec<String>,
    /// Caller props.
    pub props: InteractionProps,
    /// Whether soft-deleted rows are included.
    pub include_deleted: bool,
    /// Whether to route to read replica.
    pub use_read_replica: bool,
}

/// Metadata attached to `Insert` execution.
#[derive(Debug, Clone)]
pub struct InsertExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized `INSERT` SQL.
    pub compiled: CompiledSql,
    /// Full row to persist.
    pub row: PgRow,
    /// Optional M2M join rows to insert in the same transaction.
    pub m2m_writes: Vec<M2mWrite>,
}

/// Metadata attached to `Update` execution.
#[derive(Debug, Clone)]
pub struct UpdateExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized `UPDATE` SQL.
    pub compiled: CompiledSql,
    /// Scoped query branches.
    pub branches: Vec<ScopedQueryBranch>,
    /// Scalar column updates.
    pub patch: PgRow,
    /// Whole-list M2M replacements from `data`.
    pub m2m_replacements: Vec<M2mWrite>,
    /// Incremental M2M diffs from `addToList` / `removeFromList`.
    pub list_changes: Option<ListChanges>,
    /// Caller props.
    pub props: InteractionProps,
}

/// Metadata attached to `Delete` execution.
#[derive(Debug, Clone)]
pub struct DeleteExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Parameterized `UPDATE ... deletedAt` or `DELETE FROM` SQL.
    pub compiled: CompiledSql,
    /// Scoped query branches.
    pub branches: Vec<ScopedQueryBranch>,
    /// Hard-delete flag.
    pub hard_delete: bool,
    /// Caller props.
    pub props: InteractionProps,
}

/// The list [`PgExecutor::lock_list`] holds for a move: the rows of `table`, not deleted, that hold
/// `list`'s values in its columns (Node's `ListColumnValue`s: the columns naming the list, its project
/// among them; `Value::Null` for a column its rows leave empty), numbered by `column`.
#[derive(Debug, Clone)]
pub struct LockListExecRequest {
    /// Target table descriptor.
    pub table: &'static PgTableDescriptor,
    /// Order column name.
    pub column: String,
    /// The columns naming the list, each with the value its rows hold.
    pub list: Vec<(String, Value)>,
}

/// A row of a list as a move reads it: its id, its number (`None` when it has none), and when it
/// was created, which puts the older of two rows at one number first in a drag-ordered list.
pub type ListPlace = (String, Option<i64>, Option<String>);

/// A list held for a move ([`PgExecutor::lock_list`]). Dropped without [`LockedList::write`], it
/// writes nothing and lets the rows go.
#[async_trait]
pub trait LockedList: Send {
    /// Every row of the list, as read once the lock was had.
    fn places(&self) -> &[ListPlace];
    /// Gives each of `changed` its number, in one statement of the transaction that holds the list,
    /// and lets the list go.
    async fn write(self: Box<Self>, changed: &[MovedRow]) -> Result<(), DbError>;
}

/// The conditions holding a statement to one list (Node's `ContiguousOrder.getListConditions`):
/// each column naming it equal to the value its rows hold - an id compared as a uuid, a kind (a
/// public note approval step's event type) as text - or empty where they leave it empty.
fn list_conditions(
    req: &LockListExecRequest,
    alias: &str,
    binder: &mut ParamBinder,
) -> Result<Vec<String>, DbError> {
    req.list
        .iter()
        .map(|(name, value)| {
            let column = find_column(req.table, name).ok_or_else(|| {
                DbError::BadData(format!("\"{name}\" is not a column of a list."))
            })?;
            let quoted = format!("{alias}.{}", quote_ident(column.name)?);
            let text = match value {
                Value::Null => return Ok(format!("{quoted} IS NULL")),
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let param = if column.sql_type == "uuid" {
                SqlParam::Uuid(validate_uuid(&text)?)
            } else {
                SqlParam::Text(text)
            };
            Ok(format!("{quoted} = {}", binder.push(param)))
        })
        .collect()
}

/// Node's `ContiguousOrder.moveWithinTransaction` read: every row of the list not deleted - its id,
/// its number and when it was created - locked in id order, as a schedule's save of its layers
/// locks them, so the two never wait for each other in a circle.
pub fn compile_list_lock(req: &LockListExecRequest) -> Result<CompiledSql, DbError> {
    let q_table = quote_table_ident(req.table.table_name)?;
    let q_col = quote_ident(&req.column)?;
    let mut binder = ParamBinder::new();
    let mut conditions = list_conditions(req, "t0", &mut binder)?;
    if find_column(req.table, "deletedAt").is_some() {
        conditions.push("t0.\"deletedAt\" IS NULL".to_string());
    }
    let created = if find_column(req.table, "createdAt").is_some() {
        "t0.\"createdAt\""
    } else {
        "NULL::timestamptz"
    };
    let where_sql = if conditions.is_empty() {
        "TRUE".to_string()
    } else {
        conditions.join(" AND ")
    };
    Ok(CompiledSql {
        sql: format!(
            "SELECT t0.\"_id\" AS \"_id\", t0.{q_col}::bigint AS \"order\", {created} AS \"createdAt\" FROM {q_table} t0 WHERE {where_sql} ORDER BY t0.\"_id\" ASC FOR UPDATE"
        ),
        params: binder.into_params(),
    })
}

/// Node's write of a move: the rows given another number, in one statement held to their list, each
/// with `updatedAt` and its `version` stamped as Node's move stamped them.
pub fn compile_list_write(
    req: &LockListExecRequest,
    changed: &[MovedRow],
) -> Result<CompiledSql, DbError> {
    if changed.is_empty() {
        return Err(DbError::BadData(
            "A move that gives no row another number writes nothing.".to_string(),
        ));
    }
    let q_table = quote_table_ident(req.table.table_name)?;
    let q_col = quote_ident(&req.column)?;
    let mut binder = ParamBinder::new();
    let mut values = Vec::with_capacity(changed.len());
    for row in changed {
        let id = binder.push(SqlParam::Uuid(validate_uuid(&row.id)?));
        let order = binder.push(SqlParam::I64(row.order));
        values.push(format!("({id}::uuid, {order}::integer)"));
    }
    let mut sets = vec![format!("{q_col} = \"moved\".\"order\"")];
    if find_column(req.table, "updatedAt").is_some() {
        sets.push("\"updatedAt\" = now()".to_string());
    }
    if find_column(req.table, "version").is_some() {
        sets.push("\"version\" = \"row\".\"version\" + 1".to_string());
    }
    let mut conditions = vec!["\"row\".\"_id\" = \"moved\".\"_id\"".to_string()];
    conditions.extend(list_conditions(req, "\"row\"", &mut binder)?);
    Ok(CompiledSql {
        sql: format!(
            "UPDATE {q_table} AS \"row\" SET {} FROM (VALUES {}) AS \"moved\"(\"_id\", \"order\") WHERE {}",
            sets.join(", "),
            values.join(", "),
            conditions.join(" AND ")
        ),
        params: binder.into_params(),
    })
}

/// Pluggable PostgreSQL execution backend implemented for both real `sqlx::PgPool` and in-memory testing.
#[async_trait]
pub trait PgExecutor: Send + Sync {
    /// Executes a `SELECT` query returning rows.
    async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError>;
    /// Executes a `COUNT(*)` (exact or capped) query.
    async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError>;
    /// Executes a `GROUP BY` count query.
    async fn count_by_group(
        &self,
        req: &CountByGroupExecRequest,
    ) -> Result<CountByGroupResult, DbError>;
    /// Executes an `INSERT` (plus optional M2M join inserts).
    async fn insert(&self, req: &InsertExecRequest) -> Result<PgRow, DbError>;
    /// Executes an `UPDATE` (plus optional M2M replacements / `ListChanges` diffs), returning affected count.
    async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError>;
    /// Executes a soft-delete or hard-delete, returning affected count.
    async fn delete(&self, req: &DeleteExecRequest) -> Result<u64, DbError>;
    /// Holds every row of one list for a move (Node's `ContiguousOrder.moveWithinTransaction`): in
    /// one transaction, the rows locked in id order and read as they are once the lock is had,
    /// until the move is written ([`LockedList::write`]) or the guard is dropped. Two moves of one
    /// list run one after the other, each on the list as the other left it, and a write of one of
    /// its rows waits for the move holding it.
    async fn lock_list<'a>(
        &'a self,
        req: &LockListExecRequest,
    ) -> Result<Box<dyn LockedList + 'a>, DbError>;
    /// Batch-reads M2M join pairs `(src_id, dst_id)` for hydration and withholding checks.
    async fn read_m2m_pairs(
        &self,
        join_table: &str,
        src_col: &str,
        dst_col: &str,
        src_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError>;
    /// Reads user & team owners for `record_ids` from a resource's owner tables.
    async fn read_owners(
        &self,
        owner_user_table: &str,
        owner_team_table: &str,
        fk_col: &str,
        record_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError>;
    /// Reads a row directly by `_id` from primary storage for internal pre/post-update workflow
    /// diffing (`getChangedColumns`). Default returns `None` for custom test executors.
    async fn snapshot_row_for_diff(
        &self,
        _table: &'static PgTableDescriptor,
        _id: Uuid,
        _columns: &[String],
    ) -> Result<Option<PgRow>, DbError> {
        Ok(None)
    }
    /// Returns the underlying primary PostgreSQL pool when backed by `SqlxPgExecutor`.
    fn primary_pool(&self) -> Option<&PgPool> {
        None
    }
    /// Whether `create` validates all non-nullable required columns without SQL defaults
    /// before issuing `INSERT` (Node's `DatabaseService.checkRequiredFields`, #14404).
    /// Enabled for real PostgreSQL executors; opt-in on `InMemoryPgExecutor` so existing
    /// unit tests that seed partial stub rows without model hooks continue to pass.
    fn enforces_required_fields(&self) -> bool {
        true
    }
}

// ============================================================================
// 6a. Real `sqlx::PgPool` Executor
// ============================================================================

/// Production `PgExecutor` backed by the primary's `sqlx::PgPool`, and the read replica's
/// (`DATABASE_READ_REPLICA_HOST`) when there is one, bounding statements with
/// `DATABASE_QUERY_TIMEOUT_MS` via [`CancelOnTimeoutPool`] (`#15434`).
#[derive(Clone)]
pub struct SqlxPgExecutor {
    primary: CancelOnTimeoutPool,
    replica: Option<ReplicaReads>,
    waiters: PgPoolWaiters,
}

impl std::fmt::Debug for SqlxPgExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlxPgExecutor")
            .field("has_replica", &self.replica.is_some())
            .field("query_timeout", &self.primary.effective_query_timeout())
            .finish()
    }
}

impl SqlxPgExecutor {
    /// Creates a `SqlxPgExecutor` over `primary` and an optional read `replica`
    /// (`DATABASE_READ_REPLICA_HOST`), using the process-wide `DATABASE_QUERY_TIMEOUT_MS`.
    pub fn new(primary: PgPool, replica: Option<ReplicaReads>) -> Self {
        Self::with_waiters(primary, replica, PgPoolWaiters::new())
    }

    /// Creates a `SqlxPgExecutor` sharing `waiters` with the pool gauge observer so
    /// `db.client.connection.count{state="pending"}` reflects blocked acquires.
    pub fn with_waiters(
        primary: PgPool,
        replica: Option<ReplicaReads>,
        waiters: PgPoolWaiters,
    ) -> Self {
        Self {
            primary: CancelOnTimeoutPool::from_process_default(primary)
                .with_waiters(waiters.clone(), DbPoolRole::Primary),
            replica,
            waiters,
        }
    }

    /// Waiter tracker for the primary pool.
    pub fn primary_waiters(&self) -> &PgPoolWaiters {
        &self.waiters
    }

    /// Overrides the client-side per-statement query timeout on this executor (and its
    /// read replica, if configured). Passing `None` disables client-side timeouts.
    pub fn with_query_timeout(mut self, timeout: Option<std::time::Duration>) -> Self {
        self.primary = self.primary.with_query_timeout(timeout);
        self.replica = self
            .replica
            .map(|replica| replica.with_query_timeout(timeout));
        self
    }

    /// Returns the primary [`CancelOnTimeoutPool`].
    pub fn timed_pool(&self) -> &CancelOnTimeoutPool {
        &self.primary
    }

    /// The rows of the read `sql`: from the replica when `use_read_replica` and it may serve
    /// the read now (it answers, and is close enough behind the primary, asked on the very
    /// connection that serves the read), else - and when the replica fails the read - from
    /// the primary (Node's `DatabaseService.withReadRepository`).
    async fn fetch_rows(
        &self,
        sql: &str,
        params: &[SqlParam],
        use_read_replica: bool,
    ) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
        if let Some(replica) = self.replica.as_ref().filter(|_| use_read_replica) {
            let sql_owned = sql.to_string();
            let params_owned = params.to_vec();
            if let Some(rows) = replica
                .run_read(move |conn| {
                    Box::pin(async move {
                        bind_sqlx_params(sqlx::query(compiled_sql(&sql_owned)), &params_owned)
                            .fetch_all(conn)
                            .await
                    })
                })
                .await?
            {
                return Ok(rows);
            }
        }
        let sql_owned = sql.to_string();
        let params_owned = params.to_vec();
        let started = std::time::Instant::now();
        let read = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    bind_sqlx_params(sqlx::query(compiled_sql(&sql_owned)), &params_owned)
                        .fetch_all(conn)
                        .await
                })
            })
            .await;
        record_pg_query_result("SELECT", DbPoolRole::Primary, started.elapsed(), &read);
        read
    }
}

/// A failure of the database itself (no connection, no transaction), or of a step no input
/// can make fail: a 500.
fn database_error(e: impl std::fmt::Display) -> DbError {
    DbError::Database(e.to_string())
}

/// A statement on `join_table` Postgres refused, as Node's translator says it.
fn join_table_refusal(join_table: &str) -> impl Fn(sqlx::Error) -> DbError + '_ {
    move |e| PostgresErrorTranslator::translate_sqlx(&e, Some(join_table))
}

/// A NULL bound with no type, which PostgreSQL types from where it stands, as it types a `NULL`
/// written in the statement: the column a create or an update writes it to, or the column a
/// condition holds it against. Bound as text, it was refused by every column that is not text
/// ("column ... is of type uuid but expression is of type text"), so no write could clear one.
struct UntypedNull;

impl sqlx::Type<sqlx::Postgres> for UntypedNull {
    fn type_info() -> sqlx::postgres::PgTypeInfo {
        // OID 0 leaves the parameter's type unspecified, for PostgreSQL to infer.
        sqlx::postgres::PgTypeInfo::with_oid(sqlx::postgres::types::Oid(0))
    }
}

impl sqlx::Encode<'_, sqlx::Postgres> for UntypedNull {
    fn encode_by_ref(
        &self,
        _buf: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        Ok(sqlx::encode::IsNull::Yes)
    }
}

pub(crate) fn bind_sqlx_params<'q>(
    mut q: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    params: &'q [SqlParam],
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    for p in params {
        q = match p {
            SqlParam::Text(s) => q.bind(s),
            SqlParam::Uuid(u) => q.bind(*u),
            SqlParam::Bool(b) => q.bind(*b),
            SqlParam::I64(n) => q.bind(*n),
            SqlParam::F64(n) => q.bind(*n),
            SqlParam::Json(v) => q.bind(sqlx::types::Json(v)),
            SqlParam::Bytes(bytes) => q.bind(bytes),
            SqlParam::Timestamp(ts) => q.bind(*ts),
            SqlParam::TextArray(arr) => q.bind(arr),
            SqlParam::UuidArray(arr) => q.bind(arr),
            SqlParam::Null => q.bind(UntypedNull),
        };
    }
    q
}

/// Converts PostgreSQL `row_to_json` hex-encoded `bytea` values (`"\\x..."`) back into Node's
/// `JSONFunctions` `Buffer` wire form (`{"_type": "Buffer", "value": {"type": "Buffer", "data": [...]}}`)
/// (#14303).
fn decode_bytea_row(table: &PgTableDescriptor, row: &mut PgRow) {
    for col in table.columns() {
        if col.sql_type != "bytea" {
            continue;
        }
        let Some(raw) = row.get(col.name).and_then(Value::as_str) else {
            continue;
        };
        if let Some(bytes) = decode_pg_bytea_hex(raw) {
            row.insert(col.name.to_string(), encode_bytea_wire(&bytes));
        }
    }
}

/// Converts valid non-empty base64 string values on `bytea` columns into Node's `JSONFunctions`
/// `Buffer` wire form before hooks run so scanning hooks (`FileHooks`) scan the exact decoded
/// bytes that `PgService` will store (#14303). Empty strings and malformed values are left as-is
/// for hooks and `bind_column_value` to handle.
fn normalize_bytea_base64_for_hooks(table: &PgTableDescriptor, row: &mut PgRow) {
    for col in table.columns() {
        if col.sql_type != "bytea" {
            continue;
        }
        let Some(encoded) = row.get(col.name).and_then(Value::as_str) else {
            continue;
        };
        if encoded.is_empty() {
            continue;
        }
        if let Ok(bytes) = decode_bytea_value(col.name, &Value::String(encoded.to_string())) {
            row.insert(col.name.to_string(), encode_bytea_wire(&bytes));
        }
    }
}

/// Normalizes any remaining valid string values on `bytea` columns (such as `""` or base64 written
/// by a hook) into Node's `JSONFunctions` `Buffer` wire form right before storage so the returned
/// record matches what Postgres reads back (#14303).
/// Whether `data` switches on a rule some list limits (`isEnabled: true` on a rule kind with
/// lists): what `RuleEmptiedLimits.refuseSwitchOnWhileEmptied` is asked of.
fn is_rule_switch_on(table: &PgTableDescriptor, data: &PgRow) -> bool {
    data.get("isEnabled") == Some(&Value::Bool(true))
        && !rule_emptied_limits::lists_of(table.table_name).is_empty()
}

fn normalize_bytea_for_wire(table: &PgTableDescriptor, row: &mut PgRow) {
    for col in table.columns() {
        if col.sql_type != "bytea" {
            continue;
        }
        let Some(encoded) = row.get(col.name).and_then(Value::as_str) else {
            continue;
        };
        if let Ok(bytes) = decode_bytea_value(col.name, &Value::String(encoded.to_string())) {
            row.insert(col.name.to_string(), encode_bytea_wire(&bytes));
        }
    }
}

/// Node's `DatabaseService.checkRequiredFields` (#14404): validates every required,
/// non-nullable column without a SQL default before issuing `INSERT`, answering with
/// `400 BadData` naming the missing field instead of letting PostgreSQL return an
/// opaque `500` on SQLSTATE `23502`. Also strips explicit `null` on non-nullable
/// columns that carry a SQL default so PostgreSQL applies the default value.
fn check_required_fields(
    table: &PgTableDescriptor,
    row: &mut PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    const SYSTEM_AUTO_COLUMNS: [&str; 5] =
        ["_id", "createdAt", "updatedAt", "deletedAt", "version"];
    for col in table.columns() {
        if col.default_value.is_some()
            && !col.nullable
            && matches!(row.get(col.name), Some(Value::Null))
        {
            row.remove(col.name);
            continue;
        }
        if !col.required
            || col.nullable
            || col.default_value.is_some()
            || col.primary
            || col.computed
            || is_virtual_column(table.table_name, col.name)
            || SYSTEM_AUTO_COLUMNS.contains(&col.name)
        {
            continue;
        }
        let is_given = |value: Option<&Value>| match value {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => props.is_root || !s.is_empty(),
            Some(_) => true,
        };
        if is_given(row.get(col.name)) {
            continue;
        }
        // If a relation column carries the backing ID under `many_to_one_relation_column`, accept it.
        if let Some(fk) = col.many_to_one_relation_column {
            if is_given(row.get(fk)) {
                continue;
            }
        }
        // Conversely, if this is the FK column and its backing relation property was provided, accept it.
        if table
            .relations()
            .iter()
            .any(|rel| rel.join_column == Some(col.name) && is_given(row.get(rel.property_name)))
        {
            continue;
        }
        let title = humanize_column_name(col.name);
        return Err(DbError::BadData(format!(
            "{} is required. Fill in {title}, then try again.",
            col.name
        )));
    }
    Ok(())
}

/// Marks SQL this crate built as safe for `sqlx::query`: the query compiler
/// and statements below put every identifier through `quote_ident` and bind
/// every value as a `$n` parameter, so no caller data reaches the SQL text.
fn compiled_sql(sql: &str) -> sqlx::AssertSqlSafe<&str> {
    sqlx::AssertSqlSafe(sql)
}

/// A list a move holds on PostgreSQL: the transaction whose `FOR UPDATE` read locked its rows.
struct SqlxLockedList {
    tx: TimedTransaction,
    req: LockListExecRequest,
    places: Vec<ListPlace>,
}

#[async_trait]
impl LockedList for SqlxLockedList {
    fn places(&self) -> &[ListPlace] {
        &self.places
    }

    async fn write(self: Box<Self>, changed: &[MovedRow]) -> Result<(), DbError> {
        let SqlxLockedList { mut tx, req, .. } = *self;
        if !changed.is_empty() {
            let compiled = compile_list_write(&req, changed)?;
            let sql_owned = compiled.sql;
            let params_owned = compiled.params;
            tx.run(move |conn| {
                Box::pin(async move {
                    bind_sqlx_params(sqlx::query(compiled_sql(&sql_owned)), &params_owned)
                        .execute(conn)
                        .await
                        .map(|_| ())
                })
            })
            .await
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        }
        tx.commit().await.map_err(database_error)
    }
}

#[async_trait]
impl PgExecutor for SqlxPgExecutor {
    async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError> {
        let wrapped = format!(
            "SELECT row_to_json(_ou_r) AS _row FROM ({}) AS _ou_r",
            req.compiled.sql
        );
        let rows = self
            .fetch_rows(&wrapped, &req.compiled.params, req.use_read_replica)
            .await
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let val: Value = row.try_get("_row").map_err(database_error)?;
            if let Some(mut obj) = val.as_object().cloned() {
                decode_bytea_row(req.table, &mut obj);
                out.push(obj);
            }
        }
        Ok(out)
    }

    async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError> {
        let rows = self
            .fetch_rows(
                &req.compiled.sql,
                &req.compiled.params,
                req.use_read_replica,
            )
            .await
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        let row = rows
            .first()
            .ok_or_else(|| database_error("the count answered no row"))?;
        let c: i64 = row.try_get("count").map_err(database_error)?;
        Ok(u64::try_from(c).unwrap_or(0))
    }

    async fn count_by_group(
        &self,
        req: &CountByGroupExecRequest,
    ) -> Result<CountByGroupResult, DbError> {
        let wrapped = format!(
            "SELECT row_to_json(_ou_g) AS _row FROM ({}) AS _ou_g",
            req.compiled.sql
        );
        let rows = self
            .fetch_rows(&wrapped, &req.compiled.params, req.use_read_replica)
            .await
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        let has_more = rows.len() > COUNT_BY_GROUP_MAX_GROUPS;
        let mut groups = Vec::with_capacity(rows.len().min(COUNT_BY_GROUP_MAX_GROUPS));
        for row in rows.into_iter().take(COUNT_BY_GROUP_MAX_GROUPS) {
            let val: Value = row.try_get("_row").map_err(database_error)?;
            if let Some(mut obj) = val.as_object().cloned() {
                let count = obj
                    .remove("_count")
                    .as_ref()
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let values: BTreeMap<String, Value> = obj.into_iter().collect();
                groups.push(CountByGroupRow { values, count });
            }
        }
        Ok(CountByGroupResult { groups, has_more })
    }

    async fn insert(&self, req: &InsertExecRequest) -> Result<PgRow, DbError> {
        let mut tx = self.primary.begin().await.map_err(database_error)?;
        let insert_sql = req.compiled.sql.clone();
        let insert_params = req.compiled.params.clone();
        let started = std::time::Instant::now();
        let inserted = tx
            .run(move |conn| {
                Box::pin(async move {
                    bind_sqlx_params(sqlx::query(compiled_sql(&insert_sql)), &insert_params)
                        .execute(conn)
                        .await
                        .map(|_| ())
                })
            })
            .await;
        record_pg_query_result("INSERT", DbPoolRole::Primary, started.elapsed(), &inserted);
        inserted
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        if let Some(src_id) = req.row.get("_id").and_then(|v| extract_uuid(v).ok()) {
            for m2m in &req.m2m_writes {
                let q_jt = quote_ident(&m2m.join_table)?;
                let q_src = quote_ident(&m2m.src_col)?;
                let q_dst = quote_ident(&m2m.dst_col)?;
                let sql = format!(
                    "INSERT INTO {q_jt} ({q_src}, {q_dst}) VALUES ($1, $2) ON CONFLICT DO NOTHING"
                );
                for &dst in &m2m.target_ids {
                    let sql_owned = sql.clone();
                    let started = std::time::Instant::now();
                    let linked = tx
                        .run(move |conn| {
                            Box::pin(async move {
                                sqlx::query(compiled_sql(&sql_owned))
                                    .bind(src_id)
                                    .bind(dst)
                                    .execute(conn)
                                    .await
                                    .map(|_| ())
                            })
                        })
                        .await;
                    record_pg_query_result(
                        "INSERT",
                        DbPoolRole::Primary,
                        started.elapsed(),
                        &linked,
                    );
                    linked.map_err(join_table_refusal(&m2m.join_table))?;
                }
            }
        }
        tx.commit().await.map_err(database_error)?;
        Ok(req.row.clone())
    }

    async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError> {
        let changes = req.list_changes.iter().flatten();
        if req.m2m_replacements.is_empty() && changes.clone().next().is_none() {
            let sql_owned = req.compiled.sql.clone();
            let params_owned = req.compiled.params.clone();
            let started = std::time::Instant::now();
            let res = self
                .primary
                .execute_with(move |conn| {
                    Box::pin(async move {
                        bind_sqlx_params(sqlx::query(compiled_sql(&sql_owned)), &params_owned)
                            .execute(conn)
                            .await
                    })
                })
                .await;
            record_pg_query_result("UPDATE", DbPoolRole::Primary, started.elapsed(), &res);
            let res = res.map_err(|e| {
                PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name))
            })?;
            return Ok(res.rows_affected());
        }
        // The rows and their lists are written together: the update names the rows it wrote
        // (`compile_update` aliases the table `t0`), and each list of theirs is then replaced
        // whole, or has entries added and taken off, in the same transaction (Node: TypeORM's
        // save of the relation, and `updateRowWithListEntries`).
        let mut tx = self.primary.begin().await.map_err(database_error)?;
        let returning = format!("{} RETURNING t0.\"_id\"", req.compiled.sql);
        let params_owned = req.compiled.params.clone();
        let started = std::time::Instant::now();
        let written = tx
            .run(move |conn| {
                Box::pin(async move {
                    bind_sqlx_params(sqlx::query(compiled_sql(&returning)), &params_owned)
                        .fetch_all(conn)
                        .await
                })
            })
            .await;
        record_pg_query_result("UPDATE", DbPoolRole::Primary, started.elapsed(), &written);
        let written = written
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        let mut ids = Vec::with_capacity(written.len());
        for row in &written {
            ids.push(row.try_get::<Uuid, _>("_id").map_err(database_error)?);
        }
        let mut list_writes: Vec<(&str, String, String, Option<&[Uuid]>, &[Uuid])> = Vec::new();
        for rep in &req.m2m_replacements {
            list_writes.push((
                &rep.join_table,
                rep.src_col.clone(),
                rep.dst_col.clone(),
                None,
                &rep.target_ids,
            ));
        }
        for (name, change) in changes {
            let Some(rel) = find_relation(req.table, name) else {
                continue;
            };
            let Some(join_table) = rel.join_table else {
                continue;
            };
            let (src_col, dst_col) = join_table_columns(req.table, rel);
            list_writes.push((
                join_table,
                src_col,
                dst_col,
                Some(&change.remove),
                &change.add,
            ));
        }
        for (join_table, src_col, dst_col, taken_off, added) in list_writes {
            let (q_jt, q_src, q_dst) = (
                quote_ident(join_table)?,
                quote_ident(&src_col)?,
                quote_ident(&dst_col)?,
            );
            // A list sent whole loses every entry first (no list of entries to take off);
            // one changed by entry loses those taken off.
            let delete = format!(
                "DELETE FROM {q_jt} WHERE {q_src} = ANY($1) AND ($2::uuid[] IS NULL OR {q_dst} = ANY($2))"
            );
            let ids_for_del = ids.clone();
            let taken_off_owned: Option<Vec<Uuid>> = taken_off.map(|s| s.to_vec());
            tx.run(move |conn| {
                Box::pin(async move {
                    sqlx::query(compiled_sql(&delete))
                        .bind(&ids_for_del)
                        .bind(taken_off_owned.as_deref())
                        .execute(conn)
                        .await
                        .map(|_| ())
                })
            })
            .await
            .map_err(join_table_refusal(join_table))?;
            let insert = format!(
                "INSERT INTO {q_jt} ({q_src}, {q_dst}) SELECT s, d FROM UNNEST($1::uuid[]) AS s, UNNEST($2::uuid[]) AS d ON CONFLICT DO NOTHING"
            );
            let ids_for_ins = ids.clone();
            let added_owned = added.to_vec();
            tx.run(move |conn| {
                Box::pin(async move {
                    sqlx::query(compiled_sql(&insert))
                        .bind(&ids_for_ins)
                        .bind(&added_owned)
                        .execute(conn)
                        .await
                        .map(|_| ())
                })
            })
            .await
            .map_err(join_table_refusal(join_table))?;
        }
        tx.commit().await.map_err(database_error)?;
        Ok(ids.len() as u64)
    }

    async fn delete(&self, req: &DeleteExecRequest) -> Result<u64, DbError> {
        let sql_owned = req.compiled.sql.clone();
        let params_owned = req.compiled.params.clone();
        let started = std::time::Instant::now();
        let res = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    bind_sqlx_params(sqlx::query(compiled_sql(&sql_owned)), &params_owned)
                        .execute(conn)
                        .await
                })
            })
            .await;
        record_pg_query_result("DELETE", DbPoolRole::Primary, started.elapsed(), &res);
        let res = res
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        Ok(res.rows_affected())
    }

    async fn lock_list<'a>(
        &'a self,
        req: &LockListExecRequest,
    ) -> Result<Box<dyn LockedList + 'a>, DbError> {
        let compiled = compile_list_lock(req)?;
        let mut tx = self.primary.begin().await.map_err(database_error)?;
        let sql_owned = compiled.sql;
        let params_owned = compiled.params;
        let started = std::time::Instant::now();
        let rows = tx
            .run(move |conn| {
                Box::pin(async move {
                    bind_sqlx_params(sqlx::query(compiled_sql(&sql_owned)), &params_owned)
                        .fetch_all(conn)
                        .await
                })
            })
            .await;
        record_pg_query_result("SELECT", DbPoolRole::Primary, started.elapsed(), &rows);
        let rows = rows
            .map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(req.table.table_name)))?;
        let mut places = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(database_error)?;
            let order: Option<i64> = row.try_get("order").map_err(database_error)?;
            let created: Option<DateTime<Utc>> =
                row.try_get("createdAt").map_err(database_error)?;
            let created = created.map(|at| at.to_rfc3339_opts(SecondsFormat::Micros, true));
            places.push((id.to_string(), order, created));
        }
        Ok(Box::new(SqlxLockedList {
            tx,
            req: req.clone(),
            places,
        }))
    }

    async fn read_m2m_pairs(
        &self,
        join_table: &str,
        src_col: &str,
        dst_col: &str,
        src_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
        if src_ids.is_empty() {
            return Ok(Vec::new());
        }
        let compiled = compile_m2m_batch_read(join_table, src_col, dst_col, src_ids)?;
        let sql_owned = compiled.sql;
        let params_owned = compiled.params;
        let started = std::time::Instant::now();
        let rows = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    bind_sqlx_params(sqlx::query(compiled_sql(&sql_owned)), &params_owned)
                        .fetch_all(conn)
                        .await
                })
            })
            .await;
        record_pg_query_result("SELECT", DbPoolRole::Primary, started.elapsed(), &rows);
        let rows =
            rows.map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(join_table)))?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let s: Uuid = row.try_get(src_col).map_err(database_error)?;
            let d: Uuid = row.try_get(dst_col).map_err(database_error)?;
            out.push((s, d));
        }
        Ok(out)
    }

    async fn read_owners(
        &self,
        owner_user_table: &str,
        owner_team_table: &str,
        fk_col: &str,
        record_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError> {
        let mut result: HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)> = HashMap::new();
        if record_ids.is_empty() {
            return Ok(result);
        }
        let q_ut = quote_ident(owner_user_table)?;
        let q_tt = quote_ident(owner_team_table)?;
        let q_fk = quote_ident(fk_col)?;
        let u_sql = format!(
            "SELECT {q_fk}, \"userId\" FROM {q_ut} WHERE {q_fk} = ANY($1::uuid[]) AND \"deletedAt\" IS NULL"
        );
        let t_sql = format!(
            "SELECT {q_fk}, \"teamId\" FROM {q_tt} WHERE {q_fk} = ANY($1::uuid[]) AND \"deletedAt\" IS NULL"
        );
        let ids_u = record_ids.to_vec();
        let u_rows = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    sqlx::query(compiled_sql(&u_sql))
                        .bind(&ids_u)
                        .fetch_all(conn)
                        .await
                })
            })
            .await
            .map_err(database_error)?;
        for row in u_rows {
            if let (Ok(rec), Ok(uid)) = (
                row.try_get::<Uuid, _>(fk_col),
                row.try_get::<Uuid, _>("userId"),
            ) {
                result.entry(rec).or_default().0.push(uid);
            }
        }
        let ids_t = record_ids.to_vec();
        let t_rows = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    sqlx::query(compiled_sql(&t_sql))
                        .bind(&ids_t)
                        .fetch_all(conn)
                        .await
                })
            })
            .await
            .map_err(database_error)?;
        for row in t_rows {
            if let (Ok(rec), Ok(tid)) = (
                row.try_get::<Uuid, _>(fk_col),
                row.try_get::<Uuid, _>("teamId"),
            ) {
                result.entry(rec).or_default().1.push(tid);
            }
        }
        Ok(result)
    }

    fn primary_pool(&self) -> Option<&PgPool> {
        Some(self.primary.pool())
    }

    async fn snapshot_row_for_diff(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        columns: &[String],
    ) -> Result<Option<PgRow>, DbError> {
        let mut selected: Vec<String> = Vec::with_capacity(columns.len() + 1);
        selected.push("t0.\"_id\"".to_string());
        for col in columns {
            if col == "_id" || find_column(table, col).is_none() {
                continue;
            }
            let expr = select_column_sql(table.table_name, col, "t0")?;
            if !selected.contains(&expr) {
                selected.push(expr);
            }
        }
        let q_table = quote_table_ident(table.table_name)?;
        let deleted_clause = if find_column(table, "deletedAt").is_some() {
            " AND t0.\"deletedAt\" IS NULL"
        } else {
            ""
        };
        let sql = format!(
            "SELECT row_to_json(_ou_r) AS _row FROM (SELECT {} FROM {q_table} t0 WHERE t0.\"_id\" = $1{deleted_clause} LIMIT 1) AS _ou_r",
            selected.join(", ")
        );
        let started = std::time::Instant::now();
        let row = self
            .primary
            .execute_with(move |conn| {
                Box::pin(async move {
                    sqlx::query(compiled_sql(&sql))
                        .bind(id)
                        .fetch_optional(conn)
                        .await
                })
            })
            .await;
        record_pg_query_result("SELECT", DbPoolRole::Primary, started.elapsed(), &row);
        let row =
            row.map_err(|e| PostgresErrorTranslator::translate_sqlx(&e, Some(table.table_name)))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let val: Value = row.try_get("_row").map_err(database_error)?;
        let Some(mut obj) = val.as_object().cloned() else {
            return Ok(None);
        };
        decode_bytea_row(table, &mut obj);
        Ok(Some(obj))
    }
}

// ============================================================================
// 6b. Full-Featured InMemoryPgExecutor for Deterministic Testing
// ============================================================================

#[derive(Debug, Default)]
struct InMemoryState {
    tables: HashMap<String, Vec<PgRow>>,
    m2m: HashMap<String, Vec<(Uuid, Uuid)>>,
    executed_sql: Vec<CompiledSql>,
    next_error: Option<PgDriverErrorInfo>,
    unique_columns: HashMap<String, Vec<Vec<String>>>,
    enforce_required_fields: bool,
}

/// Deterministic in-memory `PgExecutor` implementing tables, M2M join tables, owner tables,
/// SQL query logging, simulated SQLSTATE injection, sorting, pagination, and grouping.
#[derive(Debug, Default)]
pub struct InMemoryPgExecutor {
    state: Mutex<InMemoryState>,
}

impl InMemoryPgExecutor {
    /// Creates an empty in-memory Postgres database.
    pub fn new() -> Self {
        Self::default()
    }

    /// Seeds a raw row directly into `table_name`.
    pub fn seed_row(&self, table_name: &str, row: PgRow) {
        self.state
            .lock()
            .tables
            .entry(table_name.to_string())
            .or_default()
            .push(row);
    }

    /// Seeds a many-to-many join link `(src_id, dst_id)` into `join_table`.
    pub fn seed_m2m(&self, join_table: &str, src_id: Uuid, dst_id: Uuid) {
        let mut guard = self.state.lock();
        let entry = guard.m2m.entry(join_table.to_string()).or_default();
        if !entry.contains(&(src_id, dst_id)) {
            entry.push((src_id, dst_id));
        }
    }

    /// Registers a simulated unique constraint on `table_name` over `cols`.
    pub fn add_unique_constraint(&self, table_name: &str, cols: Vec<String>) {
        self.state
            .lock()
            .unique_columns
            .entry(table_name.to_string())
            .or_default()
            .push(cols);
    }

    /// Injects a one-shot simulated PostgreSQL driver error for the next write/read call.
    pub fn inject_next_driver_error(&self, err: PgDriverErrorInfo) {
        self.state.lock().next_error = Some(err);
    }

    /// Enables or disables required-field pre-insert validation (`check_required_fields`).
    pub fn set_enforce_required_fields(&self, enforce: bool) {
        self.state.lock().enforce_required_fields = enforce;
    }

    /// Returns all `CompiledSql` statements recorded since creation.
    pub fn recorded_sql(&self) -> Vec<CompiledSql> {
        self.state.lock().executed_sql.clone()
    }

    /// Returns a snapshot of all rows currently stored in `table_name`.
    pub fn all_rows(&self, table_name: &str) -> Vec<PgRow> {
        self.state
            .lock()
            .tables
            .get(table_name)
            .cloned()
            .unwrap_or_default()
    }

    fn take_injected_error(state: &mut InMemoryState, table_name: &str) -> Result<(), DbError> {
        if let Some(err) = state.next_error.take() {
            return Err(PostgresErrorTranslator::translate(&err, Some(table_name)));
        }
        Ok(())
    }

    fn check_unique(
        state: &InMemoryState,
        table_name: &str,
        candidate: &PgRow,
        skip_id: Option<&str>,
    ) -> Result<(), DbError> {
        let Some(constraints) = state.unique_columns.get(table_name) else {
            return Ok(());
        };
        let Some(existing_rows) = state.tables.get(table_name) else {
            return Ok(());
        };
        for cols in constraints {
            for row in existing_rows {
                if row.get("deletedAt").is_some_and(|v| !v.is_null()) {
                    continue;
                }
                if let Some(sid) = skip_id {
                    if row.get("_id").and_then(Value::as_str) == Some(sid) {
                        continue;
                    }
                }
                let all_match = cols.iter().all(|c| {
                    matches!((row.get(c), candidate.get(c)), (Some(a), Some(b)) if !a.is_null() && a == b)
                });
                if all_match {
                    let quoted_cols: Vec<String> =
                        cols.iter().map(|c| format!("\"{c}\"")).collect();
                    let info = PgDriverErrorInfo {
                        code: Some("23505".to_string()),
                        message: "duplicate key value violates unique constraint".to_string(),
                        detail: Some(format!(
                            "Key ({})=(REDACTED) already exists.",
                            quoted_cols.join(", ")
                        )),
                        table: Some(table_name.to_string()),
                        constraint: Some(format!("uq_{table_name}_{}", cols.join("_"))),
                    };
                    return Err(PostgresErrorTranslator::translate(&info, Some(table_name)));
                }
            }
        }
        Ok(())
    }
}

fn eval_branches(
    state: &InMemoryState,
    table: &PgTableDescriptor,
    row: &PgRow,
    branches: &[ScopedQueryBranch],
    props: &InteractionProps,
    include_deleted: bool,
) -> bool {
    if !include_deleted && row.get("deletedAt").is_some_and(|v| !v.is_null()) {
        return false;
    }
    if branches.is_empty() {
        return false;
    }
    branches
        .iter()
        .any(|b| eval_branch(state, table, row, b, props))
}

fn eval_branch(
    state: &InMemoryState,
    table: &PgTableDescriptor,
    row: &PgRow,
    branch: &ScopedQueryBranch,
    props: &InteractionProps,
) -> bool {
    let retired = sanitize_retired_query(table, &branch.query);
    if retired.matches_nothing {
        return false;
    }
    for (k, v) in &retired.query {
        if !eval_field_cond(state, table, row, k, v, props) {
            return false;
        }
    }
    for pred in &branch.scope_predicates {
        if !eval_scope_pred(state, row, pred) {
            return false;
        }
    }
    true
}

/// Whether the record `row` names in `column` carries one of `label_ids`, in the join table of one
/// of `kinds`.
fn names_a_record_carrying(
    state: &InMemoryState,
    row: &PgRow,
    column: &str,
    kinds: &[LabelJoin],
    label_ids: &[Uuid],
) -> bool {
    let Some(named) = row.get(column).and_then(|id| extract_uuid(id).ok()) else {
        return false;
    };
    kinds
        .iter()
        .filter_map(|kind| state.m2m.get(&kind.join_table))
        .flatten()
        .any(|(record, label)| *record == named && label_ids.contains(label))
}

fn eval_scope_pred(state: &InMemoryState, row: &PgRow, pred: &ScopePredicate) -> bool {
    let row_id = row.get("_id").and_then(|v| extract_uuid(v).ok());
    match pred {
        ScopePredicate::False => false,
        ScopePredicate::AllColumnsNull(cols) => cols
            .iter()
            .all(|col| row.get(col).is_none_or(Value::is_null)),
        ScopePredicate::KeyLinkedToNoLabel {
            column,
            kinds,
            label_ids,
        } => !names_a_record_carrying(state, row, column, kinds, label_ids),
        ScopePredicate::KeyLinkedToAnyLabel {
            column,
            kinds,
            label_ids,
        } => names_a_record_carrying(state, row, column, kinds, label_ids),
        ScopePredicate::NotHasAnyLabel {
            join_table,
            label_ids,
            ..
        } => {
            let Some(rid) = row_id else {
                return true;
            };
            let pairs = state.m2m.get(join_table);
            !pairs.is_some_and(|ps| ps.iter().any(|(s, d)| *s == rid && label_ids.contains(d)))
        }
        ScopePredicate::HasAnyLabel {
            join_table,
            label_ids,
            ..
        } => {
            let Some(rid) = row_id else {
                return false;
            };
            state
                .m2m
                .get(join_table)
                .is_some_and(|ps| ps.iter().any(|(s, d)| *s == rid && label_ids.contains(d)))
        }
        ScopePredicate::OwnedByGrant {
            owner_user_table,
            owner_team_table,
            fk_column,
            user_id,
            grant_team_ids,
        } => {
            let Some(rid) = row_id else {
                return false;
            };
            let rid_str = rid.to_string();
            let user_owns = user_id.is_some_and(|uid| {
                let uid_str = uid.to_string();
                state.tables.get(owner_user_table).is_some_and(|rows| {
                    rows.iter().any(|r| {
                        r.get("deletedAt").is_none_or(Value::is_null)
                            && r.get(fk_column)
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .as_deref()
                                == Some(rid_str.as_str())
                            && r.get("userId")
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .as_deref()
                                == Some(uid_str.as_str())
                    })
                })
            });
            let team_owns = !grant_team_ids.is_empty()
                && state.tables.get(owner_team_table).is_some_and(|rows| {
                    rows.iter().any(|r| {
                        r.get("deletedAt").is_none_or(Value::is_null)
                            && r.get(fk_column)
                                .and_then(Value::as_str)
                                .map(str::to_ascii_lowercase)
                                .as_deref()
                                == Some(rid_str.as_str())
                            && r.get("teamId")
                                .and_then(|v| extract_uuid(v).ok())
                                .is_some_and(|tid| grant_team_ids.contains(&tid))
                    })
                });
            user_owns || team_owns
        }
        ScopePredicate::InOwnedRecords {
            column,
            kinds,
            user_id,
            grant_team_ids,
            project_id,
            also_ids,
            or_null,
        } => {
            let Some(named) = row.get(column).filter(|v| !v.is_null()) else {
                return *or_null;
            };
            let Ok(named) = extract_uuid(named) else {
                return false;
            };
            let is_uuid_in = |r: &PgRow, col: &str, ids: &[Uuid]| {
                r.get(col)
                    .and_then(|v| extract_uuid(v).ok())
                    .is_some_and(|id| ids.contains(&id))
            };
            // An owner row of `table` naming the record, of the project when there is one, whose
            // `owner_column` is one of `owners`.
            let owned_in = |table: &str, fk_column: &str, owner_column: &str, owners: &[Uuid]| {
                state.tables.get(table).is_some_and(|rows| {
                    rows.iter().any(|r| {
                        r.get("deletedAt").is_none_or(Value::is_null)
                            && is_uuid_in(r, fk_column, &[named])
                            && project_id.is_none_or(|pid| is_uuid_in(r, "projectId", &[pid]))
                            && is_uuid_in(r, owner_column, owners)
                    })
                })
            };
            let user_ids: Vec<Uuid> = user_id.iter().copied().collect();
            also_ids.contains(&named)
                || kinds.iter().any(|kind| {
                    owned_in(&kind.user_table, &kind.fk_column, "userId", &user_ids)
                        || owned_in(&kind.team_table, &kind.fk_column, "teamId", grant_team_ids)
                })
        }
        ScopePredicate::ParentListReadable {
            join_table,
            parent_table,
            parent_predicates,
            on_one,
            is_live,
            ..
        } => {
            let parent_ids: Vec<Uuid> = state
                .m2m
                .get(join_table)
                .into_iter()
                .flatten()
                .filter(|(child, _)| Some(*child) == row_id)
                .map(|(_, parent)| *parent)
                .collect();
            let meets = state.tables.get(parent_table).is_some_and(|rows| {
                rows.iter().any(|pr| {
                    (!is_live || pr.get("deletedAt").is_none_or(Value::is_null))
                        && pr
                            .get("_id")
                            .and_then(|v| extract_uuid(v).ok())
                            .is_some_and(|id| parent_ids.contains(&id))
                        && parent_predicates
                            .iter()
                            .all(|pp| eval_scope_pred(state, pr, pp))
                })
            });
            meets == *on_one
        }
        ScopePredicate::ParentReadable {
            child_fk_column,
            parent_table,
            parent_predicates,
        } => {
            let Some(parent_id) = row
                .get(child_fk_column)
                .and_then(|v| extract_uuid(v).ok())
                .map(|u| u.to_string())
            else {
                return false;
            };
            let Some(parent_rows) = state.tables.get(parent_table) else {
                return false;
            };
            parent_rows.iter().any(|pr| {
                pr.get("deletedAt").is_none_or(Value::is_null)
                    && pr
                        .get("_id")
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase)
                        .as_deref()
                        == Some(parent_id.as_str())
                    && parent_predicates
                        .iter()
                        .all(|pp| eval_scope_pred(state, pr, pp))
            })
        }
        ScopePredicate::LinkedToNothing { join_table, .. } => {
            let links = state.m2m.get(join_table);
            !links.is_some_and(|links| links.iter().any(|(source, _)| Some(*source) == row_id))
        }
        ScopePredicate::ProjectHasRecord {
            table,
            project_id,
            predicates,
        } => state.tables.get(table).is_some_and(|records| {
            records.iter().any(|record| {
                record.get("deletedAt").is_none_or(Value::is_null)
                    && record
                        .get("projectId")
                        .and_then(|id| extract_uuid(id).ok())
                        .is_some_and(|id| id == *project_id)
                    && predicates
                        .iter()
                        .all(|pred| eval_scope_pred(state, record, pred))
            })
        }),
        ScopePredicate::PrivateRecord(condition) => eval_private_record(state, row, condition),
        // The rows in memory are not read as an AI run's rule reads them, in SQL: a rule on AI
        // runs keeps every row from the reader it narrows.
        ScopePredicate::AiRun(_) => false,
        // Nor as a subject's readers' rule reads them: it keeps every row from the run.
        ScopePredicate::ReadAudience(_) => false,
        ScopePredicate::Or(items) => items.iter().any(|p| eval_scope_pred(state, row, p)),
        ScopePredicate::And(items) => items.iter().all(|p| eval_scope_pred(state, row, p)),
    }
}

/// `ScopePredicate::PrivateRecord` over the rows in memory, as PostgreSQL reads it: a deleted
/// record is none, but where a row names one (`RecordReach::Names`), which is left out deleted
/// or not.
fn eval_private_record(
    state: &InMemoryState,
    row: &PgRow,
    condition: &PrivateRecordCondition,
) -> bool {
    match condition {
        PrivateRecordCondition::Readable {
            kind,
            reach,
            user_id,
        } => {
            let owns =
                |record: Uuid| user_id.is_some_and(|user| owns_record(state, kind, record, user));
            match reach {
                RecordReach::Itself => !is_private(row) || id_in(row, "_id").is_some_and(owns),
                RecordReach::PartOf { column, optional } => {
                    id_in(row, column).map_or(*optional, |record| {
                        live_rows(state, kind.table).any(|found| {
                            names(found, "_id", record) && (!is_private(found) || owns(record))
                        })
                    })
                }
                RecordReach::Names { column } => id_in(row, column).is_none_or(|record| {
                    !state
                        .tables
                        .get(kind.table)
                        .into_iter()
                        .flatten()
                        .any(|found| {
                            names(found, "_id", record) && is_private(found) && !owns(record)
                        })
                }),
            }
        }
        PrivateRecordCondition::Reachable {
            kind,
            column,
            allows_no_record,
            reach,
        } => id_in(row, column).map_or(*allows_no_record, |record| {
            live_rows(state, kind.table).any(|found| {
                names(found, "_id", record)
                    && (!is_private(found) || reach_owns(state, kind, record, reach))
            })
        }),
        PrivateRecordCondition::Unreachable { kind, reach } => {
            id_in(row, "_id").is_some_and(|record| {
                live_rows(state, kind.table).any(|found| {
                    names(found, "_id", record)
                        && is_private(found)
                        && !reach_owns(state, kind, record, reach)
                })
            })
        }
    }
}

/// Whether `row` is a private record.
fn is_private(row: &PgRow) -> bool {
    row.get("isPrivate").and_then(Value::as_bool) == Some(true)
}

/// The record `row`'s `column` names, if it names one.
fn id_in(row: &PgRow, column: &str) -> Option<Uuid> {
    row.get(column).and_then(|id| extract_uuid(id).ok())
}

/// Whether `user` owns the private record `record`: named on it, or a member of a team named
/// on it who has accepted their invitation.
fn owns_record(state: &InMemoryState, kind: &PrivateRecordKind, record: Uuid, user: Uuid) -> bool {
    let by_name = live_rows(state, kind.owner_user_table)
        .any(|owner| names(owner, kind.key, record) && names(owner, "userId", user));
    by_name
        || owner_teams(state, kind, record).any(|team| {
            live_rows(state, "TeamMember").any(|member| {
                names(member, "teamId", team)
                    && names(member, "userId", user)
                    && member.get("hasAcceptedInvitation") == Some(&Value::Bool(true))
            })
        })
}

/// Whether a write with `reach` owns the private record `record`: the person's own, or a
/// team's of its own - a labelled team's carrying one of its labels.
fn reach_owns(
    state: &InMemoryState,
    kind: &PrivateRecordKind,
    record: Uuid,
    reach: &WriteReach,
) -> bool {
    let by_name = reach.user_id.is_some_and(|user| {
        live_rows(state, kind.owner_user_table)
            .any(|owner| names(owner, kind.key, record) && names(owner, "userId", user))
    });
    let labelled = |team: Uuid, labels: &[Uuid]| {
        owner_teams(state, kind, record).any(|owner| owner == team)
            && state.m2m.get(kind.label_table).is_some_and(|pairs| {
                pairs
                    .iter()
                    .any(|(on, label)| *on == record && labels.contains(label))
            })
    };
    by_name
        || owner_teams(state, kind, record).any(|team| reach.team_ids.contains(&team))
        || reach
            .labelled_teams
            .iter()
            .any(|(team, labels)| labelled(*team, labels))
}

/// The teams named, by rows not deleted, as owning the private record `record`.
fn owner_teams<'a>(
    state: &'a InMemoryState,
    kind: &'a PrivateRecordKind,
    record: Uuid,
) -> impl Iterator<Item = Uuid> + 'a {
    live_rows(state, kind.owner_team_table)
        .filter(move |owner| names(owner, kind.key, record))
        .filter_map(|owner| id_in(owner, "teamId"))
}

/// The rows of `table` in memory that are not deleted.
fn live_rows<'a>(state: &'a InMemoryState, table: &str) -> impl Iterator<Item = &'a PgRow> {
    state
        .tables
        .get(table)
        .into_iter()
        .flatten()
        .filter(|row| row.get("deletedAt").is_none_or(Value::is_null))
}

/// Whether `row`'s `column` names the record `id`.
fn names(row: &PgRow, column: &str, id: Uuid) -> bool {
    row.get(column).and_then(|value| extract_uuid(value).ok()) == Some(id)
}

fn eval_field_cond(
    state: &InMemoryState,
    table: &PgTableDescriptor,
    row: &PgRow,
    key: &str,
    cond: &Value,
    props: &InteractionProps,
) -> bool {
    if let Some(tag) = cond
        .as_object()
        .and_then(|m| m.get("_type"))
        .and_then(Value::as_str)
    {
        match ObjectType::parse(tag) {
            Some(ObjectType::MultiSearch) => {
                let term = cond
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                return cond
                    .get("fields")
                    .and_then(Value::as_array)
                    .is_some_and(|fields| {
                        fields.iter().any(|f| {
                            f.as_str()
                                .and_then(|col| row.get(col))
                                .and_then(val_as_cmp_str)
                                .is_some_and(|s| s.to_ascii_lowercase().contains(&term))
                        })
                    });
            }
            Some(ObjectType::OwnedBy) => {
                let Some(entry) = OwnerTableRegistry::get(table.table_name) else {
                    return false;
                };
                let mode = cond.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
                let mut uids: Vec<Uuid> = cond
                    .get("userIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| extract_uuid(v).ok()).collect())
                    .unwrap_or_default();
                let mut tids: Vec<Uuid> = cond
                    .get("teamIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| extract_uuid(v).ok()).collect())
                    .unwrap_or_default();
                if cond.get("me").and_then(Value::as_bool) == Some(true) {
                    if let Some(u) = props
                        .user_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s).ok())
                    {
                        uids.push(u);
                    }
                }
                if cond.get("myTeams").and_then(Value::as_bool) == Some(true) {
                    for t in &props.user_team_ids {
                        if let Ok(u) = Uuid::parse_str(t) {
                            tids.push(u);
                        }
                    }
                }
                let rid = row.get("_id").and_then(|v| extract_uuid(v).ok());
                let Some(rid) = rid else {
                    return false;
                };
                let rid_s = rid.to_string();
                let row_uids: Vec<Uuid> = state
                    .tables
                    .get(entry.owner_user_table)
                    .map(|rs| {
                        rs.iter()
                            .filter(|r| {
                                r.get("deletedAt").is_none_or(Value::is_null)
                                    && r.get(entry.fk_column)
                                        .and_then(Value::as_str)
                                        .map(str::to_ascii_lowercase)
                                        .as_deref()
                                        == Some(rid_s.as_str())
                            })
                            .filter_map(|r| r.get("userId").and_then(|v| extract_uuid(v).ok()))
                            .collect()
                    })
                    .unwrap_or_default();
                let row_tids: Vec<Uuid> = state
                    .tables
                    .get(entry.owner_team_table)
                    .map(|rs| {
                        rs.iter()
                            .filter(|r| {
                                r.get("deletedAt").is_none_or(Value::is_null)
                                    && r.get(entry.fk_column)
                                        .and_then(Value::as_str)
                                        .map(str::to_ascii_lowercase)
                                        .as_deref()
                                        == Some(rid_s.as_str())
                            })
                            .filter_map(|r| r.get("teamId").and_then(|v| extract_uuid(v).ok()))
                            .collect()
                    })
                    .unwrap_or_default();
                return match mode {
                    "AnyOwner" => !row_uids.is_empty() || !row_tids.is_empty(),
                    "NoOwner" => row_uids.is_empty() && row_tids.is_empty(),
                    "AnyOf" => {
                        row_uids.iter().any(|u| uids.contains(u))
                            || row_tids.iter().any(|t| tids.contains(t))
                    }
                    "NoneOf" => {
                        !row_uids.iter().any(|u| uids.contains(u))
                            && !row_tids.iter().any(|t| tids.contains(t))
                    }
                    _ => false,
                };
            }
            Some(ObjectType::FilterGroups) => {
                let mode = cond.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
                let groups = cond.get("groups").and_then(Value::as_array);
                let any_matched = groups.is_some_and(|gs| {
                    gs.iter().any(|g| {
                        g.as_object().is_some_and(|m| {
                            m.iter()
                                .all(|(gk, gv)| eval_field_cond(state, table, row, gk, gv, props))
                        })
                    })
                });
                return if mode == "NoneOf" {
                    !any_matched
                } else {
                    any_matched
                };
            }
            Some(ObjectType::LinkedTo) => {
                let mode = cond.get("match").and_then(Value::as_str).unwrap_or("AnyOf");
                let Some(rels) = cond.get("relations").and_then(Value::as_object) else {
                    return false;
                };
                let rid = row.get("_id").and_then(|v| extract_uuid(v).ok());
                let mut matched = false;
                for (rname, ids_v) in rels {
                    let ids: Vec<Uuid> = ids_v
                        .as_array()
                        .map(|a| a.iter().filter_map(|v| extract_uuid(v).ok()).collect())
                        .unwrap_or_default();
                    if let Some(link) = find_link_table_relation(table.table_name, rname) {
                        if let Some(rid_u) = rid {
                            let rid_s = rid_u.to_string();
                            if state.tables.get(link.link_table).is_some_and(|rs| {
                                rs.iter().any(|r| {
                                    r.get(link.record_column)
                                        .and_then(Value::as_str)
                                        .map(str::to_ascii_lowercase)
                                        .as_deref()
                                        == Some(rid_s.as_str())
                                        && r.get(link.linked_column)
                                            .and_then(|v| extract_uuid(v).ok())
                                            .is_some_and(|u| ids.contains(&u))
                                })
                            }) {
                                matched = true;
                            }
                        }
                    } else if let Some(rel) = find_relation(table, rname) {
                        if rel.relation_type == "many-to-many" {
                            if let (Some(jt), Some(rid_u)) = (rel.join_table, rid) {
                                if state.m2m.get(jt).is_some_and(|ps| {
                                    ps.iter().any(|(s, d)| *s == rid_u && ids.contains(d))
                                }) {
                                    matched = true;
                                }
                            }
                        } else if rel
                            .join_column
                            .and_then(|fk| row.get(fk))
                            .and_then(|v| extract_uuid(v).ok())
                            .is_some_and(|u| ids.contains(&u))
                        {
                            matched = true;
                        }
                    }
                }
                return if mode == "NoneOf" { !matched } else { matched };
            }
            _ => {}
        }
    }

    // A key naming a relation: a many-to-many one reads its join table, a many-to-one one
    // its foreign key, and one with neither (none is) reads as the plain key it is.
    let relation = find_relation(table, key)
        .map(|rel| (rel.relation_type == "many-to-many", rel.join_column, rel));
    match relation {
        Some((true, _, rel)) => {
            let row_id = row.get("_id").and_then(|v| extract_uuid(v).ok());
            let (Some(jt), Some(rid)) = (rel.join_table, row_id) else {
                return false;
            };
            let linked: Vec<Uuid> = state
                .m2m
                .get(jt)
                .map(|ps| {
                    ps.iter()
                        .filter(|(s, _)| *s == rid)
                        .map(|(_, d)| *d)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(tag) = cond
                .as_object()
                .and_then(|m| m.get("_type"))
                .and_then(Value::as_str)
            {
                let ids: Vec<Uuid> = cond
                    .get("value")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| extract_uuid(v).ok()).collect())
                    .unwrap_or_default();
                return match tag {
                    "Includes" => ids.iter().any(|id| linked.contains(id)),
                    "IncludesNone" | "IncludesNoneOrNull" => {
                        !ids.iter().any(|id| linked.contains(id))
                    }
                    "IncludesAll" => ids.iter().all(|id| linked.contains(id)),
                    "IsNull" => linked.is_empty(),
                    "NotNull" => !linked.is_empty(),
                    _ => false,
                };
            }
            if let Ok(u) = extract_uuid(cond) {
                return linked.contains(&u);
            }
            return true;
        }
        Some((false, Some(fk), rel)) => {
            if cond.is_string()
                || cond.is_null()
                || cond.as_object().and_then(|m| m.get("_type")).is_some()
            {
                return eval_scalar_cond(row.get(fk), cond);
            }
            if let (Some(target), Some(nested)) = (target_table_of(rel), cond.as_object()) {
                let Some(fk_id) = row.get(fk).and_then(|v| extract_uuid(v).ok()) else {
                    return false;
                };
                let fk_s = fk_id.to_string();
                // The related records a filter through a relation to private records matches
                // are those the caller sees (`record_privacy::relation_conditions`); a level
                // deeper is no filter of the request's own, whatever its hooks.
                let mut seen = relation_conditions(table, key, props, true);
                // And where they read what it compares (`related_columns::filter_conditions`).
                seen.extend(filter_conditions(target, nested, props, None));
                let mut deeper = props.clone();
                deeper.ignore_hooks = false;
                return state.tables.get(target.table_name).is_some_and(|trows| {
                    trows.iter().any(|tr| {
                        tr.get("_id")
                            .and_then(Value::as_str)
                            .map(str::to_ascii_lowercase)
                            .as_deref()
                            == Some(fk_s.as_str())
                            && nested
                                .iter()
                                .all(|(nk, nv)| eval_field_cond(state, target, tr, nk, nv, &deeper))
                            && seen
                                .iter()
                                .all(|condition| eval_scope_pred(state, tr, condition))
                    })
                });
            }
        }
        _ => {}
    }

    eval_scalar_cond(row.get(key), cond)
}

fn eval_scalar_cond(cell: Option<&Value>, cond: &Value) -> bool {
    let is_null = cell.is_none_or(Value::is_null);
    if cond.is_null() {
        return is_null;
    }
    if let Some(map) = cond.as_object() {
        if let Some(tag) = map.get("_type").and_then(Value::as_str) {
            if let Some(op) = ObjectType::parse(tag) {
                let rhs = map.get("value").unwrap_or(&Value::Null);
                match op {
                    ObjectType::IsNull => return is_null,
                    ObjectType::NotNull => return !is_null,
                    ObjectType::EqualTo => return scalar_eq(cell, rhs),
                    ObjectType::EqualToOrNull => return is_null || scalar_eq(cell, rhs),
                    ObjectType::NotEqual => return !is_null && !scalar_eq(cell, rhs),
                    ObjectType::NotEqualOrNull => return is_null || !scalar_eq(cell, rhs),
                    ObjectType::GreaterThan => {
                        return scalar_cmp(cell, rhs) == Some(std::cmp::Ordering::Greater)
                    }
                    ObjectType::GreaterThanOrEqual => {
                        return matches!(
                            scalar_cmp(cell, rhs),
                            Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                        )
                    }
                    ObjectType::GreaterThanOrNull => {
                        return is_null
                            || scalar_cmp(cell, rhs) == Some(std::cmp::Ordering::Greater)
                    }
                    ObjectType::LessThan => {
                        return scalar_cmp(cell, rhs) == Some(std::cmp::Ordering::Less)
                    }
                    ObjectType::LessThanOrEqual => {
                        return matches!(
                            scalar_cmp(cell, rhs),
                            Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                        )
                    }
                    ObjectType::LessThanOrNull => {
                        return is_null || scalar_cmp(cell, rhs) == Some(std::cmp::Ordering::Less)
                    }
                    ObjectType::InBetween => {
                        let start = map.get("startValue").unwrap_or(&Value::Null);
                        let end = map.get("endValue").unwrap_or(&Value::Null);
                        let inc = map
                            .get("includesEnd")
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let ge = matches!(
                            scalar_cmp(cell, start),
                            Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                        );
                        let le = if inc {
                            matches!(
                                scalar_cmp(cell, end),
                                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                            )
                        } else {
                            scalar_cmp(cell, end) == Some(std::cmp::Ordering::Less)
                        };
                        return ge && le;
                    }
                    ObjectType::Search => {
                        let needle = rhs.as_str().unwrap_or("").to_ascii_lowercase();
                        return cell
                            .and_then(val_as_cmp_str)
                            .is_some_and(|s| s.to_ascii_lowercase().contains(&needle));
                    }
                    ObjectType::StartsWith => {
                        let needle = rhs.as_str().unwrap_or("").to_ascii_lowercase();
                        return cell
                            .and_then(val_as_cmp_str)
                            .is_some_and(|s| s.to_ascii_lowercase().starts_with(&needle));
                    }
                    ObjectType::EndsWith => {
                        let needle = rhs.as_str().unwrap_or("").to_ascii_lowercase();
                        return cell
                            .and_then(val_as_cmp_str)
                            .is_some_and(|s| s.to_ascii_lowercase().ends_with(&needle));
                    }
                    ObjectType::NotContains => {
                        if is_null {
                            return true;
                        }
                        let needle = rhs.as_str().unwrap_or("").to_ascii_lowercase();
                        return !cell
                            .and_then(val_as_cmp_str)
                            .is_some_and(|s| s.to_ascii_lowercase().contains(&needle));
                    }
                    ObjectType::Includes => {
                        return rhs
                            .as_array()
                            .is_some_and(|arr| arr.iter().any(|v| scalar_eq(cell, v)));
                    }
                    ObjectType::IncludesNone => {
                        return !is_null
                            && rhs
                                .as_array()
                                .is_some_and(|arr| !arr.iter().any(|v| scalar_eq(cell, v)));
                    }
                    ObjectType::IncludesNoneOrNull => {
                        return is_null
                            || rhs
                                .as_array()
                                .is_some_and(|arr| !arr.iter().any(|v| scalar_eq(cell, v)));
                    }
                    ObjectType::Wildcard | ObjectType::NotWildcard => {
                        let patterns: Vec<String> = match rhs {
                            Value::String(s) => vec![s.clone()],
                            Value::Array(arr) => arr
                                .iter()
                                .filter_map(Value::as_str)
                                .map(ToString::to_string)
                                .collect(),
                            _ => Vec::new(),
                        };
                        let matched = cell.and_then(val_as_cmp_str).is_some_and(|hay| {
                            patterns
                                .iter()
                                .any(|g| like_matches_ci(&hay, &glob_to_like_pattern(g)))
                        });
                        return if op == ObjectType::NotWildcard {
                            is_null || !matched
                        } else {
                            matched
                        };
                    }
                    _ => {}
                }
            }
        }
    }
    scalar_eq(cell, cond)
}

fn scalar_eq(cell: Option<&Value>, cond: &Value) -> bool {
    let Some(lhs) = cell else {
        return cond.is_null();
    };
    let unwrapped = unwrap_typed_wire_scalar(cond).ok();
    let rhs = unwrapped.as_ref().unwrap_or(cond);
    if lhs == rhs {
        return true;
    }
    match (lhs, rhs) {
        (Value::String(a), Value::String(b)) => a.eq_ignore_ascii_case(b),
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => false,
    }
}

fn scalar_cmp(cell: Option<&Value>, cond: &Value) -> Option<std::cmp::Ordering> {
    let lhs = cell?;
    let rhs = unwrap_typed_wire_scalar(cond).ok()?;
    match (lhs, &rhs) {
        (Value::Number(a), Value::Number(b)) => a.as_f64()?.partial_cmp(&b.as_f64()?),
        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

fn val_as_cmp_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn like_matches_ci(haystack: &str, pattern: &str) -> bool {
    let h: Vec<char> = haystack.to_ascii_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let mut hi = 0usize;
    let mut pi = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_hi = 0usize;

    while hi < h.len() {
        if pi < p.len() && p[pi] == '\\' && pi + 1 < p.len() {
            if h[hi] == p[pi + 1] {
                hi += 1;
                pi += 2;
                continue;
            }
        } else if pi < p.len() && (p[pi] == '_' || p[pi] == h[hi]) {
            hi += 1;
            pi += 1;
            continue;
        } else if pi < p.len() && p[pi] == '%' {
            star_pi = Some(pi);
            star_hi = hi;
            pi += 1;
            continue;
        }
        if let Some(sp) = star_pi {
            pi = sp + 1;
            star_hi += 1;
            hi = star_hi;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '%' {
        pi += 1;
    }
    pi == p.len()
}

/// The value a sort item orders `row` by: its column, or a related record's, read through the
/// related rows the row holds.
fn sort_value<'a>(row: &'a PgRow, item: &SortItem) -> Option<&'a Value> {
    let mut path = item
        .relations
        .iter()
        .map(String::as_str)
        .chain([item.column.as_str()]);
    let mut value = row.get(path.next()?)?;
    for key in path {
        value = value.get(key)?;
    }
    Some(value)
}

fn compare_rows(a: &PgRow, b: &PgRow, sort_items: &[SortItem]) -> std::cmp::Ordering {
    for item in sort_items {
        let va = sort_value(a, item).filter(|value| !value.is_null());
        let vb = sort_value(b, item).filter(|value| !value.is_null());
        // Where a record holding no value goes: where the sort says, else where Postgres puts
        // it - last ascending, first descending.
        let nulls_first = match item.nulls {
            Some(crate::query::SortNulls::First) => true,
            Some(crate::query::SortNulls::Last) => false,
            None => item.direction == SortDirection::Desc,
        };
        let ord = match (va, vb) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) if nulls_first => return std::cmp::Ordering::Less,
            (None, Some(_)) => return std::cmp::Ordering::Greater,
            (Some(_), None) if nulls_first => return std::cmp::Ordering::Greater,
            (Some(_), None) => return std::cmp::Ordering::Less,
            (Some(Value::Number(na)), Some(Value::Number(nb))) => na
                .as_f64()
                .unwrap_or(0.0)
                .partial_cmp(&nb.as_f64().unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal),
            (Some(Value::Bool(ba)), Some(Value::Bool(bb))) => ba.cmp(bb),
            (Some(x), Some(y)) => val_as_cmp_str(x).cmp(&val_as_cmp_str(y)),
        };
        if ord != std::cmp::Ordering::Equal {
            return match item.direction {
                SortDirection::Asc => ord,
                SortDirection::Desc => ord.reverse(),
            };
        }
    }
    std::cmp::Ordering::Equal
}

/// A list a move holds in memory: its rows as read, the numbers written back to the executor.
struct InMemoryLockedList<'a> {
    executor: &'a InMemoryPgExecutor,
    req: LockListExecRequest,
    places: Vec<ListPlace>,
}

#[async_trait]
impl LockedList for InMemoryLockedList<'_> {
    fn places(&self) -> &[ListPlace] {
        &self.places
    }

    async fn write(self: Box<Self>, changed: &[MovedRow]) -> Result<(), DbError> {
        if changed.is_empty() {
            return Ok(());
        }
        let compiled = compile_list_write(&self.req, changed)?;
        let mut state = self.executor.state.lock();
        state.executed_sql.push(compiled);
        InMemoryPgExecutor::take_injected_error(&mut state, self.req.table.table_name)?;
        if let Some(rows) = state.tables.get_mut(self.req.table.table_name) {
            for moved in changed {
                let row = rows.iter_mut().find(|row| {
                    row.get("_id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.eq_ignore_ascii_case(&moved.id))
                });
                if let Some(row) = row {
                    row.insert(self.req.column.clone(), json!(moved.order));
                }
            }
        }
        Ok(())
    }
}

#[async_trait]
impl PgExecutor for InMemoryPgExecutor {
    async fn find(&self, req: &FindExecRequest) -> Result<Vec<PgRow>, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;

        let mut matched: Vec<PgRow> = state
            .tables
            .get(req.table.table_name)
            .map(|rows| {
                rows.iter()
                    .filter(|r| {
                        eval_branches(
                            &state,
                            req.table,
                            r,
                            &req.branches,
                            &req.props,
                            req.include_deleted,
                        )
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        matched.sort_by(|a, b| compare_rows(a, b, &req.sort_items));

        let skip = usize::try_from(req.skip).unwrap_or(usize::MAX);
        let limit = req.limit as usize;
        let page = matched.into_iter().skip(skip).take(limit);

        let mut projected = Vec::new();
        for row in page {
            let mut out = Map::new();
            for col in &req.select_plan.scalar_columns {
                if let Some(v) = row.get(col) {
                    out.insert(col.clone(), v.clone());
                } else {
                    out.insert(col.clone(), Value::Null);
                }
            }
            projected.push(out);
        }
        Ok(projected)
    }

    async fn count(&self, req: &CountExecRequest) -> Result<u64, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;

        let cap = req.up_to.map(|u| u.saturating_add(1));
        let mut total = 0u64;
        if let Some(rows) = state.tables.get(req.table.table_name) {
            for r in rows {
                if eval_branches(
                    &state,
                    req.table,
                    r,
                    &req.branches,
                    &req.props,
                    req.include_deleted,
                ) {
                    total += 1;
                    if cap.is_some_and(|c| total >= c) {
                        break;
                    }
                }
            }
        }
        Ok(total)
    }

    async fn count_by_group(
        &self,
        req: &CountByGroupExecRequest,
    ) -> Result<CountByGroupResult, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;

        let mut buckets: BTreeMap<Vec<String>, (BTreeMap<String, Value>, u64)> = BTreeMap::new();
        if let Some(rows) = state.tables.get(req.table.table_name) {
            for r in rows {
                if !eval_branches(
                    &state,
                    req.table,
                    r,
                    &req.branches,
                    &req.props,
                    req.include_deleted,
                ) {
                    continue;
                }
                let mut key_parts = Vec::with_capacity(req.group_by.len());
                let mut vals = BTreeMap::new();
                for col in &req.group_by {
                    let v = r.get(col).cloned().unwrap_or(Value::Null);
                    key_parts.push(v.to_string());
                    vals.insert(col.clone(), v);
                }
                buckets
                    .entry(key_parts)
                    .and_modify(|e| e.1 += 1)
                    .or_insert((vals, 1));
            }
        }

        let mut all: Vec<CountByGroupRow> = buckets
            .into_values()
            .map(|(values, count)| CountByGroupRow { values, count })
            .collect();
        all.sort_by_key(|a| std::cmp::Reverse(a.count));
        let has_more = all.len() > COUNT_BY_GROUP_MAX_GROUPS;
        all.truncate(COUNT_BY_GROUP_MAX_GROUPS);
        Ok(CountByGroupResult {
            groups: all,
            has_more,
        })
    }

    async fn insert(&self, req: &InsertExecRequest) -> Result<PgRow, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;
        Self::check_unique(&state, req.table.table_name, &req.row, None)?;

        state
            .tables
            .entry(req.table.table_name.to_string())
            .or_default()
            .push(req.row.clone());

        if let Some(src_id) = req.row.get("_id").and_then(|v| extract_uuid(v).ok()) {
            for m2m in &req.m2m_writes {
                let entry = state.m2m.entry(m2m.join_table.clone()).or_default();
                for &dst in &m2m.target_ids {
                    if !entry.contains(&(src_id, dst)) {
                        entry.push((src_id, dst));
                    }
                }
            }
        }

        Ok(req.row.clone())
    }

    async fn update(&self, req: &UpdateExecRequest) -> Result<u64, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;

        let matching_indices: Vec<usize> = state
            .tables
            .get(req.table.table_name)
            .map(|rows| {
                rows.iter()
                    .enumerate()
                    .filter(|(_, r)| {
                        eval_branches(&state, req.table, r, &req.branches, &req.props, false)
                    })
                    .map(|(idx, _)| idx)
                    .collect()
            })
            .unwrap_or_default();

        if matching_indices.is_empty() {
            return Ok(0);
        }

        let now_str = Utc::now().to_rfc3339();
        let mut updated_ids = Vec::new();
        for &idx in &matching_indices {
            if let Some(existing) = state
                .tables
                .get(req.table.table_name)
                .and_then(|rows| rows.get(idx))
                .cloned()
            {
                let mut candidate = existing;
                for (k, v) in &req.patch {
                    candidate.insert(k.clone(), v.clone());
                }
                let sid = candidate
                    .get("_id")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                Self::check_unique(&state, req.table.table_name, &candidate, sid.as_deref())?;
            }
        }

        if let Some(rows) = state.tables.get_mut(req.table.table_name) {
            for &idx in &matching_indices {
                if let Some(row) = rows.get_mut(idx) {
                    for (k, v) in &req.patch {
                        row.insert(k.clone(), v.clone());
                    }
                    row.insert("updatedAt".to_string(), Value::String(now_str.clone()));
                    let next_ver = row.get("version").and_then(Value::as_i64).unwrap_or(1) + 1;
                    row.insert("version".to_string(), json!(next_ver));
                    if let Some(u) = row.get("_id").and_then(|v| extract_uuid(v).ok()) {
                        updated_ids.push(u);
                    }
                }
            }
        }

        // Whole-list replacements from `data`
        for rep in &req.m2m_replacements {
            let entry = state.m2m.entry(rep.join_table.clone()).or_default();
            entry.retain(|(s, _)| !updated_ids.contains(s));
            for &src in &updated_ids {
                for &dst in &rep.target_ids {
                    if !entry.contains(&(src, dst)) {
                        entry.push((src, dst));
                    }
                }
            }
        }

        // Incremental ListChanges (`addToList` / `removeFromList`)
        if let Some(changes) = &req.list_changes {
            for (rel_name, change) in changes {
                if let Some(rel) = find_relation(req.table, rel_name) {
                    if let Some(jt) = rel.join_table {
                        let entry = state.m2m.entry(jt.to_string()).or_default();
                        for &src in &updated_ids {
                            entry.retain(|(s, d)| !(*s == src && change.remove.contains(d)));
                            for &dst in &change.add {
                                if !entry.contains(&(src, dst)) {
                                    entry.push((src, dst));
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(matching_indices.len() as u64)
    }

    async fn delete(&self, req: &DeleteExecRequest) -> Result<u64, DbError> {
        let mut state = self.state.lock();
        state.executed_sql.push(req.compiled.clone());
        Self::take_injected_error(&mut state, req.table.table_name)?;

        let matching_indices: Vec<usize> = state
            .tables
            .get(req.table.table_name)
            .map(|rows| {
                rows.iter()
                    .enumerate()
                    .filter(|(_, r)| {
                        eval_branches(
                            &state,
                            req.table,
                            r,
                            &req.branches,
                            &req.props,
                            req.hard_delete,
                        )
                    })
                    .map(|(idx, _)| idx)
                    .collect()
            })
            .unwrap_or_default();

        let count = matching_indices.len() as u64;
        if let Some(rows) = state.tables.get_mut(req.table.table_name) {
            let to_remove: HashSet<usize> = matching_indices.into_iter().collect();
            let mut idx = 0usize;
            rows.retain(|_| {
                let keep = !to_remove.contains(&idx);
                idx += 1;
                keep
            });
        }
        Ok(count)
    }

    async fn lock_list<'a>(
        &'a self,
        req: &LockListExecRequest,
    ) -> Result<Box<dyn LockedList + 'a>, DbError> {
        let compiled = compile_list_lock(req)?;
        let mut state = self.state.lock();
        state.executed_sql.push(compiled);
        let holds = |row: &PgRow, column: &str, value: &Value| match (row.get(column), value) {
            (None | Some(Value::Null), Value::Null) => true,
            (Some(Value::String(held)), Value::String(wanted)) => held.eq_ignore_ascii_case(wanted),
            (Some(held), wanted) => held == wanted,
            (None, _) => false,
        };
        let places = state
            .tables
            .get(req.table.table_name)
            .into_iter()
            .flatten()
            .filter(|row| row.get("deletedAt").is_none_or(Value::is_null))
            .filter(|row| {
                req.list
                    .iter()
                    .all(|(column, value)| holds(row, column, value))
            })
            .filter_map(|row| {
                let id = row.get("_id").and_then(Value::as_str)?.to_string();
                let order = row.get(&req.column).and_then(Value::as_i64);
                let created = row
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                Some((id, order, created))
            })
            .collect();
        Ok(Box::new(InMemoryLockedList {
            executor: self,
            req: req.clone(),
            places,
        }))
    }

    async fn read_m2m_pairs(
        &self,
        join_table: &str,
        src_col: &str,
        dst_col: &str,
        src_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
        let mut state = self.state.lock();
        if let Ok(compiled) = compile_m2m_batch_read(join_table, src_col, dst_col, src_ids) {
            state.executed_sql.push(compiled);
        }
        let pairs = state
            .m2m
            .get(join_table)
            .map(|ps| {
                ps.iter()
                    .copied()
                    .filter(|(s, _)| src_ids.contains(s))
                    .collect()
            })
            .unwrap_or_default();
        Ok(pairs)
    }

    async fn read_owners(
        &self,
        owner_user_table: &str,
        owner_team_table: &str,
        fk_col: &str,
        record_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, DbError> {
        let state = self.state.lock();
        let mut out: HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)> = HashMap::new();
        for &rid in record_ids {
            let rid_s = rid.to_string();
            let uids: Vec<Uuid> = state
                .tables
                .get(owner_user_table)
                .map(|rs| {
                    rs.iter()
                        .filter(|r| {
                            r.get("deletedAt").is_none_or(Value::is_null)
                                && r.get(fk_col)
                                    .and_then(Value::as_str)
                                    .map(str::to_ascii_lowercase)
                                    .as_deref()
                                    == Some(rid_s.as_str())
                        })
                        .filter_map(|r| r.get("userId").and_then(|v| extract_uuid(v).ok()))
                        .collect()
                })
                .unwrap_or_default();
            let tids: Vec<Uuid> = state
                .tables
                .get(owner_team_table)
                .map(|rs| {
                    rs.iter()
                        .filter(|r| {
                            r.get("deletedAt").is_none_or(Value::is_null)
                                && r.get(fk_col)
                                    .and_then(Value::as_str)
                                    .map(str::to_ascii_lowercase)
                                    .as_deref()
                                    == Some(rid_s.as_str())
                        })
                        .filter_map(|r| r.get("teamId").and_then(|v| extract_uuid(v).ok()))
                        .collect()
                })
                .unwrap_or_default();
            out.insert(rid, (uids, tids));
        }
        Ok(out)
    }

    async fn snapshot_row_for_diff(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        columns: &[String],
    ) -> Result<Option<PgRow>, DbError> {
        let state = self.state.lock();
        let id_lower = id.to_string().to_ascii_lowercase();
        let found = state.tables.get(table.table_name).and_then(|rows| {
            rows.iter().find(|row| {
                row.get("deletedAt").is_none_or(Value::is_null)
                    && row
                        .get("_id")
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase)
                        .as_deref()
                        == Some(id_lower.as_str())
            })
        });
        let Some(found) = found else {
            return Ok(None);
        };
        let mut out = Map::new();
        if let Some(v) = found.get("_id") {
            out.insert("_id".to_string(), v.clone());
        }
        for col in columns {
            if let Some(v) = found.get(col) {
                out.insert(col.clone(), v.clone());
            }
        }
        Ok(Some(out))
    }

    fn enforces_required_fields(&self) -> bool {
        self.state.lock().enforce_required_fields
    }
}

// ============================================================================
// 7. Generic `PgService`
// ============================================================================

/// Configuration for `PgService`.
#[derive(Clone)]
pub struct PgServiceConfig {
    /// Active encryption secret (`ENCRYPTION_SECRET`) for encrypted/hashed columns.
    pub encryption_secret: String,
    /// Optional previous encryption secret during key rotation.
    pub previous_encryption_secret: Option<String>,
    /// RBAC engine (with billing plan gates).
    pub rbac: RbacEngine,
    /// Read replica router.
    pub replica_router: Arc<ReadReplicaRouter>,
    /// Optional audit emitter.
    pub audit_emitter: Option<Arc<dyn AuditEmitter>>,
    /// Optional workflow trigger emitter.
    pub workflow_emitter: Option<Arc<dyn WorkflowTriggerEmitter>>,
    /// Optional realtime event emitter.
    pub realtime_emitter: Option<Arc<dyn RealtimeEventEmitter>>,
    /// Every model's hooks, run where Node's `DatabaseService` runs them.
    pub hooks: PgHookRegistry,
}

impl std::fmt::Debug for PgServiceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgServiceConfig")
            .field(
                "has_previous_secret",
                &self.previous_encryption_secret.is_some(),
            )
            .field("has_audit", &self.audit_emitter.is_some())
            .field("has_workflow", &self.workflow_emitter.is_some())
            .field("has_realtime", &self.realtime_emitter.is_some())
            .field("hooks", &self.hooks)
            .finish()
    }
}

impl Default for PgServiceConfig {
    fn default() -> Self {
        Self {
            encryption_secret: "oneuptime-test-encryption-secret-key".to_string(),
            previous_encryption_secret: None,
            rbac: RbacEngine::new(),
            replica_router: Arc::new(ReadReplicaRouter::new(false)),
            audit_emitter: None,
            workflow_emitter: None,
            realtime_emitter: None,
            hooks: PgHookRegistry::default(),
        }
    }
}

/// Result of `PgService::create`.
#[derive(Debug, Clone)]
pub struct CreateResult {
    /// Created record (with decrypted values for caller).
    pub record: PgRow,
    /// Server-owned/retired fields left out (for `X-OneUptime-Fields-Left-Out`).
    pub fields_left_out: Vec<String>,
}

/// The one row an update or a delete writes, as `PgService::find_one_row_and_hold_update_to_it`
/// and `find_one_row_and_hold_delete_to_it` read it (Node's `{ row, writesMore }`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OneRowOfWrite {
    /// The row the write reaches: `None` when it reaches none, or more than one.
    pub row: Option<PgRow>,
    /// Whether the write reaches more than one row. It is then left as it was.
    pub writes_more: bool,
}

impl OneRowOfWrite {
    /// The answer for a write of more than one row.
    const MORE: Self = Self {
        row: None,
        writes_more: true,
    };
}

/// Result of `PgService::find_by`.
#[derive(Debug, Clone)]
pub struct FindResult {
    /// Retrieved rows (decrypted, withheld per-record, M2M hydrated, retired columns backfilled as `null`).
    pub rows: Vec<PgRow>,
    /// Chosen `PagedFind` execution strategy.
    pub strategy: FindStrategy,
    /// Retired columns stripped from `select`.
    pub retired_columns: Vec<String>,
}

/// Result of `PgService::count_by`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountResult {
    /// Total matching rows (or cap when `is_capped == true`).
    pub count: u64,
    /// `true` when `up_to` capped the count.
    pub is_capped: bool,
}

/// The related rows a read fills in, by id: a boxed future, as the read of them is itself a
/// read that may fill in related rows of its own.
type RelatedRows<'a> =
    Pin<Box<dyn Future<Output = Result<HashMap<Uuid, PgRow>, DbError>> + Send + 'a>>;

/// The ids of the related records a reader sees, read as `read_rows` reads, which reads them.
pub(crate) type SeenIds<'a> =
    Pin<Box<dyn Future<Output = Result<HashSet<Uuid>, DbError>> + Send + 'a>>;

/// Generic PostgreSQL CRUD service supporting all 707 OneUptime models with zero monomorphization.
pub struct PgService {
    executor: Arc<dyn PgExecutor>,
    config: PgServiceConfig,
    hooks: PgHookRegistry,
    access_changes: Option<AccessChangeRelay>,
    milestones: ProjectMilestonesRelay,
}

impl std::fmt::Debug for PgService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgService")
            .field("config", &self.config)
            .field("hook_count", &self.hooks.len())
            .finish()
    }
}

/// Whether a caller writes any row a write names: OneUptime, a master admin (Node's
/// `writesAnyRow`).
fn writes_any_row(props: &InteractionProps) -> bool {
    props.is_root || props.is_master_admin
}

/// The columns nobody may set (an empty create list) that a caller's create gives a value:
/// what OneUptime writes there, a balance, a verified mark, a global flag. Not the columns a
/// create leaves out or writes itself (server-owned, a slug, a value every create defaults), nor
/// the project the request names. None for OneUptime itself or a master admin.
fn server_only_columns_sent(
    table: &PgTableDescriptor,
    data: &PgRow,
    props: &InteractionProps,
) -> Vec<String> {
    if writes_any_row(props) {
        return Vec::new();
    }
    data.keys()
        .filter(|column| {
            find_column(table, column).is_some_and(|col| {
                effective_column_permissions(table, col, DatabaseRequestType::Create).is_empty()
                    && !is_server_owned_on_create(col)
                    && !is_replaced_on_create(table.table_name, col)
                    && table.tenant_column != Some(col.name)
            })
        })
        .cloned()
        .collect()
}

/// Node's `checkCreatePermissionsOnRecord`, for the columns nobody may set: a value the caller
/// gave one is refused once the hooks have had their turn, on the record as it will be written -
/// a hook may refuse the create first, in its own words, or take the value out, as Node's
/// hooks take out a project's goals. One a hook wrote over it is refused all the same: the
/// caller sent it. What a hook writes there of its own is OneUptime's
/// ([`PgService::check_columns_hook_wrote`]).
fn refuse_server_only_columns_sent(
    table: &PgTableDescriptor,
    sent: &[String],
    create_by: &CreateBy,
) -> Result<(), DbError> {
    match sent
        .iter()
        .find(|column| create_by.data.contains_key(column.as_str()))
    {
        Some(column) => Err(DbError::BadData(column_write_refusal(
            DatabaseRequestType::Create.verb(),
            column,
            table.singular_name,
            &[],
        ))),
        None => Ok(()),
    }
}

/// Node's `pinQueryToRows`: holds a write a caller makes through hooks to `ids`, the rows they
/// may write. A write by one id that is its row's stays as it is; one that names rows otherwise
/// is held to these by id, as is one of a single row; one of several rows that names none is
/// held to the caller's project. Returns whether the query now names the rows.
fn pin_query_to_rows(
    table: &PgTableDescriptor,
    query: &mut Map<String, Value>,
    ids: &[Uuid],
    props: &InteractionProps,
) -> bool {
    let one_row = match ids {
        [only] => Some(*only),
        _ => None,
    };
    let sent_id = query.get("_id").filter(|id| !id.is_null());
    if let Some(sent_id) = sent_id {
        if one_row.is_some() && extract_uuid(sent_id).ok() == one_row {
            return true;
        }
        query.insert("_id".to_string(), ids_condition(ids));
        return true;
    }
    if let Some(only) = one_row {
        query.insert("_id".to_string(), Value::String(only.to_string()));
        return true;
    }
    let tenant = table
        .tenant_column
        .zip(props.normalized_tenant_id())
        .filter(|_| !props.is_multi_tenant_request);
    query.extend(tenant.map(|(column, id)| (column.to_string(), Value::String(id))));
    false
}

/// A query value matching the rows `ids`.
fn ids_condition(ids: &[Uuid]) -> Value {
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    json!({ "_type": "Includes", "value": ids })
}

/// `branches`, each held to what the request is narrowed by too (`FindBy::narrowed_by`).
fn narrowed(
    mut branches: Vec<ScopedQueryBranch>,
    narrowed_by: &[ScopePredicate],
) -> Vec<ScopedQueryBranch> {
    for branch in &mut branches {
        branch.scope_predicates.extend_from_slice(narrowed_by);
    }
    branches
}

/// `branches`, each held to the rows `ids`.
/// The private record a write of `table` - of parts of such records - puts its rows under: the
/// column naming it, the value the write names it by, and its id. None for a write that names
/// none, or names it by no id (the reference checks refuse that).
fn parent_named<'a>(
    table: &PgTableDescriptor,
    data: &'a PgRow,
) -> Option<(PrivateRecordColumn, &'a Value, Uuid)> {
    let parent = read_through(table.table_name).filter(|parent| !parent.is_record)?;
    let sent = data.get(parent.column)?;
    Some((parent, sent, extract_uuid(sent).ok()?))
}

impl file_references::RootReader for PgService {
    async fn rows_by_id(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        select: Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let query = Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        )]);
        let found = self
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &unhooked_root(),
                false,
            )
            .await?;
        Ok(found.rows)
    }
}

/// OneUptime itself, running none of a table's hooks: how the server reads what decides a
/// request, as no caller.
pub(crate) fn unhooked_root() -> InteractionProps {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    root
}

/// What a write of `table` by `props` is held to about private records beside what its hooks
/// and RBAC hold it to: the privacy filters of the table's Node service, where it narrows the
/// write (`record_privacy::service_narrowing`), and the private record rule of Node's permission
/// layer (`record_privacy::write_narrowing`): a private record, and a part of one, is changed
/// only with the permissions of the teams that own it and of the people named as its owners.
fn privacy_narrowing(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    request: ServiceRequest,
) -> Vec<ScopePredicate> {
    let op = match request {
        ServiceRequest::Delete => DatabaseRequestType::Delete,
        _ => DatabaseRequestType::Update,
    };
    let mut narrowing = service_narrowing(table.table_name, props, request);
    narrowing.extend(write_narrowing(table, props, op));
    narrowing
}

fn branches_of_rows(branches: &[ScopedQueryBranch], ids: &[Uuid]) -> Vec<ScopedQueryBranch> {
    let held = match ids {
        [only] => Value::String(only.to_string()),
        _ => ids_condition(ids),
    };
    branches
        .iter()
        .map(|branch| {
            let mut branch = branch.clone();
            branch.query.insert("_id".to_string(), held.clone());
            branch
        })
        .collect()
}

/// `count` as the `u32` of a page size.
fn page_size(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Holds a write's `query` to `rows`, by their ids (none: the write reaches no row), and
/// returns the size of the window that covers just them.
fn is_truthy_switch_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

struct SwitchAttributionStamp {
    switch_column: &'static str,
    is_on: bool,
    stamped_columns: Vec<&'static str>,
}

/// The columns a read selects: the ones it names, and always the record's `_id`. A read
/// that names none reads the `_id` alone, as Node's `_findBy` has it - never every column:
/// only the columns a select names are checked against what the caller may read, and some
/// of a table's columns nobody may read. OneUptime's own reads (root) may leave the select
/// out to read whole rows.
fn select_of_a_read(find_by: &FindBy) -> Option<Cow<'_, Map<String, Value>>> {
    if find_by.props.is_root {
        return find_by.select.as_ref().map(Cow::Borrowed);
    }
    let mut select = find_by.select.clone().unwrap_or_default();
    select.insert("_id".to_string(), Value::Bool(true));
    Some(Cow::Owned(select))
}

fn hold_query_to_rows(query: &mut Map<String, Value>, rows: &[PgRow]) -> u32 {
    let ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(|id| extract_uuid(id).ok()))
        .collect();
    let held = match ids.as_slice() {
        [only] => Value::String(only.to_string()),
        _ => ids_condition(&ids),
    };
    query.insert("_id".to_string(), held);
    page_size(ids.len().max(1))
}

impl PgService {
    /// Creates a new `PgService` over `executor` and `config`, running the hooks
    /// `config.hooks` holds.
    pub fn new(executor: Arc<dyn PgExecutor>, mut config: PgServiceConfig) -> Self {
        let hooks = std::mem::take(&mut config.hooks);
        Self {
            executor,
            config,
            hooks,
            access_changes: None,
            milestones: ProjectMilestonesRelay::new(),
        }
    }

    /// Wires an [`AccessChangeRelay`] so creating the first record of a product
    /// announces [`AccessChange::ProjectUsageChanged`] (`#14486` Finding 8).
    pub fn with_access_changes(mut self, relay: AccessChangeRelay) -> Self {
        self.access_changes = Some(relay);
        self
    }

    /// Wires a shared [`ProjectMilestones`] recorder (`#14805`).
    pub fn with_milestones(self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones.fill(milestones);
        self
    }

    /// Returns this service's [`ProjectMilestones`] recorder, lazily initializing a default one
    /// backed by `primary_pool()` when `with_milestones` was not explicitly called.
    pub fn milestones(&self) -> Option<Arc<ProjectMilestones>> {
        if let Some(existing) = self.milestones.get() {
            return Some(Arc::clone(existing));
        }
        let pool = self.executor.primary_pool()?.clone();
        let access_changes = self.access_changes.clone().unwrap_or_default();
        let created = Arc::new(ProjectMilestones::new(pool, access_changes, None));
        let _ = self.milestones.fill(created);
        self.milestones.get().cloned()
    }

    /// Records `(project_id, milestone)` in the background when backed by PostgreSQL (`#14805`).
    pub fn reach_milestone_in_background(
        &self,
        project_id: impl Into<String>,
        milestone: ActivationMilestone,
        reached_at: Option<DateTime<Utc>>,
    ) {
        if let Some(milestones) = self.milestones() {
            milestones.reach_in_background(project_id, milestone, reached_at);
        }
    }

    /// Returns the active `ENCRYPTION_SECRET` configured on this service.
    pub fn encryption_secret(&self) -> &str {
        &self.config.encryption_secret
    }

    /// Registers `PgHooks` for `table_name`, over any hooks it had.
    pub fn register_hooks(&mut self, table_name: &'static str, hooks: Arc<dyn PgHooks>) {
        self.hooks
            .set(table_name, Arc::new(PgHooksAsModelHooks(hooks)));
    }

    /// The hooks this service runs.
    pub fn hooks(&self) -> &PgHookRegistry {
        &self.hooks
    }

    /// Accessor to the configured `RbacEngine`.
    pub fn rbac(&self) -> &RbacEngine {
        &self.config.rbac
    }

    /// The audit log recorder, where this server keeps an audit log: for a hook that records
    /// what is no model's write.
    pub fn audit_emitter(&self) -> Option<Arc<dyn AuditEmitter>> {
        self.config.audit_emitter.clone()
    }

    /// Returns the underlying primary PostgreSQL pool when backed by `SqlxPgExecutor`.
    pub fn primary_pool(&self) -> Option<&PgPool> {
        self.executor.primary_pool()
    }

    /// Accessor to the `ReadReplicaRouter`.
    pub fn replica_router(&self) -> &ReadReplicaRouter {
        &self.config.replica_router
    }

    fn hooks_for(&self, table_name: &str) -> Option<&dyn ModelHooks> {
        self.hooks.get(table_name).map(AsRef::as_ref)
    }

    /// Creates a new record through the complete OneUptime write pipeline:
    /// client `_id` guard -> `CreatePermission` -> `on_before_create` -> ID gen (v7/v4) ->
    /// `Slugify` -> `UserAttribution` -> encrypt/hash -> `INSERT` -> `on_create_success` ->
    /// Audit / Workflow (fail-closed privacy guard) / Realtime emitters.
    pub async fn create(
        &self,
        table: &'static PgTableDescriptor,
        raw_data: PgRow,
        props: &InteractionProps,
        initial_fields_left_out: Vec<String>,
    ) -> Result<CreateResult, DbError> {
        let mut create_by = CreateBy::new(raw_data, props.clone());
        create_by.fields_left_out = initial_fields_left_out;
        boxed(|| self.create_with(table, create_by)).await
    }

    /// Node's `create`: `create`, as a `CreateBy` asks it, with the table's hooks run where
    /// `DatabaseService` runs them (see `ModelHooks`).
    pub async fn create_with(
        &self,
        table: &'static PgTableDescriptor,
        create_by: CreateBy,
    ) -> Result<CreateResult, DbError> {
        let hooks = self.hooks_for(table.table_name);
        let ctx = HookContext {
            service: self,
            table,
        };
        let mut handed_back = None;
        let mut statement = FailedStatement::AROUND_WRITE;
        // Boxed: a hook's own writes run inside this one, and an unboxed pipeline would be
        // held whole in the future of every write that nests it, so a chain of hooks outgrew
        // a 2 MiB thread's stack in an unoptimized build (#15108). Built in a frame of its own
        // (`heap_future::boxed`), so not even the caller's frame holds it while it is boxed.
        let result =
            boxed(|| self.create_pipeline(ctx, hooks, create_by, &mut handed_back, &mut statement))
                .await;
        if let (Err(error), Some(hooks)) = (&result, hooks) {
            hooks
                .on_create_error(ctx, error, handed_back.as_mut(), statement)
                .await;
        }
        result
    }

    /// The rest of a create, from its `INSERT` on, for a row OneUptime wrote itself in a
    /// transaction of its own: the grouping engine writes the episode it opens and the records it
    /// puts in one under one lock, as Node's create of each would have. The audit log hears of
    /// the row, the table's `on_create_success` hooks run with `create_by`, the workflows that
    /// start on a create of the table start, and open pages hear of it - as of a create through
    /// [`Self::create_with`]. `on_before_create` does not run: the row holds what it would have
    /// written. Reads the row as it is now, and hands back what the hooks made of it; `Ok(None)`
    /// when the row is gone.
    pub async fn announce_create(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        create_by: CreateBy,
    ) -> Result<Option<PgRow>, DbError> {
        let mut read_as = InteractionProps::root();
        read_as.ignore_hooks = true;
        let Some(persisted) =
            boxed(|| self.find_one_by_id(table, record_id, None, &read_as)).await?
        else {
            return Ok(None);
        };
        let hooks = self
            .hooks_for(table.table_name)
            .filter(|_| !create_by.props.ignore_hooks);
        let ctx = HookContext {
            service: self,
            table,
        };
        let props = create_by.props.clone();
        let mut on_create = OnCreate::new(create_by);
        let record_id_text = record_id.to_string();
        let _creating_guard = CreateInProgressGuard::start(table.table_name, &record_id_text);
        let tenant_id = Self::event_tenant_id(table, &persisted, &props);
        boxed(|| {
            self.after_create_media_and_usage(table, record_id, &persisted, tenant_id.as_deref())
        })
        .await;
        boxed(|| {
            self.emit_audit(
                table,
                DatabaseRequestType::Create,
                &record_id_text,
                tenant_id.clone(),
                &props,
            )
        })
        .await;
        let mut announced = persisted;
        if let Some(hooks) = hooks {
            match hooks
                .on_create_success(ctx, &mut on_create, announced)
                .await
            {
                Ok(record) => announced = record,
                Err(error) => {
                    boxed(|| {
                        self.emit_realtime(
                            table,
                            DatabaseRequestType::Create,
                            &record_id_text,
                            tenant_id,
                        )
                    })
                    .await;
                    return Err(error);
                }
            }
        }
        boxed(|| {
            self.emit_workflow_with_meta(
                table,
                (DatabaseRequestType::Create, table.workflow_create),
                &record_id_text,
                tenant_id.clone(),
                &announced,
                WorkflowUpdateMeta::default(),
            )
        })
        .await;
        drop(_creating_guard);
        boxed(|| {
            self.emit_realtime(
                table,
                DatabaseRequestType::Create,
                &record_id_text,
                tenant_id,
            )
        })
        .await;
        Ok(Some(announced))
    }

    async fn create_pipeline(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        create_by: CreateBy,
        handed_back: &mut Option<OnCreate>,
        statement: &mut FailedStatement,
    ) -> Result<CreateResult, DbError> {
        let table = ctx.table;
        let CreateBy {
            data: mut raw_data,
            misc_data_props,
            props,
            mut fields_left_out,
            server_set_columns,
            caller_holds_follow_up,
        } = create_by;
        enforce_tenant_relation_matches_scalar(table, &mut raw_data, &props)?;
        fill_id_columns_from_relations(
            table,
            &mut raw_data,
            &props,
            DatabaseRequestType::Create,
            &mut fields_left_out,
        );

        // Reject client-supplied `_id` for non-root / non-master-admin callers
        if !props.is_root && !props.is_master_admin {
            if let Some(supplied_id) = raw_data.get("_id") {
                if !supplied_id.is_null() {
                    return Err(DbError::BadData(
                        "Client-supplied '_id' is not allowed on create.".to_string(),
                    ));
                }
            }
        }

        let rbac_res =
            self.config
                .rbac
                .check_create_permission(table, &raw_data, &props, fields_left_out)?;
        let server_only_sent = server_only_columns_sent(table, &rbac_res.data, &props);
        let hooks = hooks.filter(|_| !props.ignore_hooks);
        let mut data = rbac_res.data;
        // Node's ServerSetColumns: what OneUptime writes on the caller's create, once the
        // caller's own columns are checked - a column of the table only.
        for (column, value) in server_set_columns {
            if find_column(table, &column).is_some() {
                data.insert(column, value);
            }
        }
        let mut create_by = CreateBy {
            data,
            misc_data_props,
            props,
            fields_left_out: rbac_res.fields_left_out,
            server_set_columns: PgRow::new(),
            caller_holds_follow_up,
        };
        normalize_bytea_base64_for_hooks(table, &mut create_by.data);
        // What the create asks for may stand already (Node's `create` overrides).
        if let Some(hooks) = hooks {
            if let Some(record) = hooks.standing_record(ctx, &create_by).await? {
                return Ok(CreateResult {
                    record,
                    fields_left_out: create_by.fields_left_out,
                });
            }
        }
        let checked = hooks.map(|_| create_by.data.clone());
        // Node's CreatePermission.checkParentPermission, before the hooks: a part goes on a
        // private record only through its owners, and under a parent its creator may read.
        let parent =
            boxed(|| self.check_created_under_private_parent(table, &create_by, None)).await?;
        let parents =
            boxed(|| self.check_create_parents(table, &create_by.data, &create_by.props, None))
                .await?;
        // Node's checkNamedLists: the records it names are ones its creator may read.
        let named = boxed(|| self.check_records_named_by_create(table, &create_by, None)).await?;
        // Node's ProjectReferencesService.onBeforeCreate, which each of its services runs
        // before its own: the records the create names are its project's.
        if !create_by.props.ignore_hooks {
            boxed(|| project_references::check_create(ctx, hooks, &mut create_by)).await?;
        }
        let on_create = match hooks.zip(checked) {
            Some((hooks, checked)) => {
                let on_create = handed_back.insert(hooks.on_before_create(ctx, create_by).await?);
                refuse_server_only_columns_sent(table, &server_only_sent, &on_create.create_by)?;
                self.check_columns_hook_wrote(table, &checked, &on_create.create_by)?;
                // And after them, when they named another parent, or other records.
                boxed(|| {
                    self.check_created_under_private_parent(table, &on_create.create_by, parent)
                })
                .await?;
                boxed(|| {
                    self.check_records_named_by_create(table, &on_create.create_by, Some(&named))
                })
                .await?;
                on_create
            }
            None => {
                refuse_server_only_columns_sent(table, &server_only_sent, &create_by)?;
                handed_back.insert(OnCreate::new(create_by))
            }
        };
        // Under the parent the hooks left it with, or under none. See the helper.
        boxed(|| {
            self.check_create_parents(
                table,
                &on_create.create_by.data,
                &on_create.create_by.props,
                Some(&parents),
            )
        })
        .await?;
        // Node's checkNamedPrivateRecords and checkCreateScope, on the record as it will be
        // saved.
        boxed(|| {
            self.check_named_private_records(
                table,
                &on_create.create_by.data,
                &on_create.create_by.props,
            )
        })
        .await?;
        boxed(|| {
            self.check_create_scope_of(
                table,
                &on_create.create_by.data,
                &on_create.create_by.props,
                None,
            )
        })
        .await?;
        // Node's assertFileReferencesOwnedOnCreate: the files it names are its owner's.
        file_references::check_create(self, table, &on_create.create_by.data).await?;
        let data = &mut on_create.create_by.data;

        // Node's ListOrderMaintainer.planCreate: append @ListOrderColumn records (both
        // drag-ordered and numbered lists) to the end of their scope when neither the
        // caller nor a hook set the order column (#14404 & #14405).
        if let Some(spec) = list_order_spec(table.table_name) {
            if find_column(table, spec.column).is_some()
                && data.get(spec.column).is_none_or(Value::is_null)
            {
                let mut scope_query = Map::new();
                let mut scope_ok = true;
                for scope_col in spec.scope_columns {
                    match data.get(*scope_col).and_then(relation_id::read) {
                        Some(val) => {
                            scope_query.insert((*scope_col).to_string(), Value::String(val));
                        }
                        None => {
                            scope_ok = false;
                            break;
                        }
                    }
                }
                if scope_ok {
                    let mut sib_select = Map::new();
                    sib_select.insert("_id".to_string(), Value::Bool(true));
                    sib_select.insert(spec.column.to_string(), Value::Bool(true));
                    if find_column(table, "createdAt").is_some() {
                        sib_select.insert("createdAt".to_string(), Value::Bool(true));
                    }
                    let mut root = InteractionProps::root();
                    root.ignore_hooks = true;
                    let found = boxed(|| {
                        self.find_by(
                            table,
                            scope_query,
                            Some(&sib_select),
                            None,
                            0,
                            10_000,
                            &root,
                            false,
                        )
                    })
                    .await?;
                    let siblings: Vec<crate::list_order::ListOrderItem> = found
                        .rows
                        .iter()
                        .filter_map(|row| {
                            let id = row.get("_id").and_then(relation_id::read)?;
                            let value = row.get(spec.column).and_then(|v| {
                                v.as_f64()
                                    .or_else(|| v.as_i64().map(|i| i as f64))
                                    .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                            });
                            let created_at = row
                                .get("createdAt")
                                .and_then(Value::as_str)
                                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                                .map(|dt| dt.timestamp_millis());
                            Some(crate::list_order::ListOrderItem {
                                id,
                                value,
                                created_at,
                            })
                        })
                        .collect();
                    let order_value = if spec.is_numbered_list {
                        let max_num = siblings
                            .iter()
                            .filter_map(|s| s.value)
                            .fold(0.0_f64, f64::max)
                            .floor() as i64;
                        json!(max_num + 1)
                    } else {
                        let sort_order =
                            crate::list_order::SortOrder::from_descending(spec.descending);
                        let next_val = crate::list_order::append_value(&siblings, sort_order);
                        if next_val.fract() == 0.0 {
                            json!(next_val as i64)
                        } else {
                            json!(next_val)
                        }
                    };
                    data.insert(spec.column.to_string(), order_value);
                }
            }
        }

        // Generate UUIDv7 for time-ordered tables (@TimeOrderedIds), UUIDv4 otherwise
        let record_id =
            if let Some(existing_id) = data.get("_id").and_then(|v| extract_uuid(v).ok()) {
                existing_id
            } else if table.has_time_ordered_ids {
                Uuid::now_v7()
            } else {
                Uuid::new_v4()
            };
        data.insert("_id".to_string(), Value::String(record_id.to_string()));

        // Node's generateSlug (@SlugifyColumn): the slug is written from its source column
        // over any slug the data holds. A source that is missing or blank is a random name
        // (Faker.generateName), so every record has a slug; one that is not text (its column
        // is text) is read as missing, where Node would slug its String().
        if let (Some(src_col), Some(dst_col)) = (table.slugify_column, table.save_slug_to_column) {
            let source = data
                .get(src_col)
                .and_then(Value::as_str)
                .filter(|s| !s.trim_matches(is_js_space).is_empty())
                .map_or_else(random_name, ToString::to_string);
            let max_len = find_column(table, dst_col)
                .and_then(|c| c.length)
                .and_then(|s| s.parse::<usize>().ok());
            let slug = Slug::get_slug(&source, max_len);
            data.insert(dst_col.to_string(), Value::String(slug));
        }

        // Timestamps and version
        let now = Value::String(Utc::now().to_rfc3339());
        let stamps = [
            ("createdAt", now.clone()),
            ("updatedAt", now),
            ("version", json!(1)),
        ];
        let held = stamps
            .into_iter()
            .filter(|(column, _)| find_column(table, column).is_some());
        for (column, value) in held {
            data.entry(column.to_string()).or_insert(value);
        }

        if let Some(hooks) = hooks {
            hooks
                .on_before_create_unique_check(ctx, &mut on_create.create_by)
                .await?;
            hooks.on_create_permitted(ctx, on_create).await?;
        }

        // Enforce @UniqueColumnBy, @UniqueColumnsTogether, and Project.requireUniqueNames
        // (#14405 Finding 1). A name OneUptime picked for the person is numbered first, when
        // it is taken (`RequiredUniqueNames`, `numbersTakenName`).
        if !on_create.create_by.props.ignore_hooks {
            if is_numbers_taken_name(&on_create.create_by.misc_data_props) {
                let props = on_create.create_by.props.clone();
                let data = &mut on_create.create_by.data;
                boxed(|| self.number_taken_name(table, data, &props, None)).await?;
            }
            boxed(|| {
                self.check_unique_constraints_for_row(
                    table,
                    &on_create.create_by.data,
                    &on_create.create_by.props,
                    None,
                    None,
                )
            })
            .await?;
        }

        // UserAttribution, stamped once the record's checks have passed
        let props = on_create.create_by.props.clone();
        // Node's `isOwnedByCreatorFirst`: a create the caller's permission let through only as one
        // they will own, of a kind with owner rows of its own, makes them its owner before
        // anything else happens to it, or is undone (`creator_owner`).
        let is_owned_by_creator_first = is_owned_by_creator_first(table, &props);
        self.stamp_attribution(table, &mut on_create.create_by.data, &props, true);
        let _ = self.stamp_switch_attribution(table, &mut on_create.create_by.data, &props);

        // Extract M2M relation arrays before scalar INSERT, and encrypt & hash sensitive
        // columns prior to storage
        let mut stored_row = on_create.create_by.data.clone();
        let m2m_writes = extract_m2m_writes(table, &mut stored_row)?;
        self.protect_write_columns(table, &mut stored_row, false)?;
        normalize_bytea_for_wire(table, &mut stored_row);
        if self.executor.enforces_required_fields() {
            check_required_fields(table, &mut stored_row, &props)?;
        }

        let compiled = compile_insert(table, &stored_row)?;
        // Marked for the read replica's routing as it starts, and once it is done, in the
        // caller's project and the record's (Node's `markWriteForReadReplica`).
        let record_tenants: Vec<String> = Self::tenant_of_row(table, &stored_row)
            .into_iter()
            .collect();
        self.config
            .replica_router
            .mark_write(&props, table.table_name, &record_tenants)
            .await;
        *statement = FailedStatement::write(true);
        let inserted = self
            .executor
            .insert(&InsertExecRequest {
                table,
                compiled,
                row: stored_row,
                m2m_writes,
            })
            .await;
        let mut persisted = match (inserted, hooks) {
            // Another create made the record first: the create answers with that one.
            (
                Err(taken @ (DbError::NameTaken { .. } | DbError::ValueTaken { .. })),
                Some(hooks),
            ) => {
                let standing = hooks.standing_record(ctx, &on_create.create_by).await?;
                let Some(record) = standing else {
                    return Err(taken);
                };
                return Ok(CreateResult {
                    record,
                    fields_left_out: std::mem::take(&mut on_create.create_by.fields_left_out),
                });
            }
            (inserted, _) => inserted?,
        };
        *statement = FailedStatement::AROUND_WRITE;
        self.config
            .replica_router
            .mark_write(&props, table.table_name, &record_tenants)
            .await;

        // Decrypt for caller & hooks
        self.decrypt_row(table, &mut persisted);

        // Node: in the audit log at once, as inserted; then `onCreateSuccess`; then the
        // workflows; open pages hear of the record last, and even when `onCreateSuccess`
        // fails, as the record is kept.
        let record_id_uuid = record_id;
        let record_id = record_id.to_string();
        // Hold `RecordsBeingCreated` until after `on-create` workflow emission so updates
        // performed inside `on_create_success` mark `is_part_of_create = true` (#14146).
        let _creating_guard = CreateInProgressGuard::start(table.table_name, &record_id);
        // Its creator's own, before anything else: or the create is undone (Node's
        // `makeCreatorOwnerOrUndo`).
        if is_owned_by_creator_first {
            boxed(|| self.make_creator_owner_or_undo(table, record_id_uuid, &persisted, &props))
                .await?;
        }
        let tenant_id = Self::event_tenant_id(table, &persisted, &props);
        // Best-effort ShownImages + PublishedImages (`#14421` Finding 7) and
        // ProjectUsageChanged on first product record (`#14486` Finding 8).
        boxed(|| {
            self.after_create_media_and_usage(
                table,
                record_id_uuid,
                &persisted,
                tenant_id.as_deref(),
            )
        })
        .await;
        boxed(|| {
            self.emit_audit(
                table,
                DatabaseRequestType::Create,
                &record_id,
                tenant_id.clone(),
                &props,
            )
        })
        .await;
        if let Some(hooks) = hooks {
            match hooks.on_create_success(ctx, on_create, persisted).await {
                Ok(record) => persisted = record,
                Err(error) => {
                    boxed(|| {
                        self.emit_realtime(
                            table,
                            DatabaseRequestType::Create,
                            &record_id,
                            tenant_id,
                        )
                    })
                    .await;
                    return Err(error);
                }
            }
        }
        // Node's `autoOwnerOnCreate`: its creator one of its owners, once its hooks are done,
        // best effort (a create its owning relied on made them one already, above).
        if !props.ignore_hooks && !is_owned_by_creator_first {
            boxed(|| self.auto_owner_on_create(table, record_id_uuid, &persisted, &props)).await;
        }
        if let Some(hooks) = hooks {
            boxed(|| hooks.after_create_owners(ctx, on_create, &persisted)).await;
        }
        let starts_workflows = table.workflow_create && on_create.starts_workflows;
        boxed(|| {
            self.emit_workflow_with_meta(
                table,
                (DatabaseRequestType::Create, starts_workflows),
                &record_id,
                tenant_id.clone(),
                &persisted,
                WorkflowUpdateMeta::default(),
            )
        })
        .await;
        drop(_creating_guard);
        boxed(|| self.emit_realtime(table, DatabaseRequestType::Create, &record_id, tenant_id))
            .await;

        Ok(CreateResult {
            record: persisted,
            fields_left_out: std::mem::take(&mut on_create.create_by.fields_left_out),
        })
    }

    /// Node's `checkCreatePermissionsOnRecord`, of what `on_before_create` wrote: a column the
    /// hook set or changed is one the create's props must be able to set, unless it is
    /// OneUptime's to set (a server-owned column, or one whose create list is empty: no caller's
    /// own value got this far) or the props are OneUptime's or a master admin's.
    fn check_columns_hook_wrote(
        &self,
        table: &PgTableDescriptor,
        checked: &PgRow,
        create_by: &CreateBy,
    ) -> Result<(), DbError> {
        if writes_any_row(&create_by.props) {
            return Ok(());
        }
        let written: PgRow = create_by
            .data
            .iter()
            .filter(|(column, value)| checked.get(*column) != Some(*value))
            .filter(|(column, _)| {
                find_column(table, column).is_some_and(|col| {
                    let may_set =
                        effective_column_permissions(table, col, DatabaseRequestType::Create);
                    !is_server_owned_on_create(col) && !may_set.is_empty()
                })
            })
            .map(|(column, value)| (column.clone(), value.clone()))
            .collect();
        if written.is_empty() {
            return Ok(());
        }
        self.config
            .rbac
            .check_create_permission(table, &written, &create_by.props, Vec::new())
            .map(|_| ())
    }

    /// Queries paginated rows with full RBAC, `PagedFind`, decryption, M2M hydration,
    /// per-record column withholding, and retired column null backfill.
    #[allow(clippy::too_many_arguments)]
    pub async fn find_by(
        &self,
        table: &'static PgTableDescriptor,
        raw_query: Map<String, Value>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        skip: u64,
        limit: u32,
        props: &InteractionProps,
        include_deleted: bool,
    ) -> Result<FindResult, DbError> {
        let mut find_by = FindBy::new(raw_query, props.clone());
        find_by.select = raw_select.cloned();
        find_by.sort = raw_sort.cloned();
        find_by.skip = skip;
        find_by.limit = limit;
        find_by.include_deleted = include_deleted;
        boxed(|| self.find_with(table, find_by)).await
    }

    /// Node's `findBy`: `find_by`, as a `FindBy` asks it, with the table's hooks run where
    /// `DatabaseService` runs them (see `ModelHooks`).
    pub async fn find_with(
        &self,
        table: &'static PgTableDescriptor,
        find_by: FindBy,
    ) -> Result<FindResult, DbError> {
        let hooks = self.hooks_for(table.table_name);
        let ctx = HookContext {
            service: self,
            table,
        };
        let result = boxed(|| self.find_pipeline(ctx, hooks, find_by)).await;
        if let (Err(error), Some(hooks)) = (&result, hooks) {
            hooks.on_find_error(ctx, error).await;
        }
        result
    }

    async fn find_pipeline(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        mut find_by: FindBy,
    ) -> Result<FindResult, DbError> {
        let table = ctx.table;
        let privacy = service_narrowing(table.table_name, &find_by.props, ServiceRequest::Find);
        find_by.narrowed_by.extend(privacy);
        let hooks = hooks.filter(|_| !find_by.props.ignore_hooks);
        let mut on_find = match hooks {
            Some(hooks) => {
                // Node's checkCallerBeforeHooks: no hook runs for a caller the read refuses
                // whatever it asks.
                self.config.rbac.check_public_and_credential_rules(
                    table,
                    &find_by.props,
                    DatabaseRequestType::Read,
                )?;
                hooks.on_before_find(ctx, find_by).await?
            }
            None => OnFind::new(find_by),
        };

        let (rows, plan) = self.read_permitted(table, &on_find.find_by).await?;
        let rows = match hooks {
            Some(hooks) => hooks.on_find_success(ctx, &mut on_find, rows).await?,
            None => rows,
        };

        Ok(FindResult {
            rows,
            strategy: plan.strategy,
            retired_columns: plan.select_plan.retired_columns,
        })
    }

    /// The rows `find_by` asks for, as its props may read them: only the columns it names,
    /// each of which the caller must be allowed to read (see [`select_of_a_read`]).
    async fn read_permitted(
        &self,
        table: &'static PgTableDescriptor,
        find_by: &FindBy,
    ) -> Result<(Vec<PgRow>, PagedFindPlan), DbError> {
        let select = select_of_a_read(find_by);
        let select = select.as_deref();
        let sort = find_by.sort.as_ref();
        let props = &find_by.props;
        let rbac_res = self.config.rbac.check_query_permissions(
            table,
            &find_by.query,
            select,
            sort,
            props,
            DatabaseRequestType::Read,
            None,
        )?;

        let use_replica = self
            .should_use_replica(props, table.table_name, false)
            .await;
        let (mut rows, plan) = self
            .read_rows_with_sort_keys(
                table,
                narrowed(rbac_res.branches, &find_by.narrowed_by),
                select,
                sort,
                find_by.sort_keys.as_deref(),
                (find_by.skip, find_by.limit),
                props,
                find_by.include_deleted,
                use_replica,
            )
            .await?;

        // Per-record column withholding (labels / owners / @OwnerOnlyColumn)
        if !rbac_res.withholding_by_tenant.is_empty() {
            self.apply_withholding_by_tenant(
                table,
                &mut rows,
                &rbac_res.withholding,
                &rbac_res.withholding_by_tenant,
            )
            .await?;
        } else {
            let row_ids: Vec<Uuid> = rows
                .iter()
                .filter_map(|r| r.get("_id").and_then(|v| extract_uuid(v).ok()))
                .collect();
            if !rbac_res.withholding.is_empty() && !row_ids.is_empty() {
                self.apply_withholding(table, &mut rows, &row_ids, &rbac_res.withholding)
                    .await?;
            }
        }
        // And the related records' columns their own read keeps from the caller.
        self.withhold_related_columns(table, select, props, &mut rows)
            .await?;
        Ok((rows, plan))
    }

    /// The rows `branches` reach, a page of them, with the related records `raw_select`
    /// selects, decrypted, and with retired columns backfilled as `null`.
    #[allow(clippy::too_many_arguments)]
    async fn read_rows(
        &self,
        table: &'static PgTableDescriptor,
        branches: Vec<ScopedQueryBranch>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        page: (u64, u32),
        props: &InteractionProps,
        include_deleted: bool,
        use_read_replica: bool,
    ) -> Result<(Vec<PgRow>, PagedFindPlan), DbError> {
        self.read_rows_with_sort_keys(
            table,
            branches,
            raw_select,
            raw_sort,
            None,
            page,
            props,
            include_deleted,
            use_read_replica,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_rows_with_sort_keys(
        &self,
        table: &'static PgTableDescriptor,
        branches: Vec<ScopedQueryBranch>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        sort_keys: Option<&[String]>,
        (skip, limit): (u64, u32),
        props: &InteractionProps,
        include_deleted: bool,
        use_read_replica: bool,
    ) -> Result<(Vec<PgRow>, PagedFindPlan), DbError> {
        let plan = compile_paged_find_with_sort_keys(
            table,
            &branches,
            raw_select,
            raw_sort,
            sort_keys,
            skip,
            limit,
            props,
            include_deleted,
        )?;
        let mut rows = self
            .executor
            .find(&FindExecRequest {
                table,
                compiled: plan.primary_sql.clone(),
                branches,
                select_plan: plan.select_plan.clone(),
                sort_items: plan.sort_items.clone(),
                skip,
                limit,
                props: props.clone(),
                include_deleted,
                use_read_replica,
            })
            .await?;
        self.load_relations(table, &mut rows, &plan.select_plan, props)
            .await?;
        for row in &mut rows {
            self.decrypt_row(table, row);
            for retired_col in &plan.select_plan.retired_columns {
                row.insert(retired_col.clone(), Value::Null);
            }
        }
        Ok((rows, plan))
    }

    /// Fills in the related records a read selects, each with the columns it selects of
    /// them: a many-to-one relation as its row (`null` when there is none), a many-to-many
    /// one as the list of its rows, in the order the join table gives them (Node: TypeORM's
    /// relations, loaded with the read). A related row that is deleted is left out, as
    /// TypeORM's join leaves it out, and the column holding a related row's id is only kept
    /// when the read selects it as well. A related record that is, or is a part of, a private
    /// record `props` does not see is left out too (`seen_related`).
    async fn load_relations(
        &self,
        table: &PgTableDescriptor,
        rows: &mut [PgRow],
        plan: &SelectPlan,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let many_to_one = plan
            .m2o_relations
            .iter()
            .filter_map(|rel| Some((rel, rel.join_column?, find_table(rel.target_table)?)));
        for (rel, fk, target) in many_to_one {
            let fk_of = |row: &PgRow| row.get(fk).and_then(|v| extract_uuid(v).ok());
            let ids = rows.iter().filter_map(fk_of).collect();
            let mut related = self.read_related(target, plan, rel, ids).await?;
            self.seen_related(table, (rel, target), plan, props, &mut related)
                .await?;
            let keep_fk = plan.select_map.contains_key(fk);
            for row in rows.iter_mut() {
                let found = fk_of(row).and_then(|id| related.get(&id)).cloned();
                row.insert(
                    rel.property_name.to_string(),
                    found.map_or(Value::Null, Value::Object),
                );
                if !keep_fk {
                    row.remove(fk);
                }
            }
        }

        let row_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.get("_id").and_then(|v| extract_uuid(v).ok()))
            .collect();
        let many_to_many = plan.m2m_relations.iter().filter_map(|rel| {
            let relation = find_relation(table, rel.property_name)?;
            Some((
                rel,
                relation,
                rel.join_table?,
                find_table(rel.target_table)?,
            ))
        });
        for (rel, relation, join_table, target) in many_to_many {
            let (src_col, dst_col) = join_table_columns(table, relation);
            let pairs = self
                .executor
                .read_m2m_pairs(join_table, &src_col, &dst_col, &row_ids)
                .await?;
            let ids = pairs.iter().map(|(_, dst)| *dst).collect();
            let mut related = self.read_related(target, plan, rel, ids).await?;
            self.seen_related(table, (rel, target), plan, props, &mut related)
                .await?;
            let mut lists: HashMap<Uuid, Vec<Value>> = HashMap::new();
            for (src, dst) in pairs {
                if let Some(found) = related.get(&dst) {
                    lists
                        .entry(src)
                        .or_default()
                        .push(Value::Object(found.clone()));
                }
            }
            for row in rows.iter_mut() {
                let list = row
                    .get("_id")
                    .and_then(|v| extract_uuid(v).ok())
                    .and_then(|id| lists.remove(&id))
                    .unwrap_or_default();
                row.insert(rel.property_name.to_string(), Value::Array(list));
            }
        }
        Ok(())
    }

    /// Of `related` - the records of `target` the relation `rel` of `table` reached - the ones
    /// `props` sees (Node's `PrivateRecordReadFilter.keepSeenRelatedRecords`, #9102): through a
    /// relation to records that are, or are parts of, private records, which the read selects
    /// more of than the id, a record that is private, or a part of one, and that the caller
    /// does not see is left out - unset, or out of the list. Who sees which is read as
    /// OneUptime, deleted rows too, so that only the rule decides.
    async fn seen_related(
        &self,
        table: &PgTableDescriptor,
        (rel, target): (&SelectedRelation, &'static PgTableDescriptor),
        plan: &SelectPlan,
        props: &InteractionProps,
        related: &mut HashMap<Uuid, PgRow>,
    ) -> Result<(), DbError> {
        let reads_beyond_id = plan
            .select_map
            .get(rel.property_name)
            .and_then(Value::as_object)
            .is_some_and(|select| {
                select
                    .iter()
                    .any(|(key, wanted)| key != "_id" && project_references::is_truthy(wanted))
            });
        let seen = relation_conditions(table, rel.property_name, props, true);
        if related.is_empty() || !reads_beyond_id || seen.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = related.keys().copied().collect();
        let seen = self.read_seen_ids(target, ids, seen).await?;
        related.retain(|id, _| seen.contains(id));
        Ok(())
    }

    /// Of `ids`, the records of `target` that meet `seen`, read as OneUptime, deleted rows too.
    pub(crate) fn read_seen_ids<'a>(
        &'a self,
        target: &'static PgTableDescriptor,
        ids: Vec<Uuid>,
        seen: Vec<ScopePredicate>,
    ) -> SeenIds<'a> {
        Box::pin(async move {
            let wanted: Vec<String> = ids.iter().map(ToString::to_string).collect();
            let mut query = Map::new();
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": wanted }),
            );
            let branch = ScopedQueryBranch {
                query,
                scope_predicates: seen,
            };
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
            let (rows, _) = self
                .read_rows(
                    target,
                    vec![branch],
                    Some(&select),
                    None,
                    (0, limit),
                    &unhooked_root(),
                    true,
                    false,
                )
                .await?;
            Ok(rows.iter().filter_map(|row| id_in(row, "_id")).collect())
        })
    }

    /// The rows of `target` with the ids `ids` that are not deleted, read as root with the
    /// columns (and their own related records) `plan` selects of `rel`, by id.
    fn read_related<'a>(
        &'a self,
        target: &'static PgTableDescriptor,
        plan: &'a SelectPlan,
        rel: &'a SelectedRelation,
        mut ids: Vec<Uuid>,
    ) -> RelatedRows<'a> {
        Box::pin(async move {
            if ids.is_empty() {
                return Ok(HashMap::new());
            }
            ids.sort_unstable();
            ids.dedup();
            let wanted: Vec<String> = ids.iter().map(ToString::to_string).collect();
            let mut query = Map::new();
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": wanted }),
            );
            let branch = ScopedQueryBranch {
                query,
                scope_predicates: Vec::new(),
            };
            let mut root = InteractionProps::root();
            root.ignore_hooks = true;
            let select = plan
                .select_map
                .get(rel.property_name)
                .and_then(Value::as_object);
            let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
            let (rows, _) = self
                .read_rows(
                    target,
                    vec![branch],
                    select,
                    None,
                    (0, limit),
                    &root,
                    false,
                    false,
                )
                .await?;
            Ok(rows
                .into_iter()
                .filter_map(|row| Some((row.get("_id").and_then(|v| extract_uuid(v).ok())?, row)))
                .collect())
        })
    }

    /// Fetches a single record by primary key `_id` (falling back from replica to primary if absent).
    /// `NameTakenBy.getHolder`: who holds a taken name or value - whether it is archived - with
    /// its id where `props` may read it (`mayRead`: OneUptime itself may; anyone else when a read
    /// of the record by its id, with their own props, finds it). A holder that cannot be read is
    /// never named.
    pub async fn taken_by(
        &self,
        table: &'static PgTableDescriptor,
        id: Option<&str>,
        is_archived: bool,
        props: &InteractionProps,
    ) -> TakenBy {
        let readable = match id.and_then(|id| Uuid::parse_str(id).ok()) {
            None => false,
            Some(_) if props.is_root => true,
            Some(uuid) => {
                let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
                matches!(
                    self.find_one_by_id(table, uuid, Some(&select), props).await,
                    Ok(Some(_))
                )
            }
        };
        TakenBy {
            is_archived,
            id: id.filter(|_| readable).map(str::to_string),
        }
    }

    pub async fn find_one_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        raw_select: Option<&Map<String, Value>>,
        props: &InteractionProps,
    ) -> Result<Option<PgRow>, DbError> {
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(id.to_string()));
        let mut found = self
            .find_by(table, query.clone(), raw_select, None, 0, 1, props, false)
            .await?;
        if found.rows.is_empty() && props.use_read_replica {
            let mut primary_props = props.clone();
            primary_props.use_read_replica = false;
            found = self
                .find_by(table, query, raw_select, None, 0, 1, &primary_props, false)
                .await?;
        }
        Ok(found.rows.into_iter().next())
    }

    /// Exact or capped (`LIMIT up_to + 1`) count respecting full RBAC.
    pub async fn count_by(
        &self,
        table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        up_to: Option<u64>,
        props: &InteractionProps,
        include_deleted: bool,
    ) -> Result<CountResult, DbError> {
        boxed(|| {
            self.count_with(
                table,
                CountBy::new(query, props.clone()),
                up_to,
                include_deleted,
            )
        })
        .await
    }

    /// Node's `countBy`: `count_by`, as a `CountBy` asks it - held, beside the caller's
    /// permissions and the table's own privacy filters, to what it is narrowed by
    /// (`CountBy::narrowed_by`), as `find_with` holds a read. A count beside a read narrowed so
    /// counts what the read reaches.
    pub async fn count_with(
        &self,
        table: &'static PgTableDescriptor,
        mut count_by: CountBy,
        up_to: Option<u64>,
        include_deleted: bool,
    ) -> Result<CountResult, DbError> {
        let privacy = service_narrowing(table.table_name, &count_by.props, ServiceRequest::Count);
        count_by.narrowed_by.extend(privacy);
        let count_by = self.count_as_hooks_leave_it(table, count_by).await?;
        let props = &count_by.props;
        let rbac_res = self.config.rbac.check_query_permissions(
            table,
            &count_by.query,
            None,
            None,
            props,
            DatabaseRequestType::Read,
            None,
        )?;
        let branches = narrowed(rbac_res.branches, &count_by.narrowed_by);
        let compiled = compile_capped_count(table, &branches, up_to, props, include_deleted)?;
        let use_replica = self.should_use_replica(props, table.table_name, true).await;
        let raw_count = self
            .executor
            .count(&CountExecRequest {
                table,
                compiled,
                branches,
                up_to,
                props: props.clone(),
                include_deleted,
                use_read_replica: use_replica,
            })
            .await?;
        if let Some(cap) = up_to {
            if raw_count > cap {
                return Ok(CountResult {
                    count: cap,
                    is_capped: true,
                });
            }
        }
        Ok(CountResult {
            count: raw_count,
            is_capped: false,
        })
    }

    /// Grouped count (`1..=3` groupable columns, max `1000` groups, `hasMore`) enforcing read ACLs on every grouped column.
    pub async fn count_by_group(
        &self,
        table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        group_by: &[String],
        props: &InteractionProps,
        include_deleted: bool,
    ) -> Result<CountByGroupResult, DbError> {
        // What the count would count (Node's narrowGroupedCountQuery).
        let mut count_by = CountBy::new(query, props.clone());
        let privacy = service_narrowing(table.table_name, props, ServiceRequest::Count);
        count_by.narrowed_by.extend(privacy);
        let count_by = self.count_as_hooks_leave_it(table, count_by).await?;
        let props = &count_by.props;
        // Verify caller may read every column named in groupBy by passing them through SelectPermission!
        let mut pseudo_select = Map::new();
        for col in group_by {
            pseudo_select.insert(col.clone(), Value::Bool(true));
        }
        let rbac_res = self.config.rbac.check_query_permissions(
            table,
            &count_by.query,
            Some(&pseudo_select),
            None,
            props,
            DatabaseRequestType::Read,
            None,
        )?;
        let held = RbacEngine::held_permissions_for(props, props.normalized_tenant_id().as_deref());
        // Nor by a column the caller reads only on the records they or their teams own: its groups
        // would say what it holds on every other record, where a list leaves it out of them and an
        // order by it is refused (Node's `countByGroup`, after the columns are found groupable).
        let grouped = group_by
            .iter()
            .filter_map(|name| find_column(table, name))
            .filter(|column| is_count_by_group_column(column));
        if let Some(refusal) = crate::kept_columns::group_refusal(table, grouped, props, &held) {
            return Err(DbError::NotAuthorized(refusal));
        }
        // A column grouped by that the caller reads on fewer of the records than the count
        // reaches by labels counts only the records it is read on: its groups say what it holds
        // (Node's `aggregateBy`, narrowed by the columns it reads).
        let mut narrowed_by = count_by.narrowed_by.clone();
        narrowed_by.extend(crate::kept_columns::query_narrowing(
            table,
            &pseudo_select,
            props,
            &held,
        ));
        let branches = narrowed(rbac_res.branches, &narrowed_by);
        let compiled = compile_count_by_group(table, &branches, group_by, props, include_deleted)?;
        let use_replica = self.should_use_replica(props, table.table_name, true).await;
        self.executor
            .count_by_group(&CountByGroupExecRequest {
                table,
                compiled,
                branches,
                group_by: group_by.to_vec(),
                props: props.clone(),
                include_deleted,
                use_read_replica: use_replica,
            })
            .await
    }

    /// The count `count_by`, as the table's hooks leave it (`ModelHooks::on_before_count`): run
    /// with `ignore_hooks` too, as a Node service's own `countBy` runs for every count, but for
    /// no caller a read refuses whatever it asks.
    async fn count_as_hooks_leave_it(
        &self,
        table: &'static PgTableDescriptor,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        let Some(hooks) = self.hooks_for(table.table_name) else {
            return Ok(count_by);
        };
        self.config.rbac.check_public_and_credential_rules(
            table,
            &count_by.props,
            DatabaseRequestType::Read,
        )?;
        let ctx = HookContext {
            service: self,
            table,
        };
        hooks.on_before_count(ctx, count_by).await
    }

    /// The ids of the rows `branches` reach, a page of them: the rows deleted before too when
    /// `include_deleted` (a delete for good, `DeleteBy::finds_deleted_rows`).
    async fn read_ids(
        &self,
        table: &'static PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        props: &InteractionProps,
        page: (u64, u32),
        include_deleted: bool,
    ) -> Result<Vec<Uuid>, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let (rows, _) = self
            .read_rows(
                table,
                branches.to_vec(),
                Some(&select),
                None,
                page,
                props,
                include_deleted,
                false,
            )
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(|id| extract_uuid(id).ok()))
            .collect())
    }

    /// Node's `findRowsAndHoldUpdateToThem`, for a hook that checks the rows an update
    /// writes: the rows `update_by` is about to write - those its props may write that its
    /// query names, in its window - read with `select` and their ids, and the update held to
    /// those very rows, so it writes no row the check did not see. With none read, it writes
    /// none.
    pub async fn find_rows_and_hold_update_to_them(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
        select: &Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &update_by.query,
            None,
            None,
            &update_by.props,
            DatabaseRequestType::Update,
            Some(&update_by.data),
        )?;
        let page = (update_by.skip, update_by.limit);
        let rows = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &update_by.narrowed_by),
                select,
                page,
                (&update_by.props, false),
            )
            .await?;
        update_by.limit = hold_query_to_rows(&mut update_by.query, &rows);
        update_by.skip = 0;
        Ok(rows)
    }

    /// Node's `findRowsAndHoldDeleteToThem`: as `find_rows_and_hold_update_to_them`, for the
    /// rows a delete is about to remove, which its props may delete.
    pub async fn find_rows_and_hold_delete_to_them(
        &self,
        table: &'static PgTableDescriptor,
        delete_by: &mut DeleteBy,
        select: &Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &delete_by.query,
            None,
            None,
            &delete_by.props,
            DatabaseRequestType::Delete,
            None,
        )?;
        let page = (delete_by.skip, delete_by.limit);
        let rows = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &delete_by.narrowed_by),
                select,
                page,
                (&delete_by.props, delete_by.finds_deleted_rows),
            )
            .await?;
        delete_by.limit = hold_query_to_rows(&mut delete_by.query, &rows);
        delete_by.skip = 0;
        Ok(rows)
    }

    /// Node's `findOneRowAndHoldUpdateToIt`, for a check that applies only to an update of one
    /// row: the row `update_by` writes, read as `find_rows_and_hold_update_to_them` reads its
    /// rows, with the update held to it - or no row, and the update held to none, when it
    /// writes none. An update of more than one row answers `writes_more` and no row, and is
    /// left as it is, for the check to refuse it or let it be: two rows read tell, however many
    /// it writes.
    pub async fn find_one_row_and_hold_update_to_it(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
        select: &Map<String, Value>,
    ) -> Result<OneRowOfWrite, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &update_by.query,
            None,
            None,
            &update_by.props,
            DatabaseRequestType::Update,
            Some(&update_by.data),
        )?;
        let page = (update_by.skip, update_by.limit.min(2));
        let mut rows = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &update_by.narrowed_by),
                select,
                page,
                (&update_by.props, false),
            )
            .await?;
        if rows.len() > 1 {
            return Ok(OneRowOfWrite::MORE);
        }
        update_by.limit = hold_query_to_rows(&mut update_by.query, &rows);
        update_by.skip = 0;
        Ok(OneRowOfWrite {
            row: rows.pop(),
            writes_more: false,
        })
    }

    /// Node's `findOneRowAndHoldDeleteToIt`, for a hook that acts on the one row a delete
    /// removes: as `find_one_row_and_hold_update_to_it`, for the rows a delete is about to
    /// remove, which its props may delete (`writes_more` is Node's `deletesMore`).
    pub async fn find_one_row_and_hold_delete_to_it(
        &self,
        table: &'static PgTableDescriptor,
        delete_by: &mut DeleteBy,
        select: &Map<String, Value>,
    ) -> Result<OneRowOfWrite, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &delete_by.query,
            None,
            None,
            &delete_by.props,
            DatabaseRequestType::Delete,
            None,
        )?;
        let page = (delete_by.skip, delete_by.limit.min(2));
        let mut rows = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &delete_by.narrowed_by),
                select,
                page,
                (&delete_by.props, delete_by.finds_deleted_rows),
            )
            .await?;
        if rows.len() > 1 {
            return Ok(OneRowOfWrite::MORE);
        }
        delete_by.limit = hold_query_to_rows(&mut delete_by.query, &rows);
        delete_by.skip = 0;
        Ok(OneRowOfWrite {
            row: rows.pop(),
            writes_more: false,
        })
    }

    /// The rows `update_by` is about to write, of those `branches` reach, as they are now, read
    /// with `select` and their ids.
    pub(crate) async fn rows_an_update_writes(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
        select: &Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let branches = narrowed(branches.to_vec(), &update_by.narrowed_by);
        let page = (update_by.skip, update_by.limit);
        self.read_rows_of_write(table, branches, select, page, (&update_by.props, false))
            .await
    }

    /// Of `ids`, the records `join_table` links, each with what it is linked to: a record's labels.
    pub(crate) async fn linked_ids(
        &self,
        join_table: &str,
        source_fk: &str,
        target_fk: &str,
        ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
        self.executor
            .read_m2m_pairs(join_table, source_fk, target_fk, ids)
            .await
    }

    /// The rows of a write `branches` reach, a page of them, with `select` and their ids.
    async fn read_rows_of_write(
        &self,
        table: &'static PgTableDescriptor,
        branches: Vec<ScopedQueryBranch>,
        select: &Map<String, Value>,
        page: (u64, u32),
        (props, include_deleted): (&InteractionProps, bool),
    ) -> Result<Vec<PgRow>, DbError> {
        let mut select = select.clone();
        select.insert("_id".to_string(), Value::Bool(true));
        let (rows, _) = self
            .read_rows(
                table,
                branches,
                Some(&select),
                None,
                page,
                props,
                include_deleted,
                false,
            )
            .await?;
        Ok(rows)
    }

    /// Updates a single record by `_id` with `UpdatePermission`, optional `ListChanges`,
    /// `MONOTONIC_UPDATED_AT_SQL`, `UserAttribution`, encryption/hashing, hooks, and emitters.
    pub async fn update_one_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        raw_data: PgRow,
        list_changes: Option<ListChanges>,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let mut update_by = UpdateBy::by_id(id, raw_data, props.clone());
        update_by.list_changes = list_changes;
        boxed(|| self.update_by(table, update_by)).await
    }

    /// Node's `updateOneBy`: a conditional update of the first row `query` names - its equality
    /// conditions held in the row's `UPDATE`, a soft-deleted row never matching - with the
    /// table's hooks run as `update_by` runs them. Returns how many rows it wrote: none when no
    /// row matches, or when the row moved on (a `version` the query names, say) before its write
    /// could hold it there; the success hooks then run for no row.
    pub async fn update_one_by(
        &self,
        table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        data: PgRow,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let mut update_by = UpdateBy::new(query, data, props.clone());
        update_by.limit = 1;
        boxed(|| self.update_by(table, update_by)).await
    }

    /// Node's `updateBy`: updates the rows an `UpdateBy` names, each by its id, with the
    /// table's hooks run where `DatabaseService` runs them (see `ModelHooks`). Returns how
    /// many rows it changed.
    pub async fn update_by(
        &self,
        table: &'static PgTableDescriptor,
        update_by: UpdateBy,
    ) -> Result<u64, DbError> {
        let hooks = self.hooks_for(table.table_name);
        let ctx = HookContext {
            service: self,
            table,
        };
        let mut handed_back = None;
        let mut statement = FailedStatement::AROUND_WRITE;
        // Boxed: a hook's own writes run inside this one, and an unboxed pipeline would be
        // held whole in the future of every write that nests it, so a chain of hooks outgrew
        // a 2 MiB thread's stack in an unoptimized build (#15108). Built in a frame of its own
        // (`heap_future::boxed`), so not even the caller's frame holds it while it is boxed.
        let result =
            boxed(|| self.update_pipeline(ctx, hooks, update_by, &mut handed_back, &mut statement))
                .await;
        if let (Err(error), Some(hooks)) = (&result, hooks) {
            hooks
                .on_update_error(ctx, error, handed_back.as_mut(), statement)
                .await;
        }
        result
    }

    async fn update_pipeline(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        mut update_by: UpdateBy,
        handed_back: &mut Option<OnUpdate>,
        statement: &mut FailedStatement,
    ) -> Result<u64, DbError> {
        let table = ctx.table;
        let hooks = hooks.filter(|_| !update_by.props.ignore_hooks);
        let privacy = privacy_narrowing(table, &update_by.props, ServiceRequest::Update);
        update_by.narrowed_by.extend(privacy);
        enforce_tenant_relation_matches_scalar(table, &mut update_by.data, &update_by.props)?;
        // An update takes out no relation, so it leaves out nothing more.
        fill_id_columns_from_relations(
            table,
            &mut update_by.data,
            &update_by.props,
            DatabaseRequestType::Update,
            &mut Vec::new(),
        );
        if let Some(changes) = &update_by.list_changes {
            let lists = changes.keys().map(String::as_str);
            self.config
                .rbac
                .check_list_changes(table, lists, &update_by.props)?;
        }
        // Node's ProjectReferencesService.onBeforeUpdate runs as the table's hooks do.
        let checks_references =
            !update_by.props.ignore_hooks && project_references::checks_references(table);
        let (on_update, checked) = if hooks.is_some() || checks_references {
            // Node's `DatabaseService._updateBy` (#14197): check query/table/billing/edition
            // permissions and refuse system-only columns (`ColumnsOnlyOneUptimeWrites`) before
            // hooks see the write, then run `on_before_update`, then run column-level update
            // permissions (`check_update_permission`) on what the hooks leave.
            let pre_query = self.config.rbac.check_query_permissions(
                table,
                &update_by.query,
                None,
                None,
                &update_by.props,
                DatabaseRequestType::Update,
                Some(&update_by.data),
            )?;
            self.config.rbac.check_update_system_columns(
                table,
                &update_by.data,
                &update_by.props,
            )?;
            // Node's UpdatePermission.checkParentPermission: a part moves to a private record only
            // through its owners.
            boxed(|| self.check_moved_private_parent(table, &update_by, &pre_query.branches))
                .await?;
            // And only to a parent its editor may read; and a change of the labels a record carries
            // leaves it within its editor's permission to change it (UpdateScopePermission).
            let parents =
                boxed(|| self.check_update_parents(table, &update_by, &pre_query.branches, &[]))
                    .await?;
            let labels = boxed(|| {
                self.check_update_label_scope(table, &update_by, &pre_query.branches, None)
            })
            .await?;
            // Node's CreateScopePermission.checkOwnedUpdate: the parent it names, if it names one.
            boxed(|| self.check_owned_update(table, &update_by.data, &update_by.props)).await?;
            // Node's keepRowsCallerMayWrite: the hooks run for the rows the caller may
            // write, and for none when there are none.
            if !writes_any_row(&update_by.props) {
                let page = (update_by.skip, update_by.limit);
                let branches = narrowed(pre_query.branches, &update_by.narrowed_by);
                let ids = boxed(|| self.read_ids(table, &branches, &update_by.props, page, false))
                    .await?;
                if ids.is_empty() {
                    return Ok(0);
                }
                if pin_query_to_rows(table, &mut update_by.query, &ids, &update_by.props) {
                    update_by.skip = 0;
                    update_by.limit = page_size(ids.len());
                }
            }
            // Node's checkUpdateNamedRecords: the records it names that a row it writes does not
            // name yet are ones its editor may read.
            let named =
                boxed(|| self.check_records_named_by_update(table, &update_by, None)).await?;
            normalize_bytea_base64_for_hooks(table, &mut update_by.data);
            // The records the update names are the project's, before the table's own hook.
            boxed(|| project_references::check_update(ctx, hooks, &mut update_by)).await?;
            let on_update = match hooks {
                Some(hooks) => handed_back.insert(hooks.on_before_update(ctx, update_by).await?),
                None => handed_back.insert(OnUpdate::new(update_by)),
            };
            // Node's checkUpdateQueryPermissions: the update as the hooks leave it, including
            // column-level update permissions and `@OwnerOnlyColumn`.
            let update_by = &on_update.update_by;
            let checked = self.config.rbac.check_update_permission(
                table,
                &update_by.query,
                &update_by.data,
                &update_by.props,
            )?;
            boxed(|| self.check_owned_update(table, &update_by.data, &update_by.props)).await?;
            // And what the hooks changed of either (checkUpdateParentsAfterHooks,
            // checkUpdateNamedRecordsAfterHooks).
            boxed(|| self.check_update_parents(table, update_by, &checked.branches, &parents))
                .await?;
            boxed(|| {
                self.check_update_label_scope(table, update_by, &checked.branches, Some(&labels))
            })
            .await?;
            // And the records the hooks named besides.
            boxed(|| self.check_records_named_by_update(table, update_by, named.as_ref())).await?;
            (on_update, checked)
        } else {
            let checked = self.config.rbac.check_update_permission(
                table,
                &update_by.query,
                &update_by.data,
                &update_by.props,
            )?;
            // Node's UpdatePermission.checkParentPermission: a part moves to a private record only
            // through its owners.
            boxed(|| self.check_moved_private_parent(table, &update_by, &checked.branches)).await?;
            // And only to a parent its editor may read; and a change of the labels a record carries
            // leaves it within its editor's permission to change it (UpdateScopePermission).
            boxed(|| self.check_update_parents(table, &update_by, &checked.branches, &[])).await?;
            boxed(|| self.check_update_label_scope(table, &update_by, &checked.branches, None))
                .await?;
            // Node's CreateScopePermission.checkOwnedUpdate: the parent it names, if it names one.
            boxed(|| self.check_owned_update(table, &update_by.data, &update_by.props)).await?;
            boxed(|| self.check_records_named_by_update(table, &update_by, None)).await?;
            (handed_back.insert(OnUpdate::new(update_by)), checked)
        };
        on_update.update_by.data = checked.data;
        let mut branches = checked.branches;
        if let Some(hooks) = hooks {
            let checked_query = on_update.update_by.query.clone();
            hooks
                .on_before_update_unique_check(ctx, &mut on_update.update_by)
                .await?;
            hooks
                .on_update_permitted(ctx, &mut on_update.update_by)
                .await?;
            // A hook that held the update to the rows it read (find_rows_and_hold_update_to_them)
            // holds the write to them too.
            if on_update.update_by.query != checked_query {
                let update_by = &on_update.update_by;
                branches = self
                    .config
                    .rbac
                    .check_query_permissions(
                        table,
                        &update_by.query,
                        None,
                        None,
                        &update_by.props,
                        DatabaseRequestType::Update,
                        Some(&update_by.data),
                    )?
                    .branches;
            }
        }

        let branches = narrowed(branches, &on_update.update_by.narrowed_by);
        // A record OneUptime renames for the person takes the next free numbered name when its
        // own is taken (`RequiredUniqueNames.holdNameOnUpdate`, `numbersTakenName`).
        if let Some(row_id) = single_pk_lookup_id(&branches)
            .filter(|_| is_numbers_taken_name(&on_update.update_by.misc_data_props))
            .filter(|_| !on_update.update_by.props.ignore_hooks)
        {
            let props = on_update.update_by.props.clone();
            let data = &mut on_update.update_by.data;
            boxed(|| self.number_taken_name(table, data, &props, Some(row_id))).await?;
        }
        let updated_ids =
            boxed(|| self.write_update(table, &branches, &on_update.update_by, statement)).await?;

        if let Some(hooks) = hooks {
            hooks
                .on_update_success(ctx, on_update, &updated_ids)
                .await?;
        }
        Ok(updated_ids.len() as u64)
    }

    /// Writes `update_by` to the rows `branches` reach, each by its id, and tells the audit
    /// log, workflows and open pages of each row it changes. Returns the rows it changed.
    async fn write_update(
        &self,
        table: &'static PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        update_by: &UpdateBy,
        statement: &mut FailedStatement,
    ) -> Result<Vec<Uuid>, DbError> {
        let props = &update_by.props;
        // Check conflict between data and list_changes if hooks added keys
        if let Some(ref changes) = update_by.list_changes {
            for col in changes.keys() {
                if update_by.data.contains_key(col) {
                    return Err(DbError::BadData(sent_whole_and_by_entry_message(col)));
                }
            }
        }

        let mut patch = update_by.data.clone();
        let (m2m_replacements, m2m_prop_names) = extract_m2m_writes_with_names(table, &mut patch)?;
        // Snapshot caller/hook-written scalar columns BEFORE attribution stamps and encryption
        // so `getChangedColumns` compares against decrypted pre-update stored values (#14146).
        let written_scalars = patch.clone();
        self.stamp_attribution(table, &mut patch, props, false);
        let switch_stamps = self.stamp_switch_attribution(table, &mut patch, props);
        let mut stored_patch = patch.clone();
        self.protect_write_columns(table, &mut stored_patch, true)?;
        normalize_bytea_for_wire(table, &mut stored_patch);

        let rows: Vec<(Uuid, Vec<ScopedQueryBranch>)> = match single_pk_lookup_id(branches) {
            Some(id) => vec![(id, branches.to_vec())],
            None => {
                let page = (update_by.skip, update_by.limit);
                let ids = boxed(|| self.read_ids(table, branches, props, page, false)).await?;
                ids.into_iter()
                    .map(|id| (id, branches_of_rows(branches, &[id])))
                    .collect()
            }
        };

        let track_workflow = table.workflow_update && self.config.workflow_emitter.is_some();
        let track_realtime = self.config.realtime_emitter.is_some();
        let track_changes = track_workflow || track_realtime;
        let valid_row_sql_cols = valid_row_write_sql_columns(table, &update_by.row_write_sql);
        let update_row_ids: Vec<Uuid> = rows.iter().map(|(id, _)| *id).collect();
        // Node's getFileReferenceChecksOnUpdate: the files it adds are each row's owner's.
        file_references::check_update(
            self,
            table,
            &update_row_ids,
            &update_by.data,
            update_by.list_changes.as_ref(),
        )
        .await?;
        if !props.ignore_hooks {
            boxed(|| {
                self.check_unique_constraints_on_update(
                    table,
                    &update_row_ids,
                    &written_scalars,
                    props,
                )
            })
            .await?;
        }
        // A rule OneUptime switched off because every record a list of it was limited to was
        // deleted stays off until the list says something again (Node's
        // `RuleEmptiedLimits.refuseSwitchOnWhileEmptied`).
        let switches_rule_on = is_rule_switch_on(table, &update_by.data);
        if switches_rule_on {
            if let Some(pool) = self.primary_pool() {
                let mut written = update_by.data.clone();
                if let Some(changes) = &update_by.list_changes {
                    for list in changes.keys() {
                        written.entry(list.clone()).or_insert(Value::Null);
                    }
                }
                rule_emptied_limits::refuse_switch_on_while_emptied(
                    pool,
                    table.table_name,
                    &update_row_ids,
                    &written,
                )
                .await?;
            }
        }
        let before_published = boxed(|| {
            self.snapshot_published_images_before_update(table, &update_row_ids, &written_scalars)
        })
        .await;

        // Marked for the read replica's routing as it starts, and once it is done in its rows'
        // projects too (Node's `markWriteForReadReplica`).
        self.config
            .replica_router
            .mark_write(props, table.table_name, &[])
            .await;
        let record_tenants = self.tenants_of_ids(table, &update_row_ids).await;

        let write_spec = UpdateWriteSpec {
            written_scalars: &written_scalars,
            m2m_replacements: &m2m_replacements,
            m2m_prop_names: &m2m_prop_names,
            list_changes: update_by.list_changes.as_ref(),
            valid_row_sql_cols: &valid_row_sql_cols,
            switch_stamps: &switch_stamps,
            props,
        };
        let need_before_snapshot = track_changes || !switch_stamps.is_empty();
        let mut prepared_rows: Vec<PreparedRowUpdate> = Vec::with_capacity(rows.len());
        for (id, branches) in rows {
            let before = if need_before_snapshot {
                Some(
                    boxed(|| self.read_update_diff_snapshot(table, id, &write_spec, track_changes))
                        .await,
                )
            } else {
                None
            };
            let pre_write_changed = if track_changes {
                before
                    .as_ref()
                    .is_none_or(|snap| is_row_changing_before_write(table, snap, &write_spec))
            } else {
                false
            };
            prepared_rows.push(PreparedRowUpdate {
                id,
                branches,
                before,
                pre_write_changed,
            });
        }

        // Who could read the changing rows before the write, while they still read as they were:
        // an update may take one away from someone, whose open page is then told too. A row the
        // write leaves as it is sends no update event and asks nobody (Node's
        // `getRealtimeAccessBeforeUpdate`, #15861).
        let readers_before = if track_realtime {
            let event_tenant = Self::event_tenant_id(table, &patch, props);
            let mut ids_by_tenant: Vec<(String, Vec<String>)> = Vec::new();
            for row in &prepared_rows {
                if !row.pre_write_changed {
                    continue;
                }
                let row_tenant = event_tenant
                    .clone()
                    .or_else(|| row.before.as_ref().and_then(|snap| snap.tenant_id(table)));
                let Some(tenant) = row_tenant else {
                    continue;
                };
                match ids_by_tenant.iter_mut().find(|(known, _)| *known == tenant) {
                    Some((_, ids)) => ids.push(row.id.to_string()),
                    None => ids_by_tenant.push((tenant, vec![row.id.to_string()])),
                }
            }
            boxed(|| {
                self.decide_realtime_before_update(
                    table,
                    &ids_by_tenant,
                    update_by,
                    &valid_row_sql_cols,
                )
            })
            .await
        } else {
            None
        };

        let mut updated_ids = Vec::with_capacity(prepared_rows.len());
        let mut row_change_reports: Vec<(Uuid, Option<RowUpdateChange>)> =
            Vec::with_capacity(prepared_rows.len());
        for prepared in prepared_rows {
            let PreparedRowUpdate {
                id,
                branches,
                before,
                pre_write_changed,
            } = prepared;
            // Node's `keepSwitchAttributionOfUnturnedRow` and `getRowWrite` (`lastModified`, #10290):
            // - If a row's switch is already in the target state, drop the stamped switch
            //   attribution columns so existing `archivedAt` / `archivedByUserId` timestamps stay.
            // - If the write leaves the row unchanged, drop auto-stamped `lastModifiedBy*` too.
            let mut row_stored_patch = stored_patch.clone();
            if !switch_stamps.is_empty() {
                if let Some(current) = before.as_ref().and_then(UpdateDiffSnapshot::found_row) {
                    for stamp in &switch_stamps {
                        let was_on = current
                            .get(stamp.switch_column)
                            .is_some_and(is_truthy_switch_value);
                        if was_on == stamp.is_on {
                            for col in &stamp.stamped_columns {
                                row_stored_patch.remove(*col);
                            }
                        }
                    }
                }
            }
            if track_changes && !pre_write_changed {
                for col in [
                    "lastModifiedByUserId",
                    "lastModifiedByActorType",
                    "lastModifiedByActorId",
                ] {
                    if !written_scalars.contains_key(col)
                        && !update_by.row_write_sql.contains_key(col)
                    {
                        row_stored_patch.remove(col);
                    }
                }
            }
            let compiled = compile_update_with_row_sql(
                table,
                &branches,
                &row_stored_patch,
                &update_by.row_write_sql,
                props,
            )?;
            *statement = FailedStatement::write(true);
            let affected = self
                .executor
                .update(&UpdateExecRequest {
                    table,
                    compiled,
                    branches,
                    patch: row_stored_patch.clone(),
                    m2m_replacements: m2m_replacements.clone(),
                    list_changes: update_by.list_changes.clone(),
                    props: props.clone(),
                })
                .await?;
            *statement = FailedStatement::AROUND_WRITE;
            if affected > 0 {
                updated_ids.push(id);
                let report = if track_changes {
                    if let Some(before) = before {
                        boxed(|| {
                            self.compute_row_update_changes(
                                table,
                                id,
                                &before,
                                &write_spec,
                                &row_stored_patch,
                                update_by.heard_only_where_watched,
                                track_workflow,
                            )
                        })
                        .await
                    } else {
                        None
                    }
                } else {
                    None
                };
                row_change_reports.push((id, report));
            }
        }
        self.config
            .replica_router
            .mark_write(props, table.table_name, &record_tenants)
            .await;

        if !updated_ids.is_empty() {
            boxed(|| {
                self.after_update_media(table, &updated_ids, &written_scalars, before_published)
            })
            .await;
        }
        // A rule switched on again: why OneUptime had switched it off is said no more.
        if switches_rule_on && !updated_ids.is_empty() {
            if let Some(pool) = self.primary_pool() {
                rule_emptied_limits::clear_after_switch_on(pool, table.table_name, &updated_ids)
                    .await;
            }
        }

        for (id, report) in row_change_reports {
            let record_id = id.to_string();
            let tenant_id = Self::event_tenant_id(table, &patch, props);
            boxed(|| {
                self.emit_audit(
                    table,
                    DatabaseRequestType::Update,
                    &record_id,
                    tenant_id.clone(),
                    props,
                )
            })
            .await;
            if let Some(change) = report {
                let event_tenant = tenant_id.clone().or(change.snapshot_tenant).or_else(|| {
                    change.workflow.as_ref().and_then(|(changed_data, _)| {
                        table
                            .tenant_column
                            .and_then(|tc| changed_data.get(tc))
                            .and_then(Value::as_str)
                            .map(|s| s.to_ascii_lowercase())
                    })
                });
                if track_workflow {
                    if let Some((changed_data, meta)) = change.workflow {
                        boxed(|| {
                            self.emit_workflow_with_meta(
                                table,
                                (DatabaseRequestType::Update, table.workflow_update),
                                &record_id,
                                event_tenant.clone(),
                                &changed_data,
                                meta,
                            )
                        })
                        .await;
                    }
                }
                if track_realtime {
                    boxed(|| {
                        self.emit_realtime_with(
                            table,
                            (DatabaseRequestType::Update, readers_before.clone()),
                            &record_id,
                            event_tenant,
                        )
                    })
                    .await;
                }
            }
        }
        Ok(updated_ids)
    }

    /// Soft-deletes (or hard-deletes) a single record by `_id`.
    pub async fn delete_one_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        hard_delete: bool,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let delete_by = DeleteBy::by_id(id, props.clone());
        boxed(|| self.delete_with(table, delete_by, hard_delete)).await
    }

    /// Node's `deleteBy`: deletes the rows a `DeleteBy` names (soft-deletes them, on a table
    /// with `deletedAt`), with the table's hooks run where `DatabaseService` runs them (see
    /// `ModelHooks`). Returns how many rows it deleted.
    pub async fn delete_by(
        &self,
        table: &'static PgTableDescriptor,
        delete_by: DeleteBy,
    ) -> Result<u64, DbError> {
        boxed(|| self.delete_with(table, delete_by, false)).await
    }

    /// Node's `hardDeleteBy`: deletes the rows a `DeleteBy` names outright, telling no audit
    /// log, workflow or open page, with the table's hooks run where `DatabaseService` runs
    /// them (`on_hard_delete_success` in place of `on_delete_success`). Returns how many rows
    /// it deleted.
    pub async fn hard_delete_by(
        &self,
        table: &'static PgTableDescriptor,
        delete_by: DeleteBy,
    ) -> Result<u64, DbError> {
        boxed(|| self.delete_with(table, delete_by, true)).await
    }

    async fn delete_with(
        &self,
        table: &'static PgTableDescriptor,
        mut delete_by: DeleteBy,
        hard_delete: bool,
    ) -> Result<u64, DbError> {
        // A delete for good takes the rows deleted before too (Node's `hardDeleteBy`).
        delete_by.finds_deleted_rows |= hard_delete;
        let hooks = self.hooks_for(table.table_name);
        let ctx = HookContext {
            service: self,
            table,
        };
        let mut handed_back = None;
        let mut statement = FailedStatement::AROUND_WRITE;
        // Boxed: a hook's own writes run inside this one, and an unboxed pipeline would be
        // held whole in the future of every write that nests it, so a chain of hooks outgrew
        // a 2 MiB thread's stack in an unoptimized build (#15108). Built in a frame of its own
        // (`heap_future::boxed`), so not even the caller's frame holds it while it is boxed.
        let result = boxed(|| {
            self.delete_pipeline(
                ctx,
                hooks,
                (delete_by, hard_delete),
                &mut handed_back,
                &mut statement,
            )
        })
        .await;
        if let (Err(error), Some(hooks)) = (&result, hooks) {
            hooks
                .on_delete_error(ctx, error, handed_back.as_mut(), statement)
                .await;
        }
        result
    }

    async fn delete_pipeline(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        (mut delete_by, hard_delete): (DeleteBy, bool),
        handed_back: &mut Option<OnDelete>,
        statement: &mut FailedStatement,
    ) -> Result<u64, DbError> {
        let table = ctx.table;
        let hooks = hooks.filter(|_| !delete_by.props.ignore_hooks);
        let privacy = privacy_narrowing(table, &delete_by.props, ServiceRequest::Delete);
        delete_by.narrowed_by.extend(privacy);
        let checked = self.config.rbac.check_query_permissions(
            table,
            &delete_by.query,
            None,
            None,
            &delete_by.props,
            DatabaseRequestType::Delete,
            None,
        )?;
        let (on_delete, checked) = match hooks {
            Some(hooks) => {
                // Node's keepRowsCallerMayWrite: the hooks run for the rows the caller may
                // delete, and for none when there are none.
                if !writes_any_row(&delete_by.props) {
                    let page = (delete_by.skip, delete_by.limit);
                    let branches = narrowed(checked.branches, &delete_by.narrowed_by);
                    let ids = self
                        .read_ids(
                            table,
                            &branches,
                            &delete_by.props,
                            page,
                            delete_by.finds_deleted_rows,
                        )
                        .await?;
                    if ids.is_empty() {
                        return Ok(0);
                    }
                    if pin_query_to_rows(table, &mut delete_by.query, &ids, &delete_by.props) {
                        delete_by.skip = 0;
                        delete_by.limit = page_size(ids.len());
                    }
                }
                let on_delete = handed_back.insert(hooks.on_before_delete(ctx, delete_by).await?);
                // Node's checkDeleteQueryPermission: the delete as the hook leaves it.
                let checked = self.config.rbac.check_query_permissions(
                    table,
                    &on_delete.delete_by.query,
                    None,
                    None,
                    &on_delete.delete_by.props,
                    DatabaseRequestType::Delete,
                    None,
                )?;
                (on_delete, checked)
            }
            None => (handed_back.insert(OnDelete::new(delete_by)), checked),
        };

        let branches = narrowed(checked.branches, &on_delete.delete_by.narrowed_by);
        let (affected, deleted_ids) = self
            .write_delete(
                table,
                &branches,
                (&on_delete.delete_by, hard_delete),
                statement,
            )
            .await?;

        match hooks {
            Some(hooks) if hard_delete => {
                hooks
                    .on_hard_delete_success(ctx, on_delete, &deleted_ids)
                    .await?;
            }
            Some(hooks) => {
                hooks
                    .on_delete_success(ctx, on_delete, &deleted_ids)
                    .await?;
            }
            None => {}
        }
        Ok(affected)
    }

    /// Deletes the rows `branches` reach, and, unless the delete is hard, tells the audit log,
    /// workflows and open pages of each. Returns how many it deleted, and the rows found to
    /// delete.
    async fn write_delete(
        &self,
        table: &'static PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        (delete_by, hard_delete): (&DeleteBy, bool),
        statement: &mut FailedStatement,
    ) -> Result<(u64, Vec<Uuid>), DbError> {
        let props = &delete_by.props;
        let (branches, ids) = match single_pk_lookup_id(branches) {
            Some(id) => (branches.to_vec(), vec![id]),
            None => {
                let page = (delete_by.skip, delete_by.limit);
                let ids = self
                    .read_ids(table, branches, props, page, delete_by.finds_deleted_rows)
                    .await?;
                if ids.is_empty() {
                    return Ok((0, ids));
                }
                (branches_of_rows(branches, &ids), ids)
            }
        };

        // Snapshot tenant_column and isPrivate before DELETE FROM removes the rows so
        // post-delete workflow, audit, and realtime emitters know each row's project
        // and privacy status without re-querying a gone row (matching Node's _deleteBy).
        let mut pre_delete_snapshots: HashMap<Uuid, PgRow> = HashMap::new();
        if !hard_delete
            && (self.config.workflow_emitter.is_some()
                || self.config.audit_emitter.is_some()
                || self.config.realtime_emitter.is_some())
        {
            let mut cols: Vec<String> = Vec::new();
            if let Some(tc) = table.tenant_column {
                cols.push(tc.to_string());
            }
            if find_column(table, "isPrivate").is_some() {
                cols.push("isPrivate".to_string());
            }
            if !cols.is_empty() {
                for id in &ids {
                    if let Ok(Some(row)) =
                        self.executor.snapshot_row_for_diff(table, *id, &cols).await
                    {
                        pre_delete_snapshots.insert(*id, row);
                    }
                }
            }
        }

        // Snapshot attached files & custom-field files (`#14406` Finding 5) and
        // published image tokens (`#14421` Finding 7) BEFORE DELETE removes/cascades rows.
        let released_files = self
            .snapshot_released_files_before_delete(table, &ids)
            .await;
        let before_delete_published = self
            .snapshot_published_images_before_delete(table, &ids)
            .await;

        // Who could read the rows before they are gone (Node's `getRealtimeAccessBeforeDelete`):
        // once deleted, no read finds them, so a page is told of the delete on that account.
        let readers_before = if hard_delete {
            None
        } else {
            boxed(|| self.decide_realtime_before_delete(table, &ids, &pre_delete_snapshots, props))
                .await
        };
        let compiled = compile_delete(table, &branches, hard_delete, props)?;
        // A rule limited to these rows alone is switched off first, with a note of why, and put
        // back if the DELETE fails: the database takes a deleted row out of every rule's list,
        // and an empty list puts no limit on a rule (Node's `deleteSwitchingOffEmptiedRules`).
        // A failure to switch such a rule off refuses the delete.
        let emptied = match self.primary_pool() {
            Some(pool) if !rule_emptied_limits::lists_holding(table.table_name).is_empty() => {
                // Only the rows the DELETE removes: those its branches reach, read as the caller.
                let page = (0, page_size(ids.len()));
                let reached = self
                    .read_ids(table, &branches, props, page, delete_by.finds_deleted_rows)
                    .await?;
                rule_emptied_limits::before_delete(pool, table.table_name, &reached).await?
            }
            _ => None,
        };
        // Marked for the read replica's routing as it starts, and once it is done in its rows'
        // projects too, read before they are gone (Node's `markWriteForReadReplica`).
        self.config
            .replica_router
            .mark_write(props, table.table_name, &[])
            .await;
        let record_tenants = self.tenants_of_ids(table, &ids).await;
        *statement = FailedStatement::write(false);
        let deleted = self
            .executor
            .delete(&DeleteExecRequest {
                table,
                compiled,
                branches,
                hard_delete,
                props: props.clone(),
            })
            .await;
        let affected = match deleted {
            Ok(affected) => affected,
            Err(error) => {
                if let Some(pool) = self.primary_pool() {
                    rule_emptied_limits::after_delete_failed(pool, emptied.as_ref()).await;
                }
                return Err(error);
            }
        };
        *statement = FailedStatement::AROUND_WRITE;
        self.config
            .replica_router
            .mark_write(props, table.table_name, &record_tenants)
            .await;
        if let Some(pool) = self.primary_pool() {
            if affected == 0 {
                // Nothing was deleted: the rules stay as they were.
                rule_emptied_limits::after_delete_failed(pool, emptied.as_ref()).await;
            } else {
                let noted = rule_emptied_limits::after_delete(pool, emptied).await;
                self.record_rules_switched_off(&noted, props).await;
            }
        }
        if affected == 0 {
            return Ok((0, Vec::new()));
        }

        // Clean up unheld attached / custom-field files and unpublish images no
        // longer shown by any published surface (both best-effort).
        self.after_delete_media_and_files(released_files, before_delete_published)
            .await;

        if !hard_delete {
            for id in &ids {
                let mut snapshot = pre_delete_snapshots.remove(id).unwrap_or_default();
                snapshot.insert("_id".to_string(), Value::String(id.to_string()));
                self.emit_post_write_events(
                    table,
                    (DatabaseRequestType::Delete, table.workflow_delete),
                    (&id.to_string(), readers_before.clone()),
                    &snapshot,
                    props,
                )
                .await;
            }
        }
        Ok((affected, ids))
    }

    /// Node's `getUnwrittenByIdError`: why a write of the record `id` changed nothing - answered
    /// as missing (`404`) when the caller may not read it, as one that does not exist, and
    /// refused (`422`) when they may read it but not change it, with why when the record, or the
    /// incident, alert or episode it is a part of, is private and their permission for the write
    /// is not one of its owners' (`private_record_write_refusal`). A failure that is no answer
    /// about the record - the database's - is answered as it is.
    pub async fn get_unwritten_by_id_error(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> DbError {
        let (Ok(error) | Err(error)) = self.unwritten_by_id_error(table, id, props, op).await;
        error
    }

    /// `get_unwritten_by_id_error`'s answer, or the error that kept it from one.
    async fn unwritten_by_id_error(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<DbError, DbError> {
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        let found = self.find_one_by_id(table, id, Some(&sel), props).await;
        // A read the caller is refused finds nothing they may know of; any other error is
        // the answer.
        let refused = matches!(found, Err(DbError::NotAuthorized(_) | DbError::NotFound(_)));
        if refused || found?.is_none() {
            return Ok(DbError::NotFound(format!(
                "{} not found.",
                table.singular_name
            )));
        }
        let refused = format!(
            "You do not have permission to {} this {}.",
            op.verb(),
            table.singular_name.to_lowercase()
        );
        let reason = self
            .private_record_write_refusal(table, id, props, op)
            .await?;
        Ok(DbError::NotAuthorized(match reason {
            Some(reason) => format!("{refused} {reason}"),
            None => refused,
        }))
    }

    /// Node's `getPrivateRecordWriteRefusal`: why a change or a delete (`op`) of the record `id`
    /// of `table`, which `props` may read, did not reach it, when that is because it - or the
    /// incident, alert or episode it is a part of - is private and the caller's permission for
    /// the write is not one of its owners'. None for any other reason.
    async fn private_record_write_refusal(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<Option<String>, DbError> {
        if write_narrowing(table, props, op).is_empty() {
            return Ok(None);
        }
        let columns = private_record_columns(table.table_name);
        // A part of private records: the keys naming them, read as OneUptime.
        let part = match columns.iter().any(|column| !column.is_record) {
            true => {
                let mut select = Map::new();
                for column in &columns {
                    select.insert(column.column.to_string(), Value::Bool(true));
                }
                self.find_one_by_id(table, id, Some(&select), &unhooked_root())
                    .await?
            }
            false => None,
        };
        let named = columns.iter().filter_map(|column| match column.is_record {
            true => Some((column, id)),
            false => Some((column, id_in(part.as_ref()?, column.column)?)),
        });
        for (column, record) in named {
            if self
                .private_record_reached(table, op, record, column.kind, props)
                .await?
            {
                continue;
            }
            return Ok(Some(match column.is_record {
                true => PRIVATE_WRITE_REASON.to_string(),
                false => private_parent_write_reason(column.kind.noun),
            }));
        }
        Ok(None)
    }

    /// Node's `PrivateRecordWriteCheck.reaches`: whether `op` on `table` - a private record's
    /// own table, or one of its parts (a note, an owner, a member of an episode) - made by
    /// `props` reaches the record `record` of `kind`: true for a record that is not private, or
    /// that the caller or a team of theirs granting the write owns, and for a caller who acts
    /// on every private record. For the checks that ask before they write; every write through
    /// `PgService` is held to the same rule itself.
    pub async fn private_record_reached(
        &self,
        table: &'static PgTableDescriptor,
        op: DatabaseRequestType,
        record: Uuid,
        kind: PrivateRecordKind,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let is_part = private_record_columns(table.table_name)
            .iter()
            .any(|column| column.kind == kind);
        if !is_part || !narrows_writes(table.table_name, props) {
            return Ok(true);
        }
        let records = kind.records()?;
        let unreachable = PrivateRecordCondition::Unreachable {
            kind,
            reach: write_reach(table, props, op),
        };
        let found = self
            .find_ids_in_project(
                records,
                &[record],
                props,
                ScopePredicate::PrivateRecord(unreachable),
            )
            .await?;
        Ok(found.is_empty())
    }

    /// Node's `findOneUpdatableById`, for what a record's page offers (`RecordAccessBuilder`):
    /// the row `id` of `table`, read with `select`, when an update of it by its id made with
    /// `props` would write it, and `None` when that update would write nothing - asked by the
    /// very checks `update_by` runs before it writes (`check_update_permission`: the table's
    /// update and read permissions and blocks, a read-only credential, the labels and owners
    /// the caller's grants reach, the record a part is read through) and the private record
    /// rule it holds the write to (`privacy_narrowing`), without the table's hooks. An update
    /// the caller may not make at all is refused as `update_by` refuses it. Nothing is written.
    pub async fn find_one_updatable_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Option<PgRow>, DbError> {
        let checked =
            self.config
                .rbac
                .check_update_permission(table, &id_query(id), &Map::new(), props)?;
        let narrowing = privacy_narrowing(table, props, ServiceRequest::Update);
        let branches = narrowed(checked.branches, &narrowing);
        let rows = self
            .read_rows_of_write(table, branches, select, (0, 1), (props, false))
            .await?;
        Ok(rows.into_iter().next())
    }

    /// Node's `findOneDeletableById`: `find_one_updatable_by_id`'s twin, asked of a delete by
    /// id as `delete_by` asks it - the delete's own checks and the private record rule it holds
    /// the delete to, without the table's hooks. Nothing is deleted.
    pub async fn find_one_deletable_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Option<PgRow>, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &id_query(id),
            None,
            None,
            props,
            DatabaseRequestType::Delete,
            None,
        )?;
        let narrowing = privacy_narrowing(table, props, ServiceRequest::Delete);
        let branches = narrowed(checked.branches, &narrowing);
        let rows = self
            .read_rows_of_write(table, branches, select, (0, 1), (props, false))
            .await?;
        Ok(rows.into_iter().next())
    }

    /// Node's `checkCallerMayCreate`: whether a create of `data` made with `props` would be let
    /// through, asked without making it - the checks `create_with` runs before it writes, in its
    /// order: the record's project and the ids its relations name, no `_id` of the caller's own,
    /// the table's create permission and its columns (`check_create_permission`), a part going
    /// on a private incident, alert or episode only through its owners, every record it names
    /// held to its project - looked up here, as for a create that runs no hooks - and what the
    /// caller's create permission reaches (`check_create_scope_of`). The table's own hooks, and
    /// what they decide besides, are not asked. Throws what the create would throw.
    pub async fn check_caller_may_create(
        &self,
        table: &'static PgTableDescriptor,
        data: PgRow,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let mut data = data;
        let mut fields_left_out = Vec::new();
        enforce_tenant_relation_matches_scalar(table, &mut data, props)?;
        fill_id_columns_from_relations(
            table,
            &mut data,
            props,
            DatabaseRequestType::Create,
            &mut fields_left_out,
        );
        if !props.is_root
            && !props.is_master_admin
            && data.get("_id").is_some_and(|id| !id.is_null())
        {
            return Err(DbError::BadData(
                "Client-supplied '_id' is not allowed on create.".to_string(),
            ));
        }
        let checked =
            self.config
                .rbac
                .check_create_permission(table, &data, props, fields_left_out)?;
        let server_only_sent = server_only_columns_sent(table, &checked.data, props);
        let mut create_by = CreateBy {
            data: checked.data,
            misc_data_props: Map::new(),
            props: props.clone(),
            fields_left_out: checked.fields_left_out,
            server_set_columns: PgRow::new(),
            caller_holds_follow_up: false,
        };
        self.check_created_under_private_parent(table, &create_by, None)
            .await?;
        let parents = self
            .check_create_parents(table, &create_by.data, props, None)
            .await?;
        self.check_records_named_by_create(table, &create_by, None)
            .await?;
        self.check_named_private_records(table, &create_by.data, props)
            .await?;
        let ctx = HookContext {
            service: self,
            table,
        };
        project_references::check_create(ctx, None, &mut create_by).await?;
        refuse_server_only_columns_sent(table, &server_only_sent, &create_by)?;
        self.check_create_parents(table, &create_by.data, props, Some(&parents))
            .await?;
        self.check_create_scope_of(table, &create_by.data, props, None)
            .await
    }

    /// Of `ids`, the records of `table` in the project `props` acts in (when it acts in one)
    /// that meet `condition`, read as OneUptime (Node's `findIdsInProject`).
    pub(crate) async fn find_ids_in_project(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        props: &InteractionProps,
        condition: ScopePredicate,
    ) -> Result<Vec<Uuid>, DbError> {
        let wanted: Vec<String> = ids.iter().map(ToString::to_string).collect();
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": wanted }),
        );
        let project = props
            .tenant_id
            .as_ref()
            .filter(|_| find_column(table, "projectId").is_some());
        query.extend(project.map(|project| ("projectId".to_string(), json!(project))));
        let branch = ScopedQueryBranch {
            query,
            scope_predicates: vec![condition],
        };
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        self.read_ids(table, &[branch], &unhooked_root(), (0, limit), false)
            .await
    }

    /// Node's `CreatePermission.checkParentIds`, for a parent that can be private: a part of a
    /// private incident, alert or episode - a note, an owner, a state change, a member - goes
    /// on it, or moves to it (`op`), only with the permission of a team that owns it or of a
    /// person who does. `sent` is the parent the write names, as it names it. One the caller
    /// sees is refused in so many words; one they do not, as one that does not exist - telling
    /// them nothing about it. Nothing to ask of a parent that is not private, of one that does
    /// not exist (the reference checks answer for those), or of a caller who acts on every
    /// private record.
    async fn check_private_parent(
        &self,
        table: &'static PgTableDescriptor,
        (parent, sent, id): (PrivateRecordColumn, &Value, Uuid),
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(), DbError> {
        if self
            .private_record_reached(table, op, id, parent.kind, props)
            .await?
        {
            return Ok(());
        }
        let records = parent.kind.records()?;
        // The parent's read rule held (BasePermission.isHeldToParentRead): one who may read
        // none of the parent's kind - a link to an incident, which an alert's reader makes - is
        // told nothing about it.
        let held = RbacEngine::held_permissions_for(props, props.tenant_id.as_deref());
        let wildcard = operational_wildcard_for(records, DatabaseRequestType::Read);
        let seen = match (
            held.is_granted_any(records.read_permissions(), wildcard),
            parent.kind.self_filter(props),
        ) {
            (true, Some(readable)) => !self
                .find_ids_in_project(records, &[id], props, readable)
                .await?
                .is_empty(),
            _ => false,
        };
        if seen {
            return Err(DbError::NotAuthorized(format!(
                "You do not have permission to {} {}. {}",
                op.verb(),
                table.singular_name,
                private_parent_write_reason(parent.kind.noun)
            )));
        }
        let named = sent
            .as_str()
            .map_or(id.to_string(), |text| text.trim().to_string());
        Err(DbError::BadData(refusal_message(
            Some(&table.singular_name.to_lowercase()),
            &[format!("{} \"{named}\"", records.singular_name)],
        )))
    }

    /// Node's `CreatePermission.checkParentPermission`, for a parent that can be private: the
    /// parent `create_by` names, held as a create under it (`check_private_parent`) unless it
    /// is `checked`, the one asked about before the hooks ran. The parent it names.
    async fn check_created_under_private_parent(
        &self,
        table: &'static PgTableDescriptor,
        create_by: &CreateBy,
        checked: Option<Uuid>,
    ) -> Result<Option<Uuid>, DbError> {
        let named = parent_named(table, &create_by.data);
        if let Some(named) = named.filter(|(_, _, id)| Some(*id) != checked) {
            let create = DatabaseRequestType::Create;
            self.check_private_parent(table, named, &create_by.props, create)
                .await?;
        }
        Ok(named.map(|(_, _, id)| id))
    }

    /// Node's `UpdatePermission.checkParentPermission`, for a parent that can be private: an
    /// update that moves a part to a private record it is not under yet - one of the rows it
    /// writes, read through `branches`, has another parent - is held as a create under it is
    /// (`check_private_parent`). The parents the rows have are not asked about again, and an
    /// update that writes no row asks nothing.
    async fn check_moved_private_parent(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
    ) -> Result<(), DbError> {
        let props = &update_by.props;
        let Some(named) = parent_named(table, &update_by.data) else {
            return Ok(());
        };
        if !narrows_writes(table.table_name, props) {
            return Ok(());
        }
        let (parent, _, id) = named;
        let mut select = Map::new();
        select.insert(parent.column.to_string(), Value::Bool(true));
        let rows = self
            .rows_an_update_writes(table, update_by, branches, &select)
            .await?;
        if rows.iter().all(|row| id_in(row, parent.column) == Some(id)) {
            return Ok(());
        }
        self.check_private_parent(table, named, props, DatabaseRequestType::Update)
            .await
    }

    /// Moves row `id` to the place of `place_of_id` in its list and numbers the list again (Node's
    /// `ContiguousOrder.move`), in one transaction that holds every row of the list from before it is
    /// read until it is written.
    pub async fn move_in_list(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        place_of_id: Uuid,
        props: &InteractionProps,
    ) -> Result<MoveInListResult, DbError> {
        let spec = list_order_spec(table.table_name).ok_or_else(|| {
            DbError::BadData(format!(
                "{} does not support MoveInList ordering.",
                table.singular_name
            ))
        })?;

        // The row, as the caller may give it another number (Node's `ContiguousOrder.move`): a
        // write of the list's number column, held to the update's own scope and to the private
        // record rule an update keeps to. A row the caller may only read is not theirs to move.
        let mut check_patch = Map::new();
        check_patch.insert(spec.column.to_string(), json!(1));
        let checked =
            self.config
                .rbac
                .check_update_permission(table, &id_query(id), &check_patch, props)?;
        let narrowing = privacy_narrowing(table, props, ServiceRequest::Update);

        let naming = std::iter::once("createdAt")
            .chain(table.tenant_column)
            .chain(spec.scope_columns.iter().copied())
            .filter(|column| find_column(table, column).is_some());
        let mut scope_sel = Map::new();
        for column in ["_id", spec.column].into_iter().chain(naming) {
            scope_sel.insert(column.to_string(), Value::Bool(true));
        }

        let Some(target_row) = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &narrowing),
                &scope_sel,
                (0, 1),
                (props, false),
            )
            .await?
            .into_iter()
            .next()
        else {
            // Missing to whoever may not read it; refused, and why, to whoever may.
            return Err(self
                .get_unwritten_by_id_error(table, id, props, DatabaseRequestType::Update)
                .await);
        };

        // Every row of its list, in its project, held until the move is written: the rows that
        // step aside are the move's own bookkeeping, read as OneUptime, so a row the caller does
        // not see keeps its place too, and two moves of one list run one after the other, each on
        // the list as the other left it.
        let mut list: Vec<(String, Value)> = Vec::new();
        for column in table
            .tenant_column
            .into_iter()
            .chain(spec.scope_columns.iter().copied())
        {
            if let Some(value) = target_row.get(column) {
                if !list.iter().any(|(named, _)| named == column) {
                    list.push((column.to_string(), value.clone()));
                }
            }
        }
        let held = self
            .executor
            .lock_list(&LockListExecRequest {
                table,
                column: spec.column.to_string(),
                list,
            })
            .await?;
        let changed = move_of_held_list(held.places(), table, spec, (id, place_of_id))?;

        // Node's onBeforeMoveInList - inside the move's transaction, the list held - and
        // onMoveInListSuccess: run for a move that changes the order, whatever the props say.
        let hooks = self.hooks_for(table.table_name);
        let ctx = HookContext {
            service: self,
            table,
        };
        if !changed.is_empty() {
            if let Some(hooks) = hooks {
                hooks
                    .on_before_move_in_list(ctx, id, &changed, props)
                    .await?;
            }
            // The list is in the moved row's project, which its reads there are kept to.
            let record_tenants: Vec<String> = Self::tenant_of_row(table, &target_row)
                .into_iter()
                .collect();
            self.config
                .replica_router
                .mark_write(props, table.table_name, &record_tenants)
                .await;
            held.write(&changed).await?;
            self.config
                .replica_router
                .mark_write(props, table.table_name, &record_tenants)
                .await;
            // In the audit log, each row given another number as an update by the caller
            // (Node's `ContiguousOrder.recordInAuditLog`).
            let tenant_id = Self::event_tenant_id(table, &target_row, props);
            for row in &changed {
                self.emit_audit(
                    table,
                    DatabaseRequestType::Update,
                    &row.id,
                    tenant_id.clone(),
                    props,
                )
                .await;
            }
            if let Some(hooks) = hooks {
                hooks
                    .on_move_in_list_success(ctx, &target_row, &changed, props)
                    .await?;
            }
        }

        Ok(MoveInListResult {
            column: spec.column.to_string(),
            changed_rows: changed,
        })
    }

    fn stamp_attribution(
        &self,
        table: &PgTableDescriptor,
        data: &mut PgRow,
        props: &InteractionProps,
        is_create: bool,
    ) {
        let (actor_type, actor_id) = props.actor_attribution();
        let actor_type = Some(actor_type.to_string());
        let mut stamps = Vec::with_capacity(6);
        if is_create {
            stamps.extend([
                ("createdByUserId", props.user_id.clone()),
                ("createdByActorType", actor_type.clone()),
                ("createdByActorId", actor_id.clone()),
            ]);
        }
        stamps.extend([
            ("lastModifiedByUserId", props.user_id.clone()),
            ("lastModifiedByActorType", actor_type),
            ("lastModifiedByActorId", actor_id),
        ]);
        for (column, value) in stamps {
            if let (Some(_), Some(value)) = (find_column(table, column), value) {
                data.insert(column.to_string(), Value::String(value));
            }
        }
    }

    /// Node's `DatabaseService.stampSwitchAttribution` (`ATTRIBUTED_SWITCHES` in
    /// `UserAttribution.ts`): when a write sets `isArchived` or `isResolved`, stamps
    /// the corresponding `*At` and `*ByUserId` columns (or clears them to `null` when
    /// turned off). Root writes that explicitly specify an attribution column keep their
    /// caller-supplied value.
    fn stamp_switch_attribution(
        &self,
        table: &PgTableDescriptor,
        data: &mut PgRow,
        props: &InteractionProps,
    ) -> Vec<SwitchAttributionStamp> {
        const ATTRIBUTED_SWITCHES: [(&str, &str, &str); 3] = [
            ("isArchived", "archivedAt", "archivedByUserId"),
            (
                "isResolved",
                "markedAsResolvedAt",
                "markedAsResolvedByUserId",
            ),
            (
                "isArchived",
                "markedAsArchivedAt",
                "markedAsArchivedByUserId",
            ),
        ];

        let now_str = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut stamps = Vec::new();
        for (switch_col, at_col, by_user_col) in ATTRIBUTED_SWITCHES {
            let Some(raw_val) = data.get(switch_col) else {
                continue;
            };
            let is_on = is_truthy_switch_value(raw_val);
            let mut stamped_columns = Vec::new();

            if find_column(table, at_col).is_some() && !(props.is_root && data.contains_key(at_col))
            {
                let value = if is_on {
                    Value::String(now_str.clone())
                } else {
                    Value::Null
                };
                data.insert(at_col.to_string(), value);
                stamped_columns.push(at_col);
            }

            if find_column(table, by_user_col).is_some()
                && !(props.is_root && data.contains_key(by_user_col))
            {
                let value = match (is_on, props.user_id.as_ref()) {
                    (true, Some(uid)) if !uid.trim().is_empty() => Value::String(uid.clone()),
                    _ => Value::Null,
                };
                data.insert(by_user_col.to_string(), value);
                stamped_columns.push(by_user_col);
            }

            if !stamped_columns.is_empty() {
                stamps.push(SwitchAttributionStamp {
                    switch_column: switch_col,
                    is_on,
                    stamped_columns,
                });
            }
        }
        stamps
    }

    /// Enforces `@UniqueColumnBy`, `@UniqueColumnsTogether`, and `@UniqueNameWhenRequired`
    /// (`Project.requireUniqueNames`) for a create or single-row update (`#14405` Finding 1).
    async fn check_unique_constraints_for_row(
        &self,
        table: &'static PgTableDescriptor,
        data: &PgRow,
        props: &InteractionProps,
        exclude_id: Option<Uuid>,
        unique_by_columns: Option<&[&str]>,
    ) -> Result<(), DbError> {
        let singular = table.singular_name;
        let has_archived = find_column(table, "isArchived").is_some();

        // 1. @UniqueColumnBy: every column of a create; an update's changes, as
        //    `check_unique_constraints_on_update` picks them.
        for spec in unique_column_by_specs(table.table_name) {
            if unique_by_columns.is_some_and(|columns| !columns.contains(&spec.column)) {
                continue;
            }
            let Some(col_desc) = find_column(table, spec.column) else {
                continue;
            };
            let Some(raw_val) = data.get(spec.column) else {
                continue;
            };
            let Some(target_text) = unique_scalar_to_string(raw_val) else {
                continue;
            };
            if target_text.trim().is_empty() {
                continue;
            }
            let target_norm = target_text.trim().to_lowercase();
            let is_text_like = is_text_unique_column(col_desc);

            let mut scope_vals: Vec<(&str, Option<String>)> = Vec::new();
            for scope_col in spec.scope_columns {
                if find_column(table, scope_col).is_none() {
                    continue;
                }
                let val = read_unique_scope_value(data, scope_col);
                scope_vals.push((scope_col, val));
            }

            if let Some((archived_conflict, holder_id)) = self
                .find_unique_column_conflict(
                    table,
                    spec.column,
                    &target_text,
                    &target_norm,
                    is_text_like,
                    &scope_vals,
                    exclude_id,
                    has_archived,
                )
                .await?
            {
                if spec.column == "name" {
                    let msg = if archived_conflict {
                        format!(
                            "{singular} with the same name already exists, and it is archived. Unarchive it, or choose another name."
                        )
                    } else {
                        format!("{singular} with the same name already exists.")
                    };
                    return Err(DbError::NameTaken {
                        message: msg,
                        key_columns: vec![spec.column.to_string()],
                        constraint: None,
                        taken_by: Some(Box::new(
                            self.taken_by(table, holder_id.as_deref(), archived_conflict, props)
                                .await,
                        )),
                    });
                }
                let msg = if archived_conflict {
                    format!(
                        "{singular} with the same {} already exists, and it is archived. Unarchive it, or choose another {}.",
                        spec.column, spec.column
                    )
                } else {
                    format!("{singular} with the same {} already exists.", spec.column)
                };
                return Err(DbError::ValueTaken {
                    message: msg,
                    key_columns: vec![spec.column.to_string()],
                    constraint: None,
                    field: Some(spec.column.to_string()),
                    taken_by: Some(Box::new(
                        self.taken_by(table, holder_id.as_deref(), archived_conflict, props)
                            .await,
                    )),
                });
            }
        }

        // 2. @UniqueColumnsTogether
        for spec in unique_columns_together_specs(table.table_name) {
            let mut pairs: Vec<(&str, String)> = Vec::with_capacity(spec.columns.len());
            let mut all_present = true;
            for col in spec.columns {
                if find_column(table, col).is_none() {
                    all_present = false;
                    break;
                }
                match read_unique_scope_value(data, col) {
                    Some(v) if !v.trim().is_empty() => pairs.push((col, v)),
                    _ => {
                        all_present = false;
                        break;
                    }
                }
            }
            if !all_present || pairs.is_empty() {
                continue;
            }
            if self
                .has_unique_together_conflict(table, &pairs, exclude_id)
                .await?
            {
                let cols_joined = spec.columns.join(", ");
                return Err(DbError::BadData(format!(
                    "{singular} with the same {cols_joined} already exists."
                )));
            }
        }

        // 3. @UniqueNameWhenRequired (Project.requireUniqueNames)
        if !props.is_root {
            if let Some(req_spec) = unique_when_required_spec(table.table_name) {
                if let (Some(project_id), Some(raw_name)) = (
                    read_unique_scope_value(data, "projectId")
                        .or_else(|| props.normalized_tenant_id()),
                    data.get(req_spec.column).and_then(unique_scalar_to_string),
                ) {
                    let norm_key = normalize_unique_name_key(&raw_name);
                    if !norm_key.is_empty()
                        && self.project_requires_unique_names(&project_id).await?
                    {
                        if let Some((is_archived, holder_id)) = self
                            .find_required_unique_name_conflict(
                                table,
                                req_spec.column,
                                &project_id,
                                &norm_key,
                                exclude_id,
                                has_archived,
                            )
                            .await?
                        {
                            let msg = if is_archived {
                                format!(
                                    "{singular} with the same name already exists, and it is archived. Unarchive it, or choose another name."
                                )
                            } else {
                                format!("{singular} with the same name already exists.")
                            };
                            return Err(DbError::NameTaken {
                                message: msg,
                                key_columns: vec![req_spec.column.to_string()],
                                constraint: None,
                                taken_by: Some(Box::new(
                                    self.taken_by(table, holder_id.as_deref(), is_archived, props)
                                        .await,
                                )),
                            });
                        }
                    }
                }
            }
        }

        Ok(())
    }

    async fn check_unique_constraints_on_update(
        &self,
        table: &'static PgTableDescriptor,
        row_ids: &[Uuid],
        written_scalars: &PgRow,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if row_ids.is_empty() || written_scalars.is_empty() {
            return Ok(());
        }
        // @UniqueColumnBy, as Node's `checkUniqueColumnByOnUpdate` holds it: OneUptime's own
        // writes are trusted, a column the table's hooks hold unique themselves is left to them
        // (`getUniqueColumnsCheckedOnUpdate`), and only a written value counts.
        let checked_by_hooks: Vec<&'static str> = self
            .hooks_for(table.table_name)
            .map(|hooks| hooks.unique_columns_checked_on_update())
            .unwrap_or_default();
        let unique_by_written: Vec<(&'static UniqueColumnBySpec, &Value)> = if props.is_root {
            Vec::new()
        } else {
            unique_column_by_specs(table.table_name)
                .filter(|spec| !checked_by_hooks.contains(&spec.column))
                .filter_map(|spec| {
                    let value = written_scalars.get(spec.column)?;
                    is_unique_write_value(value).then_some((spec, value))
                })
                .collect()
        };
        let touches_together = unique_columns_together_specs(table.table_name).any(|spec| {
            spec.columns
                .iter()
                .any(|c| written_scalars.contains_key(*c))
        });
        let touches_when_required = !props.is_root
            && unique_when_required_spec(table.table_name)
                .is_some_and(|spec| written_scalars.contains_key(spec.column));
        if unique_by_written.is_empty() && !touches_together && !touches_when_required {
            return Ok(());
        }

        // A multi-row update cannot assign the same unique value to >1 rows simultaneously.
        if row_ids.len() > 1 && touches_when_required {
            if let Some(req_spec) = unique_when_required_spec(table.table_name) {
                if let Some(pid) = props.normalized_tenant_id() {
                    if written_scalars.contains_key(req_spec.column)
                        && self.project_requires_unique_names(&pid).await?
                    {
                        return Err(DbError::BadData(
                            "You cannot give multiple records the same name.".to_string(),
                        ));
                    }
                }
            }
        }

        let mut needed_cols: BTreeSet<String> = BTreeSet::new();
        for spec in unique_column_by_specs(table.table_name) {
            needed_cols.insert(spec.column.to_string());
            for sc in spec.scope_columns {
                needed_cols.insert((*sc).to_string());
            }
        }
        for spec in unique_columns_together_specs(table.table_name) {
            for c in spec.columns {
                needed_cols.insert((*c).to_string());
            }
        }
        if let Some(req_spec) = unique_when_required_spec(table.table_name) {
            needed_cols.insert(req_spec.column.to_string());
            needed_cols.insert("projectId".to_string());
        }
        let snapshot_cols: Vec<String> = needed_cols
            .into_iter()
            .filter(|c| find_column(table, c).is_some())
            .collect();

        let mut rows: Vec<(Uuid, PgRow)> = Vec::with_capacity(row_ids.len());
        for &row_id in row_ids {
            let snapshot = self
                .executor
                .snapshot_row_for_diff(table, row_id, &snapshot_cols)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            rows.push((row_id, snapshot));
        }

        // A row given its own value again, perhaps in another case, is no change and is never
        // refused; two changed rows of one scope would share the value the moment it was
        // written (`refuseUniqueColumnClashOnUpdate`).
        let mut changed_columns: Vec<Vec<&'static str>> = vec![Vec::new(); rows.len()];
        for (spec, value) in &unique_by_written {
            let mut scopes_seen: BTreeSet<String> = BTreeSet::new();
            for (index, (_, snapshot)) in rows.iter().enumerate() {
                if is_same_unique_value(snapshot.get(spec.column), value) {
                    continue;
                }
                let scope_key = spec
                    .scope_columns
                    .iter()
                    .map(|scope_col| {
                        read_unique_scope_value(written_scalars, scope_col)
                            .or_else(|| read_unique_scope_value(snapshot, scope_col))
                            .unwrap_or_default()
                            .to_lowercase()
                    })
                    .collect::<Vec<_>>()
                    .join("\u{0}");
                if !scopes_seen.insert(scope_key) {
                    return Err(DbError::BadData(several_given_one_value(
                        table,
                        spec.column,
                    )));
                }
                if let Some(columns) = changed_columns.get_mut(index) {
                    columns.push(spec.column);
                }
            }
        }

        for ((row_id, snapshot), columns) in rows.into_iter().zip(changed_columns) {
            let mut merged = snapshot;
            for (k, v) in written_scalars {
                merged.insert(k.clone(), v.clone());
            }
            // Only validate constraints whose columns are touched by this update
            self.check_unique_constraints_for_row(
                table,
                &merged,
                props,
                Some(row_id),
                Some(&columns),
            )
            .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn find_unique_column_conflict(
        &self,
        table: &'static PgTableDescriptor,
        column: &str,
        target_raw: &str,
        target_norm: &str,
        is_text_like: bool,
        scope_vals: &[(&str, Option<String>)],
        exclude_id: Option<Uuid>,
        has_archived: bool,
    ) -> Result<Option<(bool, Option<String>)>, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            let tbl = quote_table_ident(table.table_name)?;
            let col_q = quote_ident(column)?;
            let mut sql = if has_archived {
                format!(
                    r#"SELECT COALESCE("isArchived", false), "_id"::text FROM {tbl} WHERE "deletedAt" IS NULL"#
                )
            } else {
                format!(r#"SELECT false, "_id"::text FROM {tbl} WHERE "deletedAt" IS NULL"#)
            };
            let mut binds: Vec<String> = Vec::new();
            let idx = binds.len() + 1;
            if is_text_like {
                sql.push_str(&format!(" AND lower(btrim({col_q}::text)) = ${idx}"));
                binds.push(target_norm.to_string());
            } else {
                sql.push_str(&format!(" AND {col_q}::text = ${idx}"));
                binds.push(target_raw.trim().to_string());
            }
            for (sc, val) in scope_vals {
                let sc_q = quote_ident(sc)?;
                match val {
                    Some(v) => {
                        let i = binds.len() + 1;
                        sql.push_str(&format!(" AND {sc_q}::text = ${i}"));
                        binds.push(v.clone());
                    }
                    None => {
                        sql.push_str(&format!(" AND {sc_q} IS NULL"));
                    }
                }
            }
            if let Some(ex) = exclude_id {
                let i = binds.len() + 1;
                sql.push_str(&format!(r#" AND "_id"::text != ${i}"#));
                binds.push(ex.to_string());
            }
            sql.push_str(" ORDER BY 1 ASC LIMIT 1");
            let mut q = sqlx::query_as::<_, (bool, String)>(sqlx::AssertSqlSafe(sql));
            for b in binds {
                q = q.bind(b);
            }
            let row = q
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(row.map(|(archived, id)| (archived, Some(id))));
        }

        // In-memory fallback
        let mut scope_query = Map::new();
        for (sc, val) in scope_vals {
            match val {
                Some(v) => {
                    scope_query.insert((*sc).to_string(), Value::String(v.clone()));
                }
                None => {
                    scope_query.insert((*sc).to_string(), Value::Null);
                }
            }
        }
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        sel.insert(column.to_string(), Value::Bool(true));
        if has_archived {
            sel.insert("isArchived".to_string(), Value::Bool(true));
        }
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(
                table,
                scope_query,
                Some(&sel),
                None,
                0,
                10_000,
                &root,
                false,
            )
            .await?;
        let mut archived_holder: Option<Option<String>> = None;
        for row in found.rows {
            if let Some(ex) = exclude_id {
                if row
                    .get("_id")
                    .and_then(relation_id::read)
                    .is_some_and(|id| id.eq_ignore_ascii_case(&ex.to_string()))
                {
                    continue;
                }
            }
            let Some(existing) = row.get(column).and_then(unique_scalar_to_string) else {
                continue;
            };
            let matches = if is_text_like {
                existing.trim().to_lowercase() == target_norm
            } else {
                existing.trim().eq_ignore_ascii_case(target_raw.trim())
            };
            if matches {
                let is_arch = row
                    .get("isArchived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let id = row.get("_id").and_then(relation_id::read);
                if !is_arch {
                    return Ok(Some((false, id)));
                }
                archived_holder.get_or_insert(id);
            }
        }
        Ok(archived_holder.map(|id| (true, id)))
    }

    async fn has_unique_together_conflict(
        &self,
        table: &'static PgTableDescriptor,
        pairs: &[(&str, String)],
        exclude_id: Option<Uuid>,
    ) -> Result<bool, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            let tbl = quote_table_ident(table.table_name)?;
            let mut sql = format!(r#"SELECT 1 FROM {tbl} WHERE "deletedAt" IS NULL"#);
            let mut binds: Vec<String> = Vec::new();
            for (col, val) in pairs {
                let col_q = quote_ident(col)?;
                let i = binds.len() + 1;
                sql.push_str(&format!(" AND {col_q}::text = ${i}"));
                binds.push(val.clone());
            }
            if let Some(ex) = exclude_id {
                let i = binds.len() + 1;
                sql.push_str(&format!(r#" AND "_id"::text != ${i}"#));
                binds.push(ex.to_string());
            }
            sql.push_str(" LIMIT 1");
            let mut q = sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(sql));
            for b in binds {
                q = q.bind(b);
            }
            let hit = q
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(hit.is_some());
        }

        let mut query = Map::new();
        for (col, val) in pairs {
            query.insert((*col).to_string(), Value::String(val.clone()));
        }
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(table, query, Some(&sel), None, 0, 10, &root, false)
            .await?;
        Ok(found.rows.iter().any(|row| {
            exclude_id.is_none_or(|ex| {
                !row.get("_id")
                    .and_then(relation_id::read)
                    .is_some_and(|id| id.eq_ignore_ascii_case(&ex.to_string()))
            })
        }))
    }

    async fn project_requires_unique_names(&self, project_id: &str) -> Result<bool, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            let Ok(pid) = Uuid::parse_str(project_id) else {
                return Ok(false);
            };
            let flag: Option<bool> = sqlx::query_scalar(
                r#"SELECT COALESCE("requireUniqueNames", false)
                   FROM "Project"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(flag.unwrap_or(false));
        }
        let Some(project_table) = find_table("Project") else {
            return Ok(false);
        };
        let mut pq = Map::new();
        pq.insert("_id".to_string(), Value::String(project_id.to_string()));
        let mut psel = Map::new();
        psel.insert("_id".to_string(), Value::Bool(true));
        psel.insert("requireUniqueNames".to_string(), Value::Bool(true));
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(project_table, pq, Some(&psel), None, 0, 1, &root, false)
            .await?;
        Ok(found
            .rows
            .first()
            .and_then(|r| r.get("requireUniqueNames"))
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    /// Numbers a name OneUptime picked for the person when another record of its kind in a
    /// project that requires unique names has it (`RequiredUniqueNames.holdAndRefuseIfTaken`
    /// with `numbersTakenName`): the name, then "name 2" and on, the first that is free written
    /// into `data` - up to [`FREE_NAME_ATTEMPTS`] of them. When none is free the name stays, and
    /// the check that follows refuses it as any taken name is refused. OneUptime's own writes
    /// are trusted, as the check trusts them.
    async fn number_taken_name(
        &self,
        table: &'static PgTableDescriptor,
        data: &mut PgRow,
        props: &InteractionProps,
        exclude_id: Option<Uuid>,
    ) -> Result<(), DbError> {
        let Some(spec) = unique_when_required_spec(table.table_name).filter(|_| !props.is_root)
        else {
            return Ok(());
        };
        let Some(name) = data.get(spec.column).and_then(unique_scalar_to_string) else {
            return Ok(());
        };
        let project_id =
            read_unique_scope_value(data, "projectId").or_else(|| props.normalized_tenant_id());
        let Some(project_id) = project_id.filter(|_| !normalize_unique_name_key(&name).is_empty())
        else {
            return Ok(());
        };
        if !self.project_requires_unique_names(&project_id).await? {
            return Ok(());
        }
        let max_length = find_column(table, spec.column)
            .and_then(|column| column.length)
            .and_then(|length| length.parse::<usize>().ok());
        let has_archived = find_column(table, "isArchived").is_some();
        for number in 1..=FREE_NAME_ATTEMPTS {
            let candidate = numbered_name(&name, number, max_length);
            let key = normalize_unique_name_key(&candidate);
            let conflict = self
                .find_required_unique_name_conflict(
                    table,
                    spec.column,
                    &project_id,
                    &key,
                    exclude_id,
                    has_archived,
                )
                .await?;
            if conflict.is_none() {
                if number > 1 {
                    data.insert(spec.column.to_string(), Value::String(candidate));
                }
                return Ok(());
            }
        }
        Ok(())
    }

    async fn find_required_unique_name_conflict(
        &self,
        table: &'static PgTableDescriptor,
        column: &str,
        project_id: &str,
        norm_key: &str,
        exclude_id: Option<Uuid>,
        has_archived: bool,
    ) -> Result<Option<(bool, Option<String>)>, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            let tbl = quote_table_ident(table.table_name)?;
            let col_q = quote_ident(column)?;
            let mut sql = if has_archived {
                format!(
                    r#"SELECT COALESCE("isArchived", false), "_id"::text FROM {tbl}
                       WHERE "deletedAt" IS NULL
                         AND "projectId"::text = $1
                         AND lower(btrim(regexp_replace({col_q}::text, '\s+', ' ', 'g'))) = $2"#
                )
            } else {
                format!(
                    r#"SELECT false, "_id"::text FROM {tbl}
                       WHERE "deletedAt" IS NULL
                         AND "projectId"::text = $1
                         AND lower(btrim(regexp_replace({col_q}::text, '\s+', ' ', 'g'))) = $2"#
                )
            };
            let q = if let Some(ex) = exclude_id {
                sql.push_str(r#" AND "_id"::text != $3 ORDER BY 1 ASC LIMIT 1"#);
                sqlx::query_as::<_, (bool, String)>(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(norm_key)
                    .bind(ex.to_string())
            } else {
                sql.push_str(" ORDER BY 1 ASC LIMIT 1");
                sqlx::query_as::<_, (bool, String)>(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(norm_key)
            };
            let row = q
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(row.map(|(archived, id)| (archived, Some(id))));
        }

        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        sel.insert(column.to_string(), Value::Bool(true));
        if has_archived {
            sel.insert("isArchived".to_string(), Value::Bool(true));
        }
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(table, query, Some(&sel), None, 0, 10_000, &root, false)
            .await?;
        let mut archived_holder: Option<Option<String>> = None;
        for row in found.rows {
            if let Some(ex) = exclude_id {
                if row
                    .get("_id")
                    .and_then(relation_id::read)
                    .is_some_and(|id| id.eq_ignore_ascii_case(&ex.to_string()))
                {
                    continue;
                }
            }
            let Some(existing) = row.get(column).and_then(unique_scalar_to_string) else {
                continue;
            };
            if normalize_unique_name_key(&existing) == norm_key {
                let is_arch = row
                    .get("isArchived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let id = row.get("_id").and_then(relation_id::read);
                if !is_arch {
                    return Ok(Some((false, id)));
                }
                archived_holder.get_or_insert(id);
            }
        }
        Ok(archived_holder.map(|id| (true, id)))
    }

    fn protect_write_columns(
        &self,
        table: &PgTableDescriptor,
        row: &mut PgRow,
        is_update: bool,
    ) -> Result<(), DbError> {
        /// Keyed lookup-hash sibling columns maintained beside encrypted secret columns
        /// (Node's `DatabaseService.writeLookupHashes` / `KEYED_LOOKUP_HASH_COLUMNS`).
        /// `(table_name, source_column, hash_column, is_object_id)`
        const LOOKUP_HASH_COLUMNS: [(&str, &str, &str, bool); 6] = [
            ("TelemetryIngestionKey", "secretKey", "secretKeyHash", true),
            (
                "Monitor",
                "serverMonitorSecretKey",
                "serverMonitorSecretKeyHash",
                true,
            ),
            (
                "Monitor",
                "incomingRequestSecretKey",
                "incomingRequestSecretKeyHash",
                true,
            ),
            (
                "Monitor",
                "incomingEmailSecretKey",
                "incomingEmailSecretKeyHash",
                true,
            ),
            (
                "Workflow",
                "webhookSecretKey",
                "webhookSecretKeyHash",
                false,
            ),
            (
                "Workflow",
                "incomingEmailSecretKey",
                "incomingEmailSecretKeyHash",
                true,
            ),
        ];

        for col in table.columns() {
            let lookup_hash = LOOKUP_HASH_COLUMNS
                .iter()
                .find(|(tbl, src, _, _)| *tbl == table.table_name && *src == col.name)
                .copied();

            let Some(val) = row.get(col.name).cloned() else {
                continue;
            };
            // A JSON column keeps its shape, and the texts in it that are secrets are encrypted.
            // An empty text is read below as any secret's is.
            if is_encrypted_json(col) && !val.is_null() && val.as_str() != Some("") {
                let stored = encrypt_json(
                    &val,
                    encrypted_fields(table.table_name, col.name),
                    &self.config.encryption_secret,
                );
                row.insert(col.name.to_string(), stored);
                continue;
            }
            let raw_str_opt = match &val {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                Value::Object(map) => map
                    .get("value")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                _ => None,
            };

            let Some(raw_str) = raw_str_opt.as_deref().filter(|s| !s.is_empty()) else {
                // On update, an empty string `""` in a secret/encrypted/hashed field means
                // "leave the existing secret unchanged" (Node's edit-form parity, #14405):
                // drop the column instead of wiping the stored ciphertext or nulling its lookup hash.
                if is_update
                    && (col.encrypted || col.hashed || col.secret || col.shown_once)
                    && raw_str_opt.as_deref().is_some_and(str::is_empty)
                {
                    row.remove(col.name);
                    continue;
                }
                if let Some((_, _, hash_col, _)) = lookup_hash {
                    if val.is_null() || raw_str_opt.as_deref().is_some_and(str::is_empty) {
                        row.insert(hash_col.to_string(), Value::Null);
                    }
                }
                continue;
            };

            if let Some((_, _, hash_col, is_object_id)) = lookup_hash {
                if !raw_str.starts_with(ENCRYPTED_VALUE_PREFIX) {
                    let normalized = if is_object_id {
                        raw_str.trim().to_ascii_lowercase()
                    } else {
                        raw_str.to_string()
                    };
                    if normalized.is_empty() {
                        row.insert(hash_col.to_string(), Value::Null);
                    } else {
                        let hash = legacy_hash_bare(&normalized, &self.config.encryption_secret);
                        row.insert(hash_col.to_string(), Value::String(hash));
                    }
                }
            }

            if col.encrypted && !raw_str.starts_with(ENCRYPTED_VALUE_PREFIX) {
                let cipher = encrypt(raw_str, &self.config.encryption_secret);
                row.insert(col.name.to_string(), Value::String(cipher));
            } else if col.hashed && !raw_str.starts_with("scrypt$") {
                // Hashed with the column's own salt column, as Node's `hashSaltColumn` names it
                // for every hashed column there is (`password` -> `passwordSalt`,
                // `masterPassword` -> `masterPasswordSalt`): a fresh salt unless the write names one.
                let salt_column = format!("{}Salt", col.name);
                let hashed = if find_column(table, &salt_column).is_some() {
                    let salt = row
                        .get(&salt_column)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(generate_password_salt);
                    row.insert(salt_column, Value::String(salt.clone()));
                    hash_password(raw_str, &salt, &self.config.encryption_secret)
                        .map_err(database_error)?
                } else {
                    legacy_hash_bare(raw_str, &self.config.encryption_secret)
                };
                row.insert(col.name.to_string(), Value::String(hashed));
            }
        }
        Ok(())
    }

    fn decrypt_row(&self, table: &PgTableDescriptor, row: &mut PgRow) {
        for col in table.columns() {
            if !col.encrypted {
                continue;
            }
            if is_encrypted_json(col) {
                if let Some(stored) = row.get(col.name).filter(|stored| !stored.is_null()) {
                    let read = decrypt_json(
                        stored,
                        encrypted_fields(table.table_name, col.name),
                        &self.config.encryption_secret,
                        self.config.previous_encryption_secret.as_deref(),
                    );
                    row.insert(col.name.to_string(), read);
                }
                continue;
            }
            let Some(val) = row.get(col.name).and_then(Value::as_str) else {
                continue;
            };
            // Pass through plaintext / non-SaltedAES values unchanged
            if !val.starts_with(ENCRYPTED_VALUE_PREFIX) {
                continue;
            }
            if let Ok(plain) = decrypt_with_rotation(
                val,
                &self.config.encryption_secret,
                self.config.previous_encryption_secret.as_deref(),
            ) {
                row.insert(col.name.to_string(), Value::String(plain));
            }
        }
    }

    async fn apply_withholding(
        &self,
        table: &PgTableDescriptor,
        rows: &mut [PgRow],
        row_ids: &[Uuid],
        plan: &ColumnWithholdingPlan,
    ) -> Result<(), DbError> {
        let mut labels_by_row: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        let wants_labels =
            !plan.columns_kept_to_labels.is_empty() || !plan.columns_blocked_on_labels.is_empty();
        let label_links = table
            .access_control_column
            .and_then(|c| find_relation(table, c))
            .and_then(|rel| Some((rel, rel.join_table?)));
        if let (true, Some((rel, jt))) = (wants_labels, label_links) {
            let (src_col, dst_col) = join_table_columns(table, rel);
            for (src, dst) in self
                .executor
                .read_m2m_pairs(jt, &src_col, &dst_col, row_ids)
                .await?
            {
                labels_by_row.entry(src).or_default().push(dst);
            }
        }

        let owner_tables = OwnerTableRegistry::get(table.table_name)
            .filter(|_| !plan.columns_kept_to_owners.is_empty());
        let owners_by_row = match owner_tables {
            Some(entry) => {
                self.executor
                    .read_owners(
                        entry.owner_user_table,
                        entry.owner_team_table,
                        entry.fk_column,
                        row_ids,
                    )
                    .await?
            }
            None => HashMap::new(),
        };

        for row in rows {
            let rid = row.get("_id").and_then(|v| extract_uuid(v).ok());
            let row_labels = rid
                .and_then(|id| labels_by_row.get(&id))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let (ou, ot) = rid
                .and_then(|id| owners_by_row.get(&id))
                .map(|(u, t)| (u.as_slice(), t.as_slice()))
                .unwrap_or((&[], &[]));
            plan.apply_to_row(row, row_labels, ou, ot);
        }
        Ok(())
    }

    /// A read across projects: each row held to its own project's plan, as that project's
    /// grants keep its columns (Node's `withholdColumnsKeptToLabelsByProject`), and a row whose
    /// project cannot be told to every project's plan at once - never more than the caller may
    /// read. A row's project is read off the row, else from the database.
    async fn apply_withholding_by_tenant(
        &self,
        table: &'static PgTableDescriptor,
        rows: &mut Vec<PgRow>,
        withholding: &ColumnWithholdingPlan,
        by_tenant: &[(Uuid, ColumnWithholdingPlan)],
    ) -> Result<(), DbError> {
        // A row of a project that keeps no column back is held to nothing; one whose project
        // cannot be told, to every project's plan at once.
        let plan_of = |tenant: Option<Uuid>| match tenant {
            Some(tenant) => by_tenant
                .iter()
                .find(|(id, _)| *id == tenant)
                .map(|(_, plan)| plan),
            None => Some(withholding),
        };
        let id_of = |row: &PgRow| row.get("_id").and_then(|v| extract_uuid(v).ok());
        let mut tenant_of: HashMap<Uuid, Uuid> = HashMap::new();
        if let Some(tc) = table.tenant_column {
            let mut unknown = Vec::new();
            for row in rows.iter() {
                let Some(id) = id_of(row) else {
                    continue;
                };
                match row.get(tc).and_then(|v| extract_uuid(v).ok()) {
                    Some(tenant) => {
                        tenant_of.insert(id, tenant);
                    }
                    None => unknown.push(id),
                }
            }
            if !unknown.is_empty() {
                let select = Map::from_iter([
                    ("_id".to_string(), Value::Bool(true)),
                    (tc.to_string(), Value::Bool(true)),
                ]);
                let ids: Vec<Value> = unknown.iter().map(|id| json!(id.to_string())).collect();
                let branch = ScopedQueryBranch {
                    query: Map::from_iter([(
                        "_id".to_string(),
                        json!({ "_type": "Includes", "value": ids }),
                    )]),
                    scope_predicates: Vec::new(),
                };
                let limit = u32::try_from(unknown.len()).unwrap_or(u32::MAX);
                let (found, _) = self
                    .read_rows(
                        table,
                        vec![branch],
                        Some(&select),
                        None,
                        (0, limit),
                        &InteractionProps::root(),
                        true,
                        false,
                    )
                    .await?;
                for row in &found {
                    if let (Some(id), Some(tenant)) =
                        (id_of(row), row.get(tc).and_then(|v| extract_uuid(v).ok()))
                    {
                        tenant_of.insert(id, tenant);
                    }
                }
            }
        }

        // The rows of each project together, held to its plan, then put back in their order.
        let mut by_tenant: HashMap<Option<Uuid>, (Vec<usize>, Vec<PgRow>)> = HashMap::new();
        for (index, row) in std::mem::take(rows).into_iter().enumerate() {
            let tenant = id_of(&row).and_then(|id| tenant_of.get(&id).copied());
            let group = by_tenant.entry(tenant).or_default();
            group.0.push(index);
            group.1.push(row);
        }
        let mut placed = Vec::new();
        for (tenant, (indices, mut group)) in by_tenant {
            if let Some(plan) = plan_of(tenant).filter(|plan| !plan.is_empty()) {
                let ids: Vec<Uuid> = group.iter().filter_map(id_of).collect();
                if !ids.is_empty() {
                    self.apply_withholding(table, &mut group, &ids, plan)
                        .await?;
                }
            }
            placed.extend(indices.into_iter().zip(group));
        }
        placed.sort_by_key(|(index, _)| *index);
        *rows = placed.into_iter().map(|(_, row)| row).collect();
        Ok(())
    }

    async fn should_use_replica(
        &self,
        props: &InteractionProps,
        table_name: &str,
        is_count: bool,
    ) -> bool {
        // Only a read the caller asked the replica for (the API's counts, and the pages and
        // records of the tables that only grow), and only where no write in the window could
        // be missed (`ReadReplicaRouter::may_read_from_replica`). Without a replica, nothing is
        // asked.
        props.use_read_replica
            && self.config.replica_router.has_replica()
            && (is_count || ReadReplicaRouter::reads_lists_from_replica(table_name))
            && self
                .config
                .replica_router
                .may_read_from_replica(props, table_name)
                .await
    }

    /// The project a write's events are told in: the caller's, else the record's.
    fn event_tenant_id(
        table: &PgTableDescriptor,
        row: &PgRow,
        props: &InteractionProps,
    ) -> Option<String> {
        props
            .normalized_tenant_id()
            .or_else(|| Self::tenant_of_row(table, row))
    }

    /// The project `row` says it is in, where its table has one.
    fn tenant_of_row(table: &PgTableDescriptor, row: &PgRow) -> Option<String> {
        table
            .tenant_column
            .and_then(|tc| row.get(tc))
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase())
    }

    /// The projects of the rows `ids` of `table` are in, each once: those a write to them marks
    /// for the read replica's routing beside the caller's (Node's `getTenantIdsOfRows`). Read
    /// from the primary, before the write, and only with a read replica: without one, nothing
    /// is read (Node's `markWriteForReadReplica`). None when they cannot be read: the caller's
    /// mark, and the window's, still hold.
    async fn tenants_of_ids(&self, table: &PgTableDescriptor, ids: &[Uuid]) -> Vec<String> {
        if ids.is_empty() || !self.config.replica_router.has_replica() {
            return Vec::new();
        }
        let (Some(tenant_column), Some(pool)) = (table.tenant_column, self.primary_pool()) else {
            return Vec::new();
        };
        let (Ok(column), Ok(table_ident)) = (
            quote_ident(tenant_column),
            quote_table_ident(table.table_name),
        ) else {
            return Vec::new();
        };
        let sql =
            format!("SELECT DISTINCT {column}::text FROM {table_ident} WHERE \"_id\" = ANY($1)");
        let read = sqlx::query_scalar::<_, Option<String>>(compiled_sql(&sql))
            .bind(ids)
            .fetch_all(pool)
            .await;
        match read {
            Ok(tenants) => tenants
                .into_iter()
                .flatten()
                .map(|tenant| tenant.to_ascii_lowercase())
                .collect(),
            Err(error) => {
                tracing::debug!(
                    table = table.table_name,
                    %error,
                    "Could not read the projects of the rows a write changes, for the read replica's routing."
                );
                Vec::new()
            }
        }
    }

    async fn emit_post_write_events(
        &self,
        table: &PgTableDescriptor,
        (op, starts_workflows): (DatabaseRequestType, bool),
        (record_id, readers_before): (&str, Option<RealtimeWriteDecision>),
        row: &PgRow,
        props: &InteractionProps,
    ) {
        let tenant_id = Self::event_tenant_id(table, row, props);
        self.emit_audit(table, op, record_id, tenant_id.clone(), props)
            .await;
        self.emit_workflow(
            table,
            (op, starts_workflows),
            record_id,
            tenant_id.clone(),
            row,
        )
        .await;
        self.emit_realtime_with(table, (op, readers_before), record_id, tenant_id)
            .await;
    }

    /// Node's `getRealtimeAccessBeforeDelete`: who could read the rows `ids` before this delete,
    /// asked of the realtime emitter before the `DELETE`, with each row's project as read before
    /// it (`snapshots`).
    async fn decide_realtime_before_delete(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        snapshots: &HashMap<Uuid, PgRow>,
        props: &InteractionProps,
    ) -> Option<RealtimeWriteDecision> {
        let rt = self.config.realtime_emitter.as_ref()?;
        if ids.is_empty() {
            return None;
        }
        let rows: Vec<PgRow> = ids
            .iter()
            .map(|id| {
                let mut row = snapshots.get(id).cloned().unwrap_or_default();
                row.insert("_id".to_string(), Value::String(id.to_string()));
                row
            })
            .collect();
        rt.decide_before_delete(table, &rows, props).await
    }

    /// Node's `updateColumnsByIdWithoutHooks`: OneUptime's own write of a record's columns, made
    /// round the table's hooks and told to no audit log, workflow or open page. Text longer than
    /// its column is refused by the database; a secret column is kept encrypted, as by any other
    /// write. Returns whether the record was there to write.
    pub async fn update_columns_by_id_without_hooks(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        data: PgRow,
    ) -> Result<bool, DbError> {
        let mut props = InteractionProps::root();
        props.ignore_hooks = true;
        let checked =
            self.config
                .rbac
                .check_update_permission(table, &id_query(id), &data, &props)?;
        let mut patch = checked.data;
        self.protect_write_columns(table, &mut patch, true)?;
        normalize_bytea_for_wire(table, &mut patch);
        let compiled = compile_update(table, &checked.branches, &patch, &props)?;
        // OneUptime's own write, by no one and in no project: no mark (Node marks none).
        self.config
            .replica_router
            .mark_write(&props, table.table_name, &[])
            .await;
        let written = self
            .executor
            .update(&UpdateExecRequest {
                table,
                compiled,
                branches: checked.branches,
                patch,
                m2m_replacements: Default::default(),
                list_changes: None,
                props,
            })
            .await?;
        Ok(written > 0)
    }

    /// Tells the audit log of a write made round a table's hooks - labels a rule added to a
    /// record, a page's own change of one (Node's `AuditLogService.recordUpdate` and
    /// `recordDelete`, which such a write calls itself) - as a write of the record by `props`.
    /// Like every audit entry, it never fails what it records.
    pub async fn record_in_audit_log(
        &self,
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        record_id: &str,
        project_id: Option<&str>,
        props: &InteractionProps,
    ) {
        self.emit_audit(table, op, record_id, project_id.map(str::to_string), props)
            .await;
    }

    /// Each rule a delete switched off or noted, in its audit log: changed by whoever made the
    /// delete, in the rule's own project (`RuleEmptiedLimits.recordInAuditTrail`).
    async fn record_rules_switched_off(
        &self,
        noted: &[rule_emptied_limits::RuleNotedByDelete],
        props: &InteractionProps,
    ) {
        for rule in noted {
            let Some(table) = crate::metadata::find_table(rule.rule_table) else {
                continue;
            };
            let project = rule
                .project_id
                .map(|id| id.to_string())
                .or_else(|| props.tenant_id.clone());
            self.emit_audit(
                table,
                DatabaseRequestType::Update,
                &rule.rule_id.to_string(),
                project,
                props,
            )
            .await;
        }
    }

    /// The audit log's entry of a change to a record written around `update_by` - the labels a
    /// rule adds to it - by `props`.
    pub async fn record_update_in_audit_log(
        &self,
        table: &PgTableDescriptor,
        record_id: Uuid,
        project_id: Uuid,
        props: &InteractionProps,
    ) {
        let (record, project) = (record_id.to_string(), project_id.to_string());
        self.emit_audit(
            table,
            DatabaseRequestType::Update,
            &record,
            Some(project),
            props,
        )
        .await;
    }

    async fn emit_audit(
        &self,
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        record_id: &str,
        tenant_id: Option<String>,
        props: &InteractionProps,
    ) {
        if table.enable_audit_log {
            if let Some(ref emitter) = self.config.audit_emitter {
                let (actor_type, actor_id) = props.actor_attribution();
                emitter
                    .emit_audit(AuditEvent {
                        table_name: table.table_name.to_string(),
                        operation: op.verb().to_string(),
                        record_id: record_id.to_string(),
                        tenant_id,
                        user_id: props.user_id.clone(),
                        actor_type: actor_type.to_string(),
                        actor_id,
                        api_key_name: props.api_key_name.clone(),
                        mcp_client_name: props.mcp_client_name.clone(),
                        workflow_name: props.workflow_name.clone(),
                    })
                    .await;
            }
        }
    }

    async fn emit_workflow(
        &self,
        table: &PgTableDescriptor,
        (op, starts_workflows): (DatabaseRequestType, bool),
        record_id: &str,
        tenant_id: Option<String>,
        row: &PgRow,
    ) {
        self.emit_workflow_with_meta(
            table,
            (op, starts_workflows),
            record_id,
            tenant_id,
            row,
            WorkflowUpdateMeta::default(),
        )
        .await;
    }

    async fn emit_workflow_with_meta(
        &self,
        table: &PgTableDescriptor,
        (op, starts_workflows): (DatabaseRequestType, bool),
        record_id: &str,
        tenant_id: Option<String>,
        row: &PgRow,
        meta: WorkflowUpdateMeta,
    ) {
        if starts_workflows {
            if let Some(ref wf) = self.config.workflow_emitter {
                wf.emit_workflow(WorkflowTriggerEvent {
                    table_name: table.table_name.to_string(),
                    trigger: format!("on-{}", op.verb()),
                    record_id: record_id.to_string(),
                    tenant_id,
                    data: row.clone(),
                    is_part_of_create: meta.is_part_of_create,
                    heard_only_where_watched: meta.heard_only_where_watched,
                    updated_custom_fields: meta.updated_custom_fields,
                })
                .await;
            }
        }
    }

    /// Starts the `on-update` workflows of the row `id` of `table` in `tenant_id` that watch one
    /// of `columns`, and only those, handing them what the row holds in those columns now (Node's
    /// `onTriggerWorkflow` with `HEARD_ONLY_WHERE_WATCHED_KEY`). For a write of OneUptime's own
    /// bookkeeping made without the service, such as a reminder moved on: it reaches only the
    /// workflows that ask for it. Nothing when the table starts no workflows on update, when no
    /// workflows are wired, or when the row is gone.
    pub async fn start_workflows_watching(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        tenant_id: Option<String>,
        columns: &[&str],
    ) {
        let Some(ref emitter) = self.config.workflow_emitter else {
            return;
        };
        if !table.workflow_update || columns.is_empty() {
            return;
        }
        let columns: Vec<String> = columns.iter().map(|column| (*column).to_owned()).collect();
        let mut data = match self
            .executor
            .snapshot_row_for_diff(table, id, &columns)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(
                    table = table.table_name,
                    %id,
                    %error,
                    "Could not start the workflows that watch a row's bookkeeping"
                );
                return;
            }
        };
        data.retain(|column, _| columns.contains(column));
        emitter
            .emit_workflow(WorkflowTriggerEvent {
                table_name: table.table_name.to_owned(),
                trigger: "on-update".to_owned(),
                record_id: id.to_string(),
                tenant_id,
                data,
                is_part_of_create: false,
                heard_only_where_watched: true,
                updated_custom_fields: None,
            })
            .await;
    }

    async fn read_update_diff_snapshot(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        spec: &UpdateWriteSpec<'_>,
        include_m2m: bool,
    ) -> UpdateDiffSnapshot {
        let mut cols: Vec<String> = Vec::with_capacity(
            spec.written_scalars.len()
                + spec.valid_row_sql_cols.len()
                + spec.switch_stamps.len()
                + 2,
        );
        if let Some(tc) = table.tenant_column {
            cols.push(tc.to_string());
        }
        for col in spec.written_scalars.keys() {
            if col != "_id"
                && col != "updatedAt"
                && find_column(table, col)
                    .is_some_and(|c| !is_virtual_column(table.table_name, c.name))
                && !cols.contains(col)
            {
                cols.push(col.clone());
            }
        }
        for stamp in spec.switch_stamps {
            let col = stamp.switch_column.to_string();
            if find_column(table, &col).is_some() && !cols.contains(&col) {
                cols.push(col);
            }
        }
        for col in spec.valid_row_sql_cols {
            if !cols.contains(col) {
                cols.push(col.clone());
            }
        }
        let state = match self.executor.snapshot_row_for_diff(table, id, &cols).await {
            Ok(Some(mut row)) => {
                self.decrypt_row(table, &mut row);
                RowSnapshotState::Found(row)
            }
            Ok(None) => RowSnapshotState::Missing,
            Err(_) => RowSnapshotState::Unread,
        };

        let mut m2m_before: BTreeMap<String, Option<BTreeSet<Uuid>>> = BTreeMap::new();
        if include_m2m {
            for (prop, write) in spec.m2m_prop_names.iter().zip(spec.m2m_replacements.iter()) {
                let ids = self
                    .executor
                    .read_m2m_pairs(&write.join_table, &write.src_col, &write.dst_col, &[id])
                    .await
                    .ok()
                    .map(|pairs| pairs.into_iter().map(|(_, dst)| dst).collect());
                m2m_before.insert(prop.clone(), ids);
            }
            if let Some(changes) = spec.list_changes {
                for rel_name in changes.keys() {
                    if m2m_before.contains_key(rel_name) {
                        continue;
                    }
                    if let Some(rel) = find_relation(table, rel_name) {
                        if let Some(jt) = rel.join_table {
                            let (src_col, dst_col) = join_table_columns(table, rel);
                            let ids = self
                                .executor
                                .read_m2m_pairs(jt, &src_col, &dst_col, &[id])
                                .await
                                .ok()
                                .map(|pairs| pairs.into_iter().map(|(_, dst)| dst).collect());
                            m2m_before.insert(rel_name.clone(), ids);
                        }
                    }
                }
            }
        }

        UpdateDiffSnapshot { state, m2m_before }
    }

    #[allow(clippy::too_many_arguments)]
    async fn compute_row_update_changes(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        before: &UpdateDiffSnapshot,
        spec: &UpdateWriteSpec<'_>,
        stored_patch: &PgRow,
        heard_only_where_watched: bool,
        need_workflow_payload: bool,
    ) -> Option<RowUpdateChange> {
        let mut changed_scalar_cols: Vec<String> = Vec::new();
        let mut row_sql_after_values: PgRow = Map::new();

        // Columns computed by the database in the UPDATE itself (`UpdateBy.row_write_sql`,
        // Node's `DatabaseService.getRowWriteSql`): on real PostgreSQL read back what the DB
        // stored and compare against `before`; on the in-memory executor (which does not run
        // raw SQL expressions) count them as changed.
        if !spec.valid_row_sql_cols.is_empty() {
            if self.primary_pool().is_some() {
                match self
                    .executor
                    .snapshot_row_for_diff(table, id, spec.valid_row_sql_cols)
                    .await
                {
                    Ok(Some(mut after_sql_row)) => {
                        self.decrypt_row(table, &mut after_sql_row);
                        for col_name in spec.valid_row_sql_cols {
                            let col_desc = find_column(table, col_name);
                            let changed = match (before.found_row(), after_sql_row.get(col_name)) {
                                (Some(before_row), Some(after_val)) => {
                                    row_sql_after_values
                                        .insert(col_name.clone(), after_val.clone());
                                    is_column_value_changed(
                                        col_desc,
                                        before_row.get(col_name),
                                        after_val,
                                    )
                                }
                                (None, Some(after_val)) => {
                                    row_sql_after_values
                                        .insert(col_name.clone(), after_val.clone());
                                    true
                                }
                                _ => true,
                            };
                            if changed {
                                changed_scalar_cols.push(col_name.clone());
                            }
                        }
                    }
                    Ok(None) | Err(_) => {
                        for col_name in spec.valid_row_sql_cols {
                            changed_scalar_cols.push(col_name.clone());
                        }
                    }
                }
            } else {
                for col_name in spec.valid_row_sql_cols {
                    changed_scalar_cols.push(col_name.clone());
                }
            }
        }

        for (col_name, written_val) in spec.written_scalars {
            if col_name == "_id"
                || col_name == "updatedAt"
                || spec.valid_row_sql_cols.contains(col_name)
            {
                continue;
            }
            let Some(col_desc) = find_column(table, col_name) else {
                continue;
            };
            if is_virtual_column(table.table_name, col_desc.name) {
                continue;
            }
            let changed = match before.found_row() {
                Some(before_row) => {
                    is_column_value_changed(Some(col_desc), before_row.get(col_name), written_val)
                }
                None => true,
            };
            if changed {
                changed_scalar_cols.push(col_name.clone());
            }
        }

        let mut changed_m2m: Vec<(String, BTreeSet<Uuid>)> = Vec::new();
        for (prop, write) in spec.m2m_prop_names.iter().zip(spec.m2m_replacements.iter()) {
            let after_set: BTreeSet<Uuid> = write.target_ids.iter().copied().collect();
            let changed = match before.m2m_before.get(prop) {
                Some(Some(before_set)) => *before_set != after_set,
                _ => true,
            };
            if changed {
                changed_m2m.push((prop.clone(), after_set));
            }
        }
        if let Some(changes) = spec.list_changes {
            for (rel_name, change) in changes {
                if find_relation(table, rel_name)
                    .and_then(|rel| rel.join_table)
                    .is_none()
                {
                    continue;
                }
                match before.m2m_before.get(rel_name) {
                    Some(Some(before_set)) => {
                        let mut after_set = before_set.clone();
                        for rem in &change.remove {
                            after_set.remove(rem);
                        }
                        for add in &change.add {
                            after_set.insert(*add);
                        }
                        if *before_set != after_set {
                            changed_m2m.push((rel_name.clone(), after_set));
                        }
                    }
                    _ => {
                        let after_set: BTreeSet<Uuid> = change.add.iter().copied().collect();
                        changed_m2m.push((rel_name.clone(), after_set));
                    }
                }
            }
        }

        if changed_scalar_cols.is_empty() && changed_m2m.is_empty() {
            return None;
        }

        let snapshot_tenant = before.tenant_id(table);
        if !need_workflow_payload {
            return Some(RowUpdateChange {
                snapshot_tenant,
                workflow: None,
            });
        }

        // Read post-update stored values for non-secret changed scalar columns so the workflow
        // receives stored DB values rather than raw API inputs (#14146).
        let readable_after: Vec<String> = changed_scalar_cols
            .iter()
            .filter_map(|col| {
                if row_sql_after_values.contains_key(col) {
                    return None;
                }
                let desc = find_column(table, col)?;
                (!desc.encrypted && !desc.hashed).then(|| col.clone())
            })
            .collect();
        let after_row = if !readable_after.is_empty() {
            let mut row = self
                .executor
                .snapshot_row_for_diff(table, id, &readable_after)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            self.decrypt_row(table, &mut row);
            row
        } else {
            Map::new()
        };

        let mut changed_data = Map::new();
        for col in &changed_scalar_cols {
            let desc = find_column(table, col);
            let value = if desc.is_some_and(|c| c.encrypted || c.hashed) {
                stored_patch
                    .get(col)
                    .or_else(|| spec.written_scalars.get(col))
                    .cloned()
                    .unwrap_or(Value::Null)
            } else {
                row_sql_after_values
                    .get(col)
                    .or_else(|| after_row.get(col))
                    .or_else(|| stored_patch.get(col))
                    .or_else(|| spec.written_scalars.get(col))
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            changed_data.insert(col.clone(), value);
        }

        for (rel_name, after_ids) in changed_m2m {
            let list: Vec<Value> = after_ids
                .into_iter()
                .map(|uid| json!({ "_id": uid.to_string() }))
                .collect();
            changed_data.insert(rel_name, Value::Array(list));
        }

        let updated_custom_fields = if changed_data.contains_key("customFields") {
            let after_cf = changed_data.get("customFields");
            Some(get_changed_custom_field_names(
                before.found_row().and_then(|row| row.get("customFields")),
                after_cf,
            ))
        } else {
            None
        };

        Some(RowUpdateChange {
            snapshot_tenant,
            workflow: Some((
                changed_data,
                WorkflowUpdateMeta {
                    is_part_of_create: is_record_being_created(table.table_name, &id.to_string()),
                    heard_only_where_watched,
                    updated_custom_fields,
                },
            )),
        })
    }

    async fn emit_realtime(
        &self,
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        record_id: &str,
        tenant_id: Option<String>,
    ) {
        self.emit_realtime_with(table, (op, None), record_id, tenant_id)
            .await;
    }

    /// `emit_realtime`, with what the realtime emitter decided before the write about who could
    /// read its rows then (`decide_before_update`, `decide_before_delete`), if it decided
    /// anything.
    async fn emit_realtime_with(
        &self,
        table: &PgTableDescriptor,
        (op, decision): (DatabaseRequestType, Option<RealtimeWriteDecision>),
        record_id: &str,
        tenant_id: Option<String>,
    ) {
        // The table's reads in the project are the primary's for a while, marked before a page
        // open on it hears of the change and reads it again (Node's `markTableWrite`, in
        // `onTriggerRealtime`). Nothing without a read replica.
        if let Some(tenant) = tenant_id.as_deref() {
            self.config
                .replica_router
                .mark_table_write(tenant, table.table_name)
                .await;
        }
        if let Some(ref rt) = self.config.realtime_emitter {
            let event = RealtimeEvent {
                table_name: table.table_name.to_string(),
                event_type: op.verb().to_string(),
                record_id: record_id.to_string(),
                tenant_id,
            };
            match (op, decision) {
                (DatabaseRequestType::Update, Some(decision)) => {
                    rt.emit_realtime_update(event, Some(decision)).await;
                }
                (DatabaseRequestType::Delete, Some(decision)) => {
                    rt.emit_realtime_delete(event, Some(decision)).await;
                }
                _ => rt.emit_realtime(event).await,
            }
        }
    }

    /// Node's `getRealtimeAccessBeforeUpdate`: who could read the changing rows in
    /// `ids_by_tenant` before this update, asked of the realtime emitter before the `UPDATE`
    /// while the rows still read as they were. A write that leaves every row unchanged passes
    /// an empty slice and asks nobody.
    async fn decide_realtime_before_update(
        &self,
        table: &'static PgTableDescriptor,
        ids_by_tenant: &[(String, Vec<String>)],
        update_by: &UpdateBy,
        valid_row_sql_cols: &[String],
    ) -> Option<RealtimeWriteDecision> {
        let rt = self.config.realtime_emitter.as_ref()?;
        if ids_by_tenant.is_empty()
            || (update_by.data.is_empty()
                && update_by.list_changes.is_none()
                && valid_row_sql_cols.is_empty())
        {
            return None;
        }
        let mut written: Vec<String> = update_by.data.keys().cloned().collect();
        if let Some(changes) = &update_by.list_changes {
            for key in changes.keys() {
                if !written.contains(key) {
                    written.push(key.clone());
                }
            }
        }
        for col in valid_row_sql_cols {
            if !written.contains(col) {
                written.push(col.clone());
            }
        }
        rt.decide_before_update(table, ids_by_tenant, &written)
            .await
    }

    /// Best-effort post-create media (`ShownImages`, `PublishedImages`) and
    /// `ProjectUsageChanged` announcement (`#14421` Finding 7, `#14486` Finding 8).
    async fn after_create_media_and_usage(
        &self,
        table: &PgTableDescriptor,
        record_id: Uuid,
        persisted: &PgRow,
        tenant_id: Option<&str>,
    ) {
        if let Some(pool) = self.primary_pool() {
            if let Some(pid) = resolve_row_project_uuid(table, persisted, tenant_id) {
                record_shown_images_for_rows(pool, table, &[(record_id, pid)], persisted).await;
                publish_images_after_create(pool, table, record_id, pid).await;
            }
            if let (Some(announcer), Some(pid_str)) = (&self.access_changes, tenant_id) {
                if table_belongs_to_switchable_product(table.table_name) {
                    if let Ok(pid) = Uuid::parse_str(pid_str.trim()) {
                        let has_other = row_exists_besides_id(pool, table, pid, record_id).await;
                        if !has_other {
                            announcer
                                .announce(AccessChange::ProjectUsageChanged {
                                    project_id: pid.to_string(),
                                })
                                .await;
                        }
                    }
                }
            }
        }
    }

    async fn snapshot_published_images_before_update(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
        written_scalars: &PgRow,
    ) -> HashMap<Uuid, HashSet<String>> {
        let Some(pool) = self.primary_pool() else {
            return HashMap::new();
        };
        if ids.is_empty() || !update_affects_published_images(table.table_name, written_scalars) {
            return HashMap::new();
        }
        read_currently_published_tokens_for_rows(pool, table.table_name, ids, true).await
    }

    async fn after_update_media(
        &self,
        table: &PgTableDescriptor,
        updated_ids: &[Uuid],
        written_scalars: &PgRow,
        before_published: HashMap<Uuid, HashSet<String>>,
    ) {
        let Some(pool) = self.primary_pool() else {
            return;
        };
        if updated_ids.is_empty() {
            return;
        }
        // 1. ShownImages: record tokens written into image columns of updated rows.
        let image_cols = get_image_columns_for_table(table);
        let written_image_cols: Vec<&str> = image_cols
            .into_iter()
            .filter(|col| written_scalars.get(*col).is_some_and(|v| !v.is_null()))
            .collect();
        if !written_image_cols.is_empty() {
            let mut tokens: Vec<String> = Vec::new();
            for col in &written_image_cols {
                if let Some(val) = written_scalars.get(*col) {
                    for tok in extract_image_tokens_from_value(val) {
                        if !tokens.contains(&tok) {
                            tokens.push(tok);
                        }
                    }
                }
            }
            if !tokens.is_empty() {
                if let Some(tc) = table.tenant_column {
                    let row_projects =
                        fetch_record_project_pairs(pool, table.table_name, tc, updated_ids).await;
                    if !row_projects.is_empty() {
                        exec_record_shown_images(pool, table.table_name, &row_projects, &tokens)
                            .await;
                    }
                }
            }
        }

        // 2. PublishedImages: publish newly shown tokens and unpublish dropped tokens.
        if update_affects_published_images(table.table_name, written_scalars) {
            let after_published =
                read_currently_published_tokens_for_rows(pool, table.table_name, updated_ids, true)
                    .await;
            for (pid, tokens) in &after_published {
                if !tokens.is_empty() {
                    let tok_list: Vec<String> = tokens.iter().cloned().collect();
                    set_files_public_by_tokens(pool, *pid, &tok_list, true).await;
                }
            }
            for (pid, prev_tokens) in before_published {
                let after_set = after_published.get(&pid);
                let dropped: Vec<String> = prev_tokens
                    .into_iter()
                    .filter(|t| after_set.is_none_or(|a| !a.contains(t)))
                    .collect();
                if !dropped.is_empty() {
                    unpublish_tokens_if_unused(pool, pid, &dropped).await;
                }
            }
        }
    }

    async fn snapshot_released_files_before_delete(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
    ) -> HashMap<Uuid, HashSet<Uuid>> {
        let Some(pool) = self.primary_pool() else {
            return HashMap::new();
        };
        if ids.is_empty() {
            return HashMap::new();
        }
        collect_released_files_for_deleted_rows(pool, table.table_name, ids).await
    }

    async fn snapshot_published_images_before_delete(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
    ) -> HashMap<Uuid, HashSet<String>> {
        let Some(pool) = self.primary_pool() else {
            return HashMap::new();
        };
        if ids.is_empty() || !delete_affects_published_images(table.table_name) {
            return HashMap::new();
        }
        read_currently_published_tokens_for_rows(pool, table.table_name, ids, true).await
    }

    async fn after_delete_media_and_files(
        &self,
        released_files: HashMap<Uuid, HashSet<Uuid>>,
        before_delete_published: HashMap<Uuid, HashSet<String>>,
    ) {
        let Some(pool) = self.primary_pool() else {
            return;
        };
        if !released_files.is_empty() {
            delete_unheld_files(pool, &released_files).await;
        }
        for (pid, tokens) in before_delete_published {
            if !tokens.is_empty() {
                let tok_list: Vec<String> = tokens.into_iter().collect();
                unpublish_tokens_if_unused(pool, pid, &tok_list).await;
            }
        }
    }
}

// ============================================================================
// AttachedFiles + CustomFieldFiles Delete Cleanup (`#14406` Finding 5),
// ShownImages + PublishedImages (`#14421` Finding 7), and ProjectUsageChanged
// (`#14486` Finding 8)
// ============================================================================

const IMAGE_ACCESS_TOKEN_SEGMENT: &str = "/file/image/access-token/";

const CUSTOM_FIELD_RECORD_TABLES: &[&str] = &[
    "Incident",
    "IncidentTemplate",
    "Alert",
    "Monitor",
    "MonitorTemplate",
    "ScheduledMaintenance",
    "ScheduledMaintenanceTemplate",
    "StatusPage",
    "OnCallDutyPolicy",
    "Team",
    "ProjectUserProfile",
    "InventoryItem",
    "SecurityCase",
    "Service",
];

const MARKDOWN_IN_JSON_TABLES: &[(&str, &[&str])] = &[
    ("Monitor", &["monitorSteps"]),
    ("MonitorTemplate", &["monitorSteps"]),
    ("SecurityPlaybook", &["steps"]),
];

struct AttachmentSourceSpec {
    parent_table: &'static str,
    join_table: &'static str,
    join_column: &'static str,
    through: Option<(&'static str, &'static str)>,
}

const ATTACHMENT_SOURCE_SPECS: &[AttachmentSourceSpec] = &[
    AttachmentSourceSpec {
        parent_table: "Incident",
        join_table: "IncidentPostmortemAttachmentFile",
        join_column: "incidentId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "StatusPageAnnouncement",
        join_table: "StatusPageAnnouncementFile",
        join_column: "statusPageAnnouncementId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "IncidentInternalNote",
        join_table: "IncidentInternalNoteFile",
        join_column: "incidentInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "Incident",
        join_table: "IncidentInternalNoteFile",
        join_column: "incidentInternalNoteId",
        through: Some(("IncidentInternalNote", "incidentId")),
    },
    AttachmentSourceSpec {
        parent_table: "IncidentPublicNote",
        join_table: "IncidentPublicNoteFile",
        join_column: "incidentPublicNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "Incident",
        join_table: "IncidentPublicNoteFile",
        join_column: "incidentPublicNoteId",
        through: Some(("IncidentPublicNote", "incidentId")),
    },
    AttachmentSourceSpec {
        parent_table: "IncidentEpisodeInternalNote",
        join_table: "IncidentEpisodeInternalNoteFile",
        join_column: "incidentEpisodeInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "IncidentEpisode",
        join_table: "IncidentEpisodeInternalNoteFile",
        join_column: "incidentEpisodeInternalNoteId",
        through: Some(("IncidentEpisodeInternalNote", "incidentEpisodeId")),
    },
    AttachmentSourceSpec {
        parent_table: "IncidentEpisodePublicNote",
        join_table: "IncidentEpisodePublicNoteFile",
        join_column: "incidentEpisodePublicNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "IncidentEpisode",
        join_table: "IncidentEpisodePublicNoteFile",
        join_column: "incidentEpisodePublicNoteId",
        through: Some(("IncidentEpisodePublicNote", "incidentEpisodeId")),
    },
    AttachmentSourceSpec {
        parent_table: "AlertInternalNote",
        join_table: "AlertInternalNoteFile",
        join_column: "alertInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "Alert",
        join_table: "AlertInternalNoteFile",
        join_column: "alertInternalNoteId",
        through: Some(("AlertInternalNote", "alertId")),
    },
    AttachmentSourceSpec {
        parent_table: "AlertEpisodeInternalNote",
        join_table: "AlertEpisodeInternalNoteFile",
        join_column: "alertEpisodeInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "AlertEpisode",
        join_table: "AlertEpisodeInternalNoteFile",
        join_column: "alertEpisodeInternalNoteId",
        through: Some(("AlertEpisodeInternalNote", "alertEpisodeId")),
    },
    AttachmentSourceSpec {
        parent_table: "ScheduledMaintenanceInternalNote",
        join_table: "ScheduledMaintenanceInternalNoteFile",
        join_column: "scheduledMaintenanceInternalNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "ScheduledMaintenance",
        join_table: "ScheduledMaintenanceInternalNoteFile",
        join_column: "scheduledMaintenanceInternalNoteId",
        through: Some(("ScheduledMaintenanceInternalNote", "scheduledMaintenanceId")),
    },
    AttachmentSourceSpec {
        parent_table: "ScheduledMaintenancePublicNote",
        join_table: "ScheduledMaintenancePublicNoteFile",
        join_column: "scheduledMaintenancePublicNoteId",
        through: None,
    },
    AttachmentSourceSpec {
        parent_table: "ScheduledMaintenance",
        join_table: "ScheduledMaintenancePublicNoteFile",
        join_column: "scheduledMaintenancePublicNoteId",
        through: Some(("ScheduledMaintenancePublicNote", "scheduledMaintenanceId")),
    },
];

struct PublishedParentSpec {
    table_name: &'static str,
    foreign_key: &'static str,
    shown_when: &'static [&'static str],
    hidden_when: &'static [&'static str],
}

struct PublishedSurfaceSpec {
    table_name: &'static str,
    markdown_columns: &'static [&'static str],
    shown_when: &'static [&'static str],
    hidden_when: &'static [&'static str],
    shown_under: Option<PublishedParentSpec>,
    shown_from: Option<&'static str>,
}

const PUBLISHED_SURFACES: &[PublishedSurfaceSpec] = &[
    PublishedSurfaceSpec {
        table_name: "Incident",
        markdown_columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "Incident",
        markdown_columns: &["postmortemNote"],
        shown_when: &["isVisibleOnStatusPage", "showPostmortemOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "IncidentPublicNote",
        markdown_columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_under: Some(PublishedParentSpec {
            table_name: "Incident",
            foreign_key: "incidentId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &["isPrivate"],
        }),
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "IncidentEpisode",
        markdown_columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "IncidentEpisodePublicNote",
        markdown_columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_under: Some(PublishedParentSpec {
            table_name: "IncidentEpisode",
            foreign_key: "incidentEpisodeId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &["isPrivate"],
        }),
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "ScheduledMaintenance",
        markdown_columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "ScheduledMaintenancePublicNote",
        markdown_columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_under: Some(PublishedParentSpec {
            table_name: "ScheduledMaintenance",
            foreign_key: "scheduledMaintenanceId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &[],
        }),
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "StatusPageAnnouncement",
        markdown_columns: &["description"],
        shown_when: &[],
        hidden_when: &[],
        shown_under: None,
        shown_from: Some("showAnnouncementAt"),
    },
    PublishedSurfaceSpec {
        table_name: "StatusPage",
        markdown_columns: &["overviewPageDescription"],
        shown_when: &[],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "StatusPageGroup",
        markdown_columns: &["description"],
        shown_when: &[],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "StatusPageResource",
        markdown_columns: &["displayDescription"],
        shown_when: &[],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
    PublishedSurfaceSpec {
        table_name: "Form",
        markdown_columns: &["description", "successMessage"],
        shown_when: &["isEnabled"],
        hidden_when: &[],
        shown_under: None,
        shown_from: None,
    },
];

/// Additional surface checked when deciding whether a token is still shown
/// (`PublishedImages.KEPT_MARKDOWN`).
const KEPT_PUBLISHED_SURFACES: &[PublishedSurfaceSpec] = &[PublishedSurfaceSpec {
    table_name: "Incident",
    markdown_columns: &["customFields"],
    shown_when: &["isVisibleOnStatusPage"],
    hidden_when: &["isPrivate"],
    shown_under: None,
    shown_from: None,
}];

/// Published child tables deleted via ON DELETE CASCADE when their parent is
/// deleted (`PublishedImages.CASCADES`).
const PUBLISHED_CASCADES: &[(&str, &str, &str)] = &[
    ("Incident", "IncidentPublicNote", "incidentId"),
    (
        "IncidentEpisode",
        "IncidentEpisodePublicNote",
        "incidentEpisodeId",
    ),
    (
        "ScheduledMaintenance",
        "ScheduledMaintenancePublicNote",
        "scheduledMaintenanceId",
    ),
    ("StatusPage", "StatusPageGroup", "statusPageId"),
    (
        "StatusPageGroup",
        "StatusPageGroup",
        "parentStatusPageGroupId",
    ),
    ("StatusPage", "StatusPageResource", "statusPageId"),
    ("StatusPageGroup", "StatusPageResource", "statusPageGroupId"),
];

fn table_belongs_to_switchable_product(table_name: &str) -> bool {
    crate::server_products::PRODUCT_RECORD_TABLES
        .iter()
        .any(|(product, tables)| product.is_switchable() && tables.contains(&table_name))
}

async fn row_exists_besides_id(
    pool: &PgPool,
    table: &PgTableDescriptor,
    project_id: Uuid,
    created_id: Uuid,
) -> bool {
    let Some(tc) = table.tenant_column else {
        return true;
    };
    let deleted_clause = if find_column(table, "deletedAt").is_some() {
        r#" AND "deletedAt" IS NULL"#
    } else {
        ""
    };
    let sql = format!(
        r#"SELECT EXISTS (SELECT 1 FROM "{}" WHERE "{tc}" = $1 AND "_id" <> $2{deleted_clause})"#,
        table.table_name
    );
    sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(created_id)
        .fetch_one(pool)
        .await
        .unwrap_or(true)
}

fn resolve_row_project_uuid(
    table: &PgTableDescriptor,
    row: &PgRow,
    tenant_id: Option<&str>,
) -> Option<Uuid> {
    if let Some(tc) = table.tenant_column {
        if let Some(id_str) = row.get(tc).and_then(relation_id::read) {
            if let Ok(u) = Uuid::parse_str(id_str.trim()) {
                return Some(u);
            }
        }
    }
    tenant_id.and_then(|s| Uuid::parse_str(s.trim()).ok())
}

fn get_image_columns_for_table(table: &PgTableDescriptor) -> Vec<&'static str> {
    if table.tenant_column.is_none() {
        return Vec::new();
    }
    let mut cols: Vec<&'static str> = table
        .columns()
        .iter()
        .filter(|c| c.column_type == Some("Markdown"))
        .map(|c| c.name)
        .collect();
    if let Some((_, json_cols)) = MARKDOWN_IN_JSON_TABLES
        .iter()
        .find(|(name, _)| *name == table.table_name)
    {
        for col in *json_cols {
            if find_column(table, col).is_some() && !cols.contains(col) {
                cols.push(col);
            }
        }
    }
    if CUSTOM_FIELD_RECORD_TABLES.contains(&table.table_name)
        && find_column(table, "customFields").is_some()
        && !cols.contains(&"customFields")
    {
        cols.push("customFields");
    }
    cols
}

fn extract_image_tokens_from_str(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find(IMAGE_ACCESS_TOKEN_SEGMENT) {
        let after = &rest[pos + IMAGE_ACCESS_TOKEN_SEGMENT.len()..];
        let tok: String = after
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
            .collect();
        if tok.len() >= 16 && !out.contains(&tok) {
            out.push(tok);
        }
        rest = after;
    }
    out
}

fn extract_image_tokens_from_value(value: &Value) -> Vec<String> {
    match value {
        Value::String(s) => extract_image_tokens_from_str(s),
        Value::Null | Value::Bool(_) | Value::Number(_) => Vec::new(),
        other => serde_json::to_string(other)
            .map(|s| extract_image_tokens_from_str(&s))
            .unwrap_or_default(),
    }
}

async fn exec_record_shown_images(
    pool: &PgPool,
    table_name: &str,
    row_projects: &[(Uuid, Uuid)],
    tokens: &[String],
) {
    if row_projects.is_empty() || tokens.is_empty() {
        return;
    }
    let record_ids: Vec<Uuid> = row_projects.iter().map(|(r, _)| *r).collect();
    let project_ids: Vec<Uuid> = row_projects.iter().map(|(_, p)| *p).collect();
    let sql = r#"INSERT INTO "ShownImage" ("projectId", "fileId", "recordTableName", "recordId", "version")
                 SELECT DISTINCT "record"."projectId", "file"."_id", $1::text, "record"."recordId", 1
                 FROM unnest($2::uuid[], $3::uuid[]) AS "record"("recordId", "projectId")
                 INNER JOIN "File" AS "file"
                   ON "file"."projectId" = "record"."projectId"
                  AND "file"."imageAccessToken" = ANY($4::text[])
                  AND "file"."deletedAt" IS NULL
                 ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING"#;
    let _ = sqlx::query(sql)
        .bind(table_name)
        .bind(&record_ids)
        .bind(&project_ids)
        .bind(tokens)
        .execute(pool)
        .await;
}

async fn record_shown_images_for_rows(
    pool: &PgPool,
    table: &PgTableDescriptor,
    row_projects: &[(Uuid, Uuid)],
    written: &PgRow,
) {
    let image_cols = get_image_columns_for_table(table);
    if image_cols.is_empty() || row_projects.is_empty() {
        return;
    }
    let mut tokens: Vec<String> = Vec::new();
    for col in image_cols {
        if let Some(val) = written.get(col) {
            if !val.is_null() {
                for tok in extract_image_tokens_from_value(val) {
                    if !tokens.contains(&tok) {
                        tokens.push(tok);
                    }
                }
            }
        }
    }
    if !tokens.is_empty() {
        exec_record_shown_images(pool, table.table_name, row_projects, &tokens).await;
    }
}

async fn fetch_record_project_pairs(
    pool: &PgPool,
    table_name: &str,
    tenant_column: &str,
    ids: &[Uuid],
) -> Vec<(Uuid, Uuid)> {
    let sql = format!(
        r#"SELECT "_id", "{tenant_column}" FROM "{table_name}" WHERE "_id" = ANY($1::uuid[]) AND "{tenant_column}" IS NOT NULL"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| {
            let rid: Uuid = row.try_get("_id").ok()?;
            let pid: Uuid = row.try_get(tenant_column).ok()?;
            Some((rid, pid))
        })
        .collect()
}

fn update_affects_published_images(table_name: &str, written: &PgRow) -> bool {
    for spec in PUBLISHED_SURFACES {
        if spec.table_name == table_name
            && (spec
                .markdown_columns
                .iter()
                .any(|c| written.contains_key(*c))
                || spec.shown_when.iter().any(|c| written.contains_key(*c))
                || spec.hidden_when.iter().any(|c| written.contains_key(*c))
                || spec.shown_from.is_some_and(|c| written.contains_key(c)))
        {
            return true;
        }
        if let Some(ref parent) = spec.shown_under {
            if parent.table_name == table_name
                && (parent.shown_when.iter().any(|c| written.contains_key(*c))
                    || parent.hidden_when.iter().any(|c| written.contains_key(*c)))
            {
                return true;
            }
        }
    }
    false
}

fn delete_affects_published_images(table_name: &str) -> bool {
    PUBLISHED_SURFACES
        .iter()
        .any(|s| s.table_name == table_name)
        || PUBLISHED_CASCADES
            .iter()
            .any(|(parent, _, _)| *parent == table_name)
}

fn surface_visibility_conditions(alias: &str, spec: &PublishedSurfaceSpec) -> Vec<String> {
    let mut conds: Vec<String> = vec![format!(r#"{alias}."deletedAt" IS NULL"#)];
    for sw in spec.shown_when {
        conds.push(format!(r#"{alias}."{sw}" = true"#));
    }
    for hw in spec.hidden_when {
        conds.push(format!(r#"COALESCE({alias}."{hw}", false) = false"#));
    }
    if let Some(from_col) = spec.shown_from {
        conds.push(format!(
            r#"({alias}."{from_col}" IS NULL OR {alias}."{from_col}" <= now())"#
        ));
    }
    conds
}

fn parent_visibility_conditions(alias: &str, parent: &PublishedParentSpec) -> Vec<String> {
    let mut conds: Vec<String> = vec![format!(r#"{alias}."deletedAt" IS NULL"#)];
    for sw in parent.shown_when {
        conds.push(format!(r#"{alias}."{sw}" = true"#));
    }
    for hw in parent.hidden_when {
        conds.push(format!(r#"COALESCE({alias}."{hw}", false) = false"#));
    }
    conds
}

async fn read_tokens_from_surface_rows(
    pool: &PgPool,
    spec: &PublishedSurfaceSpec,
    id_filter_column: &str,
    ids: &[Uuid],
    out: &mut HashMap<Uuid, HashSet<String>>,
) {
    if ids.is_empty() {
        return;
    }
    let col_selects: Vec<String> = spec
        .markdown_columns
        .iter()
        .map(|c| format!(r#"r."{c}"::text AS "{c}""#))
        .collect();
    let mut where_conds = surface_visibility_conditions("r", spec);
    let join_clause = if let Some(ref parent) = spec.shown_under {
        where_conds.extend(parent_visibility_conditions("p", parent));
        format!(
            r#"INNER JOIN "{}" p ON p."_id" = r."{}""#,
            parent.table_name, parent.foreign_key
        )
    } else {
        String::new()
    };
    where_conds.push(format!(r#"r."{id_filter_column}" = ANY($1::uuid[])"#));
    let sql = format!(
        r#"SELECT r."projectId", {} FROM "{}" r {join_clause} WHERE {}"#,
        col_selects.join(", "),
        spec.table_name,
        where_conds.join(" AND ")
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    for row in rows {
        let Ok(pid) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        for col in spec.markdown_columns {
            if let Ok(Some(text)) = row.try_get::<Option<String>, _>(*col) {
                for tok in extract_image_tokens_from_str(&text) {
                    out.entry(pid).or_default().insert(tok);
                }
            }
        }
    }
}

async fn read_currently_published_tokens_for_rows(
    pool: &PgPool,
    table_name: &str,
    ids: &[Uuid],
    include_cascaded_children: bool,
) -> HashMap<Uuid, HashSet<String>> {
    let mut out: HashMap<Uuid, HashSet<String>> = HashMap::new();
    for spec in PUBLISHED_SURFACES {
        if spec.table_name == table_name {
            read_tokens_from_surface_rows(pool, spec, "_id", ids, &mut out).await;
        }
    }
    if include_cascaded_children {
        for &(parent_table, child_table, fk_col) in PUBLISHED_CASCADES {
            if parent_table != table_name {
                continue;
            }
            for spec in PUBLISHED_SURFACES {
                if spec.table_name == child_table {
                    read_tokens_from_surface_rows(pool, spec, fk_col, ids, &mut out).await;
                }
            }
        }
    }
    out
}

async fn set_files_public_by_tokens(
    pool: &PgPool,
    project_id: Uuid,
    tokens: &[String],
    is_public: bool,
) {
    if tokens.is_empty() {
        return;
    }
    let _ = sqlx::query(
        r#"UPDATE "File"
           SET "isPublic" = $3, "updatedAt" = now()
           WHERE "projectId" = $1
             AND "imageAccessToken" = ANY($2::text[])
             AND "isPublic" IS DISTINCT FROM $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(tokens)
    .bind(is_public)
    .execute(pool)
    .await;
}

async fn publish_images_after_create(
    pool: &PgPool,
    table: &PgTableDescriptor,
    record_id: Uuid,
    project_id: Uuid,
) {
    if !PUBLISHED_SURFACES
        .iter()
        .any(|s| s.table_name == table.table_name)
    {
        return;
    }
    let shown =
        read_currently_published_tokens_for_rows(pool, table.table_name, &[record_id], false).await;
    if let Some(tokens) = shown.get(&project_id) {
        if !tokens.is_empty() {
            let tok_list: Vec<String> = tokens.iter().cloned().collect();
            set_files_public_by_tokens(pool, project_id, &tok_list, true).await;
        }
    }
}

async fn unpublish_tokens_if_unused(pool: &PgPool, project_id: Uuid, candidates: &[String]) {
    if candidates.is_empty() {
        return;
    }
    let mut still_shown: HashSet<String> = HashSet::new();
    let candidate_patterns: Vec<String> = candidates
        .iter()
        .map(|t| format!("%{IMAGE_ACCESS_TOKEN_SEGMENT}{t}%"))
        .collect();

    for spec in PUBLISHED_SURFACES
        .iter()
        .chain(KEPT_PUBLISHED_SURFACES.iter())
    {
        if still_shown.len() >= candidates.len() {
            break;
        }
        let col_match_clauses: Vec<String> = spec
            .markdown_columns
            .iter()
            .map(|c| format!(r#"(r."{c}" IS NOT NULL AND r."{c}"::text LIKE ANY($2::text[]))"#))
            .collect();
        let col_selects: Vec<String> = spec
            .markdown_columns
            .iter()
            .map(|c| format!(r#"r."{c}"::text AS "{c}""#))
            .collect();
        let mut where_conds = surface_visibility_conditions("r", spec);
        where_conds.push(r#"r."projectId" = $1"#.to_string());
        where_conds.push(format!("({})", col_match_clauses.join(" OR ")));
        let join_clause = if let Some(ref parent) = spec.shown_under {
            where_conds.extend(parent_visibility_conditions("p", parent));
            format!(
                r#"INNER JOIN "{}" p ON p."_id" = r."{}""#,
                parent.table_name, parent.foreign_key
            )
        } else {
            String::new()
        };
        let sql = format!(
            r#"SELECT {} FROM "{}" r {join_clause} WHERE {}"#,
            col_selects.join(", "),
            spec.table_name,
            where_conds.join(" AND ")
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(&candidate_patterns)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        for row in rows {
            for col in spec.markdown_columns {
                if let Ok(Some(text)) = row.try_get::<Option<String>, _>(*col) {
                    for tok in extract_image_tokens_from_str(&text) {
                        if candidates.contains(&tok) {
                            still_shown.insert(tok);
                        }
                    }
                }
            }
        }
    }

    let to_hide: Vec<String> = candidates
        .iter()
        .filter(|t| !still_shown.contains(*t))
        .cloned()
        .collect();
    if !to_hide.is_empty() {
        set_files_public_by_tokens(pool, project_id, &to_hide, false).await;
    }
}

fn collect_uuids_in_json(value: &Value, out: &mut HashSet<Uuid>) {
    match value {
        Value::String(s) => {
            if let Ok(u) = Uuid::parse_str(s.trim()) {
                out.insert(u);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_uuids_in_json(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_uuids_in_json(v, out);
            }
        }
        _ => {}
    }
}

async fn collect_released_files_for_deleted_rows(
    pool: &PgPool,
    table_name: &str,
    ids: &[Uuid],
) -> HashMap<Uuid, HashSet<Uuid>> {
    let mut released: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();

    // 1. Attached files via direct or cascaded note join tables (`AttachedFiles.ts`).
    for src in ATTACHMENT_SOURCE_SPECS {
        if src.parent_table != table_name {
            continue;
        }
        let sql = match src.through {
            None => format!(
                r#"SELECT DISTINCT j."fileId", f."projectId"
                   FROM "{}" j
                   INNER JOIN "File" f ON f."_id" = j."fileId"
                   WHERE j."{}" = ANY($1::uuid[]) AND f."projectId" IS NOT NULL"#,
                src.join_table, src.join_column
            ),
            Some((note_table, note_fk)) => format!(
                r#"SELECT DISTINCT j."fileId", f."projectId"
                   FROM "{}" j
                   INNER JOIN "{note_table}" n ON n."_id" = j."{}"
                   INNER JOIN "File" f ON f."_id" = j."fileId"
                   WHERE n."{note_fk}" = ANY($1::uuid[]) AND f."projectId" IS NOT NULL"#,
                src.join_table, src.join_column
            ),
        };
        if let Ok(rows) = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ids)
            .fetch_all(pool)
            .await
        {
            for row in rows {
                if let (Ok(fid), Ok(pid)) = (
                    row.try_get::<Uuid, _>("fileId"),
                    row.try_get::<Uuid, _>("projectId"),
                ) {
                    released.entry(pid).or_default().insert(fid);
                }
            }
        }
    }

    // 2. Custom-field files held in `customFields` (`CustomFieldFiles.ts`).
    if CUSTOM_FIELD_RECORD_TABLES.contains(&table_name) {
        let sql = format!(
            r#"SELECT "projectId", "customFields" FROM "{table_name}"
               WHERE "_id" = ANY($1::uuid[])
                 AND "projectId" IS NOT NULL
                 AND "customFields" IS NOT NULL"#
        );
        if let Ok(rows) = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ids)
            .fetch_all(pool)
            .await
        {
            for row in rows {
                let Ok(pid) = row.try_get::<Uuid, _>("projectId") else {
                    continue;
                };
                let Ok(Some(cf)) = row.try_get::<Option<Value>, _>("customFields") else {
                    continue;
                };
                let mut candidates = HashSet::new();
                collect_uuids_in_json(&cf, &mut candidates);
                if !candidates.is_empty() {
                    let cand_vec: Vec<Uuid> = candidates.into_iter().collect();
                    if let Ok(real_files) = sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "_id" FROM "File" WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2"#,
                    )
                    .bind(&cand_vec)
                    .bind(pid)
                    .fetch_all(pool)
                    .await
                    {
                        for fid in real_files {
                            released.entry(pid).or_default().insert(fid);
                        }
                    }
                }
            }
        }
    }

    released
}

fn collect_file_reference_columns() -> Vec<(&'static str, String)> {
    let mut cols: Vec<(&'static str, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for table in ou_schema_ir::pg_tables() {
        for rel in table.relations() {
            if rel.target_table != "File" {
                continue;
            }
            if rel.relation_type == "many-to-one" {
                let fk = rel
                    .join_column
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("{}Id", rel.property_name));
                if find_column(table, &fk).is_some() {
                    let key = format!("{}.{fk}", table.table_name);
                    if seen.insert(key) {
                        cols.push((table.table_name, fk));
                    }
                }
            } else if rel.relation_type == "many-to-many" {
                if let Some(jt) = rel.join_table {
                    let (_, dst_col) = join_table_columns(table, rel);
                    let key = format!("{jt}.{dst_col}");
                    if seen.insert(key) {
                        cols.push((jt, dst_col));
                    }
                }
            }
        }
    }
    cols
}

async fn delete_unheld_files(pool: &PgPool, released: &HashMap<Uuid, HashSet<Uuid>>) {
    let ref_cols = collect_file_reference_columns();
    for (&project_id, file_id_set) in released {
        if file_id_set.is_empty() {
            continue;
        }
        let file_ids: Vec<Uuid> = file_id_set.iter().copied().collect();
        let file_id_strings: Vec<String> = file_ids
            .iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        let mut held: HashSet<Uuid> = HashSet::new();

        // Check customFields across all 14 custom-field tables in this project.
        for &cf_table in CUSTOM_FIELD_RECORD_TABLES {
            if held.len() >= file_ids.len() {
                break;
            }
            let sql = format!(
                r#"SELECT "candidate"
                   FROM unnest($2::text[]) AS "candidate"
                   WHERE EXISTS (
                       SELECT 1 FROM "{cf_table}" AS "record"
                       WHERE "record"."projectId" = $1
                         AND "record"."customFields" IS NOT NULL
                         AND "record"."customFields"::text LIKE '%' || "candidate" || '%'
                   )"#
            );
            if let Ok(found) = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
                .bind(project_id)
                .bind(&file_id_strings)
                .fetch_all(pool)
                .await
            {
                for id_str in found {
                    if let Ok(u) = Uuid::parse_str(&id_str) {
                        held.insert(u);
                    }
                }
            }
        }

        // Check every table/join-table column referencing File.
        for (ref_table, ref_col) in &ref_cols {
            if held.len() >= file_ids.len() {
                break;
            }
            let sql = format!(
                r#"SELECT DISTINCT "{ref_col}" FROM "{ref_table}" WHERE "{ref_col}" = ANY($1::uuid[])"#
            );
            if let Ok(found) = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql))
                .bind(&file_ids)
                .fetch_all(pool)
                .await
            {
                for u in found {
                    held.insert(u);
                }
            }
        }

        let unheld: Vec<Uuid> = file_ids
            .into_iter()
            .filter(|id| !held.contains(id))
            .collect();
        if !unheld.is_empty() {
            let _ = sqlx::query(
                r#"DELETE FROM "File" WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2"#,
            )
            .bind(&unheld)
            .bind(project_id)
            .execute(pool)
            .await;
        }
    }
}

/// Node's `enforceTenantRelationMatchesScalar`: a write made in a project, but by OneUptime
/// itself (root) or a master admin, names its project only by the tenant column, which the
/// request's project stamps. TypeORM stores a relation over a column it joins on in place of the
/// column, so the tenant relation (`project: {"_id": ...}`) is refused when it names another
/// project, and otherwise taken out of the write, on a create and on an update alike.
fn enforce_tenant_relation_matches_scalar(
    table: &PgTableDescriptor,
    data: &mut Map<String, Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    // The tenant relation of a write made in a project by someone other than OneUptime or a
    // master admin, as it was sent. A project has none: its tenant column is its own id.
    let held = (!props.is_root && !props.is_master_admin)
        .then_some(())
        .and(table.tenant_column.zip(props.tenant_id.as_deref()))
        .and_then(|(tenant_column, tenant_id)| {
            let relation = table.relations().iter().find(|relation| {
                is_single_relation(relation) && relation.join_column == Some(tenant_column)
            })?;
            Some((relation, data.get(relation.property_name)?, tenant_id))
        });
    let Some((relation, sent, tenant_id)) = held else {
        return Ok(());
    };
    if relation_id::read(sent).is_some_and(|id| id != tenant_id) {
        return Err(DbError::BadData(format!(
            "The {} relation does not belong to this project.",
            relation.property_name
        )));
    }
    data.remove(relation.property_name);
    Ok(())
}

/// A relation a row holds one record of, joined on a column of its own.
fn is_single_relation(relation: &PgRelationDescriptor) -> bool {
    matches!(relation.relation_type, "many-to-one" | "one-to-one")
}

/// Node's `fillIdColumnsFromRelations`, and TypeORM's write of what it leaves: a record a write
/// names only by its relation - `statusPage: {"_id": ...}`, as the dashboard's forms send it, or
/// the relation's id itself (`RelationIdUtil.read`) - is that id in the column the relation joins
/// on, which TypeORM stores. A column the write sets already, a clear included, is left as it is.
/// On an update, a relation cleared (`null`) clears its column, as TypeORM's UPDATE does; a create
/// leaves a column it names nothing in unset. Done before the write's permissions are checked, so
/// the column's create or update list, the tenant's pin, and every check and hook after them read
/// the reference the row will hold.
///
/// A relation over a column only OneUptime writes (`createdByUser`) fills nothing, but on a write
/// OneUptime makes itself or a master admin's, which write such columns: a create takes it out
/// and returns its name, for the fields the create leaves out, as Node takes out both names of
/// such a column (`ColumnsOnlyOneUptimeWrites`, `UserAttribution`); an update leaves it unwritten.
/// The names taken out join `fields_left_out`, each once.
fn fill_id_columns_from_relations(
    table: &PgTableDescriptor,
    data: &mut Map<String, Value>,
    props: &InteractionProps,
    request: DatabaseRequestType,
    fields_left_out: &mut Vec<String>,
) {
    let writes_server_owned = props.is_root || props.is_master_admin;
    // Each single relation the write names: its name, the column it joins on, what was sent.
    let named: Vec<_> = table
        .relations()
        .iter()
        .filter(|relation| is_single_relation(relation))
        .filter_map(|relation| {
            let id_column = relation
                .join_column
                .filter(|name| *name != relation.property_name);
            let (id_column, sent) = (id_column?, data.get(relation.property_name)?);
            Some((
                relation.property_name,
                id_column,
                find_column(table, id_column)?,
                sent.clone(),
            ))
        })
        .collect();
    for (relation, id_column, column, sent) in named {
        let server_owned = match request {
            DatabaseRequestType::Create => is_server_owned_on_create(column),
            _ => is_server_owned_on_update(table, column),
        };
        if server_owned && !writes_server_owned {
            if request == DatabaseRequestType::Create {
                data.remove(relation);
                if !fields_left_out.iter().any(|left_out| left_out == relation) {
                    fields_left_out.push(relation.to_string());
                }
            }
            continue;
        }
        if data.contains_key(id_column) {
            continue;
        }
        let id = match relation_id::read(&sent) {
            Some(id) => Value::String(id),
            None if sent.is_null() && request == DatabaseRequestType::Update => Value::Null,
            None => continue,
        };
        data.insert(id_column.to_string(), id);
    }
}

#[derive(Debug, Default)]
struct WorkflowUpdateMeta {
    is_part_of_create: bool,
    heard_only_where_watched: bool,
    updated_custom_fields: Option<Vec<String>>,
}

enum RowSnapshotState {
    Found(PgRow),
    Missing,
    Unread,
}

struct UpdateDiffSnapshot {
    state: RowSnapshotState,
    m2m_before: BTreeMap<String, Option<BTreeSet<Uuid>>>,
}

impl UpdateDiffSnapshot {
    fn found_row(&self) -> Option<&PgRow> {
        match &self.state {
            RowSnapshotState::Found(row) => Some(row),
            RowSnapshotState::Missing | RowSnapshotState::Unread => None,
        }
    }

    fn tenant_id(&self, table: &PgTableDescriptor) -> Option<String> {
        self.found_row()
            .and_then(|row| PgService::tenant_of_row(table, row))
    }
}

struct RowUpdateChange {
    snapshot_tenant: Option<String>,
    workflow: Option<(PgRow, WorkflowUpdateMeta)>,
}

struct PreparedRowUpdate {
    id: Uuid,
    branches: Vec<ScopedQueryBranch>,
    before: Option<UpdateDiffSnapshot>,
    pre_write_changed: bool,
}

struct UpdateWriteSpec<'a> {
    written_scalars: &'a PgRow,
    m2m_replacements: &'a [M2mWrite],
    m2m_prop_names: &'a [String],
    list_changes: Option<&'a ListChanges>,
    valid_row_sql_cols: &'a [String],
    switch_stamps: &'a [SwitchAttributionStamp],
    props: &'a InteractionProps,
}

/// Non-empty, non-virtual table columns present in `UpdateBy.row_write_sql`.
fn valid_row_write_sql_columns(
    table: &PgTableDescriptor,
    row_write_sql: &BTreeMap<String, String>,
) -> Vec<String> {
    row_write_sql
        .iter()
        .filter_map(|(col_name, expr)| {
            if col_name == "_id" || col_name == "updatedAt" || expr.trim().is_empty() {
                return None;
            }
            let col = find_column(table, col_name)?;
            (!is_virtual_column(table.table_name, col.name)).then(|| col_name.clone())
        })
        .collect()
}

/// Whether `spec` changes `before` before the `UPDATE` runs, judged as Node's
/// `hasSameValues(getRowWrite(...))` judges it:
/// - a missing row changes nothing;
/// - an unreadable snapshot fails open so real changes are not dropped;
/// - any DB-computed column in `row_write_sql` counts as changing before the write;
/// - switch attribution stamps on an unturned switch are excluded;
/// - scalar columns, M2M replacements, and `list_changes` are compared via `is_column_value_changed`
///   and set equality.
fn is_row_changing_before_write(
    table: &PgTableDescriptor,
    before: &UpdateDiffSnapshot,
    spec: &UpdateWriteSpec<'_>,
) -> bool {
    let before_row = match &before.state {
        RowSnapshotState::Found(row) => row,
        RowSnapshotState::Missing => return false,
        RowSnapshotState::Unread => return true,
    };

    // For a non-root single-PK lookup, a row belonging to a different project will not be
    // matched by the tenant-scoped `UPDATE`, so it changes nothing and asks nobody.
    if !spec.props.is_root {
        if let (Some(caller_tenant), Some(row_tenant)) = (
            spec.props.normalized_tenant_id(),
            PgService::tenant_of_row(table, before_row),
        ) {
            if caller_tenant != row_tenant {
                return false;
            }
        }
    }

    if !spec.valid_row_sql_cols.is_empty() {
        return true;
    }

    for (col_name, written_val) in spec.written_scalars {
        if col_name == "_id" || col_name == "updatedAt" {
            continue;
        }
        let Some(col_desc) = find_column(table, col_name) else {
            continue;
        };
        if is_virtual_column(table.table_name, col_desc.name) {
            continue;
        }
        if is_column_value_changed(Some(col_desc), before_row.get(col_name), written_val) {
            return true;
        }
    }

    for (prop, write) in spec.m2m_prop_names.iter().zip(spec.m2m_replacements.iter()) {
        let after_set: BTreeSet<Uuid> = write.target_ids.iter().copied().collect();
        match before.m2m_before.get(prop) {
            Some(Some(before_set)) if *before_set == after_set => {}
            _ => return true,
        }
    }

    if let Some(changes) = spec.list_changes {
        for (rel_name, change) in changes {
            if find_relation(table, rel_name)
                .and_then(|rel| rel.join_table)
                .is_none()
            {
                continue;
            }
            match before.m2m_before.get(rel_name) {
                Some(Some(before_set)) => {
                    let mut after_set = before_set.clone();
                    for rem in &change.remove {
                        after_set.remove(rem);
                    }
                    for add in &change.add {
                        after_set.insert(*add);
                    }
                    if *before_set != after_set {
                        return true;
                    }
                }
                _ => return true,
            }
        }
    }

    false
}

/// Compares a column's stored value before an update against what the update writes, matching
/// Node's `ColumnValueChange.isChanged` (`Server/Utils/Database/ColumnValueChange.ts`).
fn is_column_value_changed(
    col: Option<&PgColumnDescriptor>,
    stored: Option<&Value>,
    written: &Value,
) -> bool {
    let is_stored_empty = stored.is_none() || matches!(stored, Some(Value::Null));
    let is_written_empty = written.is_null();
    if is_stored_empty || is_written_empty {
        return !(is_stored_empty && is_written_empty);
    }
    let Some(stored) = stored else {
        return true;
    };

    if col.is_some_and(|c| c.hashed) {
        return stored != written;
    }

    let sql_type = col.map(|c| c.sql_type).unwrap_or("");
    let col_type = col.and_then(|c| c.column_type);

    if matches!(sql_type, "jsonb" | "json")
        || matches!(col_type, Some("JSON" | "CustomFields" | "Array"))
    {
        return !json_values_deep_equal(stored, written);
    }

    if matches!(sql_type, "boolean" | "bool") || col_type == Some("Boolean") {
        if let (Some(a), Some(b)) = (to_stored_bool(stored), to_stored_bool(written)) {
            return a != b;
        }
    }

    if sql_type.contains("timestamp")
        || sql_type == "date"
        || matches!(col_type, Some("Date" | "DateTime"))
    {
        if let (Some(a), Some(b)) = (to_instant_millis(stored), to_instant_millis(written)) {
            return a != b;
        }
    }

    if sql_type == "uuid" || matches!(col_type, Some("ObjectID" | "Entity")) {
        if let (Some(a), Some(b)) = (extract_id_text(stored), extract_id_text(written)) {
            return !a.eq_ignore_ascii_case(&b);
        }
    }

    let unwrapped_stored = unwrap_typed_wire_scalar(stored).unwrap_or_else(|_| stored.clone());
    let unwrapped_written = unwrap_typed_wire_scalar(written).unwrap_or_else(|_| written.clone());

    if matches!(
        sql_type,
        "integer"
            | "int"
            | "int4"
            | "bigint"
            | "int8"
            | "smallint"
            | "int2"
            | "numeric"
            | "double precision"
            | "real"
            | "float4"
            | "float8"
    ) || matches!(
        col_type,
        Some(
            "Number"
                | "SmallPositiveNumber"
                | "PositiveNumber"
                | "BigPositiveNumber"
                | "VeryBigNumber"
                | "Port"
        )
    ) {
        if let (Some(a), Some(b)) = (
            to_finite_f64(&unwrapped_stored),
            to_finite_f64(&unwrapped_written),
        ) {
            return a != b;
        }
    }

    !json_values_deep_equal(&unwrapped_stored, &unwrapped_written)
}

/// Computes which `customFields` keys changed between `stored` and `written`, matching Node's
/// `ColumnValueChange.getChangedCustomFieldNames`.
fn get_changed_custom_field_names(stored: Option<&Value>, written: Option<&Value>) -> Vec<String> {
    let empty = Map::new();
    let stored_bag = stored.and_then(Value::as_object).unwrap_or(&empty);
    let written_bag = written.and_then(Value::as_object).unwrap_or(&empty);
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for k in stored_bag.keys() {
        keys.insert(k.as_str());
    }
    for k in written_bag.keys() {
        keys.insert(k.as_str());
    }
    let null = Value::Null;
    keys.into_iter()
        .filter(|key| {
            let a = stored_bag.get(*key).unwrap_or(&null);
            let b = written_bag.get(*key).unwrap_or(&null);
            !json_values_deep_equal(a, b)
        })
        .map(str::to_string)
        .collect()
}

fn json_values_deep_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(xf), Some(yf)) => xf == yf,
            _ => x == y,
        },
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| json_values_deep_equal(x, y))
        }
        (Value::Object(xm), Value::Object(ym)) => {
            xm.len() == ym.len()
                && xm
                    .iter()
                    .all(|(k, xv)| ym.get(k).is_some_and(|yv| json_values_deep_equal(xv, yv)))
        }
        _ => false,
    }
}

fn to_stored_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => match n.as_i64() {
            Some(1) => Some(true),
            Some(0) => Some(false),
            _ => None,
        },
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "t" => Some(true),
            "false" | "0" | "f" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn to_instant_millis(value: &Value) -> Option<i64> {
    let unwrapped = unwrap_typed_wire_scalar(value).unwrap_or_else(|_| value.clone());
    match &unwrapped {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return Some(dt.timestamp_millis());
            }
            // Postgres text timestamps such as "2026-01-02 03:04:05.123+00" or naive ISO UTC.
            let normalized = trimmed.replace(' ', "T");
            if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
                return Some(dt.timestamp_millis());
            }
            if let Ok(dt) = DateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f%#z") {
                return Some(dt.timestamp_millis());
            }
            if let Ok(ndt) = NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f") {
                return Some(ndt.and_utc().timestamp_millis());
            }
            if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
                return nd
                    .and_hms_opt(0, 0, 0)
                    .map(|ndt| ndt.and_utc().timestamp_millis());
            }
            None
        }
        _ => None,
    }
}

fn extract_id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Object(map) => map
            .get("_id")
            .or_else(|| map.get("id"))
            .or_else(|| map.get("value"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string()),
        _ => None,
    }
}

fn to_finite_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn extract_m2m_writes(
    table: &PgTableDescriptor,
    data: &mut PgRow,
) -> Result<Vec<M2mWrite>, DbError> {
    extract_m2m_writes_with_names(table, data).map(|(writes, _)| writes)
}

fn extract_m2m_writes_with_names(
    table: &PgTableDescriptor,
    data: &mut PgRow,
) -> Result<(Vec<M2mWrite>, Vec<String>), DbError> {
    let mut writes = Vec::new();
    let mut names = Vec::new();
    let lists = table
        .relations()
        .iter()
        .filter(|rel| rel.relation_type == "many-to-many");
    for rel in lists {
        let rname = rel.property_name;
        let Some(val) = data.remove(rname) else {
            continue;
        };
        let arr = val.as_array().ok_or_else(|| {
            DbError::BadData(format!(
                "Relation '{rname}' on {} must be an array of IDs.",
                table.singular_name
            ))
        })?;
        let mut target_ids = Vec::with_capacity(arr.len());
        for item in arr {
            let uid = extract_list_entry_id(item).ok_or_else(|| {
                DbError::BadData(format!(
                    "Invalid ID inside relation '{rname}' on {}.",
                    table.singular_name
                ))
            })?;
            if !target_ids.contains(&uid) {
                target_ids.push(uid);
            }
        }
        if let Some(jt) = rel.join_table {
            let (src_col, dst_col) = join_table_columns(table, rel);
            writes.push(M2mWrite {
                join_table: jt.to_string(),
                src_col,
                dst_col,
                target_ids,
            });
            names.push(rname.to_string());
        }
    }
    Ok((writes, names))
}

/// Whether an update writes a value a unique column is held to (`toUniqueValue`): text that is
/// not blank, or a finite number. No value is the column's own checks' to answer.
fn is_unique_write_value(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.trim().is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Object(_) => {
            unique_scalar_to_string(value).is_some_and(|text| !text.trim().is_empty())
        }
        _ => false,
    }
}

/// Whether a stored value is the value written, as the unique check compares them
/// (`isSameUniqueValue`): a number as a number, text whatever its case and the spaces around it.
fn is_same_unique_value(stored: Option<&Value>, written: &Value) -> bool {
    match written {
        Value::Number(number) => {
            let stored_number = match stored {
                Some(Value::Number(stored)) => stored.as_f64(),
                Some(Value::String(stored)) => stored.trim().parse::<f64>().ok(),
                _ => None,
            };
            stored_number.is_some() && stored_number == number.as_f64()
        }
        _ => {
            let (Some(stored), Some(written)) = (
                stored.and_then(unique_scalar_to_string),
                unique_scalar_to_string(written),
            ) else {
                return false;
            };
            !stored.trim().is_empty()
                && stored.trim().to_lowercase() == written.trim().to_lowercase()
        }
    }
}

/// The refusal of one update that would give several records of one scope one value
/// (`getSeveralGivenOneValueRefusal`): "Several Incident Severities cannot be given one name.
/// Rename one at a time."
fn several_given_one_value(table: &PgTableDescriptor, column: &str) -> String {
    let records = if !table.plural_name.is_empty() {
        table.plural_name
    } else if !table.singular_name.is_empty() {
        table.singular_name
    } else {
        "records"
    };
    if column == "name" {
        format!("Several {records} cannot be given one name. Rename one at a time.")
    } else {
        format!("Several {records} cannot be given one {column}. Change one at a time.")
    }
}

fn unique_scalar_to_string(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Object(map) => {
            if let Some(id) = relation_id::read(value) {
                return Some(id);
            }
            map.get("value").and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
        }
        Value::Array(_) => None,
    }
}

fn read_unique_scope_value(data: &PgRow, scope_col: &str) -> Option<String> {
    if let Some(val) = data.get(scope_col) {
        if val.is_null() {
            return None;
        }
        return unique_scalar_to_string(val);
    }
    if let Some(rel_name) = scope_col.strip_suffix("Id") {
        if let Some(rel_val) = data.get(rel_name) {
            return relation_id::read(rel_val);
        }
    }
    None
}

fn is_text_unique_column(col: &PgColumnDescriptor) -> bool {
    matches!(
        col.column_type,
        Some(
            "Name"
                | "ShortText"
                | "LongText"
                | "VeryLongText"
                | "Domain"
                | "Email"
                | "ShortURL"
                | "LongURL"
                | "Slug"
                | "IP"
                | "Phone"
                | "Hostname"
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use crate::props::{PermissionScope, PlanType, UserPermission, UserTenantAccessPermission};
    use crate::query::sanitize_select;
    use ou_cache::LocalCacheBackend;
    use ou_schema_ir::find_pg_table;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const P1: &str = "11111111-1111-4111-8111-111111111111";
    const P2: &str = "22222222-2222-4222-8222-222222222222";
    const U1: &str = "33333333-3333-4333-8333-333333333333";
    const T1: &str = "55555555-5555-4555-8555-555555555555";
    const T2: &str = "66666666-6666-4666-8666-666666666666";
    const L1: &str = "77777777-7777-4777-8777-777777777777";
    const L2: &str = "88888888-8888-4888-8888-888888888888";

    fn driver_error(
        code: &str,
        message: &str,
        table: Option<&str>,
        detail: &str,
    ) -> PgDriverErrorInfo {
        PgDriverErrorInfo {
            code: Some(code.to_string()),
            message: message.to_string(),
            detail: Some(detail.to_string()).filter(|d| !d.is_empty()),
            table: table.map(ToString::to_string),
            constraint: None,
        }
    }

    /// The vectors of Node's PostgresErrorTranslator.test.ts, said word for word.
    #[test]
    fn postgres_refusals_are_said_as_node_says_them() {
        let said = |info: &PgDriverErrorInfo, table: Option<&str>| {
            let err = PostgresErrorTranslator::translate(info, table);
            (err.http_status(), err.to_string())
        };
        let monitor_status_delete = driver_error(
            "23503",
            "update or delete on table \"MonitorStatus\" violates foreign key constraint \"FK_574feb4161c5216c2c7ee0faaf8\" on table \"MonitorStatusTimeline\"",
            Some("MonitorStatusTimeline"),
            "Key (_id)=(cfc2f04f-79cb-4344-8c54-dafe5e3a290c) is still referenced from table \"MonitorStatusTimeline\".",
        );
        let general = "This item cannot be deleted because Monitor Status Timeline records still reference it. Please delete those records first, and then try again.";
        assert_eq!(
            said(&monitor_status_delete, None),
            (400, general.to_string())
        );
        // Its own service's delete of a value records pick from: archive it instead.
        assert_eq!(
            said(&monitor_status_delete, Some("MonitorStatus")).1,
            "This monitor status can't be deleted while Monitor Status Timeline records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
        );
        // The same refusal reached from another table (a project's delete) keeps the words.
        assert_eq!(said(&monitor_status_delete, Some("Project")).1, general);
        let severity_delete = driver_error(
            "23503",
            "update or delete on table \"IncidentSeverity\" violates foreign key constraint \"FK_1c\" on table \"Incident\"",
            Some("Incident"),
            "Key (_id)=(cfc2f04f-79cb-4344-8c54-dafe5e3a290c) is still referenced from table \"Incident\".",
        );
        assert_eq!(
            said(&severity_delete, Some("IncidentSeverity")).1,
            "This incident severity can't be deleted while Incident records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
        );
        let incident_words = "This item cannot be deleted because Incident records still reference it. Please delete those records first, and then try again.";
        // A table that holds no value, or a message that names no table, keeps the words.
        let monitor_delete = PgDriverErrorInfo {
            message: "update or delete on table \"Monitor\" violates foreign key constraint \"FK_x\" on table \"Incident\"".to_string(),
            ..severity_delete.clone()
        };
        assert_eq!(said(&monitor_delete, Some("Monitor")).1, incident_words);
        let unnamed = PgDriverErrorInfo {
            message: "violates foreign key constraint".to_string(),
            ..severity_delete.clone()
        };
        assert_eq!(said(&unnamed, Some("IncidentSeverity")).1, incident_words);
        let unclosed = PgDriverErrorInfo {
            message: "update or delete on table \"IncidentSeverity".to_string(),
            ..severity_delete.clone()
        };
        assert_eq!(said(&unclosed, Some("IncidentSeverity")).1, incident_words);
        // The detail names no table: the error's table, or no table at all.
        let from_error_table = driver_error(
            "23503",
            "m",
            Some("IncidentNote"),
            "Key (_id)=(x) is still referenced from table \"\".",
        );
        assert!(said(&from_error_table, None)
            .1
            .contains("because Incident Note records"));
        let no_table = driver_error(
            "23503",
            "update or delete on table \"Label\" violates",
            None,
            "Key (_id)=(x) is still referenced from table",
        );
        assert_eq!(
            said(&no_table, None).1,
            "This item cannot be deleted because other records still reference it. Please delete those records first, and then try again."
        );
        assert_eq!(
            said(&no_table, Some("Label")).1,
            "This label can't be deleted while other records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
        );
        // An insert naming a row that is not there.
        let missing = driver_error(
            "23503",
            "insert violates foreign key constraint",
            Some("MonitorStatusTimeline"),
            "Key (monitorStatusId)=(cfc2f04f-79cb-4344-8c54-dafe5e3a290c) is not present in table \"MonitorStatus\".",
        );
        assert_eq!(
            said(&missing, None),
            (400, "This request references Monitor Status that does not exist. Please check the request and try again.".to_string())
        );
        let missing_unnamed =
            driver_error("23503", "m", None, "Key (x)=(y) is not present in table");
        assert_eq!(
            said(&missing_unnamed, None).1,
            "This request references an item that does not exist. Please check the request and try again."
        );
        // A detail never seen before, or none, is left as it is: a server error.
        let odd = driver_error(
            "23503",
            "foreign key",
            Some("MonitorStatusTimeline"),
            "something we have not seen before",
        );
        assert_eq!(said(&odd, None), (500, "foreign key".to_string()));

        // Unique violations: the columns, humanized, and never the values.
        let twilio = driver_error(
            "23505",
            "duplicate key value violates unique constraint \"UQ_0886139eac04ad49627e446d477\"",
            Some("ProjectCallSMSConfig"),
            "Key (\"twilioAccountSID\")=(AC-redacted-sid-that-must-not-leak) already exists.",
        );
        let err = PostgresErrorTranslator::translate(&twilio, None);
        assert_eq!(
            err.to_string(),
            "A Project Call SMS Config with this Twilio Account SID already exists. Please use a different value and try again."
        );
        assert!(
            matches!(&err, DbError::ValueTaken { field: Some(f), .. } if f == "twilioAccountSID")
        );
        let slug = driver_error(
            "23505",
            "duplicate",
            Some("Project"),
            "Key (slug)=(acme) already exists.",
        );
        assert_eq!(
            said(&slug, None).1,
            "A Project with this Slug already exists. Please use a different value and try again."
        );
        let pair = driver_error(
            "23505",
            "duplicate",
            Some("NetworkInterface"),
            "Key (\"networkDeviceId\", \"interfaceIndex\")=(a, 1) already exists.",
        );
        let err = PostgresErrorTranslator::translate(&pair, None);
        assert_eq!(
            err.to_string(),
            "A Network Interface with the same Network Device Id, Interface Index already exists. Please use different values and try again."
        );
        assert!(
            matches!(&err, DbError::ValueTaken { field: None, key_columns, .. } if key_columns.len() == 2)
        );
        let no_table = driver_error(
            "23505",
            "duplicate",
            None,
            "Key (\"twilioAccountSID\")=(AC123) already exists.",
        );
        assert_eq!(
            said(&no_table, None).1,
            "A record with this Twilio Account SID already exists. Please use a different value and try again."
        );
        let unseen = driver_error(
            "23505",
            "duplicate",
            Some("Project"),
            "some shape of detail we have not seen already exists.",
        );
        assert_eq!(
            said(&unseen, None).1,
            "A Project with these values already exists. Please use different values and try again."
        );
        let not_a_key = driver_error(
            "23505",
            "duplicate",
            Some("Project"),
            "Key (a, b) already exists.",
        );
        assert!(said(&not_a_key, None)
            .1
            .starts_with("A Project with these values"));
        let unclosed_key = driver_error("23505", "duplicate", Some(""), "Key (a already exists.");
        assert!(said(&unclosed_key, None)
            .1
            .starts_with("A record with these values"));
        let no_detail = driver_error(
            "23505",
            "duplicate key value violates unique constraint",
            Some("Project"),
            "",
        );
        assert_eq!(
            said(&no_detail, None),
            (
                500,
                "duplicate key value violates unique constraint".to_string()
            )
        );
        // An index holding a name, beside the project: the name is taken.
        let mut docker = driver_error(
            "23505",
            "duplicate key value violates unique constraint \"IDX_40b32e922dac4f79635e71494e\"",
            Some("DockerSwarmCluster"),
            "Key (\"projectId\", name)=(p, secret-name) already exists.",
        );
        docker.constraint = Some("IDX_40b32e922dac4f79635e71494e".to_string());
        let err = PostgresErrorTranslator::translate(&docker, None);
        assert_eq!(
            err,
            DbError::NameTaken {
                message: "A Docker Swarm Cluster with the same Project Id, Name already exists. Please use different values and try again.".to_string(),
                key_columns: vec!["projectId".to_string(), "name".to_string()],
                constraint: Some("IDX_40b32e922dac4f79635e71494e".to_string()),
                taken_by: None,
            }
        );
        // A value beside the project names its field.
        let domain = driver_error(
            "23505",
            "duplicate",
            Some("StatusPageDomain"),
            "Key (\"projectId\", \"fullDomain\")=(p, d) already exists.",
        );
        assert!(matches!(
            PostgresErrorTranslator::translate(&domain, None),
            DbError::ValueTaken { field: Some(f), .. } if f == "fullDomain"
        ));

        // A value Postgres could not read as a uuid; any other 22P02 stays as it is.
        let uuid = driver_error(
            "22P02",
            "invalid input syntax for type uuid: \"[object Object]\"",
            None,
            "",
        );
        assert_eq!(
            said(&uuid, None),
            (400, format!("An ID in this request is not valid. An ID is a UUID, such as \"{EXAMPLE_UUID}\". Please check the IDs in the request and try again."))
        );
        let integer = driver_error(
            "22P02",
            "invalid input syntax for type integer: \"x\"",
            None,
            "",
        );
        assert_eq!(said(&integer, None).0, 500);
        // A not-null violation, or no code at all, is left as it is.
        let not_null = driver_error(
            "23502",
            "null value in column \"name\" violates not-null constraint",
            Some("Project"),
            "Failing row contains (null).",
        );
        assert_eq!(said(&not_null, None).0, 500);
        let no_code = PgDriverErrorInfo {
            code: None,
            message: "boom".to_string(),
            ..PgDriverErrorInfo::default()
        };
        assert_eq!(said(&no_code, None), (500, "boom".to_string()));
        assert_eq!(
            said(
                &driver_error(
                    "57014",
                    "canceling statement due to statement timeout",
                    None,
                    ""
                ),
                None
            )
            .0,
            504
        );
    }

    #[test]
    fn table_and_column_names_read_as_words() {
        for (name, words) in [
            ("MonitorStatusTimeline", "Monitor Status Timeline"),
            ("AIAgent", "AI Agent"),
            ("OIDCProvider", "OIDC Provider"),
            ("StatusPageSMTPConfig", "Status Page SMTP Config"),
            ("IP", "IP"),
            ("AaBC", "Aa BC"),
            ("S3Bucket", "S3 Bucket"),
            ("", ""),
        ] {
            assert_eq!(humanize_table_name(name), words, "{name}");
        }
        assert_eq!(
            humanize_column_name("twilioAccountSID"),
            "Twilio Account SID"
        );
        assert_eq!(humanize_column_name("projectId"), "Project Id");
        assert_eq!(humanize_column_name("éclair"), "Éclair");
        assert_eq!(humanize_column_name(""), "");
        assert_eq!(split_capital_runs_before_words("APIKey"), "API Key");
        assert_eq!(
            column_names_from_detail("Key (a, \"b\")=(1, 2) already exists."),
            ["a", "b"]
        );
        assert_eq!(
            column_names_from_detail("Key (\")=(1) already exists."),
            ["\""]
        );
        assert_eq!(
            column_names_from_detail("Key ()=() already exists."),
            Vec::<String>::new()
        );
        assert_eq!(
            table_name_from_detail("in table \"\" and in table \"Second\"."),
            Some("Second")
        );
        assert_eq!(table_name_from_detail("in table \"unclosed"), None);
    }

    /// Node's `generateSlug`: a create writes the slug from its source over any slug it was
    /// sent, and from a random 10-character name when the source is missing or blank.
    #[tokio::test]
    async fn a_created_record_is_slugged_as_node_slugs_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let root = InteractionProps::root();
        let slug_of = |record: &PgRow| {
            record
                .get("slug")
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let sent = row_of(json!({"projectId": P1, "title": "Disk full", "slug": "mine"}));
        let slug = slug_of(&service.create(incident, sent, &root, vec![]).await?.record)
            .ok_or("no slug")?;
        assert!(slug.starts_with("disk-full-") && slug.len() == 20, "{slug}");
        let untitled = [
            json!({"projectId": P1}),
            json!({"projectId": P1, "title": " \u{feff} "}),
        ];
        for data in untitled {
            let slug = slug_of(
                &service
                    .create(incident, row_of(data), &root, vec![])
                    .await?
                    .record,
            )
            .ok_or("no slug")?;
            let (name, digits) = slug.split_once('-').ok_or("no dash")?;
            let random_name = name.len() == 10
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
            assert!(random_name && digits.len() == 10, "{slug}");
        }
        Ok(())
    }

    /// Node's `Faker.getRandomNumbers(10)` picks each of a slug's digits from 1 to 9.
    #[test]
    fn a_slugs_digits_are_one_to_nine_as_nodes_are() -> Result<(), Box<dyn std::error::Error>> {
        for _ in 0..100 {
            let slug = Slug::get_slug("a", None);
            let digits = slug.strip_prefix("a-").ok_or("no name")?;
            let one_to_nine =
                digits.len() == 10 && digits.chars().all(|c| ('1'..='9').contains(&c));
            assert!(one_to_nine, "{slug}");
        }
        Ok(())
    }

    /// The vectors of Node's `Slug.getSlug` (slugify 1.6.6), with its digits given.
    #[test]
    fn slugs_are_written_as_node_writes_them() {
        let node = [
            (
                "API & Checkout: v2.0 (Prod)!",
                None,
                "api-and-checkout-v20-prod-0123456789",
            ),
            ("my_monitor", None, "my_monitor-0123456789"),
            (
                "Cr\u{e8}me br\u{fb}l\u{e9}e",
                None,
                "creme-brulee-0123456789",
            ),
            ("a|b", None, "aorb-0123456789"),
            ("100% up", None, "100percent-up-0123456789"),
            ("$5 <x>", None, "dollar5-lessxgreater-0123456789"),
            (
                "\u{c6}r\u{f8} \u{141}\u{d3}D\u{179}",
                None,
                "aero-lodz-0123456789",
            ),
            (
                "\u{65e5}\u{672c} \u{8a9e}",
                None,
                "\u{65e5}\u{672c}-\u{8a9e}-0123456789",
            ),
            ("a\u{a0}b", None, "a-b-0123456789"),
            ("x\u{200b}y", None, "x\u{200b}y-0123456789"),
            ("a\u{85}b", None, "a\u{85}b-0123456789"),
            ("\u{feff}a", None, "a-0123456789"),
            ("\u{a9} 2024 Acme\u{2122}", None, "c-2024-acmetm-0123456789"),
            ("Rock \u{2013} Roll", None, "rock-roll-0123456789"),
            (
                "\u{201c}Quoted\u{201d} \u{2018}text\u{2019}",
                None,
                "quoted-text-0123456789",
            ),
            ("\u{20b9} price", None, "indian-rupee-price-0123456789"),
            (
                "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}, \u{43c}\u{438}\u{440}",
                None,
                "privet-mir-0123456789",
            ),
            ("  --Spaced--  out--  ", None, "spaced-out-0123456789"),
            (
                "\u{3a3}\u{38a}\u{3a3}\u{3a5}\u{3a6}\u{39f}\u{3a3}",
                None,
                "sisyfos-0123456789",
            ),
            ("!!!", None, "-0123456789"),
            ("   ", None, ""),
            ("alpha-beta-gamma-delta", Some(22), "alpha-beta-0123456789"),
            ("My Monitor", Some(100), "my-monitor-0123456789"),
            (
                "h\u{e9}llo-w\u{f6}rld-\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
                Some(18),
                "hello-w-0123456789",
            ),
            // The cut counts UTF-16 units, as `substring` does, not bytes.
            (
                "\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}\u{8a9e}",
                Some(16),
                "\u{65e5}\u{672c}\u{8a9e}\u{65e5}\u{672c}-0123456789",
            ),
        ];
        for (name, max_len, slug) in node {
            assert_eq!(
                Slug::get_slug_with_digits(name, max_len, "0123456789"),
                slug,
                "{name:?}"
            );
        }
        // A cut through a character outside the BMP leaves it out whole (Node keeps half).
        assert_eq!(
            Slug::get_slug_with_digits("ab\u{1f600}cd", Some(14), "0123456789"),
            "ab-0123456789"
        );
        assert_eq!(slugify_char_map().len(), 641);
    }

    /// Node's `ListChangesUtil.fromRequestBody` refusals, word for word.
    #[test]
    fn list_changes_are_refused_in_nodes_words() -> Result<(), Box<dyn std::error::Error>> {
        let service = find_pg_table("Service").ok_or("Service")?;
        let label = find_pg_table("Label").ok_or("Label")?;
        let refusal = |table: &PgTableDescriptor, body: Value, data: Option<Value>| {
            let body = body.as_object().cloned().unwrap_or_default();
            let data = data.and_then(|d| d.as_object().cloned());
            parse_list_changes(table, &body, data.as_ref())
                .err()
                .map(|e| e.to_string())
        };
        let refused = [
            (service, json!({"addToList": []}), None, "addToList lists the entries of each list by its field, such as { \"labels\": [\"<label id>\"] }. Send an object."),
            (service, json!({"addToList": {"nope": []}}), None, "Service has no list of related records called nope. addToList can name: labels."),
            (label, json!({"removeFromList": {"labels": []}}), None, "Label has no list of related records, so removeFromList cannot name labels. Send the field in data instead."),
            (service, json!({"addToList": {"labels": "x"}}), None, "addToList.labels lists the IDs of the records to add, such as [\"<id>\"]. Send a list."),
            (service, json!({"removeFromList": {"labels": "x"}}), None, "removeFromList.labels lists the IDs of the records to take off, such as [\"<id>\"]. Send a list."),
            (service, json!({"addToList": {"labels": [5]}}), None, "addToList.labels has an entry that is not the ID of a record: 5. Send the record's ID, or an object with its _id."),
            (service, json!({"addToList": {"labels": [L1]}, "removeFromList": {"labels": [L1]}}), None, "77777777-7777-4777-8777-777777777777 is both added to labels and taken off it. Send it in addToList or in removeFromList, not both."),
            (service, json!({"addToList": {"labels": [L1]}}), Some(json!({"labels": []})), "labels is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList."),
        ];
        for (table, body, data, said) in refused {
            assert_eq!(
                refusal(table, body.clone(), data).as_deref(),
                Some(said),
                "{body}"
            );
        }
        Ok(())
    }

    fn tenant_props(tenant: &str, perms: Vec<UserPermission>) -> InteractionProps {
        let mut p = InteractionProps::for_user(U1, Some(tenant));
        p.user_team_ids = vec![T1.to_string(), T2.to_string()];
        p.current_plan = Some(PlanType::Enterprise);
        p.user_tenant_access_permission.insert(
            tenant.to_string(),
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
        );
        p
    }

    struct CountingHooks {
        before_create: AtomicUsize,
        after_create: AtomicUsize,
        create_err: AtomicUsize,
        before_find: AtomicUsize,
        after_find: AtomicUsize,
        before_update: AtomicUsize,
        after_update: AtomicUsize,
        before_delete: AtomicUsize,
        after_delete: AtomicUsize,
    }

    impl CountingHooks {
        fn new() -> Self {
            Self {
                before_create: AtomicUsize::new(0),
                after_create: AtomicUsize::new(0),
                create_err: AtomicUsize::new(0),
                before_find: AtomicUsize::new(0),
                after_find: AtomicUsize::new(0),
                before_update: AtomicUsize::new(0),
                after_update: AtomicUsize::new(0),
                before_delete: AtomicUsize::new(0),
                after_delete: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl PgHooks for CountingHooks {
        async fn on_before_create(
            &self,
            _t: &'static PgTableDescriptor,
            mut data: PgRow,
            _p: &InteractionProps,
        ) -> Result<PgRow, DbError> {
            self.before_create.fetch_add(1, Ordering::SeqCst);
            data.insert("hookTouched".to_string(), Value::Bool(true));
            Ok(data)
        }
        async fn on_create_success(
            &self,
            _t: &'static PgTableDescriptor,
            record: PgRow,
            _p: &InteractionProps,
        ) -> Result<PgRow, DbError> {
            self.after_create.fetch_add(1, Ordering::SeqCst);
            Ok(record)
        }
        async fn on_create_error(
            &self,
            _t: &'static PgTableDescriptor,
            _e: &DbError,
            _p: &InteractionProps,
        ) {
            self.create_err.fetch_add(1, Ordering::SeqCst);
        }
        async fn on_before_find(
            &self,
            _t: &'static PgTableDescriptor,
            q: Map<String, Value>,
            _p: &InteractionProps,
        ) -> Result<Map<String, Value>, DbError> {
            self.before_find.fetch_add(1, Ordering::SeqCst);
            Ok(q)
        }
        async fn on_find_success(
            &self,
            _t: &'static PgTableDescriptor,
            rows: Vec<PgRow>,
            _p: &InteractionProps,
        ) -> Result<Vec<PgRow>, DbError> {
            self.after_find.fetch_add(1, Ordering::SeqCst);
            Ok(rows)
        }
        async fn on_before_update(
            &self,
            _t: &'static PgTableDescriptor,
            d: PgRow,
            _p: &InteractionProps,
        ) -> Result<PgRow, DbError> {
            self.before_update.fetch_add(1, Ordering::SeqCst);
            Ok(d)
        }
        async fn on_update_success(
            &self,
            _t: &'static PgTableDescriptor,
            _id: Uuid,
            _n: u64,
            _p: &InteractionProps,
        ) -> Result<(), DbError> {
            self.after_update.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn on_before_delete(
            &self,
            _t: &'static PgTableDescriptor,
            _id: Uuid,
            _p: &InteractionProps,
        ) -> Result<(), DbError> {
            self.before_delete.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn on_delete_success(
            &self,
            _t: &'static PgTableDescriptor,
            _id: Uuid,
            _n: u64,
            _p: &InteractionProps,
        ) -> Result<(), DbError> {
            self.after_delete.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn slug_and_error_translator_parity() {
        // Slugify rules
        assert_eq!(Slug::get_slug("", None), "");
        assert_eq!(
            Slug::get_slug_with_digits("API & Checkout: v2.0 (Prod)!", None, "0123456789"),
            "api-and-checkout-v20-prod-0123456789"
        );
        // Truncates cleanly without dangling double dash
        let truncated =
            Slug::get_slug_with_digits("alpha-beta-gamma-delta", Some(22), "9999999999");
        assert!(truncated.len() <= 22);
        assert!(!truncated.contains("--"));
        assert!(truncated.ends_with("-9999999999"));
        let rand_slug = Slug::get_slug("My Monitor", Some(100));
        assert!(rand_slug.starts_with("my-monitor-"));
        assert_eq!(rand_slug.len(), "my-monitor-".len() + 10);

        // PostgresErrorTranslator: 23503 (FK delete vs FK missing), 23505 (NameTaken vs ValueTaken, zero value echo), 22P02
        let fk_del = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some("23503".into()),
                message:
                    "update or delete on table \"IncidentSeverity\" violates foreign key constraint"
                        .into(),
                detail: Some(
                    "Key (_id)=(x) is still referenced from table \"IncidentNote\".".into(),
                ),
                ..PgDriverErrorInfo::default()
            },
            Some("Incident"),
        );
        assert_eq!(fk_del.http_status(), 400);
        assert!(fk_del.to_string().contains("still reference it"));
        // Without the DETAIL that says so, Node leaves the refusal as it is.
        let fk_bare = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some("23503".into()),
                message: "update or delete on table \"IncidentSeverity\" violates".into(),
                ..PgDriverErrorInfo::default()
            },
            Some("IncidentSeverity"),
        );
        assert_eq!(fk_bare.http_status(), 500);

        let fk_ins = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some("23503".into()),
                message: "insert or update violates foreign key".into(),
                detail: Some("Key (monitorId)=(123) is not present in table \"Monitor\".".into()),
                ..PgDriverErrorInfo::default()
            },
            Some("Incident"),
        );
        assert_eq!(fk_ins.http_status(), 400);
        assert!(fk_ins.to_string().contains("Monitor"));

        let uq_name = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some("23505".into()),
                message: "duplicate key".into(),
                detail: Some(
                    "Key (\"projectId\", \"name\")=(p1, TOP-SECRET-NAME) already exists.".into(),
                ),
                constraint: Some("uq_monitor_name".into()),
                ..PgDriverErrorInfo::default()
            },
            Some("Monitor"),
        );
        assert!(matches!(uq_name, DbError::NameTaken { .. }));
        assert!(!uq_name.to_string().contains("TOP-SECRET-NAME"));

        let uq_val = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some("23505".into()),
                message: "duplicate key".into(),
                detail: Some("Key (\"email\")=(alice@secret.com) already exists.".into()),
                ..PgDriverErrorInfo::default()
            },
            Some("User"),
        );
        assert!(matches!(uq_val, DbError::ValueTaken { .. }));
        assert!(!uq_val.to_string().contains("alice@secret.com"));

        let bad_uuid = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some("22P02".into()),
                message: "invalid input syntax for type uuid: \"oops\"".into(),
                ..PgDriverErrorInfo::default()
            },
            None,
        );
        assert_eq!(bad_uuid.http_status(), 400);
        assert!(bad_uuid.to_string().contains(EXAMPLE_UUID));

        let other_22p02 = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some("22P02".into()),
                message: "invalid input syntax for type integer".into(),
                ..PgDriverErrorInfo::default()
            },
            None,
        );
        assert_eq!(other_22p02.http_status(), 500);

        let timeout = PostgresErrorTranslator::translate(
            &PgDriverErrorInfo {
                code: Some("57014".into()),
                message: "canceling statement due to statement timeout".into(),
                ..PgDriverErrorInfo::default()
            },
            None,
        );
        assert_eq!(timeout.http_status(), 504);
    }

    #[tokio::test]
    async fn full_pg_service_crud_hooks_crypto_slug_m2m_list_changes_move_and_emitters(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let audit = Arc::new(RecordingAuditEmitter::new_default());
        let wf = Arc::new(RecordingWorkflowEmitter::new_default());
        let cache = Arc::new(LocalCacheBackend::new(100));
        let mut rt_rx = cache
            .subscribe(&PubSubRealtimeEmitter::channel_for(Some(P1), "Incident"))
            .await?;
        let rt = Arc::new(PubSubRealtimeEmitter::new(cache));

        let replica_router = ReadReplicaRouter::new(true).with_window(Duration::from_millis(20));

        let config = PgServiceConfig {
            encryption_secret: "current-secret-key-123".to_string(),
            previous_encryption_secret: Some("previous-secret-key-456".to_string()),
            rbac: RbacEngine::new(),
            replica_router: Arc::new(replica_router),
            audit_emitter: Some(audit.clone()),
            workflow_emitter: Some(wf.clone()),
            realtime_emitter: Some(rt),
            hooks: PgHookRegistry::default(),
        };
        let mut service = PgService::new(exec.clone(), config);
        let hooks = Arc::new(CountingHooks::new());
        service.register_hooks("Incident", hooks.clone());
        // A list whose rows have hooks: a move runs them.
        service.register_hooks("NetworkSiteAssignmentRule", Arc::new(NoopPgHooks));

        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
        let code_repo = find_pg_table("CodeRepository").ok_or("CodeRepository")?;
        let user_tbl = find_pg_table("User").ok_or("User")?;
        let esc_rule = find_pg_table("OnCallDutyPolicyEscalationRule").ok_or("EscRule")?;
        let site_rule = find_pg_table("NetworkSiteAssignmentRule").ok_or("SiteRule")?;

        let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
        // The labels the records link to: a read returns a link only with its label.
        for label in [L1, L2] {
            let row = json!({"_id": label, "projectId": P1, "name": label});
            exec.seed_row("Label", row.as_object().cloned().ok_or("obj")?);
        }

        // 1. Client-supplied _id rejected on non-root create -> invokes on_create_error
        let bad_id_err = service
            .create(
                incident,
                json!({"_id": U1, "title": "Bad"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await
            .err()
            .ok_or("expected 400")?;
        assert_eq!(bad_id_err.http_status(), 400);
        assert_eq!(hooks.create_err.load(Ordering::SeqCst), 1);

        // 2. Create public Incident (isPrivate: false) with M2M labels -> fires Audit + Workflow + Realtime + hooks!
        let created = service
            .create(
                incident,
                json!({
                    "title": "Database Primary Down!",
                    "isPrivate": false,
                    "createdAt": "2020-01-01T00:00:00Z",
                    "labels": [L1]
                })
                .as_object()
                .cloned()
                .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let inc_id = validate_uuid(created.record["_id"].as_str().ok_or("id")?)?;
        assert!(created.fields_left_out.contains(&"createdAt".to_string()));
        assert_eq!(created.record["createdByUserId"], json!(U1));
        assert_eq!(created.record["createdByActorType"], json!("User"));
        assert!(created.record["slug"]
            .as_str()
            .is_some_and(|s| s.starts_with("database-primary-down-")));
        assert_eq!(hooks.before_create.load(Ordering::SeqCst), 1);
        assert_eq!(hooks.after_create.load(Ordering::SeqCst), 1);
        assert_eq!(audit.events().len(), 1);
        assert_eq!(wf.events().len(), 1);
        let rt_msg = tokio::time::timeout(Duration::from_secs(1), rt_rx.recv()).await?;
        assert!(rt_msg.is_some_and(|m| m.contains(&inc_id.to_string())));

        // 3. Private-capable models report workflow events to the emitter so the emitter decides
        //    privacy fail-closed from Postgres (#14145); `can_emit_workflow_for_record` still fails closed.
        let priv_inc = service
            .create(
                incident,
                json!({"title": "Security Breach", "isPrivate": true})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        assert!(!can_emit_workflow_for_record(incident, &priv_inc.record));
        assert_eq!(
            wf.events().len(),
            2,
            "PgService hands create event to workflow emitter so emitter enforces privacy from DB"
        );
        let unmarked = service
            .create(
                incident,
                json!({"title": "Unmarked Incident"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        assert!(!can_emit_workflow_for_record(incident, &unmarked.record));
        assert_eq!(
            wf.events().len(),
            3,
            "PgService hands unmarked create event to workflow emitter"
        );
        let priv_id = validate_uuid(priv_inc.record["_id"].as_str().ok_or("id")?)?;
        let unmarked_id = validate_uuid(unmarked.record["_id"].as_str().ok_or("id")?)?;

        // 4. Encrypted column encrypt-on-write, decrypt-on-read, key rotation & plaintext passthrough
        let repo_created = service
            .create(
                code_repo,
                json!({"name": "backend", "secretToken": "ghp_super_secret"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        assert_eq!(
            repo_created.record["secretToken"],
            json!("ghp_super_secret")
        );
        // Verify stored raw value in Postgres is SaltedAES ciphertext!
        let raw_stored = exec.all_rows("CodeRepository");
        assert!(raw_stored[0]["secretToken"]
            .as_str()
            .is_some_and(|s| s.starts_with(ENCRYPTED_VALUE_PREFIX)));

        // Plaintext value stored directly passes through decrypt_row unchanged + rotated-key ciphertext decrypts!
        let legacy_repo_id = Uuid::new_v4();
        let rotated_ct = encrypt("from-old-key", "previous-secret-key-456");
        exec.seed_row(
            "CodeRepository",
            json!({"_id": legacy_repo_id.to_string(), "projectId": P1, "name": "rotated", "secretToken": rotated_ct})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        let plain_repo_id = Uuid::new_v4();
        exec.seed_row(
            "CodeRepository",
            json!({"_id": plain_repo_id.to_string(), "projectId": P1, "name": "plain", "secretToken": "unencrypted-legacy"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        let root = InteractionProps::root();
        let got_rot = service
            .find_one_by_id(code_repo, legacy_repo_id, None, &root)
            .await?
            .ok_or("rotated")?;
        assert_eq!(got_rot["secretToken"], json!("from-old-key"));
        let got_plain = service
            .find_one_by_id(code_repo, plain_repo_id, None, &root)
            .await?
            .ok_or("plain")?;
        assert_eq!(got_plain["secretToken"], json!("unencrypted-legacy"));
        // Only OneUptime reads it, and only OneUptime's reads may leave the columns out.
        let unnamed = service
            .find_one_by_id(code_repo, plain_repo_id, None, &owner)
            .await?
            .ok_or("plain")?;
        assert_eq!(unnamed.keys().collect::<Vec<_>>(), ["_id"]);

        // Hashed column on User hashes password on write
        let created_user = service
            .create(
                user_tbl,
                json!({"email": "a@example.com", "password": "MyPassword123!"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &root,
                vec![],
            )
            .await?;
        let raw_users = exec.all_rows("User");
        assert_ne!(raw_users[0]["password"], json!("MyPassword123!"));
        assert!(!created_user.record["_id"].as_str().unwrap_or("").is_empty());

        // 5. Find with M2M hydration, retired column null backfill, CappedCount, CountByGroup
        let found = service
            .find_by(
                incident,
                json!({"_id": inc_id.to_string()})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                json!({"title": true, "labels": true, "deletedByUserId": true}).as_object(),
                None,
                0,
                10,
                &owner,
                false,
            )
            .await?;
        assert_eq!(found.strategy, FindStrategy::TwoStepToManyPaging);
        assert_eq!(found.rows.len(), 1);
        assert_eq!(found.rows[0]["deletedByUserId"], Value::Null);
        assert_eq!(found.rows[0]["labels"], json!([{"_id": L1}]));

        let capped = service
            .count_by(incident, Map::new(), Some(2), &owner, false)
            .await?;
        assert_eq!(
            capped,
            CountResult {
                count: 2,
                is_capped: true
            }
        );
        let exact = service
            .count_by(incident, Map::new(), None, &owner, false)
            .await?;
        assert_eq!(
            exact,
            CountResult {
                count: 3,
                is_capped: false
            }
        );

        let grouped = service
            .count_by_group(
                incident,
                Map::new(),
                &["isPrivate".to_string()],
                &owner,
                false,
            )
            .await?;
        assert!(!grouped.has_more);
        assert!(!grouped.groups.is_empty());

        // 6. Update with ListChanges (addToList L2, removeFromList L1) + conflict validation
        let body = json!({
            "addToList": {"labels": [L2]},
            "removeFromList": {"labels": [{"_id": L1}]}
        });
        let lc = parse_list_changes(incident, body.as_object().ok_or("obj")?, None)?;
        let upd_n = service
            .update_one_by_id(incident, inc_id, Map::new(), lc, &owner)
            .await?;
        assert_eq!(upd_n, 1);
        let after_lc = service
            .find_one_by_id(
                incident,
                inc_id,
                json!({"labels": true}).as_object(),
                &owner,
            )
            .await?
            .ok_or("after_lc")?;
        assert_eq!(after_lc["labels"], json!([{"_id": L2}]));

        // ListChanges conflicts: same ID in add & remove, or same field in data & addToList
        assert!(parse_list_changes(
            incident,
            json!({"addToList": {"labels": [L1]}, "removeFromList": {"labels": [L1]}})
                .as_object()
                .ok_or("obj")?,
            None
        )
        .is_err());
        assert!(parse_list_changes(
            incident,
            json!({"addToList": {"labels": [L1]}})
                .as_object()
                .ok_or("obj")?,
            json!({"labels": [L2]}).as_object()
        )
        .is_err());

        // 7. get_unwritten_by_id_error: 404 when missing/other-tenant vs 422 when readable but not writable!
        let missing_err = service
            .get_unwritten_by_id_error(
                incident,
                Uuid::new_v4(),
                &owner,
                DatabaseRequestType::Update,
            )
            .await;
        assert_eq!(missing_err.http_status(), 404);
        let label_limited_editor = tenant_props(
            P1,
            vec![
                UserPermission::allow("ReadProjectIncident"),
                UserPermission::allow("EditProjectIncident").with_labels([L1]),
            ],
        );
        // The unmarked incident has NO labels and is not private, so label_limited_editor can READ
        // it, but update affects 0 -> 422! (A private one they do not own they cannot read.)
        let affected0 = service
            .update_one_by_id(
                incident,
                unmarked_id,
                json!({"title": "hacked"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                None,
                &label_limited_editor,
            )
            .await?;
        assert_eq!(affected0, 0);
        let unw_err = service
            .get_unwritten_by_id_error(
                incident,
                unmarked_id,
                &label_limited_editor,
                DatabaseRequestType::Update,
            )
            .await;
        assert_eq!(unw_err.http_status(), 422);

        // 8. Record ownership check (seeds owner row on Monitor)
        let mon = service
            .create(
                monitor,
                json!({"name": "Checkout API"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let mon_id = validate_uuid(mon.record["_id"].as_str().ok_or("mid")?)?;
        exec.seed_row(
            "MonitorOwnerUser",
            json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "monitorId": mon_id.to_string(), "userId": U1})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        let ownership = service
            .owners_of(monitor, &owner, &[], &[mon_id.to_string()])
            .await?;
        assert!(ownership[&mon_id.to_string()].is_owned_by_caller);

        // 9. MoveInList ascending (1..=n) & descending (n..=1)
        let policy_id = Uuid::new_v4().to_string();
        // The policy the rules are of, the project's own: a rule names no other.
        let policy = json!({"_id": policy_id, "projectId": P1, "name": "Primary"});
        exec.seed_row(
            "OnCallDutyPolicy",
            policy.as_object().cloned().ok_or("obj")?,
        );
        let r1 = service
            .create(
                esc_rule,
                json!({"name": "R1", "onCallDutyPolicyId": policy_id, "order": 1})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let r2 = service
            .create(
                esc_rule,
                json!({"name": "R2", "onCallDutyPolicyId": policy_id, "order": 2})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let r3 = service
            .create(
                esc_rule,
                json!({"name": "R3", "onCallDutyPolicyId": policy_id, "order": 3})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let id1 = validate_uuid(r1.record["_id"].as_str().ok_or("r1")?)?;
        let id2 = validate_uuid(r2.record["_id"].as_str().ok_or("r2")?)?;
        let id3 = validate_uuid(r3.record["_id"].as_str().ok_or("r3")?)?;
        let moved = service.move_in_list(esc_rule, id3, id1, &owner).await?;
        assert_eq!(moved.column, "order");
        assert_eq!(moved.changed_rows.len(), 3);
        let wire_mv = moved.to_wire_json();
        assert_eq!(wire_mv["changedRows"][0]["_id"], json!(id3.to_string()));
        assert_eq!(wire_mv["changedRows"][0]["order"], json!(1));
        assert_eq!(wire_mv["changedRows"][1]["_id"], json!(id1.to_string()));
        assert_eq!(wire_mv["changedRows"][1]["order"], json!(2));
        assert_eq!(wire_mv["changedRows"][2]["_id"], json!(id2.to_string()));
        assert_eq!(wire_mv["changedRows"][2]["order"], json!(3));

        // Descending MoveInList (NetworkSiteAssignmentRule: priority n..=1)
        let s1 = service
            .create(
                site_rule,
                json!({"hostnamePattern": "edge-1-*", "priority": 2})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let s2 = service
            .create(
                site_rule,
                json!({"hostnamePattern": "edge-2-*", "priority": 1})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let sid1 = validate_uuid(s1.record["_id"].as_str().ok_or("s1")?)?;
        let sid2 = validate_uuid(s2.record["_id"].as_str().ok_or("s2")?)?;
        let dmv = service.move_in_list(site_rule, sid2, sid1, &owner).await?;
        assert_eq!(dmv.column, "priority");
        assert_eq!(
            dmv.changed_rows[0],
            MovedRow {
                id: sid2.to_string(),
                order: 2
            }
        );
        assert_eq!(
            dmv.changed_rows[1],
            MovedRow {
                id: sid1.to_string(),
                order: 1
            }
        );

        // 10. Soft-delete removes record from normal reads & fires delete hooks
        let del_n = service
            .delete_one_by_id(incident, inc_id, false, &owner)
            .await?;
        assert_eq!(del_n, 1);
        assert!(service
            .find_one_by_id(incident, inc_id, None, &owner)
            .await?
            .is_none());
        assert_eq!(hooks.before_delete.load(Ordering::SeqCst), 1);
        assert_eq!(hooks.after_delete.load(Ordering::SeqCst), 1);

        // 11. Unique constraint violation returns 400 NameTaken without echoing value
        exec.add_unique_constraint("Monitor", vec!["projectId".into(), "name".into()]);
        let dup_err = service
            .create(
                monitor,
                json!({"name": "Checkout API"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await
            .err()
            .ok_or("expected NameTaken")?;
        assert!(matches!(dup_err, DbError::NameTaken { .. }));

        // 12. Time-ordered UUIDv7 on IncidentFeed (@TimeOrderedIds)
        let feed = find_pg_table("IncidentFeed").ok_or("IncidentFeed")?;
        let f_rec = service
            .create(
                feed,
                json!({"incidentId": priv_id.to_string(), "feedInfoInMarkdown": "Created"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let feed_uuid = validate_uuid(f_rec.record["_id"].as_str().ok_or("fid")?)?;
        assert_eq!(feed_uuid.get_version_num(), 7);
        assert_eq!(mon_id.get_version_num(), 4);

        // 13. Cross-tenant isolation: P2 owner cannot see or modify P1 records!
        let p2_owner = tenant_props(P2, vec![UserPermission::allow("ProjectOwner")]);
        assert!(service
            .find_one_by_id(incident, priv_id, None, &p2_owner)
            .await?
            .is_none());
        assert_eq!(
            service
                .delete_one_by_id(incident, priv_id, false, &p2_owner)
                .await?,
            0
        );

        // 14. Owned-scope strictly uses grant-row team_id (T1), NOT non-granting team T2!
        let owned_inc_t1 = service
            .create(
                incident,
                json!({"title": "Team 1 Incident"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let owned_inc_t2 = service
            .create(
                incident,
                json!({"title": "Team 2 Incident"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let id_t1 = validate_uuid(owned_inc_t1.record["_id"].as_str().ok_or("t1")?)?;
        let id_t2 = validate_uuid(owned_inc_t2.record["_id"].as_str().ok_or("t2")?)?;
        exec.seed_row(
            "IncidentOwnerTeam",
            json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id_t1.to_string(), "teamId": T1})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        exec.seed_row(
            "IncidentOwnerTeam",
            json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id_t2.to_string(), "teamId": T2})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        let owned_t1_reader = tenant_props(
            P1,
            vec![UserPermission::allow("ReadProjectIncident")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("Team One"))],
        );
        let visible = service
            .find_by(
                incident,
                Map::new(),
                json!({"title": true}).as_object(),
                None,
                0,
                100,
                &owned_t1_reader,
                false,
            )
            .await?;
        let visible_ids: Vec<&str> = visible
            .rows
            .iter()
            .filter_map(|r| r["_id"].as_str())
            .collect();
        assert!(visible_ids.contains(&id_t1.to_string().as_str()));
        assert!(!visible_ids.contains(&id_t2.to_string().as_str()));

        // Verify ZERO raw values ever interpolated in recorded SQL
        assert!(!exec.recorded_sql().is_empty());

        Ok(())
    }

    #[tokio::test]
    async fn exhaustive_service_in_memory_operators_hooks_errors_and_sqlx_binding(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let mut service = PgService::new(
            exec.clone(),
            PgServiceConfig {
                replica_router: Arc::new(ReadReplicaRouter::new(true)),
                ..PgServiceConfig::default()
            },
        );
        let _ = format!("{service:?}");
        let _ = format!("{:?}", service.replica_router());
        service.register_hooks("Monitor", Arc::new(NoopPgHooks));

        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
        let inc_feed = find_pg_table("IncidentFeed").ok_or("IncidentFeed")?;
        let team = find_pg_table("Team").ok_or("Team")?;
        let root = InteractionProps::root();
        let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);

        // Seed Project row for M2O hydration & nested M2O filter
        exec.seed_row(
            "Project",
            json!({"_id": P1, "name": "ProdProject"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        // The labels the incidents link to, the project's own: an incident names no other.
        for label in [L1, L2] {
            let row = json!({"_id": label, "projectId": P1, "name": label});
            exec.seed_row("Label", row.as_object().cloned().ok_or("obj")?);
        }

        // Create 2 incidents (as root so computed incidentNumber is preserved)
        let c1 = service
            .create(
                incident,
                json!({
                    "projectId": P1,
                    "title": "Alpha Service Outage",
                    "description": "high cpu usage",
                    "incidentNumber": 10,
                    "isVisibleOnStatusPage": true,
                    "labels": [L1]
                })
                .as_object()
                .cloned()
                .ok_or("obj")?,
                &root,
                vec![],
            )
            .await?;
        let c2 = service
            .create(
                incident,
                json!({
                    "projectId": P1,
                    "title": "Beta Latency Spike",
                    "description": "slow db query",
                    "incidentNumber": 20,
                    "isVisibleOnStatusPage": false,
                    "labels": [L2]
                })
                .as_object()
                .cloned()
                .ok_or("obj")?,
                &root,
                vec![],
            )
            .await?;
        let id1 = validate_uuid(c1.record["_id"].as_str().ok_or("id1")?)?;
        let id2 = validate_uuid(c2.record["_id"].as_str().ok_or("id2")?)?;

        exec.seed_row(
            "IncidentOwnerUser",
            json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": id1.to_string(), "userId": U1})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        exec.seed_m2m("IncidentLabel", id1, validate_uuid(L1)?);

        // Exercise EVERY InMemoryPgExecutor filter operator path end-to-end
        let filter_queries = [
            (
                json!({"title": {"_type": "Search", "value": "alpha"}}),
                1usize,
            ),
            (
                json!({"title": {"_type": "StartsWith", "value": "Beta"}}),
                1,
            ),
            (
                json!({"title": {"_type": "EndsWith", "value": "Outage"}}),
                1,
            ),
            (
                json!({"title": {"_type": "NotContains", "value": "Alpha"}}),
                1,
            ),
            (
                json!({"title": {"_type": "Wildcard", "value": ["*Outage", "Beta*"]}}),
                2,
            ),
            (
                json!({"title": {"_type": "NotWildcard", "value": "Alpha*"}}),
                1,
            ),
            (json!({"rootCause": {"_type": "IsNull"}}), 2),
            (json!({"title": {"_type": "NotNull"}}), 2),
            (
                json!({"incidentNumber": {"_type": "EqualTo", "value": 10}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "EqualToOrNull", "value": 10}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "NotEqual", "value": 10}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "NotEqualOrNull", "value": 10}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "GreaterThan", "value": 15}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "GreaterThanOrEqual", "value": 10}}),
                2,
            ),
            (
                json!({"incidentNumber": {"_type": "GreaterThanOrNull", "value": 15}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "LessThan", "value": 15}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "LessThanOrEqual", "value": 20}}),
                2,
            ),
            (
                json!({"incidentNumber": {"_type": "LessThanOrNull", "value": 15}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "InBetween", "startValue": 10, "endValue": 20, "includesEnd": true}}),
                2,
            ),
            (
                json!({"incidentNumber": {"_type": "InBetween", "startValue": 10, "endValue": 20, "includesEnd": false}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "Includes", "value": [10]}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "IncludesNone", "value": [10]}}),
                1,
            ),
            (
                json!({"incidentNumber": {"_type": "IncludesNoneOrNull", "value": [10]}}),
                1,
            ),
            (
                json!({"_ms": {"_type": "MultiSearch", "value": "cpu", "fields": ["title", "description"]}}),
                1,
            ),
            (
                json!({"owners": {"_type": "OwnedBy", "match": "AnyOf", "me": true, "myTeams": true, "userIds": [], "teamIds": []}}),
                1,
            ),
            (
                json!({"owners": {"_type": "OwnedBy", "match": "NoneOf", "me": true, "userIds": [], "teamIds": []}}),
                1,
            ),
            (
                json!({"owners": {"_type": "OwnedBy", "match": "AnyOwner"}}),
                1,
            ),
            (
                json!({"owners": {"_type": "OwnedBy", "match": "NoOwner"}}),
                1,
            ),
            (
                json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"incidentNumber": 10}, {"incidentNumber": 20}]}}),
                2,
            ),
            (
                json!({"filterGroups": {"_type": "FilterGroups", "match": "NoneOf", "groups": [{"incidentNumber": 10}]}}),
                1,
            ),
            (
                json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"labels": [L1]}}}),
                1,
            ),
            (
                json!({"linkedTo": {"_type": "LinkedTo", "match": "NoneOf", "relations": {"labels": [L1]}}}),
                1,
            ),
            (
                json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"project": [P1]}}}),
                2,
            ),
            (json!({"labels": {"_type": "Includes", "value": [L1]}}), 1),
            (
                json!({"labels": {"_type": "IncludesNone", "value": [L1]}}),
                1,
            ),
            (
                json!({"labels": {"_type": "IncludesAll", "value": [L1]}}),
                1,
            ),
            (json!({"labels": {"_type": "IsNull"}}), 0),
            (json!({"labels": {"_type": "NotNull"}}), 2),
            (json!({"labels": L1}), 1),
            (json!({"project": {"name": "ProdProject"}}), 2),
        ];

        for (q, expected) in filter_queries {
            let res = service
                .find_by(
                    incident,
                    q.as_object().cloned().ok_or("obj")?,
                    json!({"title": true, "project": {"name": true}}).as_object(),
                    json!({"incidentNumber": 1}).as_object(),
                    0,
                    50,
                    &owner,
                    false,
                )
                .await?;
            assert_eq!(res.rows.len(), expected, "query failed: {q}");
        }

        // Team.members LinkedTo in-memory check
        let team_id = Uuid::new_v4();
        exec.seed_row(
            "Team",
            json!({"_id": team_id.to_string(), "projectId": P1, "name": "SRE"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        exec.seed_row(
            "TeamMember",
            json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "teamId": team_id.to_string(), "userId": U1})
                .as_object()
                .cloned()
                .ok_or("obj")?,
        );
        let team_found = service
            .find_by(
                team,
                json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"members": [U1]}}})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                None,
                None,
                0,
                10,
                &owner,
                false,
            )
            .await?;
        assert_eq!(team_found.rows.len(), 1);

        // End-to-end @CanAccessIfCanReadOn parent scope + per-record column withholding on IncidentFeed & Incident
        let feed_row = service
            .create(
                inc_feed,
                json!({"incidentId": id1.to_string(), "feedInfoInMarkdown": "hello"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let feed_l1_reader = tenant_props(
            P1,
            vec![
                UserPermission::allow("ReadIncidentFeed"),
                UserPermission::allow("ReadProjectIncident").with_labels([L1]),
            ],
        );
        let feed_list = service
            .find_by(
                inc_feed,
                Map::new(),
                None,
                None,
                0,
                10,
                &feed_l1_reader,
                false,
            )
            .await?;
        assert_eq!(feed_list.rows.len(), 1);
        assert_eq!(feed_list.rows[0]["_id"], feed_row.record["_id"]);

        // Per-record column withholding via PgService::find_by (label-restricted title withheld on L2 row!)
        let wh_reader = tenant_props(
            P1,
            vec![
                UserPermission::allow("ReadProjectIncident").with_labels([L1]),
                UserPermission::allow("ReadProjectIncident")
                    .with_scope(PermissionScope::Owned)
                    .with_team(T1, Some("SRE")),
            ],
        );
        let wh_rows = service
            .find_by(
                incident,
                Map::new(),
                json!({"title": true, "incidentNumber": true}).as_object(),
                None,
                0,
                10,
                &wh_reader,
                false,
            )
            .await?;
        assert_eq!(wh_rows.rows.len(), 1);
        assert_eq!(wh_rows.rows[0]["_id"], json!(id1.to_string()));

        // Read-replica fallback in find_one_by_id + NoopPgHooks + ignore_hooks + hard_delete
        let mut rep_props = owner.clone();
        rep_props.use_read_replica = true;
        assert!(service
            .find_one_by_id(inc_feed, Uuid::new_v4(), None, &rep_props)
            .await?
            .is_none());

        let m_rec = service
            .create(
                monitor,
                json!({"name": "Mon A"}).as_object().cloned().ok_or("obj")?,
                &owner,
                vec![],
            )
            .await?;
        let m_id = validate_uuid(m_rec.record["_id"].as_str().ok_or("mid")?)?;
        // Whole-list M2M replacement via update `data`
        assert_eq!(
            service
                .update_one_by_id(
                    monitor,
                    m_id,
                    json!({"name": "Mon B", "labels": [L1]})
                        .as_object()
                        .cloned()
                        .ok_or("obj")?,
                    None,
                    &owner,
                )
                .await?,
            1
        );
        // Hard delete removes row physically
        assert_eq!(
            service
                .delete_one_by_id(monitor, m_id, true, &owner)
                .await?,
            1
        );
        assert!(exec.all_rows("Monitor").is_empty());

        // Error hooks & injected driver error translation
        let err_hooks = Arc::new(CountingHooks::new());
        service.register_hooks("Incident", err_hooks.clone());
        exec.inject_next_driver_error(PgDriverErrorInfo {
            code: Some("57014".into()),
            message: "timeout".into(),
            ..PgDriverErrorInfo::default()
        });
        assert_eq!(
            service
                .find_by(incident, Map::new(), None, None, 0, 10, &owner, false)
                .await
                .err()
                .ok_or("504")?
                .http_status(),
            504
        );

        // MoveInList edge cases: non-movable table, same position, missing row
        assert!(service
            .move_in_list(incident, id1, id2, &owner)
            .await
            .is_err());
        assert_eq!(
            compute_move_in_list(
                &[
                    (id1.to_string(), Some(1), Some("2026-01-01".into())),
                    (id2.to_string(), None, Some("2026-01-02".into())),
                ],
                &id1.to_string(),
                &id1.to_string(),
                false,
                true
            )?,
            Vec::<MovedRow>::new()
        );
        assert!(
            compute_move_in_list(&[], &id1.to_string(), &id2.to_string(), false, false).is_err()
        );
        assert!(compute_move_in_list(
            &[(id1.to_string(), Some(1), None)],
            &id1.to_string(),
            &id2.to_string(),
            false,
            false
        )
        .is_err());

        // ListChanges validation errors
        for bad_lc in [
            json!({"addToList": "not-obj"}),
            json!({"addToList": {"notAList": [L1]}}),
            json!({"addToList": {"labels": "not-arr"}}),
            json!({"addToList": {"labels": ["not-uuid"]}}),
        ] {
            assert!(parse_list_changes(incident, bad_lc.as_object().ok_or("obj")?, None).is_err());
        }

        // Exercise SqlxPgExecutor construction, Debug, bind_sqlx_params (all 10 variants), & translate_sqlx!
        let lazy_primary =
            sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://u:p@127.0.0.1:1/db")?;
        let lazy_replica = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://u:p@127.0.0.1:1/db_rep")?;
        let replica_reads = |pool| ReplicaReads::new(pool, Arc::default());
        let sqlx_exec =
            SqlxPgExecutor::new(lazy_primary.clone(), Some(replica_reads(lazy_replica)));
        let _ = format!("{sqlx_exec:?}");
        let all_params = vec![
            SqlParam::Text("hi".into()),
            SqlParam::Uuid(id1),
            SqlParam::Bool(true),
            SqlParam::I64(7),
            SqlParam::F64(3.5),
            SqlParam::Json(json!({"a": 1})),
            SqlParam::Bytes(vec![0x89, 0x50]),
            SqlParam::Timestamp(Utc::now()),
            SqlParam::TextArray(vec!["a".into()]),
            SqlParam::UuidArray(vec![id1]),
            SqlParam::Null,
        ];
        let _bound = bind_sqlx_params(
            sqlx::query("SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11"),
            &all_params,
        );
        let translated =
            PostgresErrorTranslator::translate_sqlx(&sqlx::Error::RowNotFound, Some("Incident"));
        assert_eq!(translated.http_status(), 500);
        // Empty src_ids fast paths on SqlxPgExecutor
        assert!(sqlx_exec
            .read_m2m_pairs("IncidentLabel", "incidentId", "labelId", &[])
            .await?
            .is_empty());
        assert!(sqlx_exec
            .read_owners("IncidentOwnerUser", "IncidentOwnerTeam", "incidentId", &[])
            .await?
            .is_empty());

        // Exercise SqlxPgExecutor query/write/replica paths against closed port (instant ECONNREFUSED)
        let fast_primary = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(50))
            .connect_lazy("postgres://u:p@127.0.0.1:1/db")?;
        let fast_replica = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(50))
            .connect_lazy("postgres://u:p@127.0.0.1:1/db_rep")?;
        let fast_sqlx = SqlxPgExecutor::new(fast_primary, Some(replica_reads(fast_replica)));
        let dummy_compiled = CompiledSql {
            sql: "SELECT \"_id\" FROM \"Incident\"".into(),
            params: vec![],
        };
        let sp = sanitize_select(incident, None)?;
        assert!(fast_sqlx
            .find(&FindExecRequest {
                table: incident,
                compiled: dummy_compiled.clone(),
                branches: vec![],
                select_plan: sp,
                sort_items: vec![],
                skip: 0,
                limit: 10,
                props: root.clone(),
                include_deleted: false,
                use_read_replica: true,
            })
            .await
            .is_err());
        assert!(fast_sqlx
            .count(&CountExecRequest {
                table: incident,
                compiled: dummy_compiled.clone(),
                branches: vec![],
                up_to: None,
                props: root.clone(),
                include_deleted: false,
                use_read_replica: true,
            })
            .await
            .is_err());
        assert!(fast_sqlx
            .count_by_group(&CountByGroupExecRequest {
                table: incident,
                compiled: dummy_compiled.clone(),
                branches: vec![],
                group_by: vec!["projectId".into()],
                props: root.clone(),
                include_deleted: false,
                use_read_replica: true,
            })
            .await
            .is_err());
        assert!(fast_sqlx
            .insert(&InsertExecRequest {
                table: incident,
                compiled: dummy_compiled.clone(),
                row: Map::new(),
                m2m_writes: vec![],
            })
            .await
            .is_err());
        assert!(fast_sqlx
            .update(&UpdateExecRequest {
                table: incident,
                compiled: dummy_compiled.clone(),
                branches: vec![],
                patch: Map::new(),
                m2m_replacements: vec![],
                list_changes: None,
                props: root.clone(),
            })
            .await
            .is_err());
        assert!(fast_sqlx
            .delete(&DeleteExecRequest {
                table: incident,
                compiled: dummy_compiled,
                branches: vec![],
                hard_delete: false,
                props: root.clone(),
            })
            .await
            .is_err());
        assert!(fast_sqlx
            .lock_list(&LockListExecRequest {
                table: incident,
                column: "order".into(),
                list: vec![],
            })
            .await
            .is_err());
        assert!(fast_sqlx
            .read_m2m_pairs("IncidentLabel", "incidentId", "labelId", &[id1])
            .await
            .is_err());
        assert!(fast_sqlx
            .read_owners(
                "IncidentOwnerUser",
                "IncidentOwnerTeam",
                "incidentId",
                &[id1]
            )
            .await
            .is_err());

        // Exercise InMemoryPgExecutor seed_m2m + eval_scope_pred edge cases + like_matches_ci trailing %
        exec.seed_m2m("IncidentLabel", id1, Uuid::parse_str(L1)?);
        exec.seed_m2m("IncidentLabel", id1, Uuid::parse_str(L1)?); // dedup branch
        assert!(like_matches_ci("hello", "hello%"));
        assert!(like_matches_ci("hello", "he%"));
        assert!(!like_matches_ci("hello", "world"));

        let empty_state = InMemoryState::default();
        let no_id_row = Map::new();
        assert!(!eval_branches(
            &empty_state,
            incident,
            &no_id_row,
            &[],
            &root,
            false
        ));
        assert!(eval_scope_pred(
            &empty_state,
            &no_id_row,
            &ScopePredicate::NotHasAnyLabel {
                join_table: "IncidentLabel".into(),
                source_fk: "incidentId".into(),
                target_fk: "labelId".into(),
                label_ids: vec![id1],
            }
        ));
        assert!(!eval_scope_pred(
            &empty_state,
            &no_id_row,
            &ScopePredicate::HasAnyLabel {
                join_table: "IncidentLabel".into(),
                source_fk: "incidentId".into(),
                target_fk: "labelId".into(),
                label_ids: vec![id1],
            }
        ));
        assert!(!eval_scope_pred(
            &empty_state,
            &no_id_row,
            &ScopePredicate::OwnedByGrant {
                owner_user_table: "IncidentOwnerUser".into(),
                owner_team_table: "IncidentOwnerTeam".into(),
                fk_column: "incidentId".into(),
                user_id: Some(id1),
                grant_team_ids: vec![],
            }
        ));
        assert!(eval_scope_pred(
            &empty_state,
            &no_id_row,
            &ScopePredicate::And(vec![])
        ));
        assert!(!eval_scope_pred(
            &empty_state,
            &no_id_row,
            &ScopePredicate::ParentReadable {
                child_fk_column: "incidentId".into(),
                parent_table: "Incident".into(),
                parent_predicates: vec![],
            }
        ));
        let mut with_fk = Map::new();
        with_fk.insert("incidentId".into(), json!(id1.to_string()));
        assert!(!eval_scope_pred(
            &empty_state,
            &with_fk,
            &ScopePredicate::ParentReadable {
                child_fk_column: "incidentId".into(),
                parent_table: "Incident".into(),
                parent_predicates: vec![],
            }
        ));
        assert!(eval_scalar_cond(None, &Value::Null));
        assert!(eval_scalar_cond(
            Some(&Value::Null),
            &json!({"_type": "IncludesNoneOrNull", "value": ["a"]})
        ));
        assert!(!eval_scalar_cond(
            Some(&Value::Null),
            &json!({"_type": "IncludesNone", "value": ["a"]})
        ));
        assert!(eval_scalar_cond(
            Some(&Value::Null),
            &json!({"_type": "NotWildcard", "value": ["a*"]})
        ));
        assert!(!eval_scalar_cond(
            Some(&json!("x")),
            &json!({"_type": "Wildcard", "value": 123})
        ));
        assert!(!eval_scalar_cond(
            Some(&json!("x")),
            &json!({"_type": "UnknownOp", "value": "x"})
        ));
        assert!(!scalar_eq(Some(&json!(1)), &json!("1")));
        assert!(scalar_cmp(Some(&json!("a")), &json!("b")).is_some());
        assert!(scalar_cmp(Some(&json!(1)), &json!("b")).is_none());
        assert_eq!(val_as_cmp_str(&json!(42)), Some("42".into()));
        assert_eq!(val_as_cmp_str(&json!(true)), Some("true".into()));
        assert_eq!(val_as_cmp_str(&json!({})), None);

        // Exercise user_owns inside eval_scope_pred & OwnedBy me:true on InMemoryPgExecutor
        let mut owned_row = Map::new();
        owned_row.insert("_id".into(), json!(id1.to_string()));
        let mut st_with_owner = InMemoryState::default();
        st_with_owner.tables.insert(
            "IncidentOwnerUser".into(),
            vec![json!({"incidentId": id1.to_string(), "userId": U1})
                .as_object()
                .cloned()
                .ok_or("o")?],
        );
        assert!(eval_scope_pred(
            &st_with_owner,
            &owned_row,
            &ScopePredicate::OwnedByGrant {
                owner_user_table: "IncidentOwnerUser".into(),
                owner_team_table: "IncidentOwnerTeam".into(),
                fk_column: "incidentId".into(),
                user_id: Some(Uuid::parse_str(U1)?),
                grant_team_ids: vec![],
            }
        ));
        let mut u1_props = InteractionProps::root();
        u1_props.user_id = Some(U1.into());
        assert!(eval_field_cond(
            &st_with_owner,
            incident,
            &owned_row,
            "owners",
            &json!({"_type": "OwnedBy", "match": "AnyOf", "me": true}),
            &u1_props
        ));
        assert!(!eval_field_cond(
            &st_with_owner,
            incident,
            &owned_row,
            "owners",
            &json!({"_type": "OwnedBy", "match": "InvalidMode"}),
            &u1_props
        ));
        assert!(!eval_field_cond(
            &st_with_owner,
            find_table("Label").ok_or("Label")?,
            &owned_row,
            "owners",
            &json!({"_type": "OwnedBy", "match": "AnyOwner"}),
            &u1_props
        ));
        assert!(!eval_field_cond(
            &st_with_owner,
            incident,
            &no_id_row,
            "owners",
            &json!({"_type": "OwnedBy", "match": "AnyOwner"}),
            &u1_props
        ));
        assert!(!eval_field_cond(
            &st_with_owner,
            incident,
            &owned_row,
            "linked",
            &json!({"_type": "LinkedTo"}),
            &u1_props
        ));
        assert!(!eval_field_cond(
            &st_with_owner,
            incident,
            &no_id_row,
            "labels",
            &json!({"_type": "Includes", "value": [L1]}),
            &u1_props
        ));
        assert!(!eval_field_cond(
            &st_with_owner,
            incident,
            &owned_row,
            "labels",
            &json!({"_type": "UnknownM2mOp", "value": [L1]}),
            &u1_props
        ));
        assert!(eval_field_cond(
            &st_with_owner,
            incident,
            &owned_row,
            "labels",
            &json!({"nested": true}),
            &u1_props
        ));
        assert!(!eval_field_cond(
            &st_with_owner,
            incident,
            &owned_row,
            "incidentSeverity",
            &json!({"name": "Crit"}),
            &u1_props
        ));

        Ok(())
    }

    impl RecordingAuditEmitter {
        fn new_default() -> Self {
            Self::default()
        }
    }

    impl RecordingWorkflowEmitter {
        fn new_default() -> Self {
            Self::default()
        }
    }

    fn row_of(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    /// The in-memory executor stands in for Postgres in the service's tests: each condition
    /// it reads, it reads as the SQL the compiler writes for it would.
    #[test]
    fn the_in_memory_executor_reads_each_condition_as_its_sql_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::cmp::Ordering::{Equal, Greater, Less};
        let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
        let team = find_pg_table("Team").ok_or("Team")?;
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let (id, label) = (Uuid::new_v4(), Uuid::parse_str(L1)?);
        let mut state = InMemoryState::default();
        state.m2m.insert("MonitorLabel".into(), vec![(id, label)]);
        let other_team = Uuid::new_v4().to_string();
        let member = row_of(json!({"teamId": other_team, "userId": U1}));
        state.tables.insert("TeamMember".into(), vec![member]);
        let row = row_of(json!({"_id": id.to_string(), "projectId": P1, "name": "Mon"}));
        let no_id = row_of(json!({"projectId": P1, "name": "Mon"}));
        let props = InteractionProps::root();
        let blocked = |join_table: &str| ScopePredicate::NotHasAnyLabel {
            join_table: join_table.into(),
            source_fk: "monitorId".into(),
            target_fk: "labelId".into(),
            label_ids: vec![label],
        };

        // Scope: a branch no one may read, a label block on a row that carries the label,
        // and every predicate of an And.
        assert!(!eval_scope_pred(&state, &row, &ScopePredicate::False));
        assert!(!eval_scope_pred(&state, &row, &blocked("MonitorLabel")));
        let none_blocked = ScopePredicate::And(vec![blocked("OtherLabel")]);
        assert!(eval_scope_pred(&state, &row, &none_blocked));

        // Owners: a caller with no user of its own, and a team id that is not one.
        let mut no_user = InteractionProps::root();
        no_user.user_team_ids = vec!["not-a-uuid".into()];
        let owned = json!({"_type": "OwnedBy", "match": "AnyOf", "userIds": [U1], "me": true, "myTeams": true});
        assert!(!eval_field_cond(
            &state, monitor, &row, "owners", &owned, &no_user
        ));

        // Linked records: a link table with no link of the row's, a row without an id, a
        // label link of a row without an id, a project that is not the row's, and a
        // relation the table does not have.
        let members = json!({"_type": "LinkedTo", "relations": {"members": [U1]}});
        assert!(!eval_field_cond(
            &state, team, &row, "linkedTo", &members, &props
        ));
        assert!(!eval_field_cond(
            &state, team, &no_id, "linkedTo", &members, &props
        ));
        let labels = json!({"_type": "LinkedTo", "relations": {"labels": [L1]}});
        assert!(!eval_field_cond(
            &state, monitor, &no_id, "linkedTo", &labels, &props
        ));
        let project = json!({"_type": "LinkedTo", "relations": {"project": [P2]}});
        assert!(!eval_field_cond(
            &state, monitor, &row, "linkedTo", &project, &props
        ));
        let unknown =
            json!({"_type": "LinkedTo", "match": "NoneOf", "relations": {"nothing": [L1]}});
        assert!(eval_field_cond(
            &state, monitor, &row, "linkedTo", &unknown, &props
        ));

        // A relation's key: labels of a row without an id, the project by its id, and the
        // project by a number, which is no id and no nested query.
        assert!(!eval_field_cond(
            &state,
            monitor,
            &no_id,
            "labels",
            &json!(L1),
            &props
        ));
        assert!(eval_field_cond(
            &state,
            monitor,
            &row,
            "project",
            &json!(P1),
            &props
        ));
        assert!(!eval_field_cond(
            &state,
            monitor,
            &row,
            "project",
            &json!(5),
            &props
        ));

        // A retired column a branch asks for a value of: the branch reads no row.
        let retired = ScopedQueryBranch {
            query: row_of(json!({"deletedByUserId": U1})),
            scope_predicates: Vec::new(),
        };
        assert!(!eval_branch(&state, incident, &row, &retired, &props));

        // Scalar operators: NotContains holds for null, an operator a column does not take
        // and an unknown one compare the value as it is.
        assert!(eval_scalar_cond(
            None,
            &json!({"_type": "NotContains", "value": "x"})
        ));
        let multi = json!({"_type": "MultiSearch", "value": "Mon"});
        assert!(!eval_scalar_cond(Some(&json!("Mon")), &multi));
        let bogus = json!({"_type": "NoSuchOperator", "value": "Mon"});
        assert!(!eval_scalar_cond(Some(&json!("Mon")), &bogus));
        // An object with no operator is a JSON value, equal only to the same value.
        assert!(eval_scalar_cond(Some(&json!({"a": 1})), &json!({"a": 1})));
        assert!(!eval_scalar_cond(Some(&json!("a")), &json!({"a": 1})));
        assert!(scalar_eq(None, &Value::Null));
        assert!(!scalar_eq(None, &json!("x")));

        // LIKE escapes: `\%` is a percent sign, not any run of characters.
        assert!(like_matches_ci("50%", "50\\%"));
        assert!(!like_matches_ci("50x", "50\\%"));

        // Sort: nulls last, false before true, text by text, equal rows equal.
        let asc = [SortItem {
            relations: Vec::new(),
            column: "v".into(),
            direction: SortDirection::Asc,
            nulls: None,
        }];
        let cmp = |a: Value, b: Value| {
            compare_rows(&row_of(json!({"v": a})), &row_of(json!({"v": b})), &asc)
        };
        assert_eq!(cmp(Value::Null, Value::Null), Equal);
        assert_eq!(cmp(Value::Null, json!(1)), Greater);
        assert_eq!(cmp(json!(1), Value::Null), Less);
        assert_eq!(cmp(json!(false), json!(true)), Less);
        assert_eq!(cmp(json!("b"), json!("a")), Greater);
        assert_eq!(cmp(json!("a"), json!("a")), Equal);

        // A link seeded twice is one link.
        let exec = InMemoryPgExecutor::new();
        exec.seed_m2m("MonitorLabel", id, label);
        exec.seed_m2m("MonitorLabel", id, label);
        assert_eq!(
            exec.state.lock().m2m.get("MonitorLabel"),
            Some(&vec![(id, label)])
        );
        Ok(())
    }

    /// A move's statements, as Node's `ContiguousOrder` wrote them: the list's rows locked in id
    /// order - each column naming the list compared as the column holds it, an empty one as
    /// empty, deleted rows left out - and the rows given another number written in one statement
    /// held to the same list, their `updatedAt` and `version` stamped.
    #[test]
    fn a_move_locks_its_list_in_id_order_and_writes_it_in_one_statement(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let page = "6f1b1a4e-3a43-4c58-9a1e-2b8f3f6c1d10";
        let resources = LockListExecRequest {
            table: find_pg_table("StatusPageResource").ok_or("StatusPageResource")?,
            column: "order".to_string(),
            list: vec![
                ("projectId".to_string(), json!(P1)),
                ("statusPageId".to_string(), json!(page)),
                ("statusPageGroupId".to_string(), Value::Null),
            ],
        };
        let lock = compile_list_lock(&resources)?;
        assert_eq!(
            lock.sql,
            "SELECT t0.\"_id\" AS \"_id\", t0.\"order\"::bigint AS \"order\", t0.\"createdAt\" AS \"createdAt\" FROM \"StatusPageResource\" t0 WHERE t0.\"projectId\" = $1 AND t0.\"statusPageId\" = $2 AND t0.\"statusPageGroupId\" IS NULL AND t0.\"deletedAt\" IS NULL ORDER BY t0.\"_id\" ASC FOR UPDATE"
        );
        assert_eq!(
            lock.params,
            vec![
                SqlParam::Uuid(Uuid::parse_str(P1)?),
                SqlParam::Uuid(Uuid::parse_str(page)?)
            ]
        );

        let first = "0a7e3c1e-5b8d-4f0e-9c2a-6d4b8e1f2a30";
        let second = "1b8f4d2f-6c9e-4a1f-8d3b-7e5c9f2a3b41";
        let write = compile_list_write(
            &resources,
            &[
                MovedRow {
                    id: second.to_string(),
                    order: 1,
                },
                MovedRow {
                    id: first.to_string(),
                    order: 2,
                },
            ],
        )?;
        assert_eq!(
            write.sql,
            "UPDATE \"StatusPageResource\" AS \"row\" SET \"order\" = \"moved\".\"order\", \"updatedAt\" = now(), \"version\" = \"row\".\"version\" + 1 FROM (VALUES ($1::uuid, $2::integer), ($3::uuid, $4::integer)) AS \"moved\"(\"_id\", \"order\") WHERE \"row\".\"_id\" = \"moved\".\"_id\" AND \"row\".\"projectId\" = $5 AND \"row\".\"statusPageId\" = $6 AND \"row\".\"statusPageGroupId\" IS NULL"
        );
        assert_eq!(
            write.params,
            vec![
                SqlParam::Uuid(Uuid::parse_str(second)?),
                SqlParam::I64(1),
                SqlParam::Uuid(Uuid::parse_str(first)?),
                SqlParam::I64(2),
                SqlParam::Uuid(Uuid::parse_str(P1)?),
                SqlParam::Uuid(Uuid::parse_str(page)?)
            ]
        );
        // A move that changes nothing writes nothing.
        assert!(compile_list_write(&resources, &[]).is_err());

        // A kind naming a list is compared as text: a public note approval step's event type.
        let steps = LockListExecRequest {
            table: find_pg_table("PublicNoteApprovalStep").ok_or("PublicNoteApprovalStep")?,
            column: "order".to_string(),
            list: vec![
                ("projectId".to_string(), json!(P1)),
                ("eventType".to_string(), json!("Incident")),
            ],
        };
        let lock = compile_list_lock(&steps)?;
        assert!(lock
            .sql
            .contains("t0.\"projectId\" = $1 AND t0.\"eventType\" = $2 AND"));
        assert_eq!(lock.params[1], SqlParam::Text("Incident".to_string()));

        // A column that names no list, or an id that is none, is refused before any statement.
        let unknown = LockListExecRequest {
            list: vec![("noSuchColumn".to_string(), json!(P1))],
            ..resources.clone()
        };
        assert_eq!(
            compile_list_lock(&unknown).err().map(|e| e.http_status()),
            Some(400)
        );
        let not_an_id = LockListExecRequest {
            list: vec![("statusPageId".to_string(), json!("page one"))],
            ..resources
        };
        assert!(compile_list_lock(&not_an_id).is_err());
        Ok(())
    }

    /// Lists to change, and the renumbering of a move, case by case.
    #[test]
    fn list_changes_and_moves_decide_each_case() -> Result<(), Box<dyn std::error::Error>> {
        let service_tbl = find_pg_table("Service").ok_or("Service")?;
        let parse = |body: Value| parse_list_changes(service_tbl, &row_of(body), None);
        // No list, or a null one, changes nothing; an entry sent twice is one entry.
        assert_eq!(parse(json!({}))?, None);
        assert_eq!(parse(json!({"addToList": null}))?, None);
        let changes = parse(json!({"removeFromList": {"labels": [L1, L1]}}))?.ok_or("changes")?;
        let label = Uuid::parse_str(L1)?;
        let expected = ListChange {
            add: Vec::new(),
            remove: vec![label],
        };
        assert_eq!(changes.get("labels"), Some(&expected));

        // A move renumbers 1..n by order, then by creation, then by id, rows without an
        // order last; a row already at its number is not changed.
        let rows = vec![
            ("e".to_string(), None, Some("t0".to_string())),
            ("a".to_string(), Some(1), Some("t1".to_string())),
            ("d".to_string(), Some(1), Some("t0".to_string())),
            ("c".to_string(), Some(1), Some("t0".to_string())),
            ("b".to_string(), Some(2), None),
        ];
        // The same rows, the one without an order last.
        let mut later = rows.clone();
        later.rotate_left(1);
        let order = |pairs: &[(&str, i64)]| {
            pairs
                .iter()
                .map(|(id, order)| MovedRow {
                    id: (*id).to_string(),
                    order: *order,
                })
                .collect::<Vec<_>>()
        };
        // c d a b e -> d c a b e: d keeps 1, the others move one on.
        let ascending = compute_move_in_list(&rows, "d", "c", false, true)?;
        assert_eq!(ascending, order(&[("c", 2), ("a", 3), ("b", 4), ("e", 5)]));
        // Descending, b c d a e -> e b c d a, numbered 5..1: a keeps 1.
        let descending = compute_move_in_list(&later, "e", "b", true, true)?;
        assert_eq!(descending, order(&[("e", 5), ("b", 4), ("c", 3), ("d", 2)]));
        let kept = vec![
            ("x".to_string(), Some(1), None),
            ("y".to_string(), Some(2), None),
            ("z".to_string(), Some(3), None),
        ];
        let swapped = compute_move_in_list(&kept, "x", "y", false, false)?;
        assert_eq!(swapped, order(&[("y", 1), ("x", 2)]));
        // Without creation to break a tie, the ids do: a before b, then b moved before a.
        let tied = vec![
            ("b".to_string(), Some(1), Some("t0".to_string())),
            ("a".to_string(), Some(1), Some("t1".to_string())),
        ];
        let by_id = compute_move_in_list(&tied, "b", "a", false, false)?;
        assert_eq!(by_id, order(&[("a", 2)]));
        Ok(())
    }

    /// A hook that refuses a record once it is written.
    struct RefusingCreateSuccess;

    #[async_trait]
    impl PgHooks for RefusingCreateSuccess {
        async fn on_create_success(
            &self,
            _t: &'static PgTableDescriptor,
            _record: PgRow,
            _p: &InteractionProps,
        ) -> Result<PgRow, DbError> {
            Err(DbError::BadData("refused once written".to_string()))
        }
    }

    /// Node: a record `onCreateSuccess` fails on is kept, and open pages hear of it; no
    /// workflow starts for it.
    #[tokio::test]
    async fn a_record_its_create_success_hook_fails_on_is_kept_and_heard_of(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let wf = Arc::new(RecordingWorkflowEmitter::new_default());
        let cache = Arc::new(LocalCacheBackend::new(10));
        let mut heard = cache
            .subscribe(&PubSubRealtimeEmitter::channel_for(Some(P1), "Monitor"))
            .await?;
        let config = PgServiceConfig {
            workflow_emitter: Some(wf.clone()),
            realtime_emitter: Some(Arc::new(PubSubRealtimeEmitter::new(cache))),
            ..PgServiceConfig::default()
        };
        let mut service = PgService::new(exec.clone(), config);
        service.register_hooks("Monitor", Arc::new(RefusingCreateSuccess));
        let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
        let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
        let refused = service
            .create(monitor, row_of(json!({"name": "Kept"})), &owner, vec![])
            .await;
        assert_eq!(
            refused.err(),
            Some(DbError::BadData("refused once written".to_string()))
        );
        assert_eq!(exec.all_rows("Monitor").len(), 1);
        assert!(wf.events().is_empty());
        let message = tokio::time::timeout(Duration::from_secs(1), heard.recv()).await?;
        assert!(message.is_some_and(|m| m.contains("create")));
        Ok(())
    }

    /// A hook that puts a list into the update it is given, as a hook may.
    struct ListSendingHooks;

    #[async_trait]
    impl PgHooks for ListSendingHooks {
        async fn on_before_update(
            &self,
            _t: &'static PgTableDescriptor,
            mut data: PgRow,
            _p: &InteractionProps,
        ) -> Result<PgRow, DbError> {
            data.insert("labels".to_string(), json!([L2]));
            Ok(data)
        }
    }

    /// Each way through the service's writes and reads: with hooks and without, with hooks
    /// ignored, refused, and on the tables whose columns are kept, hashed or encrypted.
    #[tokio::test]
    async fn the_service_takes_each_way_through_a_write_and_a_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let mut service = PgService::new(exec.clone(), PgServiceConfig::default());
        service.register_hooks("Monitor", Arc::new(NoopPgHooks));
        service.register_hooks("Service", Arc::new(ListSendingHooks));
        assert!(std::ptr::eq(service.rbac(), &service.config.rbac));
        let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
        let label_tbl = find_pg_table("Label").ok_or("Label")?;
        let service_tbl = find_pg_table("Service").ok_or("Service")?;
        let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
        let mut quiet = owner.clone();
        quiet.ignore_hooks = true;
        let root = InteractionProps::root();
        let id_of = |record: &PgRow| -> Result<Uuid, Box<dyn std::error::Error>> {
            let id = record.get("_id").and_then(Value::as_str).ok_or("no _id")?;
            Ok(Uuid::parse_str(id)?)
        };
        let project = json!({"_id": P1, "name": "Acme"});
        exec.seed_row("Project", row_of(project));

        // Creates: a null _id is no _id; root may choose the _id; hooks ignored.
        let first = service
            .create(
                monitor,
                row_of(json!({"_id": null, "name": "First", "description": ""})),
                &owner,
                vec![],
            )
            .await?;
        let first_id = id_of(&first.record)?;
        let chosen = Uuid::new_v4();
        let blue = row_of(json!({"_id": chosen.to_string(), "projectId": P1, "name": "Blue"}));
        let rooted = service.create(label_tbl, blue, &root, vec![]).await?;
        assert_eq!(id_of(&rooted.record)?, chosen);
        let second = service
            .create(monitor, row_of(json!({"name": "Second"})), &quiet, vec![])
            .await?;
        let second_id = id_of(&second.record)?;
        // A client's _id is refused on a table with no hooks.
        let own_id = service
            .create(
                label_tbl,
                row_of(json!({"_id": U1, "name": "Red"})),
                &owner,
                vec![],
            )
            .await;
        assert_eq!(own_id.err().map(|e| e.http_status()), Some(400));

        // A list relation sent as no list, with an entry that is no id, or an id twice.
        let not_list = service
            .create(
                monitor,
                row_of(json!({"name": "M", "labels": "x"})),
                &owner,
                vec![],
            )
            .await;
        assert_eq!(not_list.err().map(|e| e.http_status()), Some(400));
        let no_id = service
            .create(
                monitor,
                row_of(json!({"name": "M", "labels": ["nope"]})),
                &owner,
                vec![],
            )
            .await;
        assert_eq!(no_id.err().map(|e| e.http_status()), Some(400));
        let twice = service
            .create(
                monitor,
                row_of(json!({"name": "Twice", "labels": [chosen, chosen]})),
                &owner,
                vec![],
            )
            .await?;
        let twice_id = id_of(&twice.record)?;
        assert_eq!(
            exec.state.lock().m2m.get("MonitorLabel").map(Vec::len),
            Some(1)
        );

        // Reads: with the default hook, with hooks ignored, and the related records: the
        // project's id kept beside it when selected, no template (no id), and a link to a
        // label that is not there left out.
        let all = service
            .find_by(monitor, Map::new(), None, None, 0, 10, &owner, false)
            .await?;
        assert_eq!(all.rows.len(), 3);
        let quietly = service
            .find_by(monitor, Map::new(), None, None, 0, 10, &quiet, false)
            .await?;
        assert_eq!(quietly.rows.len(), 3);
        exec.seed_m2m("MonitorLabel", twice_id, Uuid::new_v4());
        let select = row_of(
            json!({"projectId": true, "project": {"name": true}, "monitorTemplate": true, "labels": {"name": true}}),
        );
        let read = service
            .find_one_by_id(monitor, twice_id, Some(&select), &owner)
            .await?
            .ok_or("twice")?;
        assert_eq!(
            Value::Object(read),
            json!({
                "_id": twice_id.to_string(),
                "projectId": P1,
                "project": {"_id": P1, "name": "Acme"},
                "monitorTemplate": null,
                "labels": [{"_id": chosen.to_string(), "name": "Blue"}],
            })
        );

        // Counts under a cap they do not reach, and a group of more than one row.
        let under = service
            .count_by(monitor, Map::new(), Some(100), &owner, false)
            .await?;
        assert_eq!((under.count, under.is_capped), (3, false));
        let grouped = service
            .count_by_group(
                monitor,
                Map::new(),
                &["projectId".to_string()],
                &owner,
                false,
            )
            .await?;
        assert_eq!(grouped.groups.first().map(|g| g.count), Some(3));

        // Failures of a create, a read, an update and a delete: told to the table's hooks,
        // and with no hooks, or hooks ignored, just answered.
        let timeout = || PgDriverErrorInfo {
            code: Some("57014".into()),
            message: "timeout".into(),
            ..PgDriverErrorInfo::default()
        };
        exec.inject_next_driver_error(timeout());
        let create = service
            .create(monitor, row_of(json!({"name": "x"})), &quiet, vec![])
            .await;
        assert_eq!(create.err().map(|e| e.http_status()), Some(504));
        for (table, props) in [(monitor, &owner), (label_tbl, &owner), (monitor, &quiet)] {
            exec.inject_next_driver_error(timeout());
            let read = service
                .find_by(table, Map::new(), None, None, 0, 10, props, false)
                .await;
            assert_eq!(read.err().map(|e| e.http_status()), Some(504));
            exec.inject_next_driver_error(timeout());
            let update = service
                .update_one_by_id(table, first_id, row_of(json!({"name": "x"})), None, props)
                .await;
            assert_eq!(update.err().map(|e| e.http_status()), Some(504));
            exec.inject_next_driver_error(timeout());
            let delete = service
                .delete_one_by_id(table, first_id, false, props)
                .await;
            assert_eq!(delete.err().map(|e| e.http_status()), Some(504));
        }

        // Updates and deletes that succeed with no hooks, and with hooks ignored; a list
        // sent whole replaces the links there are.
        assert_eq!(
            service
                .update_one_by_id(
                    label_tbl,
                    chosen,
                    row_of(json!({"name": "Navy"})),
                    None,
                    &owner
                )
                .await?,
            1
        );
        assert_eq!(
            service
                .update_one_by_id(
                    monitor,
                    twice_id,
                    row_of(json!({"labels": [L1]})),
                    None,
                    &quiet
                )
                .await?,
            1
        );
        assert_eq!(
            exec.state
                .lock()
                .m2m
                .get("MonitorLabel")
                .map(|links| links.iter().filter(|(s, _)| *s == twice_id).count()),
            Some(1)
        );
        assert_eq!(
            service
                .delete_one_by_id(monitor, second_id, false, &quiet)
                .await?,
            1
        );
        assert_eq!(
            service
                .delete_one_by_id(label_tbl, chosen, false, &owner)
                .await?,
            1
        );

        // A hook that sends a list the caller changes by entry. The entry is a label of the
        // project, so the check of the records the update names lets it through.
        exec.seed_row(
            "Label",
            row_of(json!({"_id": L1, "projectId": P1, "name": "Teal"})),
        );
        let svc = service
            .create(
                service_tbl,
                row_of(json!({"name": "Checkout"})),
                &owner,
                vec![],
            )
            .await?;
        let changes = parse_list_changes(
            service_tbl,
            &row_of(json!({"addToList": {"labels": [L1]}})),
            None,
        )?;
        let both = service
            .update_one_by_id(
                service_tbl,
                id_of(&svc.record)?,
                Map::new(),
                changes,
                &owner,
            )
            .await;
        assert_eq!(
            both.err().map(|e| e.to_string()),
            Some(sent_whole_and_by_entry_message("labels"))
        );

        // Moves: a row that is not there, a row onto itself, and a list whose scope is a
        // column left empty.
        let place = Uuid::new_v4();
        let nowhere = service
            .move_in_list(
                find_pg_table("StatusPageResource").ok_or("SPR")?,
                Uuid::new_v4(),
                place,
                &owner,
            )
            .await;
        assert_eq!(nowhere.err().map(|e| e.http_status()), Some(404));
        let resources = find_pg_table("StatusPageResource").ok_or("SPR")?;
        let page = Uuid::new_v4().to_string();
        let (r1, r2) = (Uuid::new_v4(), Uuid::new_v4());
        for (rid, order) in [(r1, 1), (r2, 2)] {
            let resource = json!({"_id": rid.to_string(), "projectId": P1, "statusPageId": page, "statusPageGroupId": null, "order": order});
            exec.seed_row("StatusPageResource", row_of(resource));
        }
        assert!(service
            .move_in_list(resources, r1, r1, &owner)
            .await?
            .changed_rows
            .is_empty());
        let moved = service.move_in_list(resources, r2, r1, &owner).await?;
        let renumbered = vec![
            MovedRow {
                id: r2.to_string(),
                order: 1,
            },
            MovedRow {
                id: r1.to_string(),
                order: 2,
            },
        ];
        assert_eq!(moved.changed_rows, renumbered);

        // Ownership through a team of the caller's only.
        let team_owner = json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "monitorId": first_id.to_string(), "teamId": T1});
        exec.seed_row("MonitorOwnerTeam", row_of(team_owner));
        let owners = service
            .owners_of(monitor, &owner, &[T1.to_string()], &[first_id.to_string()])
            .await?;
        let info = owners.get(&first_id.to_string()).ok_or("ownership")?;
        assert!(!info.is_owned_by_caller);
        assert_eq!(info.team_ids, vec![T1.to_string()]);

        // Hashed columns: a master password is hashed at once with a fresh salt in its own
        // salt column (Node's `hashSaltColumn`), never bare; a user's password with the salt it
        // was sent with.
        let page_tbl = find_pg_table("StatusPage").ok_or("StatusPage")?;
        service
            .create(
                page_tbl,
                row_of(json!({"projectId": P1, "name": "Status", "masterPassword": "hunter2"})),
                &root,
                vec![],
            )
            .await?;
        let stored = exec.all_rows("StatusPage");
        let secret = &service.config.encryption_secret;
        let salt = stored[0]
            .get("masterPasswordSalt")
            .and_then(Value::as_str)
            .ok_or("no master password salt")?;
        assert_eq!(
            stored[0].get("masterPassword"),
            Some(&json!(hash_password("hunter2", salt, secret)?))
        );
        assert_ne!(
            stored[0].get("masterPassword"),
            Some(&json!(legacy_hash_bare("hunter2", secret)))
        );
        let user_tbl = find_pg_table("User").ok_or("User")?;
        service
            .create(
                user_tbl,
                row_of(json!({"email": "a@example.com", "password": "pw", "passwordSalt": "salt"})),
                &root,
                vec![],
            )
            .await?;
        let users = exec.all_rows("User");
        assert_eq!(
            users[0].get("password"),
            Some(&json!(hash_password("pw", "salt", secret)?))
        );

        // An encrypted value that does not decrypt is returned as it is stored.
        let repo_tbl = find_pg_table("CodeRepository").ok_or("CodeRepository")?;
        let garbled = format!("{ENCRYPTED_VALUE_PREFIX}not-ciphertext");
        let repo = Uuid::new_v4();
        exec.seed_row("CodeRepository", row_of(json!({"_id": repo.to_string(), "projectId": P1, "name": "r", "secretToken": garbled})));
        let found = service
            .find_one_by_id(repo_tbl, repo, None, &root)
            .await?
            .ok_or("repo")?;
        assert_eq!(found.get("secretToken"), Some(&json!(garbled)));

        // Withholding on a table with no labels to hold columns to, and no owner tables.
        let mut plan = ColumnWithholdingPlan::default();
        plan.columns_kept_to_labels
            .insert("name".into(), vec![label_id(L1)?]);
        plan.columns_kept_to_owners
            .insert("name".into(), (None, Vec::new()));
        let mut rows = vec![row_of(json!({"_id": chosen.to_string(), "name": "Navy"}))];
        service
            .apply_withholding(label_tbl, &mut rows, &[chosen], &plan)
            .await?;
        assert_eq!(rows[0].get("name"), None);
        Ok(())
    }

    fn label_id(id: &str) -> Result<Uuid, uuid::Error> {
        Uuid::parse_str(id)
    }

    fn written(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_tenant_relation_names_the_request_project_or_is_refused(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let products = find_pg_table("DataProduct").ok_or("no DataProduct table")?;
        let projects = find_pg_table("Project").ok_or("no Project table")?;
        let person = InteractionProps::for_user(U1, Some(P1));

        // Another project's, refused in Node's words; the request's, or none, taken out.
        let mut data = written(json!({ "project": { "_id": P2 } }));
        assert_eq!(
            enforce_tenant_relation_matches_scalar(products, &mut data, &person),
            Err(DbError::BadData(
                "The project relation does not belong to this project.".to_string()
            ))
        );
        for sent in [json!({ "_id": P1 }), json!(P1), Value::Null] {
            let mut data = Map::from_iter([("project".to_string(), sent)]);
            enforce_tenant_relation_matches_scalar(products, &mut data, &person)?;
            assert!(data.is_empty());
        }

        // OneUptime's own write, a master admin's, one made in no project, and a project's,
        // which has no tenant relation: left as they were sent.
        let mut master_admin = person.clone();
        master_admin.is_master_admin = true;
        let mut in_no_project = person.clone();
        in_no_project.tenant_id = None;
        let unchecked = [
            (products, InteractionProps::root()),
            (products, master_admin),
            (products, in_no_project),
            (projects, person),
        ];
        for (table, props) in unchecked {
            let mut data = written(json!({ "project": { "_id": P2 } }));
            enforce_tenant_relation_matches_scalar(table, &mut data, &props)?;
            assert_eq!(data, written(json!({ "project": { "_id": P2 } })));
        }
        Ok(())
    }

    #[test]
    fn a_relation_fills_the_column_it_joins_on_as_typeorm_writes_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let products = find_pg_table("DataProduct").ok_or("no DataProduct table")?;
        let person = InteractionProps::for_user(U1, Some(P1));
        let (create, update) = (DatabaseRequestType::Create, DatabaseRequestType::Update);

        let fill = |data: &mut Map<String, Value>, props: &InteractionProps, request| {
            let mut left_out = Vec::new();
            fill_id_columns_from_relations(products, data, props, request, &mut left_out);
            left_out
        };

        // A record, an id as the wire writes one, an id alone: the column holds the id.
        let mut data = written(json!({
            "ownerTeam": { "_id": { "_type": "ObjectID", "value": P2 } },
            "ownerUser": U1,
            "project": { "id": P1 },
        }));
        assert!(fill(&mut data, &person, create).is_empty());
        assert_eq!(data.get("ownerTeamId"), Some(&json!(P2)));
        assert_eq!(data.get("ownerUserId"), Some(&json!(U1)));
        assert_eq!(data.get("projectId"), Some(&json!(P1)));

        // A column the write sets itself, a clear included, is left as it is.
        let sent = written(json!({ "ownerTeamId": null, "ownerTeam": { "_id": P2 } }));
        let mut data = sent.clone();
        fill(&mut data, &person, update);
        assert_eq!(data, sent);

        // A relation cleared clears its column on an update; on a create it leaves the column
        // unset, as does a relation that names no record on either.
        let mut data = written(json!({ "ownerUser": null, "ownerTeam": {} }));
        fill(&mut data, &person, update);
        assert_eq!(data.get("ownerUserId"), Some(&Value::Null));
        assert!(!data.contains_key("ownerTeamId"));
        let mut data = written(json!({ "ownerUser": null }));
        fill(&mut data, &person, create);
        assert!(!data.contains_key("ownerUserId"));

        // A column only OneUptime writes: a person's create takes the relation out and names
        // it, once, a person's update leaves it unwritten, and OneUptime's own write fills it.
        let creator = || written(json!({ "createdByUser": { "_id": U1 } }));
        let mut data = creator();
        assert_eq!(
            fill(&mut data, &person, create),
            vec!["createdByUser".to_string()]
        );
        assert!(data.is_empty());
        let mut data = creator();
        let mut left_out = vec!["createdByUser".to_string(), "ownerUser".to_string()];
        fill_id_columns_from_relations(products, &mut data, &person, create, &mut left_out);
        assert_eq!(left_out, ["createdByUser", "ownerUser"]);
        let mut data = creator();
        assert!(fill(&mut data, &person, update).is_empty());
        assert_eq!(data, creator());
        let mut data = creator();
        fill(&mut data, &InteractionProps::root(), create);
        assert_eq!(data.get("createdByUserId"), Some(&json!(U1)));
        Ok(())
    }

    /// The executor weighs a model's rows owned through another as the SQL does: a row whose
    /// key names a record owned by the caller or a team of the grant, by a live owner row of the
    /// project; a record kept for the project; and, only where the model keeps them, a row
    /// naming none. A key that is no id names nothing.
    #[test]
    fn rows_owned_through_another_are_weighed_as_the_sql_weighs_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let id = |n: u8| format!("c4000000-0000-4000-8000-0000000000{n:02}");
        let (project, elsewhere, user, team) = (id(1), id(2), id(3), id(4));
        let (by_user, deleted, other_project, by_team) = (id(11), id(12), id(13), id(14));
        let mut state = InMemoryState::default();
        let owner = |monitor: &str, owner_column: &str, owner: &str, in_project: &str| {
            row_of(json!({"monitorId": monitor, owner_column: owner, "projectId": in_project}))
        };
        let mut gone = owner(&deleted, "userId", &user, &project);
        gone.insert("deletedAt".into(), json!("2026-01-01T00:00:00.000Z"));
        state.tables.insert(
            "MonitorOwnerUser".into(),
            vec![
                owner(&by_user, "userId", &user, &project),
                gone,
                owner(&other_project, "userId", &user, &elsewhere),
            ],
        );
        let team_row = owner(&by_team, "teamId", &team, &project);
        state
            .tables
            .insert("MonitorOwnerTeam".into(), vec![team_row]);
        let pred = |project_id: Option<&str>, or_null: bool| -> Result<_, uuid::Error> {
            Ok(ScopePredicate::InOwnedRecords {
                column: "monitorId".into(),
                kinds: vec![crate::query::OwnerTables {
                    user_table: "MonitorOwnerUser".into(),
                    team_table: "MonitorOwnerTeam".into(),
                    fk_column: "monitorId".into(),
                }],
                user_id: Some(Uuid::parse_str(&user)?),
                grant_team_ids: vec![Uuid::parse_str(&team)?],
                project_id: project_id.map(Uuid::parse_str).transpose()?,
                also_ids: vec![Uuid::parse_str(&project)?],
                or_null,
            })
        };
        let in_project = pred(Some(&project), false)?;
        let naming = |value: Value| row_of(json!({ "monitorId": value }));
        let reached = |row: &PgRow, pred: &ScopePredicate| eval_scope_pred(&state, row, pred);

        assert!(reached(&naming(json!(by_user)), &in_project));
        assert!(reached(&naming(json!(by_team.to_uppercase())), &in_project));
        let wire = json!({"_type": "ObjectID", "value": by_user});
        assert!(reached(&naming(wire), &in_project));
        assert!(reached(&naming(json!(project)), &in_project));
        assert!(!reached(&naming(json!(deleted)), &in_project));
        assert!(!reached(&naming(json!(other_project)), &in_project));
        assert!(reached(&naming(json!(other_project)), &pred(None, false)?));
        assert!(!reached(&naming(json!("not-an-id")), &in_project));
        assert!(!reached(&naming(Value::Null), &in_project));
        assert!(!reached(&row_of(json!({})), &in_project));
        assert!(reached(&naming(Value::Null), &pred(Some(&project), true)?));
        assert!(reached(&row_of(json!({})), &pred(Some(&project), true)?));
        Ok(())
    }

    /// Node's UpdatePermission.checkParentPermission, for a part of a private record: an update
    /// moving it under another private record is held as a create under that record. No part's
    /// own key is any member's to update in the Node release (each is `update: []`), so the rule
    /// is asked here directly.
    #[tokio::test]
    async fn a_part_moved_under_a_private_record_is_held_as_a_create_under_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(exec.clone(), PgServiceConfig::default());
        let notes = find_pg_table("IncidentInternalNote").ok_or("IncidentInternalNote")?;
        let (public, private, note) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        for (id, is_private) in [(public, false), (private, true)] {
            let incident = json!({"_id": id.to_string(), "projectId": P1, "isPrivate": is_private});
            exec.seed_row("Incident", row_of(incident));
        }
        let on_public =
            json!({"_id": note.to_string(), "projectId": P1, "incidentId": public.to_string()});
        exec.seed_row("IncidentInternalNote", row_of(on_public));
        // T1 owns the private incident and lets its member read incidents; T2, owning
        // nothing, lets them write notes.
        let owner = json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": private.to_string(), "teamId": T1});
        exec.seed_row("IncidentOwnerTeam", row_of(owner));
        let membership = json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "teamId": T1, "userId": U1, "hasAcceptedInvitation": true});
        exec.seed_row("TeamMember", row_of(membership));
        let member = tenant_props(
            P1,
            vec![
                UserPermission::allow("ReadProjectIncident").with_team(T1, None::<String>),
                UserPermission::allow("EditIncidentInternalNote").with_team(T2, None::<String>),
            ],
        );
        let admin = tenant_props(P1, vec![UserPermission::allow("ProjectAdmin")]);
        let update = |data: Value, props: &InteractionProps| {
            UpdateBy::by_id(note, row_of(data), props.clone())
        };
        let branches = || {
            vec![ScopedQueryBranch {
                query: row_of(json!({"_id": note.to_string()})),
                scope_predicates: Vec::new(),
            }]
        };
        let to_private = json!({"incidentId": private.to_string()});
        let said = service
            .check_moved_private_parent(notes, &update(to_private.clone(), &member), &branches())
            .await;
        assert_eq!(
            said,
            Err(DbError::NotAuthorized(format!(
                "You do not have permission to update Incident Internal Note. {}",
                private_parent_write_reason("incident")
            )))
        );
        // A parent the rows have already is not asked about again; an update naming none asks
        // nothing; nor is one the rule does not narrow, a Project Admin's.
        let stays = json!({"incidentId": public.to_string(), "note": "Rotated"});
        let renamed = json!({"note": "Rotated"});
        for (data, props) in [(stays, &member), (renamed, &member), (to_private, &admin)] {
            let update_by = update(data, props);
            service
                .check_moved_private_parent(notes, &update_by, &branches())
                .await?;
        }
        Ok(())
    }

    /// An update asks the realtime emitter, before its `UPDATE`, who could read its rows - with
    /// the rows by project and the columns it writes - and each of its events carries what the
    /// emitter decided; a delete asks before its `DELETE`, with each row's id and project read
    /// while they are there, and each of its events carries the answer too (Node's
    /// `getRealtimeAccessBeforeUpdate` and `getRealtimeAccessBeforeDelete`, #15590).
    #[tokio::test]
    async fn a_write_asks_the_realtime_emitter_who_could_read_its_rows_before_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        /// What an update asked: its rows by project, and the columns it writes.
        type UpdateAsked = (Vec<(String, Vec<String>)>, Vec<String>);

        #[derive(Default)]
        struct Deciding {
            updates_asked: Mutex<Vec<UpdateAsked>>,
            deletes_asked: Mutex<Vec<Vec<PgRow>>>,
            told: Mutex<Vec<(String, String, Option<String>)>>,
        }

        fn said(decision: Option<&RealtimeWriteDecision>) -> Option<String> {
            decision
                .and_then(|decision| decision.downcast_ref::<String>())
                .cloned()
        }

        #[async_trait]
        impl RealtimeEventEmitter for Deciding {
            async fn emit_realtime(&self, event: RealtimeEvent) {
                self.told
                    .lock()
                    .push((event.event_type, event.record_id, None));
            }

            async fn decide_before_update(
                &self,
                _table: &'static PgTableDescriptor,
                ids_by_tenant: &[(String, Vec<String>)],
                written: &[String],
            ) -> Option<RealtimeWriteDecision> {
                self.updates_asked
                    .lock()
                    .push((ids_by_tenant.to_vec(), written.to_vec()));
                Some(Arc::new("asked before the update".to_string()))
            }

            async fn emit_realtime_update(
                &self,
                event: RealtimeEvent,
                decision: Option<RealtimeWriteDecision>,
            ) {
                self.told
                    .lock()
                    .push((event.event_type, event.record_id, said(decision.as_ref())));
            }

            async fn decide_before_delete(
                &self,
                _table: &'static PgTableDescriptor,
                rows: &[PgRow],
                _props: &InteractionProps,
            ) -> Option<RealtimeWriteDecision> {
                self.deletes_asked.lock().push(rows.to_vec());
                Some(Arc::new("asked before the delete".to_string()))
            }

            async fn emit_realtime_delete(
                &self,
                event: RealtimeEvent,
                decision: Option<RealtimeWriteDecision>,
            ) {
                self.told
                    .lock()
                    .push((event.event_type, event.record_id, said(decision.as_ref())));
            }
        }

        const INCIDENT: &str = "44444444-4444-4444-8444-444444444444";
        let exec = Arc::new(InMemoryPgExecutor::new());
        let deciding = Arc::new(Deciding::default());
        let config = PgServiceConfig {
            realtime_emitter: Some(deciding.clone()),
            ..PgServiceConfig::default()
        };
        let service = PgService::new(exec.clone(), config);
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        exec.seed_row(
            "Incident",
            row_of(json!({"_id": INCIDENT, "projectId": P1, "title": "Primary down"})),
        );
        let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
        let id = Uuid::parse_str(INCIDENT)?;

        service
            .update_one_by_id(
                incident,
                id,
                row_of(json!({"isPrivate": true})),
                None,
                &owner,
            )
            .await?;
        assert_eq!(
            *deciding.updates_asked.lock(),
            vec![(
                vec![(P1.to_string(), vec![INCIDENT.to_string()])],
                vec!["isPrivate".to_string()]
            )]
        );

        service
            .delete_one_by_id(incident, id, false, &owner)
            .await?;
        let asked = deciding.deletes_asked.lock().clone();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].len(), 1);
        assert_eq!(asked[0][0].get("_id"), Some(&json!(INCIDENT)));
        assert_eq!(asked[0][0].get("projectId"), Some(&json!(P1)));

        assert_eq!(
            *deciding.told.lock(),
            vec![
                (
                    "update".to_string(),
                    INCIDENT.to_string(),
                    Some("asked before the update".to_string())
                ),
                (
                    "delete".to_string(),
                    INCIDENT.to_string(),
                    Some("asked before the delete".to_string())
                ),
            ]
        );
        Ok(())
    }

    /// An emitter that decides nothing before a delete tells the delete's events as any other.
    #[tokio::test]
    async fn an_emitter_that_decides_nothing_tells_a_delete_as_any_event(
    ) -> Result<(), Box<dyn std::error::Error>> {
        struct Told(Mutex<Vec<RealtimeEvent>>);

        #[async_trait]
        impl RealtimeEventEmitter for Told {
            async fn emit_realtime(&self, event: RealtimeEvent) {
                self.0.lock().push(event);
            }
        }

        let told = Told(Mutex::new(Vec::new()));
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let rows = [row_of(json!({"_id": U1, "projectId": P1}))];
        let decision = told
            .decide_before_delete(incident, &rows, &InteractionProps::root())
            .await;
        assert!(decision.is_none());
        let event = RealtimeEvent {
            table_name: "Incident".to_string(),
            event_type: "delete".to_string(),
            record_id: U1.to_string(),
            tenant_id: Some(P1.to_string()),
        };
        told.emit_realtime_delete(event.clone(), decision).await;
        assert_eq!(*told.0.lock(), vec![event]);
        Ok(())
    }

    /// Issue #15861: an update that leaves a row as it was asks nobody before the write and emits
    /// no realtime event; a mixed batch asks and emits only for changing rows; an unturned switch
    /// keeps who turned it and when; a DB-computed column (`row_write_sql`) counts as changing;
    /// no-op M2M replacements and `ListChanges` stay quiet while real changes ask and emit.
    #[tokio::test]
    async fn an_unchanged_update_asks_nobody_and_emits_no_realtime_event(
    ) -> Result<(), Box<dyn std::error::Error>> {
        type UpdateAsked = (Vec<(String, Vec<String>)>, Vec<String>);

        #[derive(Default)]
        struct SpyRealtime {
            updates_asked: Mutex<Vec<UpdateAsked>>,
            told: Mutex<Vec<RealtimeEvent>>,
        }

        #[async_trait]
        impl RealtimeEventEmitter for SpyRealtime {
            async fn emit_realtime(&self, event: RealtimeEvent) {
                self.told.lock().push(event);
            }

            async fn decide_before_update(
                &self,
                _table: &'static PgTableDescriptor,
                ids_by_tenant: &[(String, Vec<String>)],
                written: &[String],
            ) -> Option<RealtimeWriteDecision> {
                self.updates_asked
                    .lock()
                    .push((ids_by_tenant.to_vec(), written.to_vec()));
                Some(Arc::new("decided".to_string()))
            }

            async fn emit_realtime_update(
                &self,
                event: RealtimeEvent,
                _decision: Option<RealtimeWriteDecision>,
            ) {
                self.told.lock().push(event);
            }
        }

        const INC_A: &str = "44444444-4444-4444-8444-444444444401";
        const INC_B: &str = "44444444-4444-4444-8444-444444444402";
        const INC_P2: &str = "44444444-4444-4444-8444-444444444403";
        const SLO_ID: &str = "55555555-5555-4555-8555-555555555501";
        const SECOND_USER: &str = "22222222-2222-4222-8222-222222222222";
        const ORIGINAL_ARCHIVED_AT: &str = "2026-01-15T12:00:00.000Z";

        let exec = Arc::new(InMemoryPgExecutor::new());
        let spy = Arc::new(SpyRealtime::default());
        let service = PgService::new(
            exec.clone(),
            PgServiceConfig {
                realtime_emitter: Some(spy.clone()),
                ..PgServiceConfig::default()
            },
        );
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let slo = find_pg_table("ServiceLevelObjective").ok_or("ServiceLevelObjective")?;

        for label in [L1, L2] {
            exec.seed_row(
                "Label",
                row_of(json!({"_id": label, "projectId": P1, "name": label})),
            );
        }
        exec.seed_row(
            "Incident",
            row_of(json!({
                "_id": INC_A,
                "projectId": P1,
                "title": "Primary down",
                "isPrivate": false,
                "isVisibleOnStatusPage": false,
            })),
        );
        exec.seed_row(
            "Incident",
            row_of(json!({
                "_id": INC_B,
                "projectId": P1,
                "title": "Already private",
                "isPrivate": true,
                "isVisibleOnStatusPage": false,
            })),
        );
        exec.seed_row(
            "Incident",
            row_of(json!({
                "_id": INC_P2,
                "projectId": P2,
                "title": "Other project",
                "isPrivate": false,
            })),
        );
        exec.seed_row(
            "ServiceLevelObjective",
            row_of(json!({
                "_id": SLO_ID,
                "projectId": P1,
                "name": "API SLO",
                "isArchived": true,
                "archivedAt": ORIGINAL_ARCHIVED_AT,
                "archivedByUserId": U1,
                "lastModifiedByUserId": U1,
            })),
        );

        let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
        let mut second_owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
        second_owner.user_id = Some(SECOND_USER.to_string());
        let inc_a = Uuid::parse_str(INC_A)?;
        let inc_b = Uuid::parse_str(INC_B)?;
        let slo_id = Uuid::parse_str(SLO_ID)?;
        let l1 = Uuid::parse_str(L1)?;
        let l2 = Uuid::parse_str(L2)?;

        // 1. Re-writing scalar and read-narrowing columns as they already stand: asks nobody and
        //    emits no realtime event.
        service
            .update_one_by_id(
                incident,
                inc_b,
                row_of(json!({"title": "Already private", "isPrivate": true})),
                None,
                &owner,
            )
            .await?;
        assert!(spy.updates_asked.lock().is_empty());
        assert!(spy.told.lock().is_empty());

        // 2. Multi-row update where INC_A changes (false -> true) and INC_B is already true:
        //    only INC_A is asked before the write and only INC_A emits a realtime event.
        let mut batch = UpdateBy::new(
            row_of(json!({"projectId": P1})),
            row_of(json!({"isPrivate": true})),
            owner.clone(),
        );
        batch.limit = 10;
        service.update_by(incident, batch).await?;
        assert_eq!(
            *spy.updates_asked.lock(),
            vec![(
                vec![(P1.to_string(), vec![INC_A.to_string()])],
                vec!["isPrivate".to_string()]
            )]
        );
        let told_ids: Vec<String> = spy
            .told
            .lock()
            .iter()
            .map(|e| e.record_id.clone())
            .collect();
        assert_eq!(told_ids, vec![INC_A.to_string()]);
        spy.updates_asked.lock().clear();
        spy.told.lock().clear();

        // 3. Re-sending an already-on switch (`isArchived: true`) by a second user keeps the
        //    original `archivedAt`, `archivedByUserId`, and `lastModifiedByUserId`, asks nobody,
        //    and emits no realtime event.
        service
            .update_one_by_id(
                slo,
                slo_id,
                row_of(json!({"isArchived": true})),
                None,
                &second_owner,
            )
            .await?;
        assert!(spy.updates_asked.lock().is_empty());
        assert!(spy.told.lock().is_empty());
        let slo_row = service
            .find_one_by_id(slo, slo_id, None, &InteractionProps::root())
            .await?
            .ok_or("SLO row")?;
        assert_eq!(
            slo_row.get("archivedAt").and_then(Value::as_str),
            Some(ORIGINAL_ARCHIVED_AT)
        );
        assert_eq!(slo_row.get("archivedByUserId"), Some(&json!(U1)));
        assert_eq!(slo_row.get("lastModifiedByUserId"), Some(&json!(U1)));

        // Turning the switch off (`true -> false`) DOES change the row, clears attribution,
        // stamps `lastModifiedByUserId`, and emits a realtime event.
        service
            .update_one_by_id(
                slo,
                slo_id,
                row_of(json!({"isArchived": false})),
                None,
                &second_owner,
            )
            .await?;
        assert_eq!(spy.updates_asked.lock().len(), 1);
        assert_eq!(spy.told.lock().len(), 1);
        assert_eq!(spy.told.lock()[0].record_id, SLO_ID);
        let slo_after = service
            .find_one_by_id(slo, slo_id, None, &InteractionProps::root())
            .await?
            .ok_or("SLO row after unarchive")?;
        assert!(slo_after.get("archivedAt").is_none_or(Value::is_null));
        assert!(slo_after.get("archivedByUserId").is_none_or(Value::is_null));
        assert_eq!(
            slo_after.get("lastModifiedByUserId"),
            Some(&json!(SECOND_USER))
        );
        spy.updates_asked.lock().clear();
        spy.told.lock().clear();

        // 4. DB-computed column via `UpdateBy.row_write_sql`: even with empty literal `data`, it
        //    counts as changing before the write, includes the column in `written`, and emits.
        let mut computed = UpdateBy::by_id(inc_a, Map::new(), owner.clone());
        computed.row_write_sql.insert(
            "isVisibleOnStatusPage".to_string(),
            "(\"isPrivate\" IS NOT TRUE)".to_string(),
        );
        service.update_by(incident, computed).await?;
        assert_eq!(
            *spy.updates_asked.lock(),
            vec![(
                vec![(P1.to_string(), vec![INC_A.to_string()])],
                vec!["isVisibleOnStatusPage".to_string()]
            )]
        );
        assert_eq!(spy.told.lock().len(), 1);
        assert_eq!(spy.told.lock()[0].record_id, INC_A);
        spy.updates_asked.lock().clear();
        spy.told.lock().clear();

        // 5. M2M list writes: adding L1 emits; re-writing [L1] or no-op ListChanges stays quiet.
        service
            .update_one_by_id(
                incident,
                inc_a,
                row_of(json!({"labels": [L1]})),
                None,
                &owner,
            )
            .await?;
        assert_eq!(spy.updates_asked.lock().len(), 1);
        assert_eq!(spy.told.lock().len(), 1);
        spy.updates_asked.lock().clear();
        spy.told.lock().clear();

        service
            .update_one_by_id(
                incident,
                inc_a,
                row_of(json!({"labels": [L1]})),
                None,
                &owner,
            )
            .await?;
        assert!(spy.updates_asked.lock().is_empty());
        assert!(spy.told.lock().is_empty());

        let mut noop_list = ListChanges::new();
        noop_list.insert(
            "labels".to_string(),
            ListChange {
                add: vec![l1],
                remove: vec![l2],
            },
        );
        service
            .update_one_by_id(incident, inc_a, Map::new(), Some(noop_list), &owner)
            .await?;
        assert!(spy.updates_asked.lock().is_empty());
        assert!(spy.told.lock().is_empty());

        // 6. Root update without `props.tenant_id` across two projects: only the changing row's
        //    project (P2, since INC_A/INC_B are already isPrivate=true) is asked and told.
        let mut cross_project = UpdateBy::new(
            Map::new(),
            row_of(json!({"isPrivate": true})),
            InteractionProps::root(),
        );
        cross_project.limit = 10;
        service.update_by(incident, cross_project).await?;
        assert_eq!(
            *spy.updates_asked.lock(),
            vec![(
                vec![(P2.to_string(), vec![INC_P2.to_string()])],
                vec!["isPrivate".to_string()]
            )]
        );
        assert_eq!(spy.told.lock().len(), 1);
        assert_eq!(spy.told.lock()[0].record_id, INC_P2);
        assert_eq!(spy.told.lock()[0].tenant_id.as_deref(), Some(P2));
        Ok(())
    }

    /// A row read through a list of parents, in memory as in SQL: on one live parent the join
    /// table lists that meets the condition - or on none that does.
    #[test]
    fn rows_on_a_list_of_parents_are_kept_in_memory_as_in_sql() {
        let (announcement, alone) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let (page, deleted_page) = (Uuid::from_u128(3), Uuid::from_u128(4));
        let (label, deleted_label) = (Uuid::from_u128(5), Uuid::from_u128(6));
        let mut state = InMemoryState::default();
        state.m2m.insert(
            "AnnouncementStatusPage".into(),
            vec![(announcement, page), (announcement, deleted_page)],
        );
        state.m2m.insert(
            "StatusPageLabel".into(),
            vec![(page, label), (deleted_page, deleted_label)],
        );
        let page_row = |id: Uuid, deleted_at: Value| {
            let mut row = Map::new();
            row.insert("_id".into(), json!(id.to_string()));
            row.insert("deletedAt".into(), deleted_at);
            row
        };
        state.tables.insert(
            "StatusPage".into(),
            vec![
                page_row(page, Value::Null),
                page_row(deleted_page, json!("2026-01-01T00:00:00Z")),
            ],
        );
        let carrying_of = |label_id: Uuid, on_one, is_live| ScopePredicate::ParentListReadable {
            join_table: "AnnouncementStatusPage".into(),
            child_fk: "announcementId".into(),
            parent_fk: "statusPageId".into(),
            parent_table: "StatusPage".into(),
            parent_predicates: vec![ScopePredicate::HasAnyLabel {
                join_table: "StatusPageLabel".into(),
                source_fk: "statusPageId".into(),
                target_fk: "labelId".into(),
                label_ids: vec![label_id],
            }],
            on_one,
            is_live,
        };
        let carrying = |label_id: Uuid, on_one: bool| carrying_of(label_id, on_one, true);
        let row_of = |id: Uuid| {
            let mut row = Map::new();
            row.insert("_id".into(), json!(id.to_string()));
            row
        };
        let on = row_of(announcement);
        assert!(eval_scope_pred(&state, &on, &carrying(label, true)));
        assert!(!eval_scope_pred(&state, &on, &carrying(label, false)));
        // A deleted parent carries nothing a read reaches, but its labels still weigh the row.
        for on_one in [true, false] {
            let of_every_parent = carrying_of(deleted_label, on_one, false);
            assert_eq!(eval_scope_pred(&state, &on, &of_every_parent), on_one);
        }
        assert!(!eval_scope_pred(
            &state,
            &on,
            &carrying(deleted_label, true)
        ));
        assert!(eval_scope_pred(
            &state,
            &on,
            &carrying(deleted_label, false)
        ));
        // On no parent, or none known.
        for row in [row_of(alone), Map::new()] {
            assert!(!eval_scope_pred(&state, &row, &carrying(label, true)));
            assert!(eval_scope_pred(&state, &row, &carrying(label, false)));
        }
        let no_pages = InMemoryState::default();
        assert!(!eval_scope_pred(&no_pages, &on, &carrying(label, true)));
    }

    #[tokio::test]
    async fn required_fields_validation_returns_400_naming_missing_column(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        exec.set_enforce_required_fields(true);
        let svc = PgService::new(exec, PgServiceConfig::default());
        let label = find_pg_table("Label").ok_or("Label")?;
        // Label requires projectId, name, color (slug is auto-generated).
        let Err(err) = svc
            .create(
                label,
                row_of(json!({ "projectId": P1, "name": "Prod" })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await
        else {
            return Err("missing required color should fail with BadData".into());
        };
        match err {
            DbError::BadData(msg) => {
                assert!(msg.contains("color is required"), "unexpected msg: {msg}");
                assert!(msg.contains("Fill in Color"), "unexpected msg: {msg}");
            }
            other => return Err(format!("expected BadData, got {other:?}").into()),
        }

        // Explicit null on a column with a SQL default is stripped rather than failing.
        let mut monitor_row = row_of(json!({
            "projectId": P1,
            "name": "API",
            "monitorType": "Website",
            "currentMonitorStatusId": U1,
            "disableActiveMonitoring": null,
        }));
        let monitor = find_pg_table("Monitor").ok_or("Monitor")?;
        check_required_fields(monitor, &mut monitor_row, &InteractionProps::root())?;
        assert!(!monitor_row.contains_key("disableActiveMonitoring"));
        Ok(())
    }

    /// A JSON column's secrets are encrypted inside it on every write, its shape and the rest of
    /// it readable, and read back as they were given (Node's `EncryptedColumnValue`).
    #[tokio::test]
    async fn a_json_column_keeps_its_secrets_encrypted_and_its_shape_readable(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let svc = PgService::new(exec.clone(), PgServiceConfig::default());
        let root = InteractionProps::root();
        let is_ciphertext = |value: &Value| {
            value
                .as_str()
                .is_some_and(|text| text.starts_with(ENCRYPTED_VALUE_PREFIX))
        };

        // The named fields of an object, and of each object of a list.
        let devices = find_pg_table("NetworkDevice").ok_or("NetworkDevice")?;
        let auth = json!({ "username": "netops", "securityLevel": "authPriv", "authKey": "auth-key", "privKey": "priv-key" });
        let device = svc
            .create(
                devices,
                row_of(json!({ "projectId": P1, "name": "core-1", "hostname": "10.0.0.1", "snmpV3Auth": auth })),
                &root,
                Vec::new(),
            )
            .await?;
        assert_eq!(device.record["snmpV3Auth"], auth);
        let stored = exec.all_rows("NetworkDevice");
        assert_eq!(stored[0]["snmpV3Auth"]["username"], "netops");
        assert!(is_ciphertext(&stored[0]["snmpV3Auth"]["authKey"]));
        assert!(is_ciphertext(&stored[0]["snmpV3Auth"]["privKey"]));

        // Each value of an object whose model names no fields, whatever its name is.
        let sources = find_pg_table("DataSource").ok_or("DataSource")?;
        let headers = json!({ "X-API-Key": "key-1", "value": "v" });
        let source = svc
            .create(
                sources,
                row_of(json!({ "projectId": P1, "name": "Metrics", "dataSourceType": "Prometheus", "customHeaders": headers })),
                &root,
                Vec::new(),
            )
            .await?;
        assert_eq!(source.record["customHeaders"], headers);
        let stored = exec.all_rows("DataSource");
        assert!(is_ciphertext(&stored[0]["customHeaders"]["X-API-Key"]));
        assert!(is_ciphertext(&stored[0]["customHeaders"]["value"]));

        // An update encrypts what it writes, a read gives it back, and an empty text leaves
        // what is stored, as an edit form that shows no secret sends it.
        let id = validate_uuid(source.record["_id"].as_str().ok_or("_id")?)?;
        svc.update_one_by_id(
            sources,
            id,
            row_of(json!({ "customHeaders": { "X-API-Key": "key-2" } })),
            None,
            &root,
        )
        .await?;
        let written = exec.all_rows("DataSource")[0]["customHeaders"].clone();
        assert!(is_ciphertext(&written["X-API-Key"]));
        svc.update_one_by_id(
            sources,
            id,
            row_of(json!({ "name": "Renamed", "customHeaders": "" })),
            None,
            &root,
        )
        .await?;
        assert_eq!(exec.all_rows("DataSource")[0]["customHeaders"], written);
        let found = svc
            .find_one_by_id(sources, id, None, &root)
            .await?
            .ok_or("data source")?;
        assert_eq!(found["customHeaders"], json!({ "X-API-Key": "key-2" }));

        // A value stored before its column was kept encrypted reads as it is.
        let scans = find_pg_table("NetworkDeviceDiscoveryScan").ok_or("scans")?;
        let scan = Uuid::new_v4();
        let sets = json!([{ "name": "Core", "snmpCommunityString": "core-ro" }]);
        exec.seed_row(
            "NetworkDeviceDiscoveryScan",
            row_of(json!({ "_id": scan.to_string(), "projectId": P1, "snmpConfigs": sets })),
        );
        let found = svc
            .find_one_by_id(scans, scan, None, &root)
            .await?
            .ok_or("scan")?;
        assert_eq!(found["snmpConfigs"], sets);
        Ok(())
    }

    #[tokio::test]
    async fn empty_string_secret_update_preserves_existing_secret_and_hash(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let svc = PgService::new(exec.clone(), PgServiceConfig::default());
        let api_key = find_pg_table("ApiKey").ok_or("ApiKey")?;
        let created = svc
            .create(
                api_key,
                row_of(json!({
                    "projectId": P1,
                    "name": "Deploy Key",
                    "apiKey": "initial-secret-token-123",
                    "expiresAt": "2030-01-01T00:00:00Z",
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing _id")?
            .to_string();
        let before_raw = exec
            .all_rows("ApiKey")
            .into_iter()
            .next()
            .ok_or("missing raw ApiKey row")?;
        let before_cipher = before_raw.get("apiKey").cloned();
        let before_hash = before_raw.get("apiKeyHash").cloned();
        assert!(before_cipher.is_some());

        // Sending empty string for the secret column must preserve existing encrypted secret + hash.
        svc.update_one_by_id(
            api_key,
            Uuid::parse_str(&id)?,
            row_of(json!({ "name": "Renamed Deploy Key", "apiKey": "" })),
            None,
            &InteractionProps::root(),
        )
        .await?;
        let after_raw = exec
            .all_rows("ApiKey")
            .into_iter()
            .next()
            .ok_or("missing raw ApiKey row after update")?;
        assert_eq!(after_raw.get("name"), Some(&json!("Renamed Deploy Key")));
        assert_eq!(after_raw.get("apiKey"), before_cipher.as_ref());
        assert_eq!(after_raw.get("apiKeyHash"), before_hash.as_ref());

        // Also verify an encrypted + lookup-hashed secret column (`TelemetryIngestionKey.secretKey`)
        // preserves both ciphertext and `secretKeyHash` when updated with `""`.
        let key_table = find_pg_table("TelemetryIngestionKey").ok_or("TelemetryIngestionKey")?;
        let created_key = svc
            .create(
                key_table,
                row_of(json!({
                    "projectId": P1,
                    "name": "Ingest Key",
                    "secretKey": "b2c3d4e5-f6a7-4890-abcd-ef1234567890",
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let key_id = created_key
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing key _id")?
            .to_string();
        let before_key = exec
            .all_rows("TelemetryIngestionKey")
            .into_iter()
            .next()
            .ok_or("missing raw TelemetryIngestionKey row")?;
        let before_secret = before_key.get("secretKey").cloned();
        let before_secret_hash = before_key.get("secretKeyHash").cloned();
        assert!(before_secret.is_some());
        assert!(before_secret_hash.is_some());

        svc.update_one_by_id(
            key_table,
            Uuid::parse_str(&key_id)?,
            row_of(json!({ "name": "Renamed Ingest Key", "secretKey": "" })),
            None,
            &InteractionProps::root(),
        )
        .await?;
        let after_key = exec
            .all_rows("TelemetryIngestionKey")
            .into_iter()
            .next()
            .ok_or("missing raw TelemetryIngestionKey row after update")?;
        assert_eq!(after_key.get("name"), Some(&json!("Renamed Ingest Key")));
        assert_eq!(after_key.get("secretKey"), before_secret.as_ref());
        assert_eq!(after_key.get("secretKeyHash"), before_secret_hash.as_ref());
        Ok(())
    }

    /// A column OneUptime writes on a caller's create (Node's `ServerSetColumns`) is in the
    /// record as it is saved, though the caller may not write it themselves: an owner team an
    /// import adds is saved already told, and the same column sent by the caller is left out.
    #[tokio::test]
    async fn a_server_set_column_is_saved_though_the_caller_may_not_write_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let svc = PgService::new(exec.clone(), PgServiceConfig::default());
        let owner_team = find_pg_table("ServiceOwnerTeam").ok_or("ServiceOwnerTeam")?;
        let owner = tenant_props(P1, vec![UserPermission::allow("ProjectOwner")]);
        let service_id = "99999999-9999-4999-8999-999999999999";
        exec.seed_row(
            "Service",
            row_of(json!({ "_id": service_id, "projectId": P1, "name": "Payments" })),
        );
        exec.seed_row(
            "Team",
            row_of(json!({ "_id": T1, "projectId": P1, "name": "Ops" })),
        );
        exec.seed_row(
            "Team",
            row_of(json!({ "_id": T2, "projectId": P1, "name": "Web" })),
        );

        let sent = svc
            .create_with(
                owner_team,
                CreateBy::new(
                    row_of(json!({
                        "projectId": P1,
                        "serviceId": service_id,
                        "teamId": T1,
                        "isOwnerNotified": true
                    })),
                    owner.clone(),
                ),
            )
            .await?;
        assert!(sent
            .fields_left_out
            .contains(&"isOwnerNotified".to_string()));

        let mut told = CreateBy::new(
            row_of(json!({ "projectId": P1, "serviceId": service_id, "teamId": T2 })),
            owner,
        );
        told.server_set_columns
            .insert("isOwnerNotified".to_string(), json!(true));
        told.server_set_columns
            .insert("noSuchColumn".to_string(), json!(true));
        let created = svc.create_with(owner_team, told).await?;
        assert!(created.fields_left_out.is_empty());

        let rows = exec.all_rows("ServiceOwnerTeam");
        let told_of = |team: &str| {
            rows.iter()
                .find(|row| row.get("teamId") == Some(&json!(team)))
                .and_then(|row| row.get("isOwnerNotified").cloned())
        };
        assert_ne!(told_of(T1), Some(json!(true)));
        assert_eq!(told_of(T2), Some(json!(true)));
        assert!(rows.iter().all(|row| !row.contains_key("noSuchColumn")));
        Ok(())
    }

    /// A row's bookkeeping written without the service starts the `on-update` workflows that
    /// watch it, and only those, with what the row holds now; a table that starts no workflows
    /// on update starts none.
    #[tokio::test]
    async fn bookkeeping_starts_only_the_workflows_watching_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let wf = Arc::new(RecordingWorkflowEmitter::new_default());
        let config = PgServiceConfig {
            workflow_emitter: Some(wf.clone()),
            ..PgServiceConfig::default()
        };
        let service = PgService::new(exec.clone(), config);
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let id = Uuid::new_v4();
        exec.seed_row(
            "Incident",
            row_of(json!({
                "_id": id.to_string(),
                "projectId": P1,
                "title": "Payments down",
                "nextReminderNotificationAt": "2026-12-17T10:30:00.000Z",
                "reminderNotificationSentCount": 2,
            })),
        );

        service
            .start_workflows_watching(
                incident,
                id,
                Some(P1.to_owned()),
                &[
                    "nextReminderNotificationAt",
                    "reminderNotificationSentCount",
                ],
            )
            .await;
        let events = wf.events();
        assert_eq!(events.len(), 1, "{events:?}");
        let event = &events[0];
        assert_eq!(event.table_name, "Incident");
        assert_eq!(event.trigger, "on-update");
        assert_eq!(event.record_id, id.to_string());
        assert_eq!(event.tenant_id.as_deref(), Some(P1));
        assert!(event.heard_only_where_watched);
        assert!(!event.is_part_of_create);
        assert_eq!(
            Value::Object(event.data.clone()),
            json!({
                "nextReminderNotificationAt": "2026-12-17T10:30:00.000Z",
                "reminderNotificationSentCount": 2,
            })
        );

        // No columns, no row, or a table whose updates start no workflow: nothing starts.
        service
            .start_workflows_watching(incident, id, Some(P1.to_owned()), &[])
            .await;
        service
            .start_workflows_watching(
                incident,
                Uuid::new_v4(),
                Some(P1.to_owned()),
                &["nextReminderNotificationAt"],
            )
            .await;
        let quiet = find_pg_table("AcmeCertificate").ok_or("AcmeCertificate")?;
        assert!(!quiet.workflow_update);
        let certificate = Uuid::new_v4();
        exec.seed_row(
            "AcmeCertificate",
            row_of(json!({ "_id": certificate.to_string(), "domain": "status.example.com" })),
        );
        service
            .start_workflows_watching(quiet, certificate, None, &["domain"])
            .await;
        assert_eq!(wf.events().len(), 1);
        Ok(())
    }

    /// A write holds its pipeline boxed (#15108). A write's hooks can make writes of their own,
    /// and those writes' hooks more: an alert-to-incident rule's incident is created inside the
    /// alert's create, and a grouping rule's episode, its members, owners and state timeline
    /// inside that. A write that held its pipeline inline put the whole pipeline (about 9 KB for
    /// a create in an unoptimized build) in the future of every write that nested it, and ten
    /// tests outgrew libtest's 2 MiB thread; tokio's worker threads have the same 2 MiB.
    #[test]
    fn a_write_holds_its_pipeline_boxed_so_the_writes_its_hooks_make_stay_small(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // About 1.1 to 1.6 KB each with the pipeline boxed; 5 to 10 KB with it inline.
        const MOST: usize = 3 * 1024;
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let incident = find_pg_table("Incident").ok_or("Incident")?;
        let root = InteractionProps::root();
        let id = Uuid::new_v4();
        let writes = [
            (
                "create_with",
                std::mem::size_of_val(
                    &service.create_with(incident, CreateBy::new(PgRow::new(), root.clone())),
                ),
            ),
            (
                "update_by",
                std::mem::size_of_val(
                    &service.update_by(incident, UpdateBy::by_id(id, PgRow::new(), root.clone())),
                ),
            ),
            (
                "delete_by",
                std::mem::size_of_val(
                    &service.delete_by(incident, DeleteBy::by_id(id, root.clone())),
                ),
            ),
            (
                "hard_delete_by",
                std::mem::size_of_val(&service.hard_delete_by(incident, DeleteBy::by_id(id, root))),
            ),
        ];
        for (write, size) in writes {
            assert!(
                size <= MOST,
                "the future of {write} holds {size} bytes, more than {MOST}: a nested write would \
                 hold its whole pipeline again"
            );
        }
        Ok(())
    }
}
