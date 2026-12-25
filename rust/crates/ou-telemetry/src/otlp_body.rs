//! The body of an OTLP request on its way to the decoder, held to the decode budget.
//!
//! What a body takes is counted before it is decoded, and a request that does not fit beside the
//! others waits with nothing but its packed body in hand: many small requests that unpack to much
//! never hold more than the budget at once.

use crate::auth::BudgetSignal;
use crate::decode_budget::{
    estimate_initial_decode_bytes, DecodeByteLease, TelemetryDecodeBudgetTimeoutError,
    TelemetryDecodeByteBudget, DEFAULT_DECODE_BUDGET_TIMEOUT,
};
use crate::decompress::{
    decompress_payload_with_limit, ContentEncoding, DecompressError, MAX_ZSTD_WINDOW_BYTES,
};
use crate::otlp_codec::decoded_bytes;
use crate::otlp_http::IngestProcessError;
use crate::unpacked::Unpacked;
use std::borrow::Cow;

/// How far a packed body is unpacked at first at least: most come to less.
const FIRST_UNPACKED_BYTES: usize = 1024 * 1024;
/// How many times further it is unpacked where it comes to more.
const UNPACKED_FURTHER: usize = 8;

/// A request's body, unpacked, and the lease on what it takes until its records are stored.
#[derive(Debug)]
pub(crate) struct UnpackedBody<'a> {
    pub(crate) bytes: Cow<'a, [u8]>,
    pub(crate) lease: DecodeByteLease,
}

/// Why a request's body is not decoded.
#[derive(Debug)]
pub(crate) enum BodyRefusal {
    /// The requests before it took all the memory there is for decoding.
    NoRoom(TelemetryDecodeBudgetTimeoutError),
    /// It is not packed as it says it is, or unpacks to more than a body may.
    Packing(DecompressError),
    /// It is no OTLP, or its records come to more than a request's may.
    Records(IngestProcessError),
}

/// Unpacks `body` no further than `budget` has room for, until it and its records have theirs.
pub(crate) async fn unpack_within_budget<'a>(
    budget: &TelemetryDecodeByteBudget,
    signal: BudgetSignal,
    is_protobuf: bool,
    body: &'a [u8],
    encoding: ContentEncoding,
    max_unpacked_bytes: usize,
) -> Result<UnpackedBody<'a>, BodyRefusal> {
    let room = |bytes| budget.acquire(bytes, Some(DEFAULT_DECODE_BUDGET_TIMEOUT));
    if encoding == ContentEncoding::Identity {
        let taken = taken_bytes(signal, is_protobuf, body)?;
        return Ok(UnpackedBody {
            bytes: Cow::Borrowed(body),
            lease: room(taken).await.map_err(BodyRefusal::NoRoom)?,
        });
    }
    let mut reserved =
        estimate_initial_decode_bytes(body.len(), true, is_protobuf, max_unpacked_bytes)
            .max(FIRST_UNPACKED_BYTES);
    loop {
        let mut lease = room(reserved).await.map_err(BodyRefusal::NoRoom)?;
        let limit = reserved.min(max_unpacked_bytes);
        let bytes =
            match decompress_payload_with_limit(body, encoding, limit, MAX_ZSTD_WINDOW_BYTES) {
                Err(DecompressError::DecompressedTooLarge { .. }) if limit < max_unpacked_bytes => {
                    reserved = limit
                        .saturating_mul(UNPACKED_FURTHER)
                        .min(max_unpacked_bytes);
                    continue;
                }
                unpacked => unpacked.map_err(BodyRefusal::Packing)?,
            };
        let taken = taken_bytes(signal, is_protobuf, &bytes)?;
        if lease.adjust(taken) {
            return Ok(UnpackedBody {
                bytes: Cow::Owned(bytes),
                lease,
            });
        }
        reserved = taken;
    }
}

/// What an unpacked body and the records in it take, unless that is more than a request may.
fn taken_bytes(signal: BudgetSignal, is_protobuf: bool, body: &[u8]) -> Result<usize, BodyRefusal> {
    let decoded = decoded_bytes(signal, is_protobuf, body)
        .map_err(|refusal| BodyRefusal::Records(refusal.into()))?;
    let fits = Unpacked::decoded().add(decoded);
    fits.map_err(|refusal| BodyRefusal::Records(refusal.into()))?;
    Ok(body.len() + decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{OtlpSpan, ProtoWriter, MAX_DECODED_BYTES};
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write as _;
    use std::time::Duration;

    const MAX_UNPACKED_BYTES: usize = 64 * 1024 * 1024;

    fn packed(body: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(body)?;
        gzip.finish()
    }

    /// `spans` spans without a field, as protobuf.
    fn empty_spans(spans: usize) -> Vec<u8> {
        let message = |number, body: &[u8]| {
            let mut writer = ProtoWriter::new();
            writer.write_bytes(number, body);
            writer.into_bytes()
        };
        message(1, &message(2, &[0x12, 0].repeat(spans)))
    }

    async fn unpacked(
        budget: &TelemetryDecodeByteBudget,
        body: &[u8],
    ) -> Result<(usize, usize), BodyRefusal> {
        let gzip = ContentEncoding::Gzip;
        let unpacking = unpack_within_budget(
            budget,
            BudgetSignal::Traces,
            true,
            body,
            gzip,
            MAX_UNPACKED_BYTES,
        );
        let body = unpacking.await?;
        Ok((body.bytes.len(), body.lease.bytes()))
    }

    #[tokio::test]
    async fn a_request_holds_what_its_records_take() -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(256 * 1024 * 1024);
        for spans in [1, 1_000, 1_000_000] {
            let body = empty_spans(spans);
            let (bytes, held) = unpacked(&budget, &packed(&body)?)
                .await
                .map_err(|refusal| format!("{spans} spans: {refusal:?}"))?;
            assert_eq!(bytes, body.len());
            let records = spans * size_of::<OtlpSpan>();
            assert!(
                held > records && held < 3 * records + 4_096,
                "{spans}: {held}"
            );
        }
        assert_eq!(budget.in_flight_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_request_whose_records_take_too_much_is_refused(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(256 * 1024 * 1024);
        let body = packed(&empty_spans(MAX_DECODED_BYTES / 200))?;
        assert!(body.len() < 16 * 1024, "{}", body.len());
        let refusal = match unpacked(&budget, &body).await {
            Err(BodyRefusal::Records(refusal)) => refusal.to_string(),
            other => format!("{other:?}"),
        };
        assert!(refusal.contains("more than 512 MB"), "{refusal}");
        assert_eq!(budget.in_flight_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_request_waits_for_its_room_with_its_packed_body_alone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(100 * 1024 * 1024);
        let before_it = budget
            .acquire(20 * 1024 * 1024, None)
            .await
            .map_err(|refusal| refusal.to_string())?;
        // 130 MB once it is decoded, more than there is beside the one before it.
        let body = packed(&empty_spans(300_000))?;
        let waiting = tokio::time::timeout(Duration::from_millis(300), unpacked(&budget, &body));
        assert!(waiting.await.is_err(), "it did not wait");
        assert_eq!(budget.in_flight_bytes(), before_it.bytes());
        drop(before_it);
        let taken = unpacked(&budget, &body).await;
        assert!(taken.is_ok(), "{taken:?}");
        Ok(())
    }
}
