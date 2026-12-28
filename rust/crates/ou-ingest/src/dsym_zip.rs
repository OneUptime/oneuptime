//! Untrusted ZIP/ZIP64 archive reader for server-side dSYM uploads (#13881),
//! backed by the shared [`ou_dsym`] crate.

pub use ou_dsym::zip::{
    read_zip_entries, ZipArchive, ZipEntry, ZipLimits, DSYM_UPLOAD_MAX_ZIP_ENTRY_BYTES,
    DSYM_UPLOAD_MAX_ZIP_TOTAL_BYTES, DSYM_UPLOAD_ZIP_LIMITS, MAX_ZIP_ENTRIES,
};
