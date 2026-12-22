//! PostgreSQL-backed [`MarkdownFilesResolver`] reading inline Markdown images
//! from Node's `"File"` table (`FileService.getProjectImagesByToken` +
//! `FileService.getProjectFileBytes` + `MarkdownFiles` limits & magic-byte
//! verification).
//!
//! Security and performance invariants (matching `MarkdownFiles.ts` &
//! `FileContentCheck.ts`):
//! - Every lookup is strictly scoped to the record's project (`"projectId" = $2`)
//!   and `"deletedAt" IS NULL`. Without a project ID, every token is left out.
//! - Only safe raster picture MIME types are handed out — never SVG, HTML, or
//!   documents — and the file's leading bytes (`substring("file" FROM 1 FOR 64)`)
//!   must match the declared MIME type's magic bytes before full bytes are read.
//! - Phase 1 reads only metadata, `octet_length("file")`, and the first 64 bytes
//!   so oversized, invalid, or cross-tenant blobs are never loaded into memory.
//! - Phase 2 reads full `"file"` bytes in one query only for the kept files
//!   within per-file (10 MiB), total (10 MiB), count (20), and lookup (100) caps.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ou_db_pg::{DbError, InteractionProps, PostgresErrorTranslator};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::router::{MarkdownFileEntry, MarkdownFilesResolver};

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

/// Leading bytes inspected in Phase 1 (all raster signatures check <= 12 bytes).
const HEAD_BYTES_SQL: &str = r#"
SELECT
    "_id",
    "name",
    "fileType",
    "imageAccessToken",
    COALESCE(octet_length("file"), 0)::bigint AS "size",
    COALESCE(substring("file" FROM 1 FOR 64), ''::bytea) AS "head"
FROM "File"
WHERE "imageAccessToken" = ANY($1::text[])
  AND "projectId" = $2::uuid
  AND "deletedAt" IS NULL
"#;

/// Phase 2 query fetching full bytes only for validated, within-budget files.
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

#[derive(Debug)]
struct ProjectImageFacts {
    file_id: Uuid,
    name: String,
    file_type: String,
    size_in_bytes: usize,
    head: Vec<u8>,
}

/// PostgreSQL-backed [`MarkdownFilesResolver`] reading inline Markdown images
/// from Node's `"File"` table.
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

    async fn fetch_facts(
        &self,
        tokens: &[String],
        project_id: Uuid,
    ) -> Result<HashMap<String, ProjectImageFacts>, DbError> {
        let mut seen = HashSet::with_capacity(tokens.len());
        let valid_tokens: Vec<String> = tokens
            .iter()
            .filter(|token| is_valid_image_access_token(token) && seen.insert((*token).clone()))
            .cloned()
            .collect();
        if valid_tokens.is_empty() {
            return Ok(HashMap::new());
        }

        let rows = sqlx::query(HEAD_BYTES_SQL)
            .bind(&valid_tokens)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;

        let mut facts = HashMap::with_capacity(rows.len());
        for row in rows {
            let file_id: Uuid = row
                .try_get("_id")
                .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
            let token: Option<String> = row
                .try_get("imageAccessToken")
                .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
            let Some(token) = token else {
                continue;
            };
            let name: String = row
                .try_get("name")
                .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
            let file_type: String = row
                .try_get("fileType")
                .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
            let raw_size: i64 = row
                .try_get("size")
                .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
            let size_in_bytes = usize::try_from(raw_size).unwrap_or(0);
            let head: Vec<u8> = row
                .try_get("head")
                .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
            facts.insert(
                token,
                ProjectImageFacts {
                    file_id,
                    name,
                    file_type,
                    size_in_bytes,
                    head,
                },
            );
        }
        Ok(facts)
    }

    async fn fetch_bytes(
        &self,
        file_ids: &[Uuid],
        project_id: Uuid,
    ) -> Result<HashMap<Uuid, Vec<u8>>, DbError> {
        if file_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(FILE_BYTES_SQL)
            .bind(file_ids)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;

        let mut bytes_by_id = HashMap::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row
                .try_get("_id")
                .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
            let bytes: Option<Vec<u8>> = row
                .try_get("file")
                .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("File")))?;
            if let Some(bytes) = bytes {
                bytes_by_id.insert(id, bytes);
            }
        }
        Ok(bytes_by_id)
    }
}

#[async_trait]
impl MarkdownFilesResolver for PgMarkdownFilesResolver {
    async fn resolve_tokens(
        &self,
        tokens: &[String],
        props: &InteractionProps,
    ) -> Result<(Vec<MarkdownFileEntry>, Vec<String>), DbError> {
        if tokens.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let Some(project_id) = props
            .tenant_id
            .as_deref()
            .and_then(|raw| Uuid::parse_str(raw).ok())
        else {
            return Ok((Vec::new(), tokens.to_vec()));
        };

        let (looked_up, overflow) = if tokens.len() > self.max_references {
            tokens.split_at(self.max_references)
        } else {
            (tokens, &[][..])
        };

        let facts_by_token = self.fetch_facts(looked_up, project_id).await?;

        let mut kept: Vec<(&str, &ProjectImageFacts, &'static str)> = Vec::new();
        let mut left_out: Vec<String> = Vec::new();
        let mut total_size: usize = 0;

        for token in looked_up {
            let Some(facts) = facts_by_token.get(token.as_str()) else {
                left_out.push(token.clone());
                continue;
            };
            let Some(canonical_mime) = canonical_raster_image_mime(&facts.file_type) else {
                left_out.push(token.clone());
                continue;
            };
            if !matches_raster_image_content(canonical_mime, &facts.head, facts.size_in_bytes) {
                left_out.push(token.clone());
                continue;
            }
            if facts.size_in_bytes > self.max_file_bytes
                || kept.len() >= self.max_count
                || total_size.saturating_add(facts.size_in_bytes) > self.max_total_bytes
            {
                left_out.push(token.clone());
                continue;
            }
            total_size = total_size.saturating_add(facts.size_in_bytes);
            kept.push((token.as_str(), facts, canonical_mime));
        }

        for token in overflow {
            left_out.push(token.clone());
        }

        let kept_ids: Vec<Uuid> = kept.iter().map(|(_, facts, _)| facts.file_id).collect();
        let bytes_by_id = self.fetch_bytes(&kept_ids, project_id).await?;

        let mut files = Vec::with_capacity(kept.len());
        for (token, facts, canonical_mime) in kept {
            let Some(bytes) = bytes_by_id.get(&facts.file_id) else {
                left_out.push(token.to_string());
                continue;
            };
            files.push(MarkdownFileEntry {
                token: token.to_string(),
                name: facts.name.clone(),
                content_type: canonical_mime.to_string(),
                data_base64: BASE64_STD.encode(bytes),
            });
        }

        Ok((files, left_out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
