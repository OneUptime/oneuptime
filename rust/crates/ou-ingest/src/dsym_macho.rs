//! Untrusted Apple Mach-O symbol table reader for server-side dSYM uploads (#13881),
//! backed by the shared [`ou_dsym`] crate.

pub use ou_dsym::macho::{is_mach_o_file, read_mach_o_symbol_files};
pub use ou_dsym::{AppleSymbol, AppleSymbolFile};
