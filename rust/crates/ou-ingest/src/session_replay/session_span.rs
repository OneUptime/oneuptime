//! When a session began, and until when its recording is kept. All its pieces, and its headers, say
//! the same of both, so that a session goes as a whole and not its beginning first (#18711).

use super::*;
use std::time::Duration;

const HOUR_MS: i64 = 60 * 60 * 1000;
/// The longest a recorder records one session (`SESSION_REPLAY_MAX_SESSION_MS`).
const MAX_SESSION_MS: i64 = 4 * HOUR_MS;
/// The longest a recorder keeps a piece that it cannot send
/// (`SESSION_REPLAY_MAX_OFFLINE_DELAY_MS`).
const MAX_OFFLINE_DELAY_MS: i64 = 3 * 24 * HOUR_MS;

/// How long after the first piece of a session another one can come: the longest a session is
/// recorded, and the longest a piece of it is kept on the device.
pub(super) const PIECES_COME_WITHIN: Duration = Duration::from_secs((4 + 3 * 24) * 60 * 60);

/// When a session began, and until when everything of it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionSpan {
    pub(super) began: DateTime<Utc>,
    pub(super) kept_until: DateTime<Utc>,
}

impl SessionSpan {
    /// What `piece`, which arrived at `now`, says of its session (`resolveSessionStart`).
    ///
    /// The visitor's clock may be days off, so this server's decides: at the latest, the session
    /// began when the piece arrived, less what was recorded before it and less the time that the
    /// piece waited on the device. The start that the piece names is believed up to the length of
    /// a session before that. The wait lies between two readings of the device's own clock, which
    /// are both off by the same: a recording made without a connection keeps its day, and a wrong
    /// clock moves the start by no more than those hours.
    pub(super) fn said_by(
        piece: &SessionReplayChunkEnvelope,
        retention_days: i64,
        now: DateTime<Utc>,
    ) -> Self {
        let ms = |said: u64| i64::try_from(said).unwrap_or(i64::MAX);
        let named = Some(ms(piece.session_start_unix_ms)).filter(|start| *start > 0);
        let waited = named.map_or(0, |start| {
            let recorded_until = start.saturating_add(ms(piece.chunk_end_offset_ms));
            let sent = ms(piece.client_send_unix_ms);
            sent.saturating_sub(recorded_until)
                .clamp(0, MAX_OFFLINE_DELAY_MS)
        });
        let latest = now
            .timestamp_millis()
            .saturating_sub(ms(piece.chunk_start_offset_ms))
            .saturating_sub(waited);
        let earliest = latest.saturating_sub(MAX_SESSION_MS);
        let began = named.map_or(latest, |start| start.clamp(earliest, latest));
        let began = DateTime::from_timestamp_millis(began).unwrap_or(now);
        Self {
            began,
            kept_until: later(
                began,
                ChronoDuration::try_days(retention_days.clamp(1, 365)),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY_MS: i64 = 24 * HOUR_MS;
    /// 2026-05-20 12:00:00 UTC, by this server's clock.
    const NOW_MS: i64 = 1_779_278_400_000;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A piece of a session that began at `start_ms` by the device's clock.
    fn piece(
        start_ms: i64,
        offsets_ms: (i64, i64),
        sent_ms: i64,
    ) -> Result<SessionReplayChunkEnvelope, Box<dyn std::error::Error>> {
        let header = json!({
            "v": 1, "appIdentifier": "shop", "sessionId": "visit", "tabId": "page",
            "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 2,
            "consentState": "Granted",
            "sessionStartUnixMs": start_ms, "clientSendUnixMs": sent_ms,
            "chunkStartOffsetMs": offsets_ms.0, "chunkEndOffsetMs": offsets_ms.1,
        });
        let body = [header.to_string().as_bytes(), b"\n[]"].concat();
        let parsed = SessionReplayEnvelopeParser::parse(&body, "shop").map_err(|e| e.message)?;
        let frame = parsed.frames.into_iter().next().ok_or("a piece")?;
        Ok(frame.envelope)
    }

    /// How long before `NOW_MS` a session began, as each of the pieces has it that arrive then.
    #[test]
    fn a_session_began_when_it_was_recorded() -> TestResult {
        let minute = 60 * 1000;
        for (case, said, began_ms_ago) in [
            (
                "sent at once",
                piece(NOW_MS - 15_000, (0, 15_000), NOW_MS)?,
                15_000,
            ),
            (
                "the last of a session of three hours",
                piece(
                    NOW_MS - 3 * HOUR_MS,
                    (3 * HOUR_MS - 15_000, 3 * HOUR_MS),
                    NOW_MS,
                )?,
                3 * HOUR_MS,
            ),
            (
                "made two days ago without a connection",
                piece(NOW_MS - 2 * DAY_MS, (minute, 2 * minute), NOW_MS)?,
                2 * DAY_MS,
            ),
            (
                "the same, on a clock that is five days behind",
                piece(
                    NOW_MS - 7 * DAY_MS,
                    (minute, 2 * minute),
                    NOW_MS - 5 * DAY_MS,
                )?,
                2 * DAY_MS - minute + 4 * HOUR_MS,
            ),
            (
                "sent at once, on a clock that is two days behind",
                piece(NOW_MS - 2 * DAY_MS, (0, 0), NOW_MS - 2 * DAY_MS)?,
                4 * HOUR_MS,
            ),
            (
                "sent at once, on a clock that is a year ahead",
                piece(
                    NOW_MS + 365 * DAY_MS,
                    (minute, 2 * minute),
                    NOW_MS + 365 * DAY_MS + 2 * minute,
                )?,
                minute,
            ),
            (
                "it does not say when it was sent",
                piece(NOW_MS - 2 * DAY_MS, (0, minute), 0)?,
                4 * HOUR_MS,
            ),
            (
                "it does not say when the session began",
                piece(0, (minute, 2 * minute), NOW_MS)?,
                minute,
            ),
            (
                "longer on the device than a recorder keeps it",
                piece(NOW_MS - 30 * DAY_MS, (0, 0), NOW_MS)?,
                3 * DAY_MS + 4 * HOUR_MS,
            ),
        ] {
            let now = DateTime::from_timestamp_millis(NOW_MS).ok_or("a time")?;
            let span = SessionSpan::said_by(&said, 7, now);
            assert_eq!(
                NOW_MS - span.began.timestamp_millis(),
                began_ms_ago,
                "{case}"
            );
            assert_eq!(
                span.kept_until - span.began,
                ChronoDuration::days(7),
                "{case}"
            );
        }
        Ok(())
    }
}
