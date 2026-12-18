//! Whose code a profile's frame is - the application's own, a library's, the language runtime's
//! or the operating system's - as Node told them apart for the Profiler and its tools
//! (`Common/Utils/Profiles/ProfileFrames.ts`). A stack's own-code time goes to the own function
//! nearest its leaf: the one a change can win the time back in.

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
