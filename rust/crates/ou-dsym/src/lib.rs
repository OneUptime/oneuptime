//! Shared untrusted Apple Mach-O symbol table ([`macho`]) and ZIP/ZIP64 archive ([`zip`])
//! readers used by both `oneuptime dsym upload` (`ou-cli`) and `POST /dsyms/v1/upload`
//! (`ou-ingest`), matching Node's `MachOSymbols.ts` and `ZipArchive.ts` (#9922, #13881).

pub mod macho;
pub mod zip;

/// The first line of every Apple symbol table OneUptime stores.
pub const APPLE_SYMBOLS_HEADER: &str = "oneuptime-apple-symbols 1";

/// The most symbols one table holds.
pub const MAX_APPLE_SYMBOLS: usize = 2_000_000;

/// The longest symbol name kept, in UTF-16 code units: JavaScript's length of a string.
pub const MAX_APPLE_SYMBOL_NAME_LENGTH: usize = 4096;

/// A function symbol of an Apple binary (`AppleSymbol`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbol {
    /// Bytes from the start of the binary's `__TEXT` segment (its load address) to the
    /// symbol's first instruction.
    pub offset: u64,
    /// The name as the symbol table holds it, without the single leading underscore C adds:
    /// `$s5MyApp18CartViewControllerC8checkoutyyF`, `-[CartViewController checkout]`, `main`.
    pub name: String,
}

/// Function symbols read from one architecture slice of a Mach-O binary (`AppleSymbolFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbolFile {
    /// The binary's UUID (`LC_UUID`): upper case, dashed as `8-4-4-4-12`.
    pub debug_id: String,
    /// Architecture name (`arm64`, `arm64e`, `x86_64`, `armv7`, ...).
    pub architecture: String,
    /// Binary file name (`MyApp`, `CartKit`, ...).
    pub binary_name: String,
    /// Function symbols sorted by rising offset, deduplicated per offset.
    pub symbols: Vec<AppleSymbol>,
    /// End of the last instruction-bearing section relative to the `__TEXT` load base.
    pub text_end_offset: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_shared_limits_and_rejects_non_macho_and_non_zip_inputs() {
        assert_eq!(APPLE_SYMBOLS_HEADER, "oneuptime-apple-symbols 1");
        assert_eq!(zip::ZipLimits::default().max_entry_bytes, 512 * 1024 * 1024);
        assert_eq!(
            zip::ZipLimits::default().max_total_bytes,
            2 * 1024 * 1024 * 1024
        );
        assert_eq!(
            zip::DSYM_UPLOAD_ZIP_LIMITS.max_entry_bytes,
            256 * 1024 * 1024
        );
        assert_eq!(
            zip::DSYM_UPLOAD_ZIP_LIMITS.max_total_bytes,
            512 * 1024 * 1024
        );
        assert!(!macho::is_mach_o_file(b"not a macho"));
        assert_eq!(
            macho::read_mach_o_symbol_files(b"not a macho", "App").err(),
            Some("App is not a Mach-O file.".to_string())
        );
        assert_eq!(
            zip::read_zip_entries(b"not a zip", zip::DSYM_UPLOAD_ZIP_LIMITS).err(),
            Some("This file is not a zip file.".to_string())
        );
        assert_eq!(macho::truncate_utf16("ab\u{1f600}cd", 3), "ab");
        assert_eq!(macho::truncate_utf16("ab\u{1f600}cd", 4), "ab\u{1f600}");
    }
}
