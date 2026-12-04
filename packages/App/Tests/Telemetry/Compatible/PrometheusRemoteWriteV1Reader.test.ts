import protobuf from "protobufjs";
import { describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { JSONObject } from "Common/Types/JSON";
import {
  SeededRandom,
  seededRandom,
  shuffled,
} from "Common/Tests/Helpers/SeededRandom";
import PrometheusRemoteWrite, {
  PrometheusBucketSpan,
  PrometheusExemplar,
  PrometheusLabel,
  PrometheusMetadata,
  PrometheusMetricType,
  PrometheusNativeHistogram,
  PrometheusRemoteWriteError,
  PrometheusRemoteWriteVersion,
  PrometheusSample,
  PrometheusSeries,
  PrometheusWriteRequest,
  REMOTE_WRITE_V1_COUNT,
  WriteRequestV1,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/PrometheusRemoteWrite";
import PrometheusRemoteWriteV1Reader from "../../../FeatureSet/Telemetry/Utils/Compatible/PrometheusRemoteWriteV1Reader";
import ProtobufElementCounter, {
  ProtobufElementCount,
  ProtobufElementCountOutcome,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/ProtobufElementCount";

/*
 * ---------------------------------------------------------------------------
 * REMOTE WRITE 1.0 IS READ IN ONE PASS, AND READ AS IT WAS (#12491).
 *
 * PrometheusRemoteWriteV1Reader replaces three passes over every remote
 * write 1.0 body - protobufjs' decode, its toObject copy, and fromV1 - so
 * what it returns must be what they returned, and it must fail where they
 * failed. Here it is held to those three passes, kept below as they were:
 *
 *   - over thousands of requests drawn from a seeded stream and written as
 *     no sender writes them on purpose: fields in any order, singular fields
 *     twice, unknown fields of every wire type, packed and unpacked runs
 *     side by side, both of a histogram's counts, known fields with another
 *     wire type, 64-bit integers at every edge, NaN, staleness markers and
 *     infinities, invalid UTF-8 - each read from a Buffer and from a plain
 *     Uint8Array, which protobufjs reads strings from differently;
 *   - over those requests corrupted - truncated, bytes overwritten, bytes
 *     put in - where it must throw exactly when protobufjs threw, with the
 *     same error, and read the same request when protobufjs read one;
 *   - through PrometheusRemoteWrite.decode, the element count before it
 *     included: the same request, or the same 400 or 413.
 * ---------------------------------------------------------------------------
 */

/*
 * THE READ BEFORE #12491, KEPT AS IT WAS: protobufjs' decode, toObject with
 * PrometheusRemoteWrite's options, then fromV1 and its helpers.
 */
const TO_OBJECT_OPTIONS: protobuf.IConversionOptions = {
  longs: Number,
  enums: Number,
  defaults: false,
  arrays: true,
};

const METRIC_TYPE_BY_NUMBER: ReadonlyArray<PrometheusMetricType> = [
  PrometheusMetricType.Unknown,
  PrometheusMetricType.Counter,
  PrometheusMetricType.Gauge,
  PrometheusMetricType.Histogram,
  PrometheusMetricType.GaugeHistogram,
  PrometheusMetricType.Summary,
  PrometheusMetricType.Info,
  PrometheusMetricType.StateSet,
];

function objects(value: unknown): Array<JSONObject> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.filter((item: unknown): item is JSONObject => {
    return Boolean(item) && typeof item === "object" && !Array.isArray(item);
  });
}

function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function number(value: unknown, fallback: number): number {
  return typeof value === "number" ? value : fallback;
}

function metricType(value: unknown): PrometheusMetricType {
  if (typeof value === "number" && Number.isInteger(value)) {
    return METRIC_TYPE_BY_NUMBER[value] ?? PrometheusMetricType.Unknown;
  }

  return PrometheusMetricType.Unknown;
}

function samplesBefore(value: unknown): Array<PrometheusSample> {
  return objects(value).map((sample: JSONObject): PrometheusSample => {
    return {
      value: number(sample["value"], 0),
      timestampMs: number(sample["timestamp"], 0),
      startTimestampMs: number(sample["startTimestamp"], 0),
    };
  });
}

function histogramsBefore(value: unknown): Array<PrometheusNativeHistogram> {
  return objects(value).map(
    (histogram: JSONObject): PrometheusNativeHistogram => {
      const spans: (spansValue: unknown) => Array<PrometheusBucketSpan> = (
        spansValue: unknown,
      ): Array<PrometheusBucketSpan> => {
        return objects(spansValue).map(
          (span: JSONObject): PrometheusBucketSpan => {
            return {
              offset: number(span["offset"], 0),
              length: number(span["length"], 0),
            };
          },
        );
      };

      const numbers: (numbersValue: unknown) => Array<number> = (
        numbersValue: unknown,
      ): Array<number> => {
        return Array.isArray(numbersValue)
          ? numbersValue.map((item: unknown): number => {
              return number(item, Number.NaN);
            })
          : [];
      };

      return {
        count:
          histogram["countFloat"] !== undefined
            ? number(histogram["countFloat"], 0)
            : number(histogram["countInt"], 0),
        sum: number(histogram["sum"], 0),
        schema: number(histogram["schema"], 0),
        zeroThreshold: number(histogram["zeroThreshold"], 0),
        zeroCount:
          histogram["zeroCountFloat"] !== undefined
            ? number(histogram["zeroCountFloat"], 0)
            : number(histogram["zeroCountInt"], 0),
        negativeSpans: spans(histogram["negativeSpans"]),
        negativeDeltas: numbers(histogram["negativeDeltas"]),
        negativeCounts: numbers(histogram["negativeCounts"]),
        positiveSpans: spans(histogram["positiveSpans"]),
        positiveDeltas: numbers(histogram["positiveDeltas"]),
        positiveCounts: numbers(histogram["positiveCounts"]),
        customValues: numbers(histogram["customValues"]),
        timestampMs: number(histogram["timestamp"], 0),
        startTimestampMs: number(histogram["startTimestamp"], 0),
      };
    },
  );
}

function fromV1(decoded: JSONObject): PrometheusWriteRequest {
  const metadata: Map<string, PrometheusMetadata> = new Map<
    string,
    PrometheusMetadata
  >();

  for (const entry of objects(decoded["metadata"])) {
    const familyName: string = text(entry["metricFamilyName"]);

    if (!familyName) {
      continue;
    }

    metadata.set(familyName, {
      type: metricType(entry["type"]),
      help: text(entry["help"]),
      unit: text(entry["unit"]),
    });
  }

  const v1Labels: (value: unknown) => Array<PrometheusLabel> = (
    value: unknown,
  ): Array<PrometheusLabel> => {
    return objects(value).map((label: JSONObject): PrometheusLabel => {
      return {
        name: text(label["name"]),
        value: text(label["value"]),
      };
    });
  };

  const series: Array<PrometheusSeries> = objects(decoded["timeseries"]).map(
    (timeSeries: JSONObject): PrometheusSeries => {
      return {
        labels: v1Labels(timeSeries["labels"]),
        samples: samplesBefore(timeSeries["samples"]),
        histograms: histogramsBefore(timeSeries["histograms"]),
        exemplars: objects(timeSeries["exemplars"]).map(
          (exemplar: JSONObject): PrometheusExemplar => {
            return {
              labels: v1Labels(exemplar["labels"]),
              value: number(exemplar["value"], 0),
              timestampMs: number(exemplar["timestamp"], 0),
            };
          },
        ),
        type: PrometheusMetricType.Unknown,
        help: "",
        unit: "",
        createdTimestampMs: 0,
        invalidLabels: false,
      };
    },
  );

  return { series: series, metadata: metadata };
}

function readBefore(body: Uint8Array): PrometheusWriteRequest {
  const message: protobuf.Message = WriteRequestV1.decode(body);

  return fromV1(
    WriteRequestV1.toObject(message, TO_OBJECT_OPTIONS) as JSONObject,
  );
}

// PrometheusRemoteWrite.decode for 1.0 before #12491: the count, then the three passes.
function decodeBefore(
  body: Uint8Array,
  maxElements: number,
): PrometheusWriteRequest {
  const count: ProtobufElementCount = ProtobufElementCounter.count(
    body,
    REMOTE_WRITE_V1_COUNT,
    maxElements,
  );

  if (count.outcome === ProtobufElementCountOutcome.OverLimit) {
    throw new PrometheusRemoteWriteError(
      413,
      `The request holds more than ${maxElements} series, labels, samples, exemplars and histogram buckets. Send fewer samples a request: lower queue_config's max_samples_per_send.`,
    );
  }

  const notAWriteRequest: PrometheusRemoteWriteError =
    new PrometheusRemoteWriteError(
      400,
      "The body is not a remote write 1.0 request (a snappy-compressed prometheus.WriteRequest).",
    );

  if (count.outcome === ProtobufElementCountOutcome.Malformed) {
    throw notAWriteRequest;
  }

  let decoded: JSONObject;

  try {
    decoded = WriteRequestV1.toObject(
      WriteRequestV1.decode(body),
      TO_OBJECT_OPTIONS,
    ) as JSONObject;
  } catch {
    throw notAWriteRequest;
  }

  return fromV1(decoded);
}

/*
 * What a read came to: the request (its metadata as entries, so their
 * order counts too), or the error it threw.
 */
interface Outcome {
  error?: string | undefined;
  request?:
    | {
        series: Array<PrometheusSeries>;
        metadata: Array<[string, PrometheusMetadata]>;
      }
    | undefined;
  // The request as JSON: its keys in order (NaN and -0 are compared above).
  json?: string | undefined;
}

function outcomeOf(read: () => PrometheusWriteRequest): Outcome {
  try {
    const request: PrometheusWriteRequest = read();
    const comparable: Outcome["request"] = {
      series: request.series,
      metadata: Array.from(request.metadata.entries()),
    };

    return { request: comparable, json: JSON.stringify(comparable) };
  } catch (error) {
    const status: string =
      error instanceof PrometheusRemoteWriteError ? ` ${error.statusCode}` : "";

    return {
      error: `${(error as Error).name}${status}: ${(error as Error).message}`,
    };
  }
}

function expectSameOutcome(before: Outcome, after: Outcome): void {
  expect(after.error).toBe(before.error);
  expect(after.request).toEqual(before.request);
  expect(after.json).toBe(before.json);
}

// The reader against the three passes: the same request, or the same error.
function expectSame(body: Uint8Array): Outcome {
  const before: Outcome = outcomeOf((): PrometheusWriteRequest => {
    return readBefore(body);
  });
  const after: Outcome = outcomeOf((): PrometheusWriteRequest => {
    return PrometheusRemoteWriteV1Reader.read(body);
  });

  expectSameOutcome(before, after);

  return before;
}

// PrometheusRemoteWrite.decode against the decode before: the same request, 400 or 413.
function expectSameDecode(body: Uint8Array, maxElements: number): Outcome {
  const before: Outcome = outcomeOf((): PrometheusWriteRequest => {
    return decodeBefore(body, maxElements);
  });
  const after: Outcome = outcomeOf((): PrometheusWriteRequest => {
    return PrometheusRemoteWrite.decode(body, PrometheusRemoteWriteVersion.V1, {
      maxElements: maxElements,
    });
  });

  expectSameOutcome(before, after);

  return before;
}

// The same bytes, not a Buffer: protobufjs reads its strings another way.
function plain(body: Uint8Array): Uint8Array {
  return Uint8Array.from(body);
}

/*
 * ---------------------------------------------------------------------------
 * Requests drawn from a seeded stream, written field by field from the
 * schema's own reflection.
 * ---------------------------------------------------------------------------
 */

function pick<T>(random: SeededRandom, items: ReadonlyArray<T>): T {
  return items[random(items.length)]!;
}

// long.js, as protobufjs loads it.
interface LongStatic {
  fromBits(low: number, high: number, unsigned: boolean): unknown;
}

const Long: LongStatic = protobuf.util.Long as unknown as LongStatic;

// BigInt(), not literals: the tests compile for a target before ES2020.
const HALF_BITS: bigint = BigInt(32);
const LOW_HALF: bigint = BigInt(0xffffffff);

function halvesOf(value: bigint): [number, number] {
  const bits: bigint = BigInt.asUintN(64, value);

  return [Number(bits & LOW_HALF), Number(bits >> HALF_BITS)];
}

// 64-bit integers where a double's rounding, a sign or a half changes.
const EDGE_HALVES: Array<[number, number]> = [
  [0, 0],
  [1, 0],
  [0xffffffff, 0],
  [0, 1],
  // 2^53 - 1, 2^53, 2^53 + 1, 2^53 + 3: the last whole numbers a double holds, and past them.
  halvesOf(BigInt("9007199254740991")),
  halvesOf(BigInt("9007199254740992")),
  halvesOf(BigInt("9007199254740993")),
  halvesOf(BigInt("9007199254740995")),
  [0xffffffff, 0x7fffffff],
  [0, 0x80000000],
  [1, 0x80000000],
  [0xffffffff, 0xffffffff],
  [0xfffffffe, 0xffffffff],
  // Milliseconds since the epoch, as a sample's timestamp is.
  halvesOf(BigInt("1764800000000")),
  halvesOf(BigInt("-1")),
  halvesOf(BigInt("-1764800000000")),
];

function randomHalves(random: SeededRandom): [number, number] {
  if (random() < 0.4) {
    return pick(random, EDGE_HALVES);
  }

  if (random() < 0.5) {
    // A time in milliseconds, give or take a few years.
    return halvesOf(BigInt(1700000000000 + random(200000000) * 1000));
  }

  return [random(4294967296), random(4294967296)];
}

// Prometheus' staleness marker: a NaN of its own bits.
const STALE_NAN: number = new Float64Array(
  new BigUint64Array([BigInt("0x7ff0000000000002")]).buffer,
)[0]!;

function randomDouble(random: SeededRandom): number {
  return pick(random, [
    0,
    -0,
    1,
    -1.5,
    0.1,
    1e300,
    -1e-300,
    5e-324,
    Number.NaN,
    STALE_NAN,
    Number.POSITIVE_INFINITY,
    Number.NEGATIVE_INFINITY,
    random() * 1e6,
    random(1000),
  ]);
}

function randomString(random: SeededRandom): string {
  const pieces: Array<string> = [
    "",
    "__name__",
    "job",
    "instance",
    "le",
    "http_requests_total",
    "10.0.0.1:9100",
    "naïve",
    "日本語",
    "🚀",
    String.fromCharCode(0x2028),
    '"',
    "\\",
    "\n",
    "\u0000",
    "x".repeat(300),
  ];
  let value: string = "";
  const count: number = random(4);

  for (let index: number = 0; index < count; index++) {
    value += pick(random, pieces);
  }

  return value;
}

// Bytes that are not UTF-8: each reader has its own way with them.
const NOT_UTF8: Array<Array<number>> = [
  [0xff, 0xfe, 0x41, 0xc3],
  [0x80],
  [0xc0, 0xaf],
  [0xed, 0xa0, 0x80],
  [0xf4, 0x90, 0x80, 0x80],
  [0xe2, 0x82],
  [0x41, 0xf0, 0x9f, 0x9a],
];

const WIRE_VARINT: number = 0;
const WIRE_FIXED64: number = 1;
const WIRE_LENGTH_DELIMITED: number = 2;
const WIRE_START_GROUP: number = 3;
const WIRE_END_GROUP: number = 4;
const WIRE_FIXED32: number = 5;

function tag(field: number, wireType: number): number {
  return ((field << 3) | wireType) >>> 0;
}

function wireTypeOf(field: protobuf.Field): number {
  if (field.resolvedType instanceof protobuf.Type) {
    return WIRE_LENGTH_DELIMITED;
  }

  if (field.resolvedType instanceof protobuf.Enum) {
    return WIRE_VARINT;
  }

  switch (field.type) {
    case "double":
      return WIRE_FIXED64;
    case "string":
      return WIRE_LENGTH_DELIMITED;
    default:
      return WIRE_VARINT;
  }
}

// One value of a scalar or enum field, as the wire carries it.
function writeScalar(
  writer: protobuf.Writer,
  field: protobuf.Field,
  random: SeededRandom,
): void {
  if (field.resolvedType instanceof protobuf.Enum) {
    writer.int32(
      random() < 0.75
        ? random(8)
        : pick(random, [8, 99, -1, 1 << 30, -2147483648]),
    );
    return;
  }

  const [low, high] = randomHalves(random);

  switch (field.type) {
    case "string":
      if (random() < 0.08) {
        writer.bytes(Buffer.from(pick(random, NOT_UTF8)));
      } else {
        writer.string(randomString(random));
      }
      return;
    case "double":
      writer.double(randomDouble(random));
      return;
    case "int64":
      writer.int64(Long.fromBits(low, high, false) as never);
      return;
    case "uint64":
      writer.uint64(Long.fromBits(low, high, true) as never);
      return;
    case "sint64":
      writer.sint64(Long.fromBits(low, high, false) as never);
      return;
    case "sint32":
      writer.sint32(
        pick(random, [0, 1, -1, -53, 8, -4, 2147483647, -2147483648, low | 0]),
      );
      return;
    case "uint32":
      writer.uint32(pick(random, [0, 1, 3, 4294967295, low]));
      return;
    default:
      throw new Error(`no writer for ${field.type}`);
  }
}

// A field the schema does not have, of any wire type, groups included.
function writeUnknownField(
  writer: protobuf.Writer,
  type: protobuf.Type,
  random: SeededRandom,
): void {
  let id: number = 1 + random(40);

  while (type.fieldsById[id]) {
    id++;
  }

  const wireType: number = pick(random, [
    WIRE_VARINT,
    WIRE_FIXED64,
    WIRE_LENGTH_DELIMITED,
    WIRE_START_GROUP,
    WIRE_FIXED32,
  ]);

  writer.uint32(tag(id, wireType));

  switch (wireType) {
    case WIRE_VARINT:
      writer.uint64(
        Long.fromBits(random(4294967296), random(4294967296), true) as never,
      );
      return;
    case WIRE_FIXED64:
      writer.fixed64(Long.fromBits(1, 2, true) as never);
      return;
    case WIRE_LENGTH_DELIMITED:
      writer.bytes(Buffer.from(randomString(random)));
      return;
    case WIRE_START_GROUP:
      // A group of one varint, closed by its end tag.
      writer.uint32(tag(1, WIRE_VARINT)).uint32(5);
      writer.uint32(tag(id, WIRE_END_GROUP));
      return;
    default:
      writer.fixed32(7);
  }
}

/*
 * A known scalar field written with another wire type than its own:
 * protobufjs reads it as its declared type all the same, into whatever
 * comes after.
 */
function writeWithAnotherWireType(
  writer: protobuf.Writer,
  field: protobuf.Field,
  random: SeededRandom,
): void {
  const own: number = wireTypeOf(field);
  const other: number = pick(
    random,
    [WIRE_VARINT, WIRE_FIXED64, WIRE_LENGTH_DELIMITED, WIRE_FIXED32].filter(
      (wireType: number): boolean => {
        return wireType !== own;
      },
    ),
  );

  writer.uint32(tag(field.id, other));

  switch (other) {
    case WIRE_VARINT:
      writer.uint32(random(300));
      return;
    case WIRE_FIXED64:
      writer.double(randomDouble(random));
      return;
    case WIRE_LENGTH_DELIMITED:
      writer.string(randomString(random));
      return;
    default:
      writer.fixed32(random(4294967296));
  }
}

/*
 * A message of `type`, written field by field: in field order or shuffled,
 * with unknown fields among them, singular fields sometimes twice (both of
 * a oneof's sometimes), repeated numbers packed, unpacked or both, and now
 * and then a known field with another wire type.
 */
function writeMessage(
  writer: protobuf.Writer,
  type: protobuf.Type,
  random: SeededRandom,
): void {
  type.resolveAll();
  const entries: Array<() => void> = [];

  for (const field of type.fieldsArray) {
    if (random() < 0.3) {
      continue;
    }

    const isMessage: boolean = field.resolvedType instanceof protobuf.Type;
    const times: number = field.repeated
      ? random(isMessage ? 4 : 5)
      : random() < 0.1
        ? 2
        : 1;

    if (!isMessage && random() < 0.03) {
      entries.push((): void => {
        writeWithAnotherWireType(writer, field, random);
      });
      continue;
    }

    if (
      field.repeated &&
      !isMessage &&
      field.type !== "string" &&
      random() < 0.6
    ) {
      // A packed run, sometimes empty, sometimes beside unpacked values.
      entries.push((): void => {
        writer.uint32(tag(field.id, WIRE_LENGTH_DELIMITED)).fork();

        for (let index: number = 0; index < times; index++) {
          writeScalar(writer, field, random);
        }

        writer.ldelim();
      });

      if (random() < 0.3) {
        entries.push((): void => {
          writer.uint32(tag(field.id, wireTypeOf(field)));
          writeScalar(writer, field, random);
        });
      }

      continue;
    }

    for (let index: number = 0; index < times; index++) {
      entries.push((): void => {
        writer.uint32(tag(field.id, wireTypeOf(field)));

        if (isMessage) {
          writer.fork();
          writeMessage(writer, field.resolvedType as protobuf.Type, random);
          writer.ldelim();
        } else {
          writeScalar(writer, field, random);
        }
      });
    }
  }

  const unknown: number = random() < 0.3 ? random(3) + 1 : 0;

  for (let index: number = 0; index < unknown; index++) {
    entries.push((): void => {
      writeUnknownField(writer, type, random);
    });
  }

  const ordered: Array<() => void> =
    random() < 0.4 ? shuffled(entries, random) : entries;

  for (const entry of ordered) {
    entry();
  }
}

function generate(random: SeededRandom): Buffer {
  const writer: protobuf.Writer = protobuf.Writer.create();
  writeMessage(writer, WriteRequestV1, random);
  return Buffer.from(writer.finish());
}

// A body truncated, with bytes overwritten, or with bytes put in.
function corrupt(body: Buffer, random: SeededRandom): Buffer {
  const copy: Buffer = Buffer.from(body);

  switch (random(3)) {
    case 0:
      return copy.subarray(0, random(copy.length));
    case 1: {
      const flips: number = 1 + random(3);

      for (let index: number = 0; index < flips; index++) {
        copy[random(copy.length)] = random(256);
      }

      return copy;
    }
    default: {
      const at: number = random(copy.length);

      return Buffer.concat([
        copy.subarray(0, at),
        Buffer.from([random(256), random(256)]),
        copy.subarray(at),
      ]);
    }
  }
}

function encode(request: JSONObject): Buffer {
  return Buffer.from(
    WriteRequestV1.encode(WriteRequestV1.fromObject(request)).finish(),
  );
}

// Prometheus' default request: 2,000 series of 7 labels, a sample each.
function prometheusDefaultRequest(): Buffer {
  const timeseries: Array<JSONObject> = [];

  for (let index: number = 0; index < 2000; index++) {
    timeseries.push({
      labels: [
        { name: "__name__", value: `http_requests_total_${index % 50}` },
        { name: "instance", value: `10.0.${index % 7}.${index % 250}:9100` },
        { name: "job", value: "node" },
        { name: "method", value: ["GET", "POST", "PUT"][index % 3]! },
        { name: "code", value: String(200 + (index % 5)) },
        { name: "handler", value: `/api/v1/route/${index % 40}` },
        { name: "namespace", value: "production" },
      ],
      samples: [{ value: index * 1.5, timestamp: 1764800000000 + index }],
    });
  }

  return encode({ timeseries: timeseries });
}

describe("PrometheusRemoteWriteV1Reader reads what protobufjs, toObject and fromV1 read", () => {
  test("Prometheus' default request, 2,000 series of 7 labels", () => {
    const outcome: Outcome = expectSame(prometheusDefaultRequest());

    expect(outcome.error).toBeUndefined();
    expect(outcome.request!.series).toHaveLength(2000);
    expect(outcome.request!.series[1999]!.labels).toHaveLength(7);
  });

  test("an empty body is an empty request", () => {
    expect(PrometheusRemoteWriteV1Reader.read(Buffer.alloc(0))).toEqual({
      series: [],
      metadata: new Map<string, PrometheusMetadata>(),
    });
    expectSame(Buffer.alloc(0));
  });

  test("2,000 seeded requests, from a Buffer and from a Uint8Array", () => {
    const random: SeededRandom = seededRandom(12491);
    let read: number = 0;

    for (let index: number = 0; index < 2000; index++) {
      const body: Buffer = generate(random);
      const outcome: Outcome = expectSame(body);

      expectSame(plain(body));

      if (!outcome.error) {
        read++;
      }
    }

    // Most are read; the rest fail on a field written with another wire type.
    expect(read).toBeGreaterThan(1500);
  });

  test("3,000 corrupted requests fail where protobufjs failed, with its error, and are read the same otherwise", () => {
    const random: SeededRandom = seededRandom(0x12491);
    let failed: number = 0;
    let read: number = 0;

    for (let index: number = 0; index < 3000; index++) {
      const body: Buffer = generate(random);

      if (body.length === 0) {
        continue;
      }

      const corrupted: Buffer = corrupt(body, random);
      const outcome: Outcome = expectSame(corrupted);

      expectSame(plain(corrupted));

      if (outcome.error) {
        failed++;
      } else {
        read++;
      }
    }

    // Both kinds of outcome were met, many times.
    expect(failed).toBeGreaterThan(300);
    expect(read).toBeGreaterThan(300);
  });
});

describe("PrometheusRemoteWrite.decode reads 1.0 as it did, the element count included", () => {
  test("1,000 seeded requests and 1,000 corruptions of them: the same request, 400 or 413", () => {
    const random: SeededRandom = seededRandom(31);
    const outcomes: Map<string, number> = new Map<string, number>();

    for (let index: number = 0; index < 2000; index++) {
      const generated: Buffer = generate(random);
      const body: Buffer =
        index % 2 === 0 || generated.length === 0
          ? generated
          : corrupt(generated, random);
      // Now and then a limit the request is over.
      const maxElements: number = random() < 0.2 ? random(40) : 1_000_000;
      const outcome: Outcome = expectSameDecode(body, maxElements);
      // "read", or the error's name and status: "PrometheusRemoteWriteError 400".
      const kind: string = outcome.error
        ? outcome.error.split(":")[0]!
        : "read";

      outcomes.set(kind, (outcomes.get(kind) || 0) + 1);
    }

    expect(outcomes.get("read")).toBeGreaterThan(500);
    expect(outcomes.get("PrometheusRemoteWriteError 400")).toBeGreaterThan(50);
    expect(outcomes.get("PrometheusRemoteWriteError 413")).toBeGreaterThan(50);
    // Nothing else: every failure is one of the two answers.
    expect(outcomes.size).toBe(3);
  });

  test("a 1.0 body is read in one pass: protobufjs' decode and toObject are not called", () => {
    const decode: SpyInstance<typeof WriteRequestV1.decode> = jest.spyOn(
      WriteRequestV1,
      "decode",
    );
    const toObject: SpyInstance<typeof WriteRequestV1.toObject> = jest.spyOn(
      WriteRequestV1,
      "toObject",
    );
    const read: SpyInstance<typeof PrometheusRemoteWriteV1Reader.read> =
      jest.spyOn(PrometheusRemoteWriteV1Reader, "read");

    try {
      const request: PrometheusWriteRequest = PrometheusRemoteWrite.decode(
        prometheusDefaultRequest(),
        PrometheusRemoteWriteVersion.V1,
      );

      expect(request.series).toHaveLength(2000);
      expect(read).toHaveBeenCalledTimes(1);
      expect(decode).not.toHaveBeenCalled();
      expect(toObject).not.toHaveBeenCalled();
    } finally {
      decode.mockRestore();
      toObject.mockRestore();
      read.mockRestore();
    }
  });
});

describe("what the reader keeps of toObject and fromV1", () => {
  // One series with one sample at `timestamp`, given as a 64-bit integer's halves.
  function sampleAt(halves: [number, number]): Buffer {
    const writer: protobuf.Writer = protobuf.Writer.create();

    writer.uint32(tag(1, WIRE_LENGTH_DELIMITED)).fork();
    writer.uint32(tag(2, WIRE_LENGTH_DELIMITED)).fork();
    writer.uint32(tag(1, WIRE_FIXED64)).double(1);
    writer
      .uint32(tag(2, WIRE_VARINT))
      .int64(Long.fromBits(halves[0], halves[1], false) as never);
    writer.ldelim();
    writer.ldelim();

    return Buffer.from(writer.finish());
  }

  test.each([
    ["2^53 - 1", "9007199254740991", 9007199254740991],
    // Halfway between two doubles: to the even one, as one rounding does.
    ["2^53 + 1", "9007199254740993", 9007199254740992],
    ["2^53 + 3", "9007199254740995", 9007199254740996],
    ["2^63 - 1", "9223372036854775807", 9223372036854775808],
    ["-1", "-1", -1],
    ["-2^63", "-9223372036854775808", -9223372036854775808],
    ["a time in milliseconds", "1764800000123", 1764800000123],
  ])(
    "a timestamp of %s is a number as long.js made it",
    (_name: string, value: string, expected: number) => {
      const body: Buffer = sampleAt(halvesOf(BigInt(value)));

      expect(
        PrometheusRemoteWriteV1Reader.read(body).series[0]!.samples[0]!
          .timestampMs,
      ).toBe(expected);
      expectSame(body);
    },
  );

  // A histogram of the given fields, written in the given order.
  function histogramOf(write: (writer: protobuf.Writer) => void): Buffer {
    const writer: protobuf.Writer = protobuf.Writer.create();

    writer.uint32(tag(1, WIRE_LENGTH_DELIMITED)).fork();
    writer.uint32(tag(4, WIRE_LENGTH_DELIMITED)).fork();
    write(writer);
    writer.ldelim();
    writer.ldelim();

    return Buffer.from(writer.finish());
  }

  test("a histogram's float count is its count wherever the wire carries it, beside an integer one", () => {
    const floatFirst: Buffer = histogramOf((writer: protobuf.Writer): void => {
      writer.uint32(tag(2, WIRE_FIXED64)).double(2.5);
      writer.uint32(tag(1, WIRE_VARINT)).uint64(7);
      writer.uint32(tag(6, WIRE_VARINT)).uint64(3);
      writer.uint32(tag(7, WIRE_FIXED64)).double(0.5);
    });
    const intOnly: Buffer = histogramOf((writer: protobuf.Writer): void => {
      writer.uint32(tag(1, WIRE_VARINT)).uint64(7);
      writer.uint32(tag(6, WIRE_VARINT)).uint64(3);
    });

    const both: PrometheusNativeHistogram =
      PrometheusRemoteWriteV1Reader.read(floatFirst).series[0]!.histograms[0]!;
    const integers: PrometheusNativeHistogram =
      PrometheusRemoteWriteV1Reader.read(intOnly).series[0]!.histograms[0]!;

    expect([both.count, both.zeroCount]).toEqual([2.5, 0.5]);
    expect([integers.count, integers.zeroCount]).toEqual([7, 3]);
    expectSame(floatFirst);
    expectSame(intOnly);
  });

  test("packed and unpacked runs of a histogram's deltas add up, in wire order", () => {
    const body: Buffer = histogramOf((writer: protobuf.Writer): void => {
      writer.uint32(tag(9, WIRE_VARINT)).sint64(-1);
      writer.uint32(tag(9, WIRE_LENGTH_DELIMITED)).fork();
      writer.sint64(2).sint64(-3);
      writer.ldelim();
      writer.uint32(tag(9, WIRE_VARINT)).sint64(4);
    });

    expect(
      PrometheusRemoteWriteV1Reader.read(body).series[0]!.histograms[0]!
        .negativeDeltas,
    ).toEqual([-1, 2, -3, 4]);
    expectSame(body);
  });

  test("a packed run that runs past its message fails, as protobufjs fails", () => {
    const writer: protobuf.Writer = protobuf.Writer.create();

    // A histogram of 3 bytes whose packed run says it has 9.
    writer.uint32(tag(1, WIRE_LENGTH_DELIMITED)).uint32(5);
    writer.uint32(tag(4, WIRE_LENGTH_DELIMITED)).uint32(3);
    writer.uint32(tag(10, WIRE_LENGTH_DELIMITED)).uint32(9).uint32(0);

    const outcome: Outcome = expectSame(Buffer.from(writer.finish()));

    expect(outcome.error).toBe("RangeError: index out of range");
  });

  test("a label's name written as a varint is read as a string all the same, as protobufjs reads it", () => {
    const writer: protobuf.Writer = protobuf.Writer.create();

    writer.uint32(tag(1, WIRE_LENGTH_DELIMITED)).fork();
    writer.uint32(tag(1, WIRE_LENGTH_DELIMITED)).fork();
    // Field 1 as a varint of 3: protobufjs reads a string of 3 bytes after it.
    writer.uint32(tag(1, WIRE_VARINT)).uint32(3);
    writer.uint32(tag(2, WIRE_LENGTH_DELIMITED)).string("x");
    writer.ldelim();
    writer.ldelim();

    const body: Buffer = Buffer.from(writer.finish());
    const outcome: Outcome = expectSame(body);

    expect(outcome.error).toBeUndefined();
    expect(outcome.request!.series[0]!.labels).toEqual([
      { name: "\u0012\u0001x", value: "" },
    ]);
    expectSame(plain(body));
  });

  test("invalid UTF-8 is read as protobufjs reads it, from a Buffer and from a Uint8Array", () => {
    for (const bytes of NOT_UTF8) {
      const writer: protobuf.Writer = protobuf.Writer.create();

      writer.uint32(tag(1, WIRE_LENGTH_DELIMITED)).fork();
      writer.uint32(tag(1, WIRE_LENGTH_DELIMITED)).fork();
      writer.uint32(tag(1, WIRE_LENGTH_DELIMITED)).string("__name__");
      writer.uint32(tag(2, WIRE_LENGTH_DELIMITED)).bytes(Buffer.from(bytes));
      writer.ldelim();
      writer.ldelim();

      const body: Buffer = Buffer.from(writer.finish());

      expect(expectSame(body).error).toBeUndefined();
      expect(expectSame(plain(body)).error).toBeUndefined();
    }
  });

  test("metadata is kept by family name: the last of a name in the place of the first, none without a name", () => {
    const body: Buffer = encode({
      metadata: [
        { type: 1, metricFamilyName: "a_total", help: "first" },
        { type: 2, metricFamilyName: "b", help: "b" },
        { type: 5, metricFamilyName: "", help: "no name" },
        { type: 99, metricFamilyName: "a_total", help: "second", unit: "s" },
      ],
    });

    expect(
      Array.from(PrometheusRemoteWriteV1Reader.read(body).metadata.entries()),
    ).toEqual([
      [
        "a_total",
        { type: PrometheusMetricType.Unknown, help: "second", unit: "s" },
      ],
      ["b", { type: PrometheusMetricType.Gauge, help: "b", unit: "" }],
    ]);
    expectSame(body);
  });

  test("an unknown group nested past protobufjs' limit fails as it fails; one inside the limit is skipped", () => {
    // A series holding an unknown field 9: groups `depth` deep around a varint.
    function nestedGroups(depth: number): Buffer {
      const series: protobuf.Writer = protobuf.Writer.create();

      for (let index: number = 0; index < depth; index++) {
        series.uint32(tag(9, WIRE_START_GROUP));
      }

      series.uint32(tag(1, WIRE_VARINT)).uint32(1);

      for (let index: number = 0; index < depth; index++) {
        series.uint32(tag(9, WIRE_END_GROUP));
      }

      return Buffer.from(
        protobuf.Writer.create()
          .uint32(tag(1, WIRE_LENGTH_DELIMITED))
          .bytes(series.finish())
          .finish(),
      );
    }

    expect(expectSame(nestedGroups(50)).error).toBeUndefined();
    expect(expectSame(nestedGroups(120)).error).toBe(
      "Error: maximum nesting depth exceeded",
    );
  });
});
