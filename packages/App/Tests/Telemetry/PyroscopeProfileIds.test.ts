import PyroscopeProfiles, {
  PprofProfileData,
} from "../../FeatureSet/Telemetry/Utils/Compatible/PyroscopeProfiles";
import { JSONObject } from "Common/Types/JSON";
import Text from "Common/Types/Text";
import { describe, expect, test } from "@jest/globals";
import path from "path";
import protobuf from "protobufjs";
import zlib from "zlib";

/*
 * EACH PYROSCOPE PROFILE GETS AN ID OF ITS OWN (#12676).
 *
 * Every profile either Pyroscope endpoint converts was given a random UUID
 * as its id, read as hex with its dashes in. Buffer.from(…, "hex") stops at
 * the first character that is not a hex digit, so the id was the UUID's
 * first 8 digits: 4 bytes, 32 random bits. Among n profiles two share an id
 * with a chance of about n²/2³³ - one in two by 77,000 profiles - and
 * profiles that share an id read as one wherever a profile is looked up by
 * it. The id is the UUID's 16 bytes now, the size of OTLP's profile_id,
 * which the worker stores as 32 hex digits.
 */

const PROTO_DIR: string = path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Telemetry",
  "ProtoFiles",
);

const PPROF: protobuf.Type = protobuf
  .loadSync(path.join(PROTO_DIR, "pprof", "profile.proto"))
  .lookupType("perftools.profiles.Profile");

const PUSH: protobuf.Type = protobuf
  .loadSync(path.join(PROTO_DIR, "pyroscope", "push.proto"))
  .lookupType("push.v1.PushRequest");

// 2026-09-24T00:00:00Z, and a 10-second profile from then.
const CAPTURED_AT_NANOS: string = "1790208000000000000";
const CAPTURED_FOR_NANOS: string = "10000000000";

// A random (version 4) UUID's 32 hex digits.
const UUID_V4_HEX: RegExp = /^[0-9a-f]{12}4[0-9a-f]{3}[89ab][0-9a-f]{15}$/;

// A small CPU profile, with a function per frame of one stack.
function pprofData(frames: number): PprofProfileData {
  const stringTable: Array<string> = ["", "cpu", "nanoseconds", "main.go"];
  const locations: PprofProfileData["location"] = [];
  const functions: PprofProfileData["function"] = [];

  for (let id: number = 1; id <= frames; id++) {
    stringTable.push(`main.frame${id}`);
    functions.push({ id, name: stringTable.length - 1, filename: 3 });
    locations.push({ id, line: [{ functionId: id, line: 10 + id }] });
  }

  return {
    stringTable,
    sampleType: [{ type: 1, unit: 2 }],
    sample: [
      {
        locationId: locations.map((location: { id: number | string }) => {
          return location.id;
        }),
        value: [1_000_000],
      },
    ],
    location: locations,
    function: functions,
    timeNanos: CAPTURED_AT_NANOS,
    durationNanos: CAPTURED_FOR_NANOS,
    period: 10_000_000,
  };
}

function encodedPprof(frames: number): Buffer {
  return Buffer.from(
    PPROF.encode(PPROF.fromObject(pprofData(frames) as never)).finish(),
  );
}

// The profiles an OTLP profiles export request holds, in order.
function profilesOf(request: JSONObject | null): Array<JSONObject> {
  const profiles: Array<JSONObject> = [];

  for (const resource of (request?.["resourceProfiles"] ||
    []) as Array<JSONObject>) {
    for (const scope of (resource["scopeProfiles"] ||
      []) as Array<JSONObject>) {
      profiles.push(...((scope["profiles"] || []) as Array<JSONObject>));
    }
  }

  return profiles;
}

/*
 * A profile's id as the worker stores it (OtelProfilesIngestService reads
 * it with Text.convertOtlpIdToHex), once it is checked to be 16 bytes in
 * the base64 a protobuf decoder would give.
 */
function storedIdOf(profile: JSONObject): string {
  const wire: string = profile["profileId"] as string;
  const bytes: Buffer = Buffer.from(wire, "base64");

  expect(bytes).toHaveLength(16);
  expect(bytes.toString("base64")).toBe(wire);

  const stored: string = Text.convertOtlpIdToHex(wire);

  expect(stored).toBe(bytes.toString("hex"));
  expect(stored).toMatch(UUID_V4_HEX);

  return stored;
}

describe("a Pyroscope profile's id", () => {
  test("of one uploaded to /ingest as pprof is 16 bytes, stored as a random UUID's 32 hex digits", async () => {
    const request: JSONObject = await PyroscopeProfiles.translateUpload(
      {
        format: "",
        appName: "checkout",
        fromUnixNano: null,
        untilUnixNano: null,
      },
      zlib.gzipSync(encodedPprof(6)),
    );

    const profiles: Array<JSONObject> = profilesOf(request);

    expect(profiles).toHaveLength(1);
    expect(storedIdOf(profiles[0]!)).toHaveLength(32);
  });

  test("of one uploaded as folded text is 16 bytes too", async () => {
    const request: JSONObject = await PyroscopeProfiles.translateUpload(
      {
        format: "folded",
        appName: "checkout",
        fromUnixNano: CAPTURED_AT_NANOS,
        untilUnixNano: "1790208010000000000",
      },
      Buffer.from("main;handle;query 7\nmain;handle;render 3\n", "utf8"),
    );

    const profiles: Array<JSONObject> = profilesOf(request);

    expect(profiles).toHaveLength(1);
    expect(storedIdOf(profiles[0]!)).toHaveLength(32);
  });

  test("of each profile of a push is 16 bytes, and its own", async () => {
    const push: Buffer = Buffer.from(
      PUSH.encode(
        PUSH.fromObject({
          series: [
            {
              labels: [
                { name: "__name__", value: "process_cpu" },
                { name: "service_name", value: "checkout" },
              ],
              samples: [
                { rawProfile: encodedPprof(4), id: "a" },
                { rawProfile: zlib.gzipSync(encodedPprof(5)), id: "b" },
              ],
            },
            {
              labels: [{ name: "service_name", value: "payments" }],
              samples: [{ rawProfile: encodedPprof(3), id: "c" }],
            },
          ],
        }),
      ).finish(),
    );

    const profiles: Array<JSONObject> = profilesOf(
      await PyroscopeProfiles.translatePush(push),
    );

    expect(profiles).toHaveLength(3);
    expect(new Set(profiles.map(storedIdOf)).size).toBe(3);
  });

  /*
   * With 4-byte ids, 100,000 profiles share one about seven times in ten
   * (1 - e^(-n²/2³³)); with 16-byte ids, never in practice.
   */
  test("of 100,000 conversions is 100,000 ids, each 16 bytes", () => {
    const data: PprofProfileData = pprofData(2);
    const ids: Set<string> = new Set<string>();

    for (let conversion: number = 0; conversion < 100_000; conversion++) {
      const profile: JSONObject = profilesOf(
        PyroscopeProfiles.convertPprofToOTLP({
          pprofData: data,
          appName: "checkout",
          fromUnixNano: null,
          untilUnixNano: null,
        }),
      )[0]!;
      const wire: string = profile["profileId"] as string;

      // Checked whole for the first few; by length and base64 for the rest.
      if (conversion < 100) {
        storedIdOf(profile);
      } else if (wire.length !== 24 || !wire.endsWith("==")) {
        throw new Error(`conversion ${conversion} has id ${wire}`);
      }

      ids.add(wire);
    }

    expect(ids.size).toBe(100_000);
  });
});
