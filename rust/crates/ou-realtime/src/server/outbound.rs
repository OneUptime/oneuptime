//! What waits to be sent to the pages, counted in bytes.
//!
//! A packet may be as long as a postmortem is, so the number of them bounds nothing: a page that
//! takes none of what it is sent would keep all of it in the server's memory, for as long as it
//! goes on answering its pings. Each socket has a limit, and there is one for all of them
//! together. A socket that passes one is closed, and its page connects again.

use crate::protocol::EnginePacket;
use ou_runtime::shared_memory::{MemoryShare, SharedMemory};
use parking_lot::Mutex;
use std::sync::Arc;

const KIB: usize = 1024;

/// What waits for all pages of this process: `16 KiB` for each at once, and `256 MiB` for all
/// together beyond that. The first is room for dozens of changes of records, so what other pages
/// hold closes none that reads what it is sent.
pub(super) static OF_ALL_SOCKETS: SharedMemory = SharedMemory::in_steps_of(16 * KIB, 16 * KIB, 256);

/// What waits to be sent on one socket.
#[derive(Debug)]
pub(super) struct Outbound {
    max_bytes: usize,
    held: Arc<Mutex<Held>>,
}

#[derive(Debug)]
struct Held {
    bytes: usize,
    memory: MemoryShare,
}

impl Outbound {
    pub(super) fn new(max_bytes: usize, memory: &'static SharedMemory) -> Self {
        let held = Held {
            bytes: 0,
            memory: memory.share(),
        };
        Self {
            max_bytes,
            held: Arc::new(Mutex::new(held)),
        }
    }

    /// `packet`, counted until it is dropped. `None` when too much waits for the page, or for all
    /// pages together.
    pub(super) fn count(&self, packet: EnginePacket) -> Option<OutboundPacket> {
        let text = match &packet {
            EnginePacket::Message(text) => text.len(),
            _ => 0,
        };
        let bytes = size_of::<OutboundPacket>() + text;
        let mut held = self.held.lock();
        let waiting = held.bytes + bytes;
        if waiting > self.max_bytes || held.memory.hold_at_least(waiting).is_err() {
            return None;
        }
        held.bytes = waiting;
        Some(OutboundPacket {
            packet,
            _counted: Counted {
                bytes,
                of: Arc::clone(&self.held),
            },
        })
    }
}

/// A packet that waits to be sent.
#[derive(Debug)]
pub(super) struct OutboundPacket {
    pub(super) packet: EnginePacket,
    _counted: Counted,
}

/// What a packet takes of its socket's memory. It is given back when this is dropped.
#[derive(Debug)]
struct Counted {
    bytes: usize,
    of: Arc<Mutex<Held>>,
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut held = self.of.lock();
        held.bytes -= self.bytes;
        let left = held.bytes;
        held.memory.give_back_to(left);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// `16 KiB` for each at once, and `1 MiB` for all of a test's own sockets beyond that.
    fn memory() -> &'static SharedMemory {
        Box::leak(Box::new(SharedMemory::in_steps_of(16 * KIB, 16 * KIB, 1)))
    }

    fn of_kilobytes(length: usize) -> EnginePacket {
        EnginePacket::Message("x".repeat(length * KIB))
    }

    #[test]
    fn a_packet_counts_until_it_is_dropped() -> TestResult {
        let page = Outbound::new(100 * KIB, memory());
        let first = page.count(of_kilobytes(60)).ok_or("there is room")?;
        // One that is refused counts for nothing.
        assert!(page.count(of_kilobytes(40)).is_none());
        let second = page.count(of_kilobytes(39)).ok_or("there is room")?;
        assert!(page.count(of_kilobytes(1)).is_none());
        drop(first);
        assert!(page.count(of_kilobytes(60)).is_some());
        drop(second);
        assert!(page.count(of_kilobytes(99)).is_some());
        // One without a text takes room as well.
        let pings: Vec<_> = (0..5_000)
            .map_while(|_| page.count(EnginePacket::Ping(None)))
            .collect();
        assert_eq!(pings.len(), 100 * KIB / size_of::<OutboundPacket>());
        Ok(())
    }

    #[test]
    fn what_others_hold_refuses_only_a_page_that_has_much_waiting() -> TestResult {
        let all = memory();
        let page = || Outbound::new(2 * KIB * KIB, all);
        let (one, another, much, little) = (page(), page(), page(), page());
        let held = one.count(of_kilobytes(KIB)).ok_or("there is room")?;
        // One at a time may hold more than all share.
        let beyond = another.count(of_kilobytes(100)).ok_or("there is room")?;
        assert!(much.count(of_kilobytes(17)).is_none());
        assert!(little.count(of_kilobytes(15)).is_some());
        drop(held);
        assert!(much.count(of_kilobytes(17)).is_some());
        drop(beyond);
        // All of it is free again.
        let (held, beyond) = (
            one.count(of_kilobytes(KIB)),
            another.count(of_kilobytes(100)),
        );
        assert!(held.is_some() && beyond.is_some());
        Ok(())
    }
}
