//! What a file destination is sent (Node's `AuditLogExportFiles`): one gzip-compressed NDJSON file
//! per batch, an entry on each line, filed by the hour in which its first entry was recorded:
//!
//! ```text
//! <folder>2026/10/24/09/20261024T091503Z_<first entry's id>.ndjson.gz
//! ```
//!
//! The name comes from the first entry alone, so the same entries read again (after a restart, or
//! a delivery that could not be recorded) write the same file again rather than a second one. A
//! test is written to one name of its own, over the one before.

use super::record::AuditExportRecord;
use crate::backup_engine::cfg_str;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::{Map, Value};
use std::io::{self, Write};

/// The folder of a bucket where the settings name none.
const DEFAULT_FOLDER: &str = "oneuptime/audit-logs/";

/// What the files say they are.
pub(super) const FILE_CONTENT_TYPE: &str = "application/gzip";

/// The name of the file a test writes.
const TEST_FILE_NAME: &str = "oneuptime-audit-log-export-test.ndjson.gz";

/// The folder of a bucket that the files go to, with a slash after it.
pub(super) fn folder(config: &Map<String, Value>) -> String {
    let folder = cfg_str(config, "folder").unwrap_or_default();
    match folder.trim_matches('/') {
        "" => DEFAULT_FOLDER.to_string(),
        folder => format!("{folder}/"),
    }
}

/// The path of a batch's file in the bucket.
pub(super) fn object_key(
    config: &Map<String, Value>,
    first: &AuditExportRecord,
    is_test: bool,
) -> String {
    let folder = folder(config);
    if is_test {
        return format!("{folder}{TEST_FILE_NAME}");
    }
    let path = first.created_at().format("%Y/%m/%d/%H/%Y%m%dT%H%M%SZ");
    format!("{folder}{path}_{}.ndjson.gz", first.id())
}

/// The batch with an entry on each line, a line break after every one.
pub(super) fn ndjson(records: &[AuditExportRecord]) -> String {
    let lines = records.iter().map(|record| record.line() + "\n");
    lines.collect()
}

/// The batch's file.
pub(super) fn file_of(records: &[AuditExportRecord]) -> io::Result<Vec<u8>> {
    let mut file = GzEncoder::new(Vec::new(), Compression::default());
    file.write_all(ndjson(records).as_bytes())?;
    file.finish()
}

#[cfg(test)]
mod tests {
    use super::super::testing::{items, node, records_of, text, TestResult};
    use super::*;
    use flate2::read::GzDecoder;
    use std::io::Read;

    /// A batch is the file Node wrote for it: the same name in the same folder, compressed, and
    /// the same bytes in it.
    #[test]
    fn a_batch_is_the_file_node_wrote() -> TestResult {
        let node = node()?;
        let records = records_of(&node["rows"], 3);
        let mut names = 0;
        for wrote in items(&node["files"]) {
            let config = wrote["config"]
                .as_object()
                .ok_or("a file without settings")?;
            let is_test = wrote["isTest"] == Value::Bool(true);
            let sent = if is_test { &records[..1] } else { &records[..] };
            let name = object_key(config, &sent[0], is_test);
            let at = text(&wrote["location"]);
            if !at.starts_with("https://") {
                assert!(at.ends_with(&format!("/{name}")), "{name} is not {at}");
                names += 1;
            }
            let file = file_of(sent)?;
            let mut held = String::new();
            GzDecoder::new(file.as_slice()).read_to_string(&mut held)?;
            assert_eq!(held, text(&wrote["body"]));
            assert_eq!(FILE_CONTENT_TYPE, text(&wrote["contentType"]));
        }
        assert!(names > 9, "{names} names compared");
        Ok(())
    }
}
