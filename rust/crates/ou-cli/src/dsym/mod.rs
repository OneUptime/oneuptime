//! The symbols of a team's dSYMs, wherever they keep them, as `oneuptime dsym upload` reads and
//! sends them (#9922): `DsymFiles.ts`, `AppleSymbols.ts` and `DsymCommands.ts`.
//!
//! A dSYM is a bundle, `MyApp.app.dSYM`, whose `Contents/Resources/DWARF` folder holds one
//! Mach-O file named for its binary. Teams have bundles on disk (a build folder, Xcode's
//! archives), zips of them (an Xcode archive, App Store Connect's "Download dSYMs", a CI
//! artifact), or the DWARF file itself. This finds the DWARF files in any of those, reads each
//! binary's UUID, architecture and function symbols ([`macho`]), and writes the symbols as the
//! table OneUptime stores: a large app's dSYM is hundreds of megabytes of DWARF, its symbols a
//! few. A UUID found twice (one bundle zipped twice) is kept once.

#[cfg(test)]
pub(crate) mod fixtures;
pub mod macho;
pub mod zip;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::error::CliError;
use crate::telemetry::{MAX_DSYM_FILES_PER_UPLOAD, MAX_DSYM_UPLOAD_BYTES};
use macho::{is_mach_o_file, read_mach_o_symbol_files, truncate_utf16};
use zip::{read_zip_entries, ZipLimits};

/// The first line of every symbol table OneUptime stores.
pub const APPLE_SYMBOLS_HEADER: &str = "oneuptime-apple-symbols 1";
/// The most symbols one table holds.
pub const MAX_APPLE_SYMBOLS: usize = 2_000_000;
/// The longest symbol name kept, in UTF-16 code units: JavaScript's length of a string.
pub const MAX_APPLE_SYMBOL_NAME_LENGTH: usize = 4096;

/// `Number.MAX_SAFE_INTEGER`: the largest offset a table holds.
const MAX_SAFE_OFFSET: u64 = 9_007_199_254_740_991;
/// Where a bundle keeps its DWARF file.
const DWARF_FOLDER: &str = ".dSYM/Contents/Resources/DWARF/";
/// Enough of a file to tell a zip and a Mach-O file from anything else.
const MAGIC_BYTES: u64 = 8;

/// A function symbol of a binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbol {
    /// Bytes from the start of the binary's `__TEXT` segment (its load address) to the
    /// symbol's first instruction.
    pub offset: u64,
    /// The name as the symbol table holds it, without the underscore C puts before every name:
    /// `$s5MyApp18CartViewControllerC8checkoutyyF`, `-[CartViewController checkout]`, `main`.
    pub name: String,
}

/// One binary's function symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbolFile {
    /// The binary's UUID (`LC_UUID`): upper case, dashed as 8-4-4-4-12.
    pub debug_id: String,
    /// `arm64`, `arm64e`, `x86_64`, `armv7`, ...
    pub architecture: String,
    /// The binary's file name: `MyApp`, `MyFramework`.
    pub binary_name: String,
    /// Ascending by offset, one name per offset.
    pub symbols: Vec<AppleSymbol>,
    /// Where the binary's code ends, as an offset: the end of its last section of
    /// instructions. A frame at or past it is in no symbol of this file.
    pub text_end_offset: u64,
}

/// The symbols as the text OneUptime stores (`encodeAppleSymbols`): the header, the end of the
/// code as a hexadecimal offset, then one symbol a line, its offset's distance from the symbol
/// before it in hexadecimal, a space, its name. The symbols are sorted and their offsets made
/// unique here, whatever order they came in: the first name given for an offset is kept.
pub fn encode_apple_symbols(symbols: &[AppleSymbol], text_end_offset: u64) -> String {
    let mut sorted: Vec<&AppleSymbol> = symbols
        .iter()
        .filter(|symbol| symbol.offset <= MAX_SAFE_OFFSET && !symbol.name.is_empty())
        .collect();
    sorted.sort_by_key(|symbol| symbol.offset);
    sorted.dedup_by_key(|symbol| symbol.offset);

    let mut previous = 0;
    let lines = sorted.iter().take(MAX_APPLE_SYMBOLS).map(|symbol| {
        let line = format!(
            "{:x} {}",
            symbol.offset - previous,
            stored_name(&symbol.name)
        );
        previous = symbol.offset;
        line
    });
    [
        APPLE_SYMBOLS_HEADER.to_string(),
        format!("{text_end_offset:x}"),
    ]
    .into_iter()
    .chain(lines)
    .collect::<Vec<_>>()
    .join("\n")
}

/// A name as one line of the table: each run of line breaks a space, and at most
/// [`MAX_APPLE_SYMBOL_NAME_LENGTH`] long. A name cut here loses the half of a surrogate pair the
/// cut would split, where JavaScript's `slice` keeps it; the names read from a Mach-O file are
/// cut so already ([`macho`]), and a run of line breaks only shortens one, so none is cut here.
fn stored_name(name: &str) -> String {
    let mut stored = String::with_capacity(name.len());
    let mut after_break = false;
    for character in name.chars() {
        let is_break = matches!(character, '\r' | '\n');
        if !is_break {
            stored.push(character);
        } else if !after_break {
            stored.push(' ');
        }
        after_break = is_break;
    }
    truncate_utf16(&stored, MAX_APPLE_SYMBOL_NAME_LENGTH)
}

/// How far below a folder it is given the search for dSYMs looks, and how many files and
/// folders it goes through before refusing (`DsymWalkLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsymWalkLimits {
    /// How many folders below the one given the search goes.
    pub max_depth: usize,
    /// The most files and folders the search looks at.
    pub max_entries: usize,
}

/// The limits `dsym upload` searches a folder within (`DSYM_WALK_LIMITS`).
pub const DSYM_WALK_LIMITS: DsymWalkLimits = DsymWalkLimits {
    max_depth: 12,
    max_entries: 100_000,
};

/// Whether the bytes start like a zip archive (an empty one too).
pub fn is_zip(bytes: &[u8]) -> bool {
    matches!(
        bytes,
        [0x50, 0x4b, 0x03, 0x04, ..] | [0x50, 0x4b, 0x05, 0x06, ..]
    )
}

fn to_forward_slashes(path: &str) -> String {
    path.replace('\\', "/")
}

/// `MyApp` for `MyApp.app.dSYM/Contents/Resources/DWARF/MyApp`.
fn last_segment(path: &str) -> String {
    to_forward_slashes(path)
        .split('/')
        .rfind(|segment| !segment.is_empty())
        .map_or_else(|| path.to_string(), str::to_string)
}

/// Whether a path is a bundle's DWARF file: directly in `<name>.dSYM/Contents/Resources/DWARF/`,
/// not hidden (the `._` files and `.DS_Store` macOS leaves) and not under a zip's `__MACOSX`
/// folder.
fn is_dwarf_path(path: &str) -> bool {
    let normalized = to_forward_slashes(path);
    if normalized.starts_with("__MACOSX/") || normalized.contains("/__MACOSX/") {
        return false;
    }
    let Some(folder) = normalized.rfind(DWARF_FOLDER) else {
        return false;
    };
    if folder == 0 || normalized[..folder].ends_with('/') {
        return false;
    }
    let file_name = &normalized[folder + DWARF_FOLDER.len()..];
    !file_name.is_empty() && !file_name.contains('/') && !file_name.starts_with('.')
}

fn keep_first_of_each_uuid(files: Vec<AppleSymbolFile>) -> Vec<AppleSymbolFile> {
    let mut seen = HashSet::new();
    files
        .into_iter()
        .filter(|file| seen.insert(file.debug_id.clone()))
        .collect()
}

/// The symbol files of a zip of dSYM bundles: those of each DWARF file in it, read in the
/// archive's order. Fails when a DWARF file in it cannot be read.
fn read_zip_symbol_files(
    bytes: &[u8],
    limits: ZipLimits,
) -> Result<Vec<AppleSymbolFile>, CliError> {
    let archive = read_zip_entries(bytes, limits)?;
    let mut files = Vec::new();
    for entry in archive
        .entries
        .iter()
        .filter(|entry| is_dwarf_path(&entry.name))
    {
        let data = archive.read(entry)?;
        files.extend(read_mach_o_symbol_files(&data, &last_segment(&entry.name))?);
    }
    Ok(files)
}

/// The symbol files at a path (`readDsymSymbolFilesFromPath`): a folder is searched for dSYM
/// bundles (it may be one), a file is read as a zip of dSYMs or a DWARF file. Fails when the
/// path does not exist, when a file is neither, and when a DWARF file cannot be read.
///
/// What the operating system says of a path it cannot read is said in its own words, where
/// Node says it in libuv's (`EACCES: permission denied, open '<path>'`).
pub fn read_dsym_symbol_files_from_path(path: &str) -> Result<Vec<AppleSymbolFile>, CliError> {
    let metadata = fs::metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => CliError::new(format!("{path} does not exist.")),
        _ => read_error(Path::new(path), &error),
    })?;
    if metadata.is_dir() {
        let mut files = Vec::new();
        for dwarf_file in find_dwarf_files(path, DSYM_WALK_LIMITS)? {
            let binary_name = dwarf_file
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            files.extend(read_mach_o_symbol_files(
                &read_file(&dwarf_file)?,
                &binary_name,
            )?);
        }
        return Ok(keep_first_of_each_uuid(files));
    }

    // Told apart by their first bytes, so a large file of anything else is never read whole.
    let mut start = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAGIC_BYTES).read_to_end(&mut start))
        .map_err(|error| read_error(Path::new(path), &error))?;
    if !is_zip(&start) && !is_mach_o_file(&start) {
        return Err(CliError::new(format!(
            "{path} is neither a dSYM's DWARF file nor a zip of dSYMs."
        )));
    }
    let bytes = read_file(Path::new(path))?;
    let files = if is_zip(&bytes) {
        read_zip_symbol_files(&bytes, ZipLimits::default())?
    } else {
        read_mach_o_symbol_files(&bytes, &last_segment(path))?
    };
    Ok(keep_first_of_each_uuid(files))
}

fn read_file(path: &Path) -> Result<Vec<u8>, CliError> {
    fs::read(path).map_err(|error| read_error(path, &error))
}

fn read_error(path: &Path, error: &std::io::Error) -> CliError {
    CliError::new(format!("Failed reading {}: {error}", path.display()))
}

/// The path as `Path.resolve` makes it: absolute, with `..` taken away, links kept as they
/// are (a bundle linked to a folder of another name is still a bundle).
fn resolve(path: &str) -> PathBuf {
    let absolute = std::env::current_dir().unwrap_or_default().join(path);
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        if component == Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(component);
        }
    }
    resolved
}

/// The DWARF files of the dSYM bundles in a folder (or of the bundle it is), as absolute
/// paths, in name order (`findDwarfFiles`). Folders more than `max_depth` below it are not
/// looked in, links to folders are not followed, a folder below it that cannot be read is
/// passed over, and a folder holding more than `max_entries` files and folders is refused.
pub fn find_dwarf_files(directory: &str, limits: DsymWalkLimits) -> Result<Vec<PathBuf>, CliError> {
    let root = resolve(directory);
    let entries = fs::read_dir(&root).map_err(|error| read_error(&root, &error))?;
    let mut walk = DsymWalk {
        directory,
        limits,
        seen: 0,
        found: Vec::new(),
    };
    walk.folder(entries, 0)?;
    Ok(walk.found)
}

/// One search of a folder for dSYM bundles.
struct DsymWalk<'a> {
    directory: &'a str,
    limits: DsymWalkLimits,
    seen: usize,
    found: Vec<PathBuf>,
}

impl DsymWalk<'_> {
    /// Goes through a folder `depth` levels below the one given, in name order.
    fn folder(&mut self, entries: fs::ReadDir, depth: usize) -> Result<(), CliError> {
        let mut entries: Vec<(String, fs::DirEntry)> = entries
            .flatten()
            .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry))
            .collect();
        // In the order JavaScript sorts names: by UTF-16 code unit.
        entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
        for (_, entry) in entries {
            self.seen += 1;
            if self.seen > self.limits.max_entries {
                return Err(CliError::new(format!(
                    "{} holds more than {} files and folders: point at a folder of dSYMs, an Xcode archive or a zip of dSYMs instead.",
                    self.directory, self.limits.max_entries
                )));
            }
            // The path the system gave: a name that is not UTF-8 is still read, where Node, which
            // reads every name as UTF-8, joins one it then cannot open.
            let path = entry.path();
            // As the folder lists it: a link is not followed, but one to a file is read.
            let kind = entry.file_type().ok();
            if kind.is_some_and(|kind| kind.is_dir()) {
                // A folder too deep, or one that cannot be read, is passed over.
                let readable = (depth < self.limits.max_depth)
                    .then(|| fs::read_dir(&path).ok())
                    .flatten();
                if let Some(entries) = readable {
                    self.folder(entries, depth + 1)?;
                }
            } else if is_dwarf_path(&path.to_string_lossy())
                && kind.is_some_and(|kind| kind.is_file() || (kind.is_symlink() && path.is_file()))
            {
                self.found.push(path);
            }
        }
        Ok(())
    }
}

/// What `dsym upload` read from the paths it was given (`DsymFilesRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DsymFilesRead {
    /// The binaries to upload, each UUID once.
    pub files: Vec<AppleSymbolFile>,
    /// The binaries with no function symbols, stripped before their dSYM was made.
    pub without_symbols: Vec<AppleSymbolFile>,
}

/// The binaries the paths hold, each UUID once: the last path naming one wins
/// (`readDsymFiles`). One with no function symbols names no frame, so it is set aside to be
/// warned of; when every binary is such, there is nothing to upload.
pub fn read_dsym_files(paths: &[String]) -> Result<DsymFilesRead, CliError> {
    if paths.is_empty() {
        return Err(CliError::new(
            "Name the dSYMs to upload: a .dSYM bundle, a folder or zip of them, or a dSYM's DWARF file.",
        ));
    }
    // In the order of their last mention, as a Map a binary is deleted from and set again.
    let mut by_debug_id: Vec<AppleSymbolFile> = Vec::new();
    for dsym_path in paths {
        let files = read_dsym_symbol_files_from_path(dsym_path)?;
        if files.is_empty() {
            return Err(CliError::new(format!(
                "There is no dSYM in {dsym_path}: no binary with a UUID and function symbols."
            )));
        }
        for file in files {
            by_debug_id.retain(|kept| kept.debug_id != file.debug_id);
            by_debug_id.push(file);
        }
    }
    let (files, without_symbols): (Vec<_>, Vec<_>) = by_debug_id
        .into_iter()
        .partition(|file| !file.symbols.is_empty());
    if files.is_empty() {
        return Err(CliError::new(format!(
            "There are no function symbols in {}: a binary stripped before its dSYM is made leaves none.",
            describe_binaries(&without_symbols)
        )));
    }
    Ok(DsymFilesRead {
        files,
        without_symbols,
    })
}

/// The warning for binaries left out of an upload for having no function symbols.
pub fn describe_left_out(without_symbols: &[AppleSymbolFile]) -> String {
    format!(
        "Left out {}, with no function symbols: a binary stripped before its dSYM is made leaves none.",
        describe_binaries(without_symbols)
    )
}

/// Binaries as a sentence names them: `MyApp (arm64, 70B89F27-...)`.
fn describe_binaries(files: &[AppleSymbolFile]) -> String {
    files
        .iter()
        .map(|file| describe_binary(&file.binary_name, &file.architecture, &file.debug_id))
        .collect::<Vec<_>>()
        .join(", ")
}

fn describe_binary(binary_name: &str, architecture: &str, debug_id: &str) -> String {
    format!("{binary_name} ({architecture}, {debug_id})")
}

/// One binary, as an upload sends it: its table as OneUptime stores one (`DsymUploadFile`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DsymUploadFile {
    /// The binary's UUID.
    pub debug_id: String,
    /// The binary's architecture.
    pub architecture: String,
    /// The binary's file name.
    pub binary_name: String,
    /// Its symbols, as [`encode_apple_symbols`] writes them.
    pub symbols: String,
}

/// How much one upload request carries at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsymUploadLimits {
    /// The most bytes of binaries, as JSON.
    pub max_bytes: usize,
    /// The most binaries.
    pub max_files: usize,
}

/// What one `dsym upload` request carries at most: well under the server's 50 MB, and half
/// the 200 binaries it takes.
pub const DSYM_UPLOAD_LIMITS: DsymUploadLimits = DsymUploadLimits {
    max_bytes: MAX_DSYM_UPLOAD_BYTES,
    max_files: MAX_DSYM_FILES_PER_UPLOAD,
};

/// The requests the binaries are sent in (`buildDsymUploads`): as many binaries to a request
/// as fit the limits, one binary larger than that alone in a request of its own.
pub fn build_dsym_uploads(
    files: &[AppleSymbolFile],
    limits: DsymUploadLimits,
) -> Vec<Vec<DsymUploadFile>> {
    let mut uploads = Vec::new();
    let mut current: Vec<DsymUploadFile> = Vec::new();
    let mut current_bytes = 0;
    for file in files {
        let upload = DsymUploadFile {
            debug_id: file.debug_id.clone(),
            architecture: file.architecture.clone(),
            binary_name: file.binary_name.clone(),
            symbols: encode_apple_symbols(&file.symbols, file.text_end_offset),
        };
        // Its JSON as JSON.stringify writes it: the same fields, in the same order.
        let bytes = serde_json::to_string(&upload).map_or(0, |json| json.len());
        if !current.is_empty()
            && (current_bytes + bytes > limits.max_bytes || current.len() >= limits.max_files)
        {
            uploads.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
        current.push(upload);
        current_bytes += bytes;
    }
    if !current.is_empty() {
        uploads.push(current);
    }
    uploads
}

/// What OneUptime stored, in one line (`describeDsymUpload`).
pub fn describe_dsym_upload(stored: &[Value]) -> String {
    if stored.is_empty() {
        return "Uploaded no dSYM.".to_string();
    }
    let count = if stored.len() == 1 {
        "1 dSYM".to_string()
    } else {
        format!("{} dSYMs", stored.len())
    };
    let binaries = stored
        .iter()
        .map(|dsym| {
            describe_binary(
                &answered_text(dsym.get("binaryName")),
                &answered_text(dsym.get("architecture")),
                &answered_text(dsym.get("debugId")),
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("Uploaded {count}: {binaries}.")
}

/// A field of what OneUptime answered, as `String(value || "")` writes it: its text, or
/// nothing for a value JavaScript holds false. OneUptime answers text here; another value is
/// written as JSON, where Node writes `String(value)`.
fn answered_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        None | Some(Value::Null | Value::Bool(false)) => String::new(),
        Some(Value::Number(number)) if number.as_f64().is_some_and(|n| n == 0.0) => String::new(),
        Some(other) => other.to_string(),
    }
}

/// What to do after OneUptime still refused a request at its last attempt
/// (`describeDsymUploadRefusal`): what was uploaded before it, when a request before it was
/// taken, how often it was refused, and when to run the upload again.
pub fn describe_dsym_upload_refusal(
    attempts: usize,
    waited_seconds: u64,
    stored: &[Value],
) -> String {
    let refused = format!(
        "OneUptime refused {} {attempts} times, over {waited_seconds} seconds. Run the upload again in a few minutes.",
        if stored.is_empty() { "it" } else { "the rest" }
    );
    if stored.is_empty() {
        return refused;
    }
    format!("{} {refused}", describe_dsym_upload(stored))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsym::fixtures::{
        zip, MachO, SymbolSpec, ZipFile, APP_UUID, CPU_TYPE_X86_64, FRAMEWORK_UUID, TEXT_BASE,
    };
    use serde_json::json;
    use tempfile::tempdir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn symbol(offset: u64, name: &str) -> AppleSymbol {
        AppleSymbol {
            offset,
            name: name.to_string(),
        }
    }

    /// Writes `bytes` at `relative` below `root`, creating its folders.
    fn put(root: &Path, relative: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
        fs::write(&path, bytes)?;
        Ok(path)
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// A fresh folder, by the name the system knows it (macOS links `/var` to `/private/var`).
    fn folder() -> std::io::Result<(tempfile::TempDir, PathBuf)> {
        let dir = tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        Ok((dir, root))
    }

    /// The app [`MachO::app`] builds, as it is read.
    fn app_file(binary_name: &str) -> AppleSymbolFile {
        AppleSymbolFile {
            debug_id: APP_UUID.to_string(),
            architecture: "arm64".to_string(),
            binary_name: binary_name.to_string(),
            symbols: vec![
                symbol(0x4000, "main"),
                symbol(0x4020, "helper"),
                symbol(0x4040, "$s5MyApp4mainyyF"),
            ],
            text_end_offset: 0x4100,
        }
    }

    /// An Intel framework, with the app's functions under another UUID.
    fn framework() -> Vec<u8> {
        let mut framework = MachO::with_uuid(FRAMEWORK_UUID);
        framework.cpu_type = CPU_TYPE_X86_64;
        framework.cpu_subtype = 3;
        framework.build()
    }

    /// A binary stripped before its dSYM was made: a UUID and code, no symbols.
    fn stripped(uuid: &str) -> Vec<u8> {
        let mut stripped = MachO::with_uuid(uuid);
        stripped.symbols = None;
        stripped.build()
    }

    fn read(path: &Path) -> Result<Vec<AppleSymbolFile>, String> {
        read_dsym_symbol_files_from_path(&text(path)).map_err(|error| error.message)
    }

    fn names(files: &[AppleSymbolFile]) -> Vec<(&str, &str, &str, usize)> {
        files
            .iter()
            .map(|file| {
                (
                    file.binary_name.as_str(),
                    file.architecture.as_str(),
                    file.debug_id.as_str(),
                    file.symbols.len(),
                )
            })
            .collect()
    }

    #[test]
    fn symbols_are_written_sorted_one_to_an_offset_each_from_the_one_before() {
        let symbols = [
            symbol(0x4020, "helper"),
            symbol(0x4000, "main"),
            symbol(0x4020, "helper_again"),
            symbol(0x4030, ""),
            symbol(MAX_SAFE_OFFSET + 1, "too_far"),
            symbol(MAX_SAFE_OFFSET, "far"),
            symbol(0x4060, "line\r\n\nbreak\rname\n"),
        ];
        assert_eq!(
            encode_apple_symbols(&symbols, 0x4100),
            format!(
                "oneuptime-apple-symbols 1\n4100\n4000 main\n20 helper\n40 line break name \n{:x} far",
                MAX_SAFE_OFFSET - 0x4060
            )
        );
        assert_eq!(encode_apple_symbols(&[], 0), "oneuptime-apple-symbols 1\n0");
    }

    #[test]
    fn a_name_is_kept_to_4096_utf16_units() {
        let long = "a".repeat(5000);
        let split = format!("{}\u{1f600}", "b".repeat(4095));
        let whole = format!("{}\u{1f600}", "c".repeat(4094));
        let encoded =
            encode_apple_symbols(&[symbol(1, &long), symbol(2, &split), symbol(3, &whole)], 0);
        let lines: Vec<&str> = encoded.split('\n').skip(2).collect();
        assert_eq!(
            lines,
            [
                format!("1 {}", "a".repeat(4096)),
                format!("1 {}", "b".repeat(4095)),
                format!("1 {whole}"),
            ]
        );
    }

    #[test]
    fn a_table_holds_at_most_two_million_symbols() {
        let symbols: Vec<AppleSymbol> = (1..=MAX_APPLE_SYMBOLS as u64 + 1)
            .map(|offset| symbol(offset, "f"))
            .collect();
        let encoded = encode_apple_symbols(&symbols, 0);
        assert_eq!(encoded.split('\n').count(), 2 + MAX_APPLE_SYMBOLS);
        assert!(encoded.ends_with("\n1 f"));
    }

    #[test]
    fn a_zip_is_told_by_its_first_four_bytes() {
        assert!(is_zip(b"PK\x03\x04"));
        assert!(is_zip(b"PK\x05\x06 an empty zip"));
        assert!(!is_zip(b"PK\x03"));
        assert!(!is_zip(b"PK\x01\x02"));
        assert!(!is_zip(b""));
    }

    #[test]
    fn a_binary_is_named_for_the_last_part_of_its_path() {
        assert_eq!(
            last_segment("dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/MyApp"),
            "MyApp"
        );
        assert_eq!(last_segment("C:\\Build\\MyApp\\"), "MyApp");
        assert_eq!(last_segment("MyApp"), "MyApp");
        assert_eq!(last_segment("//"), "//");
    }

    #[test]
    fn only_a_file_directly_in_a_bundles_dwarf_folder_is_a_dwarf_file() {
        for (path, is_dwarf) in [
            ("MyApp.app.dSYM/Contents/Resources/DWARF/MyApp", true),
            ("dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/MyApp", true),
            (
                "C:\\dSYMs\\MyApp.app.dSYM\\Contents\\Resources\\DWARF\\MyApp",
                true,
            ),
            (
                "a.dSYM/Contents/Resources/DWARF/b.dSYM/Contents/Resources/DWARF/c",
                true,
            ),
            ("My__MACOSX/MyApp.dSYM/Contents/Resources/DWARF/MyApp", true),
            (".dSYM/Contents/Resources/DWARF/MyApp", false),
            ("dSYMs/.dSYM/Contents/Resources/DWARF/MyApp", false),
            ("MyApp.app.dSYM/Contents/Resources/DWARF/", false),
            (
                "MyApp.app.dSYM/Contents/Resources/DWARF/nested/MyApp",
                false,
            ),
            ("MyApp.app.dSYM/Contents/Resources/DWARF/._MyApp", false),
            ("MyApp.app.dSYM/Contents/Resources/DWARF/.DS_Store", false),
            ("MyApp.app.dSYM/Contents/Info.plist", false),
            (
                "__MACOSX/MyApp.app.dSYM/Contents/Resources/DWARF/MyApp",
                false,
            ),
            (
                "dSYMs/__MACOSX/MyApp.app.dSYM/Contents/Resources/DWARF/MyApp",
                false,
            ),
        ] {
            assert_eq!(is_dwarf_path(path), is_dwarf, "{path}");
        }
    }

    #[test]
    fn a_bundle_its_dwarf_folder_or_its_dwarf_file_gives_its_binary() -> TestResult {
        let (_dir, root) = folder()?;
        let dwarf = put(
            &root,
            "MyApp.app.dSYM/Contents/Resources/DWARF/MyApp",
            &MachO::app().build(),
        )?;
        for path in [
            root.join("MyApp.app.dSYM"),
            root.join("MyApp.app.dSYM/Contents/Resources/DWARF"),
            root.join("MyApp.app.dSYM/Contents/../Contents/Resources/DWARF"),
            dwarf,
        ] {
            assert_eq!(read(&path)?, vec![app_file("MyApp")], "{}", path.display());
        }
        Ok(())
    }

    #[test]
    fn a_folder_gives_each_binary_once_in_name_order() -> TestResult {
        let (_dir, root) = folder()?;
        let app = MachO::app().build();
        put(&root, "dSYMs/B.app.dSYM/Contents/Resources/DWARF/B", &app)?;
        put(&root, "dSYMs/A.app.dSYM/Contents/Resources/DWARF/A", &app)?;
        put(
            &root,
            "dSYMs/Kit.framework.dSYM/Contents/Resources/DWARF/Kit",
            &framework(),
        )?;
        put(&root, "dSYMs/A.app.dSYM/Contents/Info.plist", b"<plist/>")?;
        assert_eq!(
            names(&read(&root)?),
            [
                ("A", "arm64", APP_UUID, 3),
                ("Kit", "x86_64", FRAMEWORK_UUID, 3)
            ]
        );
        put(
            &root,
            "dSYMs/Broken.dSYM/Contents/Resources/DWARF/Broken",
            &app[..20],
        )?;
        assert_eq!(
            read(&root),
            Err("Broken is truncated: the file ends inside its Mach-O header.".to_string())
        );
        Ok(())
    }

    #[test]
    fn a_zip_of_bundles_gives_each_binary_in_it_once() -> TestResult {
        let (_dir, root) = folder()?;
        let app = MachO::app().build();
        let archive = zip(
            &[
                ZipFile::stored("dSYMs/MyApp.app.dSYM/Contents/Info.plist", b"<plist/>"),
                ZipFile::deflated("dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/MyApp", &app),
                ZipFile::stored(
                    "__MACOSX/dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/._MyApp",
                    b"a resource fork",
                ),
                ZipFile::deflated("dSYMs/Copy.app.dSYM/Contents/Resources/DWARF/Copy", &app),
                ZipFile::stored(
                    "dSYMs/Kit.framework.dSYM/Contents/Resources/DWARF/Kit",
                    &framework(),
                ),
            ],
            b"",
            false,
        );
        let path = put(&root, "dSYMs.zip", &archive)?;
        assert_eq!(
            names(&read(&path)?),
            [
                ("MyApp", "arm64", APP_UUID, 3),
                ("Kit", "x86_64", FRAMEWORK_UUID, 3)
            ]
        );
        let broken = zip(
            &[ZipFile::stored(
                "MyApp.app.dSYM/Contents/Resources/DWARF/MyApp",
                &app[..20],
            )],
            b"",
            false,
        );
        let broken = put(&root, "broken.zip", &broken)?;
        assert_eq!(
            read(&broken),
            Err("MyApp is truncated: the file ends inside its Mach-O header.".to_string())
        );
        let cut = put(&root, "cut.zip", &archive[..archive.len() - 30])?;
        assert_eq!(read(&cut), Err("This file is not a zip file.".to_string()));
        Ok(())
    }

    #[test]
    fn a_path_that_holds_no_dsym_is_refused_saying_why() -> TestResult {
        let (_dir, root) = folder()?;
        let notes = put(&root, "notes.txt", b"not a binary")?;
        let empty = put(&root, "empty", b"")?;
        let missing = root.join("Missing.dSYM");
        for path in [&notes, &empty] {
            assert_eq!(
                read(path),
                Err(format!(
                    "{} is neither a dSYM's DWARF file nor a zip of dSYMs.",
                    path.display()
                ))
            );
        }
        assert_eq!(
            read(&missing),
            Err(format!("{} does not exist.", missing.display()))
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_path_the_system_cannot_read_is_refused_in_its_words() -> TestResult {
        let (_dir, root) = folder()?;
        let below_a_file = put(&root, "notes.txt", b"text")?.join("MyApp");
        assert_eq!(
            read(&below_a_file),
            Err(format!(
                "Failed reading {}: Not a directory (os error 20)",
                below_a_file.display()
            ))
        );
        let socket = root.join("MyApp");
        let _listening = std::os::unix::net::UnixListener::bind(&socket)?;
        assert_eq!(
            read(&socket),
            Err(format!(
                "Failed reading {}: No such device or address (os error 6)",
                socket.display()
            ))
        );
        assert_eq!(
            find_dwarf_files("/dev/null", DSYM_WALK_LIMITS).map_err(|error| error.message),
            Err("Failed reading /dev/null: Not a directory (os error 20)".to_string())
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dwarf_file_the_system_cannot_read_is_refused_naming_it() -> TestResult {
        let (_dir, root) = folder()?;
        let dwarf = root.join("MyApp.app.dSYM/Contents/Resources/DWARF");
        fs::create_dir_all(&dwarf)?;
        // A file whose reading fails: a process's memory, from address 0, where nothing is.
        std::os::unix::fs::symlink("/proc/self/mem", dwarf.join("MyApp"))?;
        let message = read(&root).err().unwrap_or_default();
        let expected = format!("Failed reading {}: ", dwarf.join("MyApp").display());
        assert!(message.starts_with(&expected), "{message}");
        Ok(())
    }

    #[test]
    fn a_folder_search_takes_only_the_dwarf_files_of_bundles_in_name_order() -> TestResult {
        let (_dir, root) = folder()?;
        for not_dwarf in [
            "MyApp.xcarchive/Info.plist",
            "MyApp.xcarchive/Products/Applications/MyApp.app/MyApp",
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Info.plist",
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/._MyApp",
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/.DS_Store",
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/nested/MyApp",
            "MyApp.xcarchive/dSYMs/.dSYM/Contents/Resources/DWARF/Nameless",
            "__MACOSX/MyApp.app.dSYM/Contents/Resources/DWARF/MyApp",
        ] {
            put(&root, not_dwarf, b"contents")?;
        }
        let dwarf = |bundle: &str| format!("{bundle}/Contents/Resources/DWARF/Binary");
        let widget = put(
            &root,
            &dwarf("MyApp.xcarchive/dSYMs/Widget.appex.dSYM"),
            b"",
        )?;
        let app = put(&root, &dwarf("MyApp.xcarchive/dSYMs/MyApp.app.dSYM"), b"")?;
        let tool = put(&root, &dwarf(".build/debug/Tool.dSYM"), b"")?;
        // JavaScript sorts names by UTF-16 code unit: U+1F600 is D83D DE00, before U+FF5E.
        let wide = put(&root, &dwarf("\u{ff5e}.dSYM"), b"")?;
        let astral = put(&root, &dwarf("\u{1f600}.dSYM"), b"")?;
        assert_eq!(
            find_dwarf_files(&text(&root), DSYM_WALK_LIMITS)?,
            vec![tool, app, widget, astral, wide]
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_search_reads_links_to_files_but_follows_no_link_to_a_folder() -> TestResult {
        use std::os::unix::fs::symlink;
        let (_dir, root) = folder()?;
        let app = put(&root, "App.dSYM/Contents/Resources/DWARF/App", b"")?;
        symlink(root.join("missing"), root.join("Broken.dSYM"))?;
        symlink(root.join("App.dSYM"), root.join("Linked.dSYM"))?;
        let shared = root.join("Shared.dSYM/Contents/Resources/DWARF");
        fs::create_dir_all(&shared)?;
        symlink(&app, shared.join("Shared"))?;
        symlink(root.join("missing"), shared.join("Dangling"))?;
        symlink(&root, shared.join("Folder"))?;
        assert_eq!(
            find_dwarf_files(&text(&root), DSYM_WALK_LIMITS)?,
            vec![app, shared.join("Shared")]
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_search_passes_over_a_folder_it_cannot_read() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, root) = folder()?;
        let app = put(&root, "App.dSYM/Contents/Resources/DWARF/App", b"")?;
        let locked = root.join("Locked");
        fs::create_dir(&locked)?;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000))?;
        let found = find_dwarf_files(&text(&root), DSYM_WALK_LIMITS);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755))?;
        assert_eq!(found?, vec![app]);
        Ok(())
    }

    #[test]
    fn a_folder_search_goes_no_deeper_than_its_limit() -> TestResult {
        let (_dir, root) = folder()?;
        let app = put(&root, "App.dSYM/Contents/Resources/DWARF/App", b"")?;
        // The DWARF folder is four levels below the folder given.
        let shallow = DsymWalkLimits {
            max_depth: 3,
            max_entries: 100,
        };
        assert_eq!(
            find_dwarf_files(&text(&root), shallow)?,
            Vec::<PathBuf>::new()
        );
        let deep_enough = DsymWalkLimits {
            max_depth: 4,
            max_entries: 100,
        };
        assert_eq!(find_dwarf_files(&text(&root), deep_enough)?, vec![app]);
        Ok(())
    }

    #[test]
    fn a_folder_with_too_many_files_and_folders_is_refused() -> TestResult {
        let (_dir, root) = folder()?;
        put(&root, "App.dSYM/Contents/Resources/DWARF/App", b"")?;
        let given = format!("{}/.", text(&root));
        // App.dSYM, Contents, Resources, DWARF and App: five entries.
        let four = DsymWalkLimits {
            max_depth: 12,
            max_entries: 4,
        };
        assert_eq!(
            find_dwarf_files(&given, four).map_err(|error| error.message),
            Err(format!(
                "{given} holds more than 4 files and folders: point at a folder of dSYMs, an Xcode archive or a zip of dSYMs instead."
            ))
        );
        let five = DsymWalkLimits {
            max_depth: 12,
            max_entries: 5,
        };
        assert_eq!(find_dwarf_files(&given, five)?.len(), 1);
        Ok(())
    }

    #[test]
    fn no_path_a_missing_one_or_one_with_no_dsym_in_it_is_refused() -> TestResult {
        let (_dir, root) = folder()?;
        assert_eq!(
            read_dsym_files(&[]).map_err(|error| error.message),
            Err("Name the dSYMs to upload: a .dSYM bundle, a folder or zip of them, or a dSYM's DWARF file.".to_string())
        );
        let missing = text(&root.join("Missing.dSYM"));
        assert_eq!(
            read_dsym_files(std::slice::from_ref(&missing)).map_err(|error| error.message),
            Err(format!("{missing} does not exist."))
        );
        let empty = text(&root);
        assert_eq!(
            read_dsym_files(std::slice::from_ref(&empty)).map_err(|error| error.message),
            Err(format!(
                "There is no dSYM in {empty}: no binary with a UUID and function symbols."
            ))
        );
        Ok(())
    }

    #[test]
    fn each_binary_is_sent_once_as_the_last_path_naming_it_holds_it() -> TestResult {
        let (_dir, root) = folder()?;
        let first = put(&root, "first/MyApp", &MachO::app().build())?;
        let kit = put(&root, "Kit", &framework())?;
        let mut rebuilt = MachO::app();
        rebuilt.symbols = Some(vec![SymbolSpec::function(
            "_start",
            TEXT_BASE + 0x4000,
            true,
        )]);
        let second = put(&root, "second/MyApp", &rebuilt.build())?;
        let read = read_dsym_files(&[text(&first), text(&kit), text(&second)])?;
        assert_eq!(
            names(&read.files),
            [
                ("Kit", "x86_64", FRAMEWORK_UUID, 3),
                ("MyApp", "arm64", APP_UUID, 1)
            ]
        );
        assert_eq!(read.without_symbols, Vec::new());
        Ok(())
    }

    #[test]
    fn a_stripped_binary_is_set_aside_to_be_warned_of_and_alone_is_nothing_to_upload() -> TestResult
    {
        let (_dir, root) = folder()?;
        let app = put(&root, "MyApp", &MachO::app().build())?;
        let kit = put(&root, "Kit", &stripped(FRAMEWORK_UUID))?;
        let other = "11111111-2222-3333-4444-555555555555";
        let tool = put(&root, "Tool", &stripped(other))?;
        let read = read_dsym_files(&[text(&app), text(&kit)])?;
        assert_eq!(read.files, vec![app_file("MyApp")]);
        assert_eq!(
            names(&read.without_symbols),
            [("Kit", "arm64", FRAMEWORK_UUID, 0)]
        );
        assert_eq!(
            describe_left_out(&read.without_symbols),
            format!("Left out Kit (arm64, {FRAMEWORK_UUID}), with no function symbols: a binary stripped before its dSYM is made leaves none.")
        );
        assert_eq!(
            read_dsym_files(&[text(&kit), text(&tool)]).map_err(|error| error.message),
            Err(format!("There are no function symbols in Kit (arm64, {FRAMEWORK_UUID}), Tool (arm64, {other}): a binary stripped before its dSYM is made leaves none."))
        );
        Ok(())
    }

    /// A binary of `count` functions, 16 bytes apart, as `DsymCommands.test.ts` makes one.
    fn symbol_file(name: &str, uuid: &str, count: u64) -> AppleSymbolFile {
        AppleSymbolFile {
            debug_id: uuid.to_string(),
            architecture: "arm64".to_string(),
            binary_name: name.to_string(),
            symbols: (0..count)
                .map(|index| symbol(0x4000 + index * 16, &format!("function_{index}")))
                .collect(),
            text_end_offset: 0x4000 + count * 16,
        }
    }

    #[test]
    fn a_request_carries_each_binarys_table_under_its_uuid() -> TestResult {
        let uploads = build_dsym_uploads(&[symbol_file("MyApp", APP_UUID, 3)], DSYM_UPLOAD_LIMITS);
        assert_eq!(uploads.len(), 1);
        assert_eq!(
            serde_json::to_string(&uploads[0])?,
            format!("[{{\"debugId\":\"{APP_UUID}\",\"architecture\":\"arm64\",\"binaryName\":\"MyApp\",\"symbols\":\"oneuptime-apple-symbols 1\\n4030\\n4000 function_0\\n10 function_1\\n10 function_2\"}}]")
        );
        assert_eq!(
            build_dsym_uploads(&[], DSYM_UPLOAD_LIMITS),
            Vec::<Vec<_>>::new()
        );
        assert_eq!(
            DSYM_UPLOAD_LIMITS,
            DsymUploadLimits {
                max_bytes: 32 * 1024 * 1024,
                max_files: 100
            }
        );
        Ok(())
    }

    #[test]
    fn a_request_carries_as_many_binaries_as_fit_and_one_larger_alone() {
        let files = [
            symbol_file("A", APP_UUID, 10),
            symbol_file("B", FRAMEWORK_UUID, 10),
            symbol_file("C", "11111111-2222-3333-4444-555555555555", 400),
            symbol_file("D", "66666666-7777-8888-9999-AAAAAAAAAAAA", 10),
        ];
        let by_bytes = DsymUploadLimits {
            max_bytes: 2000,
            max_files: 100,
        };
        let uploads: Vec<Vec<String>> = build_dsym_uploads(&files, by_bytes)
            .into_iter()
            .map(|upload| upload.into_iter().map(|file| file.binary_name).collect())
            .collect();
        assert_eq!(uploads, [vec!["A", "B"], vec!["C"], vec!["D"]]);
        let by_count = DsymUploadLimits {
            max_bytes: 10_000_000,
            max_files: 3,
        };
        let sizes: Vec<usize> = build_dsym_uploads(&files, by_count)
            .iter()
            .map(Vec::len)
            .collect();
        assert_eq!(sizes, [3, 1]);
    }

    #[test]
    fn what_oneuptime_stored_is_said_in_one_line() {
        let app = json!({ "binaryName": "MyApp", "architecture": "arm64", "debugId": APP_UUID });
        let kit =
            json!({ "binaryName": "CartKit", "architecture": "arm64", "debugId": FRAMEWORK_UUID });
        assert_eq!(
            describe_dsym_upload(&[app.clone(), kit]),
            format!(
                "Uploaded 2 dSYMs: MyApp (arm64, {APP_UUID}), CartKit (arm64, {FRAMEWORK_UUID})."
            )
        );
        assert_eq!(
            describe_dsym_upload(&[app]),
            format!("Uploaded 1 dSYM: MyApp (arm64, {APP_UUID}).")
        );
        assert_eq!(describe_dsym_upload(&[]), "Uploaded no dSYM.");
        // A field JavaScript holds false is written as nothing.
        let odd = json!({ "binaryName": null, "architecture": false, "debugId": 0 });
        assert_eq!(
            describe_dsym_upload(&[odd, json!({})]),
            "Uploaded 2 dSYMs:  (, ),  (, )."
        );
        let other = json!({ "binaryName": 7, "architecture": true, "debugId": ["x"] });
        assert_eq!(
            describe_dsym_upload(&[other]),
            "Uploaded 1 dSYM: 7 (true, [\"x\"])."
        );
    }

    #[test]
    fn a_refusal_at_every_attempt_says_how_often_and_to_run_the_upload_again() {
        assert_eq!(
            describe_dsym_upload_refusal(5, 40, &[]),
            "OneUptime refused it 5 times, over 40 seconds. Run the upload again in a few minutes."
        );
        let app = json!({ "debugId": APP_UUID, "architecture": "arm64", "binaryName": "MyApp" });
        assert_eq!(
            describe_dsym_upload_refusal(5, 40, &[app]),
            format!("Uploaded 1 dSYM: MyApp (arm64, {APP_UUID}). OneUptime refused the rest 5 times, over 40 seconds. Run the upload again in a few minutes.")
        );
    }
}
