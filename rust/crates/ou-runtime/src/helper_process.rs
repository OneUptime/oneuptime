//! A helper process: the server's own binary, started again for one task that could bring down
//! whoever does it. A file to draw or the answer of a database can ask for any amount of memory,
//! so such a process has a limit of its own ([`limit_memory`]).

/// A variable for the environment of a helper process, and its value. The limit counts all the
/// memory its allocator has, so the allocator hands back at once what nothing is on any longer,
/// which the server's keeps for a second (`.cargo/config.toml`).
pub const HANDS_MEMORY_BACK_AT_ONCE: (&str, &str) =
    ("_RJEM_MALLOC_CONF", "dirty_decay_ms:0,retain:false");

/// Keeps this process from using more than `bytes` of memory, and from leaving what it holds, a
/// password maybe, on the disk when it is ended for that.
#[cfg(unix)]
pub fn limit_memory(bytes: u64) {
    use rustix::process::{setrlimit, Resource, Rlimit};

    for (resource, most) in [(Resource::Data, bytes), (Resource::Core, 0)] {
        let limit = Rlimit {
            current: Some(most),
            maximum: Some(most),
        };
        // It is refused only where a lower limit holds already.
        let _ = setrlimit(resource, limit);
    }
}
