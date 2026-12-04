import protobuf from "protobufjs";
import { PrometheusMetricType, metricTypeOf } from "./PrometheusMetricType";
import type {
  PrometheusBucketSpan,
  PrometheusExemplar,
  PrometheusLabel,
  PrometheusMetadata,
  PrometheusNativeHistogram,
  PrometheusSample,
  PrometheusSeries,
  PrometheusWriteRequest,
} from "./PrometheusRemoteWrite";

/*
 * ---------------------------------------------------------------------------
 * REMOTE WRITE 1.0, READ STRAIGHT FROM THE WIRE (#12491).
 *
 * A remote write 1.0 body (prometheus.WriteRequest) was read in three
 * passes: protobufjs decoded it into message objects, a long.js Long for
 * every timestamp; toObject copied that tree into plain objects, each Long
 * turned into a number (longs: Number); and fromV1 built the series the
 * translation reads out of that copy. For Prometheus' default request
 * (2,000 series of 7 labels, a sample each) that was about a third of a
 * translation thread's time.
 *
 * This reads the wire once, into the same PrometheusWriteRequest. Every
 * primitive is read by protobufjs' own Reader, and every message is walked
 * as protobufjs' generated decoder walks it, so a body fails where it
 * failed and one that was read is read the same:
 *
 *   - a field is read as its declared type, whatever wire type it came
 *     with; a repeated number field is a packed run when its wire type says
 *     so, one value otherwise, and the two add up in wire order;
 *   - a field the schema does not have is skipped (Reader.skipType);
 *   - a message, or a packed run, that does not end where its length says
 *     throws, and so does one that claims more bytes than its parent holds;
 *   - nesting past protobufjs' recursion limit throws.
 *
 * And what toObject and fromV1 made of what was read:
 *
 *   - a field the wire did not carry is its zero value, one it carried
 *     more than once its last value;
 *   - a 64-bit integer is a number, as long.js' LongBits.toNumber joins its
 *     halves: one rounding, so a timestamp past 2^53 rounds as it did;
 *   - a native histogram's count and zero count are the float ones when
 *     the wire carried them, before or after the integer ones, and the
 *     integer ones otherwise;
 *   - metadata is kept by family name: the last entry of a name, in the
 *     place of the first; an entry with no family name is dropped.
 *
 * PrometheusRemoteWriteV1Reader.test.ts holds it to protobufjs' decode,
 * toObject and fromV1 over thousands of seeded requests, written in every
 * order and form the wire allows, and corruptions of them.
 * ---------------------------------------------------------------------------
 */

// A 64-bit integer as protobufjs' Reader returns it while long.js is loaded.
interface LongLike {
  low: number;
  high: number;
}

const TWO_POW_32: number = 4294967296;

// The wire type of a length-delimited value, which a packed run is.
const WIRE_LENGTH_DELIMITED: number = 2;

/*
 * A varint 64-bit field as the Reader returns it - a Long while long.js is
 * loaded (protobufjs depends on it), otherwise a number - as toObject
 * turns it into a number: LongBits.toNumber, the halves joined in one
 * rounding.
 */
function longToNumber(value: LongLike | number, unsigned: boolean): number {
  if (typeof value === "number") {
    return value;
  }

  const low: number = value.low >>> 0;
  const high: number = value.high >>> 0;

  if (!unsigned && high >>> 31 === 1) {
    const negatedLow: number = (~low + 1) >>> 0;
    let negatedHigh: number = ~high >>> 0;

    if (negatedLow === 0) {
      negatedHigh = (negatedHigh + 1) >>> 0;
    }

    return -(negatedLow + negatedHigh * TWO_POW_32);
  }

  return low + high * TWO_POW_32;
}

function readInt64(reader: protobuf.Reader): number {
  return longToNumber(reader.int64() as unknown as LongLike | number, false);
}

function readUint64(reader: protobuf.Reader): number {
  return longToNumber(reader.uint64() as unknown as LongLike | number, true);
}

function readSint64(reader: protobuf.Reader): number {
  return longToNumber(reader.sint64() as unknown as LongLike | number, false);
}

/*
 * Narrow the reader to an embedded message of `length` bytes, as the
 * generated decoder does, and return the reader's length outside it, for
 * leaveMessage.
 */
function enterMessage(
  reader: protobuf.Reader,
  length: number,
  depth: number,
): number {
  if (depth > protobuf.Reader.recursionLimit) {
    throw Error("maximum nesting depth exceeded");
  }

  const end: number = reader.pos + length;

  if (end > reader.len) {
    throw RangeError("index out of range");
  }

  const outer: number = reader.len;
  reader.len = end;
  return outer;
}

// The message read must end exactly where its length said.
function leaveMessage(
  reader: protobuf.Reader,
  end: number,
  outer: number,
): void {
  if (reader.pos !== end) {
    throw RangeError("index out of range");
  }

  reader.len = outer;
}

/*
 * One value of a repeated number field, or a packed run of them, by the
 * wire type the tag says: as the generated decoder reads a packable field.
 */
function readNumbers(
  reader: protobuf.Reader,
  tag: number,
  messageEnd: number,
  read: (reader: protobuf.Reader) => number,
  into: Array<number>,
): void {
  if ((tag & 7) !== WIRE_LENGTH_DELIMITED) {
    into.push(read(reader));
    return;
  }

  const runEnd: number = reader.uint32() + reader.pos;

  if (runEnd > reader.len) {
    throw RangeError("index out of range");
  }

  reader.len = runEnd;

  while (reader.pos < runEnd) {
    into.push(read(reader));
  }

  if (reader.pos !== runEnd) {
    throw RangeError("index out of range");
  }

  reader.len = messageEnd;
}

function readDouble(reader: protobuf.Reader): number {
  return reader.double();
}

// prometheus.Label: name = 1, value = 2.
function readLabel(
  reader: protobuf.Reader,
  length: number,
  depth: number,
): PrometheusLabel {
  const outer: number = enterMessage(reader, length, depth);
  const end: number = reader.len;
  let name: string = "";
  let value: string = "";

  while (reader.pos < end) {
    const tag: number = reader.uint32();

    switch (tag >>> 3) {
      case 1:
        name = reader.string();
        break;
      case 2:
        value = reader.string();
        break;
      default:
        reader.skipType(tag & 7, depth);
        break;
    }
  }

  leaveMessage(reader, end, outer);

  return { name: name, value: value };
}

// prometheus.Sample: value = 1 (double), timestamp = 2 (int64).
function readSample(
  reader: protobuf.Reader,
  length: number,
  depth: number,
): PrometheusSample {
  const outer: number = enterMessage(reader, length, depth);
  const end: number = reader.len;
  let value: number = 0;
  let timestampMs: number = 0;

  while (reader.pos < end) {
    const tag: number = reader.uint32();

    switch (tag >>> 3) {
      case 1:
        value = reader.double();
        break;
      case 2:
        timestampMs = readInt64(reader);
        break;
      default:
        reader.skipType(tag & 7, depth);
        break;
    }
  }

  leaveMessage(reader, end, outer);

  // 1.0 has no start_timestamp.
  return { value: value, timestampMs: timestampMs, startTimestampMs: 0 };
}

// prometheus.Exemplar: labels = 1, value = 2 (double), timestamp = 3 (int64).
function readExemplar(
  reader: protobuf.Reader,
  length: number,
  depth: number,
): PrometheusExemplar {
  const outer: number = enterMessage(reader, length, depth);
  const end: number = reader.len;
  const labels: Array<PrometheusLabel> = [];
  let value: number = 0;
  let timestampMs: number = 0;

  while (reader.pos < end) {
    const tag: number = reader.uint32();

    switch (tag >>> 3) {
      case 1:
        labels.push(readLabel(reader, reader.uint32(), depth + 1));
        break;
      case 2:
        value = reader.double();
        break;
      case 3:
        timestampMs = readInt64(reader);
        break;
      default:
        reader.skipType(tag & 7, depth);
        break;
    }
  }

  leaveMessage(reader, end, outer);

  return { labels: labels, value: value, timestampMs: timestampMs };
}

// prometheus.BucketSpan: offset = 1 (sint32), length = 2 (uint32).
function readBucketSpan(
  reader: protobuf.Reader,
  length: number,
  depth: number,
): PrometheusBucketSpan {
  const outer: number = enterMessage(reader, length, depth);
  const end: number = reader.len;
  let offset: number = 0;
  let spanLength: number = 0;

  while (reader.pos < end) {
    const tag: number = reader.uint32();

    switch (tag >>> 3) {
      case 1:
        offset = reader.sint32();
        break;
      case 2:
        spanLength = reader.uint32();
        break;
      default:
        reader.skipType(tag & 7, depth);
        break;
    }
  }

  leaveMessage(reader, end, outer);

  return { offset: offset, length: spanLength };
}

/*
 * prometheus.Histogram: count_int = 1 (uint64) or count_float = 2,
 * sum = 3, schema = 4 (sint32), zero_threshold = 5, zero_count_int = 6
 * (uint64) or zero_count_float = 7, negative_spans = 8, negative_deltas = 9
 * (sint64), negative_counts = 10, positive_spans = 11, positive_deltas = 12
 * (sint64), positive_counts = 13, reset_hint = 14 (an enum, read and not
 * kept), timestamp = 15 (int64), custom_values = 16. The rest are doubles.
 */
function readHistogram(
  reader: protobuf.Reader,
  length: number,
  depth: number,
): PrometheusNativeHistogram {
  const outer: number = enterMessage(reader, length, depth);
  const end: number = reader.len;
  let countInt: number = 0;
  let countFloat: number = 0;
  let hasCountFloat: boolean = false;
  let sum: number = 0;
  let schema: number = 0;
  let zeroThreshold: number = 0;
  let zeroCountInt: number = 0;
  let zeroCountFloat: number = 0;
  let hasZeroCountFloat: boolean = false;
  let timestampMs: number = 0;
  const negativeSpans: Array<PrometheusBucketSpan> = [];
  const negativeDeltas: Array<number> = [];
  const negativeCounts: Array<number> = [];
  const positiveSpans: Array<PrometheusBucketSpan> = [];
  const positiveDeltas: Array<number> = [];
  const positiveCounts: Array<number> = [];
  const customValues: Array<number> = [];

  while (reader.pos < end) {
    const tag: number = reader.uint32();

    switch (tag >>> 3) {
      case 1:
        countInt = readUint64(reader);
        break;
      case 2:
        countFloat = reader.double();
        hasCountFloat = true;
        break;
      case 3:
        sum = reader.double();
        break;
      case 4:
        schema = reader.sint32();
        break;
      case 5:
        zeroThreshold = reader.double();
        break;
      case 6:
        zeroCountInt = readUint64(reader);
        break;
      case 7:
        zeroCountFloat = reader.double();
        hasZeroCountFloat = true;
        break;
      case 8:
        negativeSpans.push(readBucketSpan(reader, reader.uint32(), depth + 1));
        break;
      case 9:
        readNumbers(reader, tag, end, readSint64, negativeDeltas);
        break;
      case 10:
        readNumbers(reader, tag, end, readDouble, negativeCounts);
        break;
      case 11:
        positiveSpans.push(readBucketSpan(reader, reader.uint32(), depth + 1));
        break;
      case 12:
        readNumbers(reader, tag, end, readSint64, positiveDeltas);
        break;
      case 13:
        readNumbers(reader, tag, end, readDouble, positiveCounts);
        break;
      case 14:
        reader.int32();
        break;
      case 15:
        timestampMs = readInt64(reader);
        break;
      case 16:
        readNumbers(reader, tag, end, readDouble, customValues);
        break;
      default:
        reader.skipType(tag & 7, depth);
        break;
    }
  }

  leaveMessage(reader, end, outer);

  return {
    count: hasCountFloat ? countFloat : countInt,
    sum: sum,
    schema: schema,
    zeroThreshold: zeroThreshold,
    zeroCount: hasZeroCountFloat ? zeroCountFloat : zeroCountInt,
    negativeSpans: negativeSpans,
    negativeDeltas: negativeDeltas,
    negativeCounts: negativeCounts,
    positiveSpans: positiveSpans,
    positiveDeltas: positiveDeltas,
    positiveCounts: positiveCounts,
    customValues: customValues,
    timestampMs: timestampMs,
    // 1.0 has no start_timestamp.
    startTimestampMs: 0,
  };
}

// prometheus.TimeSeries: labels = 1, samples = 2, exemplars = 3, histograms = 4.
function readTimeSeries(
  reader: protobuf.Reader,
  length: number,
  depth: number,
): PrometheusSeries {
  const outer: number = enterMessage(reader, length, depth);
  const end: number = reader.len;
  const labels: Array<PrometheusLabel> = [];
  const samples: Array<PrometheusSample> = [];
  const histograms: Array<PrometheusNativeHistogram> = [];
  const exemplars: Array<PrometheusExemplar> = [];

  while (reader.pos < end) {
    const tag: number = reader.uint32();

    switch (tag >>> 3) {
      case 1:
        labels.push(readLabel(reader, reader.uint32(), depth + 1));
        break;
      case 2:
        samples.push(readSample(reader, reader.uint32(), depth + 1));
        break;
      case 3:
        exemplars.push(readExemplar(reader, reader.uint32(), depth + 1));
        break;
      case 4:
        histograms.push(readHistogram(reader, reader.uint32(), depth + 1));
        break;
      default:
        reader.skipType(tag & 7, depth);
        break;
    }
  }

  leaveMessage(reader, end, outer);

  return {
    labels: labels,
    samples: samples,
    histograms: histograms,
    exemplars: exemplars,
    // 1.0's metadata is matched to series by name later (toOtlp).
    type: PrometheusMetricType.Unknown,
    help: "",
    unit: "",
    createdTimestampMs: 0,
    invalidLabels: false,
  };
}

/*
 * prometheus.MetricMetadata: type = 1 (an enum), metric_family_name = 2,
 * help = 4, unit = 5. Kept by family name; one with none is dropped.
 */
function readMetadata(
  reader: protobuf.Reader,
  length: number,
  depth: number,
  into: Map<string, PrometheusMetadata>,
): void {
  const outer: number = enterMessage(reader, length, depth);
  const end: number = reader.len;
  let type: number = 0;
  let familyName: string = "";
  let help: string = "";
  let unit: string = "";

  while (reader.pos < end) {
    const tag: number = reader.uint32();

    switch (tag >>> 3) {
      case 1:
        type = reader.int32();
        break;
      case 2:
        familyName = reader.string();
        break;
      case 4:
        help = reader.string();
        break;
      case 5:
        unit = reader.string();
        break;
      default:
        reader.skipType(tag & 7, depth);
        break;
    }
  }

  leaveMessage(reader, end, outer);

  if (!familyName) {
    return;
  }

  into.set(familyName, {
    type: metricTypeOf(type),
    help: help,
    unit: unit,
  });
}

export default class PrometheusRemoteWriteV1Reader {
  /*
   * A decompressed remote write 1.0 body (prometheus.WriteRequest), as
   * PrometheusRemoteWrite.decode reads it: timeseries = 1, metadata = 3.
   * Throws where protobufjs' decode threw; the caller has counted it
   * (ProtobufElementCount) first.
   */
  public static read(body: Uint8Array): PrometheusWriteRequest {
    const reader: protobuf.Reader = protobuf.Reader.create(body);
    const end: number = reader.len;
    const series: Array<PrometheusSeries> = [];
    const metadata: Map<string, PrometheusMetadata> = new Map<
      string,
      PrometheusMetadata
    >();

    while (reader.pos < end) {
      const tag: number = reader.uint32();

      switch (tag >>> 3) {
        case 1:
          series.push(readTimeSeries(reader, reader.uint32(), 1));
          break;
        case 3:
          readMetadata(reader, reader.uint32(), 1, metadata);
          break;
        default:
          reader.skipType(tag & 7, 0);
          break;
      }
    }

    return { series: series, metadata: metadata };
  }
}
