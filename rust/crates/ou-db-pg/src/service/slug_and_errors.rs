//! Slug generation, PostgreSQL error translation, list-change parsing, and list moves.

use super::ListPlace;
use crate::metadata::{list_relation_columns, ListOrderSpec};
use crate::props::DbError;
use crate::query::{extract_uuid, EXAMPLE_UUID};
use ou_schema_ir::PgTableDescriptor;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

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
pub(super) fn slugify_char_map() -> &'static HashMap<char, String> {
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
pub(super) fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `Faker.generateName()`: 10 characters picked from `a-z`, `A-Z` and `0-9`.
pub(super) fn random_name() -> String {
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
/// `PostgresErrorTranslator.ts` answers with, word for word, `22001` into a 400 of its own, and
/// `57014` into a query timeout.
/// The values Postgres names in `DETAIL` are never read or echoed: they are another row's data.
/// Anything else, a refusal Node leaves as it is included, stays a server error.
#[derive(Debug, Clone, Copy)]
pub struct PostgresErrorTranslator;

const FOREIGN_KEY_VIOLATION: &str = "23503";
const UNIQUE_VIOLATION: &str = "23505";
const INVALID_TEXT_REPRESENTATION: &str = "22P02";
const TEXT_TOO_LONG: &str = "22001";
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
            Some(TEXT_TOO_LONG) => Some(Self::translate_too_long(info)),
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

    /// A text longer than its column holds. Postgres names the length and not the column:
    ///   value too long for type character varying(100)
    fn translate_too_long(info: &PgDriverErrorInfo) -> DbError {
        let longest = (info.message.rsplit_once('('))
            .and_then(|(_, rest)| rest.strip_suffix(')')?.parse::<u32>().ok());
        DbError::BadData(match longest {
            Some(longest) => format!(
                "A text in this request is too long: it can be at most {longest} characters long. Shorten it and try again."
            ),
            None => "A text in this request is too long. Shorten it and try again.".to_string(),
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
pub(super) fn table_name_from_detail(detail: &str) -> Option<&str> {
    detail.match_indices("table \"").find_map(|(at, marker)| {
        let (name, _) = detail[at + marker.len()..].split_once('"')?;
        (!name.is_empty()).then_some(name)
    })
}

/// The columns of a unique `DETAIL`, read up to the `)=` that ends them so the values after
/// it are never read: `Key ("projectId", name)=(...)` gives `["projectId", "name"]`.
/// Postgres quotes an identifier only when it needs to, so both forms turn up.
pub(super) fn column_names_from_detail(detail: &str) -> Vec<String> {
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
pub(super) fn humanize_table_name(name: &str) -> String {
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
pub(super) fn humanize_column_name(name: &str) -> String {
    let humanized = humanize_table_name(name);
    let mut chars = humanized.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => humanized,
    }
}

/// Splits a run of capitals from the capitalised word that follows it, `"AIAgent"` ->
/// `"AI Agent"`, leaving a run that ends a word whole (`splitCapitalRunsBeforeWords`).
pub(super) fn split_capital_runs_before_words(text: &str) -> String {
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
pub(super) fn sent_whole_and_by_entry_message(col: &str) -> String {
    format!(
        "{col} is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList."
    )
}

pub(super) fn extract_list_entry_id(val: &Value) -> Option<Uuid> {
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
pub(super) fn move_of_held_list(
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
