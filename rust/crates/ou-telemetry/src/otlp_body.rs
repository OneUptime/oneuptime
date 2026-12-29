//! The body of an OTLP request on its way to the decoder, held to the decode budget.
//!
//! What a body takes is counted before it is decoded, and a request that does not fit beside the
//! others waits. Only a few wait unpacked, the others as they were sent: many small requests that
//! unpack to much never hold much more than the budget at once.

use crate::auth::BudgetSignal;
use crate::decode_budget::{
    DecodeByteLease, TelemetryDecodeBudgetTimeoutError, TelemetryDecodeByteBudget,
    DEFAULT_DECODE_BUDGET_TIMEOUT,
};
use crate::decompress::{
    decompress_payload_with_limit, unpack_out_of_the_way, ContentEncoding, DecompressError,
    MAX_ZSTD_WINDOW_BYTES,
};
use crate::otlp_codec::decoded_bytes;
use crate::otlp_http::IngestProcessError;
use crate::unpacked::Unpacked;
use ou_runtime::turns::out_of_the_way;
use std::borrow::Cow;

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

/// Unpacks `body`, sent for `project_id`, and waits until `budget` has room for it and its records.
pub(crate) async fn unpack_within_budget<'a>(
    budget: &TelemetryDecodeByteBudget,
    project_id: &str,
    signal: BudgetSignal,
    is_protobuf: bool,
    body: &'a [u8],
    encoding: ContentEncoding,
    max_unpacked_bytes: usize,
) -> Result<UnpackedBody<'a>, BodyRefusal> {
    let taken_by = |bytes: &[u8]| taken_bytes(signal, is_protobuf, bytes);
    let mut place = None;
    let (bytes, taken) = if encoding == ContentEncoding::Identity {
        let taken = out_of_the_way(body.len(), || taken_by(body)).await?;
        (Cow::Borrowed(body), taken)
    } else {
        let waiting = budget.place_to_unpack(Some(project_id));
        place = Some(waiting.await.map_err(BodyRefusal::NoRoom)?);
        let unpack = |max_bytes| {
            let bytes =
                decompress_payload_with_limit(body, encoding, max_bytes, MAX_ZSTD_WINDOW_BYTES)
                    .map_err(BodyRefusal::Packing)?;
            let taken = taken_by(&bytes)?;
            Ok((bytes, taken))
        };
        let (bytes, taken) = unpack_out_of_the_way(body.len(), max_unpacked_bytes, unpack).await?;
        (Cow::Owned(bytes), taken)
    };
    let timeout = Some(DEFAULT_DECODE_BUDGET_TIMEOUT);
    let room = budget.acquire_of(Some(project_id), taken, timeout);
    let lease = room.await.map_err(BodyRefusal::NoRoom)?;
    drop(place);
    Ok(UnpackedBody { bytes, lease })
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
    use ou_runtime::testing::OtherWork;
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
            "shop",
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_the_records_of_a_large_body_are_counted(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let counts = async {
            let others = OtherWork::begin();
            let budget = TelemetryDecodeByteBudget::new(256 * 1024 * 1024);
            for (spans, goes_on) in [(1_000, false), (100_000, true)] {
                let body = empty_spans(spans);
                let packed = packed(&body)?;
                for (body, encoding) in [
                    (&packed, ContentEncoding::Gzip),
                    (&body, ContentEncoding::Identity),
                ] {
                    let counts = || {
                        let traces = BudgetSignal::Traces;
                        let max_bytes = MAX_UNPACKED_BYTES;
                        unpack_within_budget(
                            &budget, "shop", traces, true, body, encoding, max_bytes,
                        )
                    };
                    let went_on = others.goes_on_during(counts).await;
                    assert_eq!(went_on, goes_on, "{spans} spans, {encoding:?}");
                }
            }
            Ok(())
        };
        tokio::spawn(counts).await?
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
    async fn a_request_waits_until_there_is_room_for_its_records(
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

        // Beside others of its project, which hold as much as one may, a small one waits too.
        let of_shop = budget.acquire_of(Some("shop"), 75 * 1024 * 1024, None);
        let before_it = of_shop.await.map_err(|refusal| refusal.to_string())?;
        let body = packed(&empty_spans(1))?;
        let waiting = tokio::time::timeout(Duration::from_millis(300), unpacked(&budget, &body));
        assert!(waiting.await.is_err(), "it did not wait");
        assert_eq!(budget.in_flight_bytes(), before_it.bytes());
        Ok(())
    }
}
