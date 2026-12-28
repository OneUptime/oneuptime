//! The pictures a record's Markdown shows, handed to an API key or a signed-in person through the
//! record (Node's `MarkdownFiles`, #11256): what `GET|POST /<record>/:id/markdown-files` answers.
//!
//! A picture pasted into Markdown is a private file of the record's project. Its address opens it
//! only for a person signed in to the project, so a program reads it through the record that shows
//! it. What it is handed is decided in this order:
//!
//! 1. The record is read as the caller: one they may not read is not there for them.
//! 2. Only the Markdown they may read is looked in: the record's Markdown columns, then its
//!    Markdown custom fields.
//! 3. Each address that Markdown holds is looked up among the files of the record's own project
//!    alone: one copied from another project, a deleted file and a made-up address read as no
//!    file. So does a private file of a project the caller may not open.
//! 4. A picture is handed out when it holds what its type says, within the limits on one file, on
//!    the number of files and on their total. Its bytes are read only then: the first query reads
//!    names, sizes and first bytes. An SVG can carry script, so it is never handed out.
//!
//! The rest of what the Markdown shows is listed as left out, with the reason.

use std::collections::{HashMap, HashSet};
use std::fmt;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ou_crypto::sha256_hex;
use ou_db_pg::{
    can_show_markdown_files, custom_field_definition_table, extract_uuid, markdown_columns,
    DbError, InteractionProps, PgService, PostgresErrorTranslator, CUSTOM_FIELDS_COLUMN,
};
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::js::is_js_whitespace;

/// Maximum size of a single inline image handed out (10 MiB, `MARKDOWN_FILE_MAX_SIZE_IN_BYTES`).
pub const MARKDOWN_FILE_MAX_SIZE_IN_BYTES: usize = 10 * 1024 * 1024;

/// Maximum combined bytes of all inline images in one read (10 MiB, `MARKDOWN_FILES_MAX_TOTAL_SIZE_IN_BYTES`).
pub const MARKDOWN_FILES_MAX_TOTAL_SIZE_IN_BYTES: usize = 10 * 1024 * 1024;

/// Maximum number of inline images handed out in one read (`MARKDOWN_FILES_MAX_COUNT`).
pub const MARKDOWN_FILES_MAX_COUNT: usize = 20;

/// Maximum number of distinct image tokens looked up per record (`MARKDOWN_FILES_MAX_REFERENCES`).
pub const MARKDOWN_FILES_MAX_REFERENCES: usize = 100;

/// Maximum length of a valid `File.imageAccessToken` (matches column `varchar(100)`).
const MAX_IMAGE_ACCESS_TOKEN_LEN: usize = 100;

/// What the address of every picture pasted into Markdown holds before its token.
const IMAGE_ADDRESS_SEGMENT: &str = "/file/image/access-token/";

/// How many digits of the token's digest an email names the picture by.
const CONTENT_ID_DIGITS: usize = 24;

/// Why a file the Markdown shows was not handed out (`MarkdownFileLeftOutReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MarkdownFileLeftOutReason {
    /// No file of the record's project has this address.
    NotFound,
    /// Not a raster picture (an SVG, a PDF), or not what its type says.
    NotAPicture,
    /// Larger than [`MARKDOWN_FILE_MAX_SIZE_IN_BYTES`].
    TooLarge,
    /// It would take the read past [`MARKDOWN_FILES_MAX_TOTAL_SIZE_IN_BYTES`].
    OverTotalSize,
    /// The read already holds [`MARKDOWN_FILES_MAX_COUNT`] files.
    TooMany,
}

impl MarkdownFileLeftOutReason {
    /// The reason in words (`MARKDOWN_FILE_LEFT_OUT_MESSAGES`).
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotFound => "No file of this project has this address. It may have been deleted, or copied from another project.",
            Self::NotAPicture => "Only pictures such as PNG, JPEG, GIF and WebP are handed out. An SVG can carry script, so it is left out.",
            Self::TooLarge => "It is larger than 10\u{a0}MB, the most one file may be.",
            Self::OverTotalSize => "With the files before it, it would come to more than 10\u{a0}MB, the most one read hands out.",
            Self::TooMany => "The record shows more than 20 files. Only the first 20 pictures are handed out.",
        }
    }
}

/// One picture a record's Markdown shows, handed out (`MarkdownFile`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkdownFile {
    /// As it was uploaded: `screenshot.png`.
    pub name: String,
    /// Its type: `image/png`.
    pub mime_type: String,
    /// How many bytes it is.
    pub size_in_bytes: usize,
    /// Its bytes, in base64.
    pub base64: String,
    /// The ID it goes by in an email that shows it inline (`cid:<contentId>`), the same from any
    /// record. Made from its token, which itself never goes out with the email.
    pub content_id: String,
    /// Every address the Markdown shows it by, as written there.
    pub urls: Vec<String>,
    /// The fields that show it: a column (`description`) or a custom field's name.
    pub fields: Vec<String>,
}

/// One file a record's Markdown shows that was not handed out (`MarkdownFileLeftOut`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MarkdownFileLeftOut {
    /// As it was uploaded. None when no file of the project has the address.
    pub name: Option<String>,
    /// Every address the Markdown shows it by, as written there.
    pub urls: Vec<String>,
    /// The fields that show it.
    pub fields: Vec<String>,
    /// Why it was left out.
    pub reason: MarkdownFileLeftOutReason,
    /// Why, in words.
    pub message: &'static str,
}

/// What a read of the files a record's Markdown shows answers (`MarkdownFilesResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkdownFiles {
    /// The pictures handed out, in the order the record shows them.
    pub files: Vec<MarkdownFile>,
    /// The files it shows that were not.
    pub left_out: Vec<MarkdownFileLeftOut>,
}

/// A file a record's Markdown shows, before it is looked up (`MarkdownFileReference`).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MarkdownFileReference {
    /// The token that addresses the file.
    pub token: String,
    /// Every address the Markdown shows it by, as written there.
    pub urls: Vec<String>,
    /// The fields that show it.
    pub fields: Vec<String>,
}

impl fmt::Debug for MarkdownFileReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MarkdownFileReference")
            .field("token", &"[REDACTED]")
            .field("url_count", &self.urls.len())
            .field("fields", &self.fields)
            .finish()
    }
}

impl MarkdownFileReference {
    /// This file as one left out for `reason`: with its `name`, where the caller may know it.
    pub fn left_out(
        self,
        reason: MarkdownFileLeftOutReason,
        name: Option<&str>,
    ) -> MarkdownFileLeftOut {
        MarkdownFileLeftOut {
            name: name.map(str::to_string),
            urls: self.urls,
            fields: self.fields,
            reason,
            message: reason.message(),
        }
    }
}

/// Where the address whose path starts at the end of `before` starts: at its `http://` or
/// `https://`, unless a space, a quote or a bracket stands between the two.
fn address_start(before: &str) -> usize {
    let ends_an_address = |c: char| is_js_whitespace(c) || "\"'<>()[]".contains(c);
    let run = before
        .char_indices()
        .rev()
        .find(|(_, c)| ends_an_address(*c))
        .map_or(0, |(at, c)| at + c.len_utf8());
    ["https://", "http://"]
        .iter()
        .filter_map(|scheme| before[run..].find(scheme))
        .min()
        .map_or(before.len(), |at| run + at)
}

/// Every picture's address `markdown` holds, after its token, in the order written
/// (`readMarkdownImageReferences`): the address as written, whole (`https://host/path/file/...`)
/// or as a path alone.
fn image_addresses(markdown: &str) -> Vec<(&str, &str)> {
    let mut addresses = Vec::new();
    // Where the address before this one ended, and where to look for the next.
    let (mut ended, mut from) = (0, 0);
    while let Some(at) = markdown[from..].find(IMAGE_ADDRESS_SEGMENT) {
        let segment = from + at;
        let token = segment + IMAGE_ADDRESS_SEGMENT.len();
        let is_hex = |byte: &u8| byte.is_ascii_hexdigit();
        let end = token + markdown[token..].bytes().take_while(is_hex).count();
        from = end;
        if end > token {
            let start = ended + address_start(&markdown[ended..segment]);
            addresses.push((&markdown[token..end], &markdown[start..end]));
            ended = end;
        }
    }
    addresses
}

/// The files `sources` show, each a field and the Markdown it holds: each file once, in the order
/// the fields show them, naming every address and every field that shows it
/// (`collectMarkdownFileReferences`).
fn collect_markdown_file_references<'a>(
    sources: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Vec<MarkdownFileReference> {
    let mut references: Vec<MarkdownFileReference> = Vec::new();
    let mut by_token: HashMap<&str, usize> = HashMap::new();
    let (mut known_urls, mut known_fields) = (HashSet::new(), HashSet::new());
    for (field, markdown) in sources {
        for (token, url) in image_addresses(markdown) {
            let at = *by_token.entry(token).or_insert(references.len());
            if at == references.len() {
                references.push(MarkdownFileReference {
                    token: token.to_string(),
                    ..MarkdownFileReference::default()
                });
            }
            let Some(reference) = references.get_mut(at) else {
                continue;
            };
            if known_urls.insert((at, url)) {
                reference.urls.push(url.to_string());
            }
            if known_fields.insert((at, field)) {
                reference.fields.push(field.to_string());
            }
        }
    }
    references
}

/// Reads the files of a project that its records' Markdown shows.
#[async_trait]
pub trait MarkdownFilesResolver: Send + Sync {
    /// The names of the project's Markdown custom fields that the table `definitions` defines, in
    /// the order they were made. Read as OneUptime: which fields are Markdown is the project's
    /// setup, not the caller's data.
    async fn markdown_custom_fields(
        &self,
        definitions: &'static str,
        project_id: Uuid,
    ) -> Result<Vec<String>, DbError>;

    /// Each file `references` name, looked up among those of the project `project_id`: handed out
    /// to the caller `props` name, or left out with the reason, in the order given.
    async fn hand_out(
        &self,
        references: Vec<MarkdownFileReference>,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<MarkdownFiles, DbError>;
}

/// What a record that is not there for the caller is answered with.
pub fn record_not_found(table: &PgTableDescriptor) -> DbError {
    let kind = match table.singular_name {
        "" => "Record",
        singular => singular,
    };
    DbError::NotFound(format!("{kind} not found."))
}

/// The files the Markdown of `table`'s record `record_id` shows, as the caller `props` name may
/// have them (`MarkdownFiles.readRecordFiles`). A record that does not exist, or that they may not
/// read, is not found; a caller who may not read the table at all is refused as any read of it is.
pub async fn read_record_files(
    service: &PgService,
    files: &dyn MarkdownFilesResolver,
    table: &'static PgTableDescriptor,
    record_id: Uuid,
    props: &InteractionProps,
) -> Result<MarkdownFiles, DbError> {
    let not_found = || record_not_found(table);
    let tenant_column = table
        .tenant_column
        .filter(|_| can_show_markdown_files(table))
        .ok_or_else(not_found)?;
    let columns = markdown_columns(table);
    let definitions = custom_field_definition_table(table);

    let selected = |column: &str| (column.to_string(), Value::Bool(true));
    let shown_in = columns.iter().copied();
    let shown_in: Map<String, Value> = shown_in
        .chain(definitions.map(|_| CUSTOM_FIELDS_COLUMN))
        .map(selected)
        .collect();
    let rbac = service.rbac();
    let mut select = rbac.without_unreadable_columns(table, &shown_in, props);
    select.extend(["_id", tenant_column].map(selected));
    let record = service
        .find_one_by_id(table, record_id, Some(&select), props)
        .await?
        .ok_or_else(not_found)?;
    let project_id = record
        .get(tenant_column)
        .and_then(|id| extract_uuid(id).ok())
        .ok_or_else(not_found)?;
    // Asked for in one project, a record of another is not there, for a server admin either.
    let asked_in = props.normalized_tenant_id().filter(|_| !props.is_root);
    if asked_in.is_some_and(|project| project != project_id.to_string()) {
        return Err(not_found());
    }

    let custom_fields = record.get(CUSTOM_FIELDS_COLUMN).and_then(Value::as_object);
    let field_names = match (definitions, custom_fields) {
        (Some(definitions), Some(_)) => {
            files
                .markdown_custom_fields(definitions, project_id)
                .await?
        }
        _ => Vec::new(),
    };
    let in_columns = columns.iter().map(|column| (*column, record.get(*column)));
    let in_fields = field_names.iter().map(|name| {
        let held = custom_fields.and_then(|fields| fields.get(name));
        (name.as_str(), held)
    });
    let sources = in_columns
        .chain(in_fields)
        .filter_map(|(field, held)| Some((field, held?.as_str()?)));
    let references = collect_markdown_file_references(sources);
    if references.is_empty() {
        return Ok(MarkdownFiles::default());
    }
    files.hand_out(references, project_id, props).await
}

/// The ID the file `token` addresses goes by in an email that shows it inline
/// (`MarkdownFiles.getContentId`).
fn content_id(token: &str) -> String {
    let digest = sha256_hex(token.as_bytes());
    format!("image-{}", &digest[..CONTENT_ID_DIGITS.min(digest.len())])
}

/// Whether the caller may see the private files of `project_id` (`RelatedFileAccess.mayRead`):
/// they hold permissions there (with SSO sign-in satisfied), or are OneUptime itself or a server
/// admin.
fn may_open_project(props: &InteractionProps, project_id: Uuid) -> bool {
    props.is_root
        || props.is_master_admin
        || props
            .tenant_access(&project_id.to_string())
            .is_some_and(|access| !access.is_sso_sign_in_awaited)
}

/// What deciding whether to hand a picture out reads of it: its first bytes, never all of them
/// (every signature below is within the first 12).
const IMAGE_FACTS_SQL: &str = r#"
SELECT "imageAccessToken", "_id", "name", "fileType", "isPublic",
       octet_length("file")::bigint, substring("file" FROM 1 FOR 64)
FROM "File"
WHERE "imageAccessToken" = ANY($1::text[])
  AND "projectId" = $2::uuid
  AND "deletedAt" IS NULL
"#;

/// The bytes of the pictures handed out.
const FILE_BYTES_SQL: &str = r#"
SELECT "_id", "file"
FROM "File"
WHERE "_id" = ANY($1::uuid[])
  AND "projectId" = $2::uuid
  AND "deletedAt" IS NULL
"#;

const PNG_SIGNATURE: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const JPEG_SIGNATURE: &[u8] = &[0xff, 0xd8, 0xff];
const ICO_SIGNATURE: &[u8] = &[0x00, 0x00, 0x01, 0x00];
const TIFF_LE_SIGNATURE: &[u8] = &[0x49, 0x49, 0x2a, 0x00];
const TIFF_BE_SIGNATURE: &[u8] = &[0x4d, 0x4d, 0x00, 0x2a];
const AVIF_BRANDS: &[&[u8; 4]] = &[b"avif", b"avis", b"mif1", b"msf1"];
const HEIC_BRANDS: &[&[u8; 4]] = &[
    b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs", b"mif1", b"msf1",
];

/// Returns `true` when `token` matches Node's `IMAGE_ACCESS_TOKEN_REGEX` (`^[a-fA-F0-9]{1,100}$`).
pub fn is_valid_image_access_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= MAX_IMAGE_ACCESS_TOKEN_LEN
        && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Normalizes a stored `File.fileType` to one of Node's safe raster
/// `MARKDOWN_FILE_TYPES`, resolving legacy aliases (`image/jpg`, `image/pjpeg`,
/// `image/vnd.microsoft.icon`, `image/x-ms-bmp`). Returns `None` for SVG,
/// documents, or unknown MIME types.
pub fn canonical_raster_image_mime(file_type: &str) -> Option<&'static str> {
    let normalized = file_type.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "image/png" => Some("image/png"),
        "image/jpeg" | "image/jpg" | "image/pjpeg" => Some("image/jpeg"),
        "image/gif" => Some("image/gif"),
        "image/webp" => Some("image/webp"),
        "image/bmp" | "image/x-ms-bmp" => Some("image/bmp"),
        "image/tiff" => Some("image/tiff"),
        "image/avif" => Some("image/avif"),
        "image/heic" => Some("image/heic"),
        "image/x-icon" | "image/vnd.microsoft.icon" => Some("image/x-icon"),
        _ => None,
    }
}

/// Checks whether a file's leading bytes match `canonical_mime`'s magic signature
/// (matching `isFileContentOfType` in `FileContentCheck.ts`).
pub fn matches_raster_image_content(canonical_mime: &str, head: &[u8], size: usize) -> bool {
    if size == 0 || head.is_empty() {
        return false;
    }
    match canonical_mime {
        "image/png" => head.starts_with(PNG_SIGNATURE),
        "image/jpeg" => head.starts_with(JPEG_SIGNATURE),
        "image/gif" => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        "image/webp" => head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP",
        "image/bmp" => head.starts_with(b"BM"),
        "image/tiff" => head.starts_with(TIFF_LE_SIGNATURE) || head.starts_with(TIFF_BE_SIGNATURE),
        "image/avif" => is_heif_brand(head, AVIF_BRANDS),
        "image/heic" => is_heif_brand(head, HEIC_BRANDS),
        "image/x-icon" => head.starts_with(ICO_SIGNATURE),
        _ => false,
    }
}

fn is_heif_brand(head: &[u8], brands: &[&[u8; 4]]) -> bool {
    if head.len() < 12 || &head[4..8] != b"ftyp" {
        return false;
    }
    let major = &head[8..12];
    brands.iter().any(|brand| brand.as_slice() == major)
}

/// A picture of the project, as [`IMAGE_FACTS_SQL`] reads it.
#[derive(Debug)]
struct ProjectImage {
    file_id: Uuid,
    name: String,
    file_type: String,
    is_public: bool,
    size_in_bytes: usize,
    head: Vec<u8>,
}

/// Reads the pictures from the `File` table.
#[derive(Debug, Clone)]
pub struct PgMarkdownFilesResolver {
    pool: PgPool,
    max_file_bytes: usize,
    max_total_bytes: usize,
    max_count: usize,
    max_references: usize,
}

impl PgMarkdownFilesResolver {
    /// Creates a resolver using `pool` with Node's default `MarkdownFiles` limits.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            max_file_bytes: MARKDOWN_FILE_MAX_SIZE_IN_BYTES,
            max_total_bytes: MARKDOWN_FILES_MAX_TOTAL_SIZE_IN_BYTES,
            max_count: MARKDOWN_FILES_MAX_COUNT,
            max_references: MARKDOWN_FILES_MAX_REFERENCES,
        }
    }

    /// Overrides byte and count limits (useful for tests exercising boundary caps).
    #[must_use]
    pub fn with_limits(
        mut self,
        max_file_bytes: usize,
        max_total_bytes: usize,
        max_count: usize,
        max_references: usize,
    ) -> Self {
        self.max_file_bytes = max_file_bytes;
        self.max_total_bytes = max_total_bytes;
        self.max_count = max_count;
        self.max_references = max_references;
        self
    }

    /// The type `image` is handed out as once the read holds `count` files of `total` bytes, or
    /// why it is left out (`getMarkdownFileLeftOutReason`).
    fn picture_type(
        &self,
        image: &ProjectImage,
        count: usize,
        total: usize,
    ) -> Result<&'static str, MarkdownFileLeftOutReason> {
        let mime_type = canonical_raster_image_mime(&image.file_type)
            .filter(|kind| matches_raster_image_content(kind, &image.head, image.size_in_bytes))
            .ok_or(MarkdownFileLeftOutReason::NotAPicture)?;
        if image.size_in_bytes > self.max_file_bytes {
            return Err(MarkdownFileLeftOutReason::TooLarge);
        }
        if count >= self.max_count {
            return Err(MarkdownFileLeftOutReason::TooMany);
        }
        if total.saturating_add(image.size_in_bytes) > self.max_total_bytes {
            return Err(MarkdownFileLeftOutReason::OverTotalSize);
        }
        Ok(mime_type)
    }

    /// The project's pictures `references` address, by token.
    async fn images(
        &self,
        references: &[MarkdownFileReference],
        project_id: Uuid,
    ) -> Result<HashMap<String, ProjectImage>, DbError> {
        let tokens = references.iter().map(|reference| reference.token.as_str());
        let tokens: Vec<&str> = tokens.filter(|t| is_valid_image_access_token(t)).collect();
        type Row = (String, Uuid, String, String, bool, i64, Vec<u8>);
        let rows: Vec<Row> = sqlx::query_as(IMAGE_FACTS_SQL)
            .bind(&tokens)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
        let images =
            rows.into_iter()
                .map(|(token, file_id, name, file_type, is_public, size, head)| {
                    let image = ProjectImage {
                        file_id,
                        name,
                        file_type,
                        is_public,
                        size_in_bytes: usize::try_from(size).unwrap_or(usize::MAX),
                        head,
                    };
                    (token, image)
                });
        Ok(images.collect())
    }

    /// The bytes of the project's files `file_ids`, by ID.
    async fn bytes(
        &self,
        file_ids: &[Uuid],
        project_id: Uuid,
    ) -> Result<HashMap<Uuid, Vec<u8>>, DbError> {
        if file_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(FILE_BYTES_SQL)
            .bind(file_ids)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
        Ok(rows.into_iter().collect())
    }
}

#[async_trait]
impl MarkdownFilesResolver for PgMarkdownFilesResolver {
    async fn markdown_custom_fields(
        &self,
        definitions: &'static str,
        project_id: Uuid,
    ) -> Result<Vec<String>, DbError> {
        // The table's name is one of the schema's own.
        let sql = format!(
            r#"SELECT "name" FROM "{definitions}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "customFieldType" = 'Markdown' AND "name" <> ''
               ORDER BY "createdAt", "name""#
        );
        sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some(definitions)))
    }

    async fn hand_out(
        &self,
        mut references: Vec<MarkdownFileReference>,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<MarkdownFiles, DbError> {
        // The rest are never looked up.
        let rest = references.split_off(references.len().min(self.max_references));
        let images = self.images(&references, project_id).await?;
        let may_open = may_open_project(props, project_id);

        let mut answer = MarkdownFiles::default();
        let mut kept = Vec::new();
        let mut total: usize = 0;
        for reference in references {
            let image = images.get(&reference.token);
            let Some(image) = image.filter(|image| may_open || image.is_public) else {
                let left_out = reference.left_out(MarkdownFileLeftOutReason::NotFound, None);
                answer.left_out.push(left_out);
                continue;
            };
            match self.picture_type(image, kept.len(), total) {
                Ok(mime_type) => {
                    total = total.saturating_add(image.size_in_bytes);
                    kept.push((reference, image, mime_type));
                }
                Err(reason) => {
                    let left_out = reference.left_out(reason, Some(&image.name));
                    answer.left_out.push(left_out);
                }
            }
        }
        let too_many =
            |rest: MarkdownFileReference| rest.left_out(MarkdownFileLeftOutReason::TooMany, None);
        answer.left_out.extend(rest.into_iter().map(too_many));

        let file_ids: Vec<Uuid> = kept.iter().map(|(_, image, _)| image.file_id).collect();
        let mut bytes = self.bytes(&file_ids, project_id).await?;
        for (reference, image, mime_type) in kept {
            // Deleted between the two reads.
            let Some(bytes) = bytes.remove(&image.file_id) else {
                let left_out = reference.left_out(MarkdownFileLeftOutReason::NotFound, None);
                answer.left_out.push(left_out);
                continue;
            };
            answer.files.push(MarkdownFile {
                name: image.name.clone(),
                mime_type: mime_type.to_string(),
                size_in_bytes: bytes.len(),
                base64: BASE64_STD.encode(&bytes),
                content_id: content_id(&reference.token),
                urls: reference.urls,
                fields: reference.fields,
            });
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Node's own expression reads in each text (`IMAGE_ADDRESS_REGEX`).
    #[test]
    fn an_address_is_read_back_to_where_it_starts() {
        const ALONE: &str = "/file/image/access-token/ab12";
        let read = |markdown: &str| {
            let addresses = image_addresses(markdown);
            let written = |(token, url): &(&str, &str)| format!("{token} {url}");
            addresses.iter().map(written).collect::<Vec<_>>()
        };
        let whole = |host: &str| format!("https://{host}{ALONE}");
        assert_eq!(
            read(&format!(
                "![a]({}?w=100) and ![b]({ALONE})",
                whole("example.com/one")
            )),
            [
                format!("ab12 {}", whole("example.com/one")),
                format!("ab12 {ALONE}")
            ]
        );
        for (markdown, url) in [
            (format!("http://{}", whole("example.com")), None),
            (format!("see https://a.example b{ALONE}"), Some(ALONE)),
            (format!("\"https://a.example\"{ALONE}"), Some(ALONE)),
            (format!("https:/{ALONE}"), Some(ALONE)),
            (format!("https://a.example\u{feff}x{ALONE}"), Some(ALONE)),
            (format!("https://a.example\u{85}x{ALONE}"), None),
            (
                format!("https://a.example/file/image/access-token/!{ALONE}"),
                None,
            ),
        ] {
            let url = url.unwrap_or(&markdown);
            assert_eq!(read(&markdown), [format!("ab12 {url}")], "{markdown}");
        }
        let two = format!("{}{}", whole("a.example"), whole("b.example"));
        let urls = ["a.example", "b.example"].map(|host| format!("ab12 {}", whole(host)));
        // The digits of the first end where the second begins.
        assert_eq!(read(&two), urls);
        let none =
            "/file/image/access-token/! /file/image/access-token/ /file/image/access-token/zz";
        assert_eq!(read(none), Vec::<String>::new());
    }

    #[test]
    fn a_file_shown_twice_is_one_file_that_names_every_address_and_field() {
        let whole = "https://example.com/file/image/access-token/ab12";
        let description =
            format!("![a]({whole}) ![b](/file/image/access-token/cd34) ![a]({whole})");
        let sources = [
            ("description", description.as_str()),
            ("Evidence", "![a](/file/image/access-token/ab12)"),
            // Another token: letters count as they are written.
            ("Notes", "![A](/file/image/access-token/AB12)"),
        ];
        let named = |token: &str, urls: &[&str], fields: &[&str]| MarkdownFileReference {
            token: token.to_string(),
            urls: urls.iter().map(|url| url.to_string()).collect(),
            fields: fields.iter().map(|field| field.to_string()).collect(),
        };
        assert_eq!(
            collect_markdown_file_references(sources),
            [
                named(
                    "ab12",
                    &[whole, "/file/image/access-token/ab12"],
                    &["description", "Evidence"]
                ),
                named("cd34", &["/file/image/access-token/cd34"], &["description"]),
                named("AB12", &["/file/image/access-token/AB12"], &["Notes"]),
            ]
        );
    }

    #[test]
    fn many_images_of_a_text_are_read_in_a_time_in_line_with_their_number() {
        let tokens: Vec<String> = (0..300_000).map(|n| format!("{n:032x}")).collect();
        let image = |token: &String| format!("![](/file/image/access-token/{token}) ");
        let text: String = tokens.iter().chain(&tokens[..1]).map(image).collect();
        let read = collect_markdown_file_references([("description", text.as_str())]);
        assert!(read.iter().map(|file| &file.token).eq(&tokens));
    }

    #[test]
    fn an_email_names_a_picture_without_its_token() {
        assert_eq!(content_id("cafe0001"), "image-47f78223f4a72055f0547cf5");
    }

    #[test]
    fn validates_hex_image_access_tokens() {
        assert!(is_valid_image_access_token("a0b1c2d3e4f5A9"));
        assert!(!is_valid_image_access_token(""));
        assert!(!is_valid_image_access_token("not-hex!"));
        assert!(!is_valid_image_access_token(&"a".repeat(101)));
        assert!(is_valid_image_access_token(&"f".repeat(100)));
    }

    #[test]
    fn canonicalizes_safe_raster_mimes_and_rejects_svg_or_html() {
        assert_eq!(canonical_raster_image_mime("image/png"), Some("image/png"));
        assert_eq!(
            canonical_raster_image_mime(" IMAGE/JPG "),
            Some("image/jpeg")
        );
        assert_eq!(
            canonical_raster_image_mime("image/pjpeg"),
            Some("image/jpeg")
        );
        assert_eq!(
            canonical_raster_image_mime("image/vnd.microsoft.icon"),
            Some("image/x-icon")
        );
        assert_eq!(
            canonical_raster_image_mime("image/x-ms-bmp"),
            Some("image/bmp")
        );
        assert_eq!(canonical_raster_image_mime("image/svg+xml"), None);
        assert_eq!(canonical_raster_image_mime("text/html"), None);
        assert_eq!(canonical_raster_image_mime("application/pdf"), None);
    }

    #[test]
    fn checks_raster_magic_bytes_and_rejects_spoofed_headers() {
        assert!(matches_raster_image_content(
            "image/png",
            PNG_SIGNATURE,
            PNG_SIGNATURE.len()
        ));
        assert!(!matches_raster_image_content("image/png", b"<html>", 6));
        assert!(!matches_raster_image_content("image/png", PNG_SIGNATURE, 0));

        assert!(matches_raster_image_content(
            "image/jpeg",
            &[0xff, 0xd8, 0xff, 0xe0],
            4
        ));
        assert!(matches_raster_image_content("image/gif", b"GIF89a...", 9));
        assert!(matches_raster_image_content(
            "image/webp",
            b"RIFF\x00\x00\x00\x00WEBP",
            12
        ));
        assert!(!matches_raster_image_content(
            "image/webp",
            b"RIFF\x00\x00\x00\x00AVI ",
            12
        ));
        assert!(matches_raster_image_content("image/bmp", b"BM\x00\x00", 4));
        assert!(matches_raster_image_content(
            "image/tiff",
            TIFF_LE_SIGNATURE,
            4
        ));
        assert!(matches_raster_image_content(
            "image/tiff",
            TIFF_BE_SIGNATURE,
            4
        ));
        assert!(matches_raster_image_content(
            "image/avif",
            b"\x00\x00\x00\x1cftypavif",
            12
        ));
        assert!(matches_raster_image_content(
            "image/heic",
            b"\x00\x00\x00\x1cftypheic",
            12
        ));
        assert!(!matches_raster_image_content(
            "image/avif",
            b"\x00\x00\x00\x1cftypmp42",
            12
        ));
        assert!(matches_raster_image_content(
            "image/x-icon",
            ICO_SIGNATURE,
            4
        ));
        assert!(!matches_raster_image_content("image/svg+xml", b"<svg>", 5));
        assert!(!matches_raster_image_content("image/gif", b"NOPE", 4));
        assert_eq!(canonical_raster_image_mime("image/gif"), Some("image/gif"));
        assert_eq!(
            canonical_raster_image_mime("image/webp"),
            Some("image/webp")
        );
        assert_eq!(
            canonical_raster_image_mime("image/tiff"),
            Some("image/tiff")
        );
        assert_eq!(
            canonical_raster_image_mime("image/avif"),
            Some("image/avif")
        );
        assert_eq!(
            canonical_raster_image_mime("image/heic"),
            Some("image/heic")
        );
    }

    #[test]
    fn markdown_file_reference_debug_redacts_token() {
        let reference = MarkdownFileReference {
            token: "secret-image-access-token".to_string(),
            urls: vec!["/file/image/secret-image-access-token".to_string()],
            fields: vec!["description".to_string()],
        };
        let debug = format!("{reference:?}");
        assert!(debug.contains("token: \"[REDACTED]\""), "{debug}");
        assert!(debug.contains("url_count: 1"), "{debug}");
        assert!(
            !debug.contains("secret-image-access-token"),
            "Debug must redact MarkdownFileReference token and token-bearing urls: {debug}"
        );
    }

    #[test]
    fn may_open_project_refuses_sso_awaited_projects() {
        let project = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
        let mut awaited = InteractionProps::for_user("user-1", None::<String>);
        awaited.user_tenant_access_permission.insert(
            project.to_string(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![ou_db_pg::UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: true,
            },
        );
        assert!(!may_open_project(&awaited, project));

        let mut satisfied = awaited.clone();
        if let Some(access) = satisfied
            .user_tenant_access_permission
            .get_mut(&project.to_string())
        {
            access.is_sso_sign_in_awaited = false;
        }
        assert!(may_open_project(&satisfied, project));
        assert!(may_open_project(&InteractionProps::root(), project));
        assert!(may_open_project(
            &InteractionProps::master_admin(Some("admin-1")),
            project
        ));
    }
}
