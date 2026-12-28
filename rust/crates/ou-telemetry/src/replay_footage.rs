//! Which chunks of a session replay there is something to play in.

/// The recorder whose earlier versions closed a recording with a chunk that holds one event.
const REACT_NATIVE_RECORDER: &str = "rn-view-tree";

/// What a chunk of a recording says about itself.
#[derive(Debug, Clone, Copy)]
pub struct ReplayChunk<'a> {
    /// How many events it holds.
    pub event_count: i64,
    /// Which recorder made it: `dom` or `rn-view-tree`.
    pub recorder_kind: &'a str,
    /// Whether the recorder called it the last one of its tab.
    pub is_final: bool,
    /// Whether it holds a picture of the whole page.
    pub has_full_snapshot: bool,
    /// How long it is, in milliseconds.
    pub length_ms: i64,
}

impl ReplayChunk<'_> {
    /// Whether there is something to play in it (`hasFootage` in Node's `FinalizeSessions.ts`).
    /// A chunk that only closes the recording holds no event or, from the React Native recorder
    /// before #4207, the one moment at which the app came back.
    pub fn has_footage(&self) -> bool {
        let is_only_a_moment = self.recorder_kind == REACT_NATIVE_RECORDER
            && self.is_final
            && !self.has_full_snapshot
            && self.length_ms == 0;
        self.event_count > 0 && !is_only_a_moment
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chunk_that_only_closes_the_recording_is_no_footage() {
        let moment = ReplayChunk {
            event_count: 1,
            recorder_kind: "rn-view-tree",
            is_final: true,
            has_full_snapshot: false,
            length_ms: 0,
        };
        assert!(!moment.has_footage());
        let empty = ReplayChunk {
            event_count: 0,
            length_ms: 5_000,
            ..moment
        };
        assert!(!empty.has_footage());

        for footage in [
            ReplayChunk {
                recorder_kind: "dom",
                ..moment
            },
            ReplayChunk {
                is_final: false,
                ..moment
            },
            ReplayChunk {
                has_full_snapshot: true,
                ..moment
            },
            ReplayChunk {
                length_ms: 40,
                ..moment
            },
        ] {
            assert!(footage.has_footage(), "{footage:?}");
        }
    }
}
