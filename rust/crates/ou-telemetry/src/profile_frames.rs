//! A frame of a profile's stack: the function it names ([`ProfileFrame`]), and whose code that is
//! ([`frame_origin`]), the application's own, a library's, the language runtime's or the operating
//! system's, as Node told them apart for the Profiler and its tools
//! (`Common/Utils/Profiles/ProfileFrames.ts`). A stack's own-code time goes to the own function
//! nearest its leaf: the one a change can win the time back in.

/// A frame as a stack stores it: `function@file:line`, or the function's name alone when the
/// profiler knew no file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileFrame<'a> {
    /// The function's name.
    pub function: &'a str,
    /// Its file, "" when it is not known.
    pub file: &'a str,
    /// The line it was sampled at, 0 when it is not known.
    pub line: u32,
    /// What the function is told by, its name and file: its lines move with every deploy, and one
    /// profile meets it at many.
    pub place: &'a str,
}

impl<'a> ProfileFrame<'a> {
    /// Reads a stored frame (`parseProfileFrame`): the name ends at the first `@`, and the file
    /// at the last colon that a line's number follows, since `C:\app\Cart.cs` has a colon too.
    pub fn read(stored: &'a str) -> Self {
        let Some((function, location)) = stored.split_once('@') else {
            return Self {
                function: stored,
                file: "",
                line: 0,
                place: stored,
            };
        };
        let (file, line) = location
            .rsplit_once(':')
            .filter(|(_, line)| {
                (1..=9).contains(&line.len()) && line.bytes().all(|byte| byte.is_ascii_digit())
            })
            .and_then(|(file, line)| Some((file, line.parse().ok()?)))
            .unwrap_or((location, 0));
        let place = match file {
            "" => function,
            _ => &stored[..function.len() + 1 + file.len()],
        };
        Self {
            function,
            file,
            line,
            place,
        }
    }
}

/// Whose code a frame is (`ProfileFrameOrigin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameOrigin {
    /// The application's own code.
    Own,
    /// A library the application depends on (`node_modules`, `site-packages`, ...).
    Dependency,
    /// The language runtime and its standard library.
    Runtime,
    /// The operating system: the kernel, libc and other shared libraries.
    Native,
    /// A frame with no file and no telling name.
    Unknown,
}

impl FrameOrigin {
    /// Whose code it is, as a person reads it (`ProfileEvidence.describeOrigin`).
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Own => "the application's own code",
            Self::Dependency => "a library",
            Self::Runtime => "the language runtime",
            Self::Native => "the operating system",
            Self::Unknown => "unknown",
        }
    }
}

/// What a library's path holds.
const DEPENDENCY_PATHS: [&str; 10] = [
    "node_modules/",
    "site-packages/",
    "dist-packages/",
    "/vendor/",
    "/gems/",
    "/go/pkg/mod/",
    "/.m2/repository/",
    "/.nuget/packages/",
    "/.cargo/registry/",
    "/bower_components/",
];

/// What a path of the runtime or its standard library begins with.
const RUNTIME_PATHS: [&str; 17] = [
    "node:",
    "internal/",
    "/usr/local/go/",
    "/usr/lib/go/",
    "runtime/",
    "/opt/python",
    "/usr/local/lib/python",
    "/usr/lib/python",
    "/usr/local/lib/ruby/",
    "/usr/lib/ruby/",
    "java/",
    "javax/",
    "jdk/",
    "jdk.",
    "[v8",
    "v8::",
    "<frozen ",
];

/// What the name of a runtime's own function begins with, for a frame with no file.
const RUNTIME_FUNCTIONS: [&str; 13] = [
    "runtime.",
    "runtime/",
    "java.",
    "javax.",
    "jdk.",
    "sun.",
    "com.sun.",
    "System.",
    "Microsoft.",
    "V8::",
    "v8::",
    "(garbage collector)",
    "(program)",
];

/// The runtime's idle frame, which has no file either.
const IDLE_FUNCTION: &str = "(idle)";

/// What a path of the operating system's begins with.
const NATIVE_PATHS: [&str; 5] = ["[kernel", "/lib/", "/lib64/", "/usr/lib/", "/usr/lib64/"];

/// Whose code the frame `function_name` in `file_name` is (`getProfileFrameOrigin`), the kind the
/// profiler gave it (`kernel`, `native`, ...) deciding where neither tells.
pub fn frame_origin(file_name: &str, function_name: &str, frame_type: &str) -> FrameOrigin {
    let kind = frame_type.trim().to_lowercase();
    if kind == "kernel" {
        return FrameOrigin::Native;
    }
    let file = file_name.trim().to_lowercase().replace('\\', "/");
    if !file.is_empty() {
        let begins = |beginnings: &[&str]| beginnings.iter().any(|start| file.starts_with(start));
        return if DEPENDENCY_PATHS.iter().any(|path| file.contains(path)) {
            FrameOrigin::Dependency
        } else if begins(&RUNTIME_PATHS) {
            FrameOrigin::Runtime
        } else if begins(&NATIVE_PATHS) || file.ends_with(".so") || file.contains(".so.") {
            FrameOrigin::Native
        } else {
            FrameOrigin::Own
        };
    }
    let name = function_name.trim();
    if name.is_empty() {
        FrameOrigin::Unknown
    } else if name.starts_with(IDLE_FUNCTION)
        || RUNTIME_FUNCTIONS
            .iter()
            .any(|start| name.starts_with(start))
    {
        FrameOrigin::Runtime
    } else if name.starts_with("0x") {
        FrameOrigin::Unknown
    } else if kind == "native" {
        FrameOrigin::Native
    } else {
        FrameOrigin::Own
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_is_its_name_and_file_whatever_line_it_was_sampled_at() {
        for (stored, function, file, line, place) in [
            (
                "total@src/cart.ts:12",
                "total",
                "src/cart.ts",
                12,
                "total@src/cart.ts",
            ),
            (
                "total@src/cart.ts:7",
                "total",
                "src/cart.ts",
                7,
                "total@src/cart.ts",
            ),
            (
                "total@src/cart.ts",
                "total",
                "src/cart.ts",
                0,
                "total@src/cart.ts",
            ),
            (
                "Total@C:\\app\\Cart.cs",
                "Total",
                "C:\\app\\Cart.cs",
                0,
                "Total@C:\\app\\Cart.cs",
            ),
            (
                "Total@C:\\app\\Cart.cs:3",
                "Total",
                "C:\\app\\Cart.cs",
                3,
                "Total@C:\\app\\Cart.cs",
            ),
            (
                "load@https://example.com:8080/a.js:5",
                "load",
                "https://example.com:8080/a.js",
                5,
                "load@https://example.com:8080/a.js",
            ),
            // More digits than a line has, none, and a scope of an address.
            (
                "load@a.js:1234567890",
                "load",
                "a.js:1234567890",
                0,
                "load@a.js:1234567890",
            ),
            ("load@a.js:", "load", "a.js:", 0, "load@a.js:"),
            ("@a.js:5", "", "a.js", 5, "@a.js"),
            // Without a file: a bare name, whatever colons it has.
            (
                "std::vec::push:12",
                "std::vec::push:12",
                "",
                0,
                "std::vec::push:12",
            ),
            ("main@", "main", "", 0, "main"),
            ("main@:12", "main", "", 12, "main"),
            (
                "größe@straße.rs:4",
                "größe",
                "straße.rs",
                4,
                "größe@straße.rs",
            ),
            ("", "", "", 0, ""),
        ] {
            let read = ProfileFrame::read(stored);
            assert_eq!(
                (read.function, read.file, read.line, read.place),
                (function, file, line, place),
                "{stored}"
            );
            // What tells a function reads as itself, wherever it has a file.
            assert_eq!(
                ProfileFrame::read(read.place).function,
                function,
                "{stored}"
            );
        }
    }

    #[test]
    fn a_frames_path_then_its_name_then_its_kind_tell_whose_code_it_is() {
        for (file, function, kind, wanted) in [
            ("src/cart.ts", "total", "", FrameOrigin::Own),
            ("C:\\app\\Cart.cs", "Total", "", FrameOrigin::Own),
            (
                "/srv/app/node_modules/pg/lib/client.js",
                "query",
                "",
                FrameOrigin::Dependency,
            ),
            (
                "C:\\app\\Node_Modules\\pg\\client.js",
                "query",
                "",
                FrameOrigin::Dependency,
            ),
            (
                "node:internal/timers",
                "listOnTimeout",
                "",
                FrameOrigin::Runtime,
            ),
            (
                "/usr/local/go/src/runtime/proc.go",
                "mcall",
                "",
                FrameOrigin::Runtime,
            ),
            (
                "/usr/lib/python3.12/json/decoder.py",
                "decode",
                "",
                FrameOrigin::Runtime,
            ),
            (
                "/usr/lib/x86_64-linux-gnu/libc.so.6",
                "read",
                "",
                FrameOrigin::Native,
            ),
            ("/opt/app/libfast.so", "hash", "", FrameOrigin::Native),
            ("src/cart.ts", "total", "kernel", FrameOrigin::Native),
            ("", "runtime.gcBgMarkWorker", "", FrameOrigin::Runtime),
            ("", "(idle)", "", FrameOrigin::Runtime),
            ("", "0x7f1c", "native", FrameOrigin::Unknown),
            ("", "memcpy", "native", FrameOrigin::Native),
            ("", "main.handler", "", FrameOrigin::Own),
            ("", "", "", FrameOrigin::Unknown),
        ] {
            assert_eq!(
                frame_origin(file, function, kind),
                wanted,
                "{function} in {file:?} ({kind})"
            );
        }
        assert_eq!(FrameOrigin::Dependency.describe(), "a library");
    }
}
