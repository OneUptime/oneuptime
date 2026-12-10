jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn() },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
    },
  };
});

jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

import OtelIngestBaseService from "../../FeatureSet/Telemetry/Services/OtelIngestBaseService";
import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import MetricPipelineRuleService from "../../FeatureSet/Telemetry/Services/MetricPipelineRuleService";
import MqttMetricsBatcher from "../../FeatureSet/Telemetry/Utils/MqttMetricsBatcher";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import OtelPayloadDecoder, {
  OtelPayloadFormat,
} from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import {
  MqttPublishParseResult,
  buildOtlpMetricsBody,
  buildOtlpResourceMetrics,
  parseMqttPublish,
} from "../../FeatureSet/Telemetry/Utils/MqttTelemetryMapper";
import MetricService from "Common/Server/Services/MetricService";
import { TelemetryServiceMetadata } from "Common/Server/Services/OpenTelemetryIngestService";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import TelemetryFanInWriter, {
  FanInInsertTarget,
} from "Common/Server/Utils/Telemetry/TelemetryFanInWriter";
import OneUptimeDate from "Common/Types/Date";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A BATCH OF MQTT PUBLISHES STORES WHAT THEIR OWN JOBS STORED (#12280).
 *
 * The broker queues a project's publishes of a moment as one metrics job
 * (MqttMetricsBatcher). Each publish was its own job before. Both go
 * through the real metrics ingest - OtelMetricsIngestService, its walk and
 * row builders, with only discovery, service resolution, rule loads and
 * the writer replaced - read back from the body store the way the worker
 * reads them (OtelPayloadDecoder.decodeFromQueue), and the rows written
 * are the same rows: every datapoint of every publish, of every topic
 * form, its name, value, time, attributes and service, nothing more.
 *
 * `jest` is the global one.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const NOW_MS: number = 1_764_000_000_000;

/*
 * How long the project keeps its metrics, and so how far past its
 * createdAt every row's retentionDate is. Not the 15 days a project that
 * sets nothing gets (HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS): a row
 * kept that long would have missed its project's window.
 */
const RETENTION_IN_DAYS: number = 30;

/* eslint-disable @typescript-eslint/no-explicit-any */
const baseService: Record<string, any> =
  OtelIngestBaseService as unknown as Record<string, any>;
/* eslint-enable @typescript-eslint/no-explicit-any */

let rowsByTarget: Map<FanInInsertTarget, Array<JSONObject>>;
const serviceIds: Map<string, ObjectID> = new Map();
const storedBodies: Map<string, Buffer> = new Map();

function serviceNameOf(attributes: JSONArray): string {
  for (const attribute of attributes as Array<JSONObject>) {
    if (attribute["key"] === "service.name") {
      return String((attribute["value"] as JSONObject)["stringValue"]);
    }
  }

  return "Unknown Service";
}

// One service per name, as the real resolution finds or creates it once.
function serviceMetadata(serviceName: string): TelemetryServiceMetadata {
  if (!serviceIds.has(serviceName)) {
    serviceIds.set(serviceName, ObjectID.generate());
  }

  return {
    serviceName: serviceName,
    primaryEntityId: serviceIds.get(serviceName)!,
    primaryEntityType: ServiceType.OpenTelemetry,
    dataRententionInDays: RETENTION_IN_DAYS,
    serviceRetentionConfig: null,
    serviceRetentionInDays: null,
    projectRetentionConfig: null,
    projectRetentionInDays: RETENTION_IN_DAYS,
  } as unknown as TelemetryServiceMetadata;
}

// Publishes of two fleets, in every topic form the broker takes.
const PUBLISHES: Array<{ topic: string; payload: string }> = [
  {
    topic: "oneuptime/building-a/sensor-1/telemetry",
    payload: JSON.stringify({
      metrics: { temperature: 21.5, humidity: 40, co2: 612 },
      attributes: { floor: "2", room: "201" },
      timestamp: NOW_MS - 5_000,
    }),
  },
  {
    topic: "oneuptime/building-a/sensor-2/telemetry",
    payload: JSON.stringify({
      temperature: 19,
      pressure: 1013.25,
      timestamp: "2025-11-24T15:59:00.000Z",
    }),
  },
  {
    topic: "oneuptime/building-a/sensor-1/metrics/battery",
    payload: "87.5",
  },
  {
    topic: "oneuptime/building-b/pump-7/metrics/flow",
    payload: JSON.stringify({
      value: -3,
      attributes: { line: "north" },
      timestamp: Math.floor((NOW_MS - 60_000) / 1000),
    }),
  },
  { topic: "oneuptime/building-b/pump-7/status", payload: "offline" },
  { topic: "oneuptime/building-a/sensor-3/status", payload: "online" },
  {
    topic: "oneuptime/building-b/pump-8/telemetry",
    payload: JSON.stringify({
      metrics: { rpm: 1500, vibration: 0.0003, temperature: 61.25 },
      timestamp: NOW_MS - 1,
    }),
  },
];

function parsed(publish: { topic: string; payload: string }): JSONObject {
  const result: MqttPublishParseResult = parseMqttPublish({
    topic: publish.topic,
    payload: Buffer.from(publish.payload, "utf8"),
    nowMs: NOW_MS,
  });

  expect(result.error).toBeUndefined();

  return result.payload as unknown as JSONObject;
}

// The worker's own read of a queued metrics body: OTLP/JSON, no coding.
async function decodeQueued(body: Buffer): Promise<JSONObject> {
  const bodyKey: string = await TelemetryBodyStore.storeBody(body);

  return await OtelPayloadDecoder.decodeFromQueue({
    bodyKey: bodyKey,
    format: OtelPayloadFormat.Json,
    encoding: "none",
    productType: ProductType.Metrics,
  });
}

async function ingest(body: JSONObject): Promise<void> {
  await OtelMetricsIngestService.processMetricsFromQueue({
    projectId: PROJECT_ID,
    body: body,
    headers: {},
  } as unknown as TelemetryRequest);
}

// Ingest as each publish was before: its own job, its own body.
async function ingestOneJobEach(): Promise<Array<JSONObject>> {
  rowsByTarget = new Map();

  for (const publish of PUBLISHES) {
    const body: Buffer = Buffer.from(
      JSON.stringify(buildOtlpMetricsBody(parsed(publish) as never)),
    );
    await ingest(await decodeQueued(body));
  }

  return rowsByTarget.get(MetricService) || [];
}

// Ingest as the broker queues them now: one job of all of them.
async function ingestOneBatch(): Promise<{
  rows: Array<JSONObject>;
  jobs: number;
}> {
  rowsByTarget = new Map();
  const bodies: Array<Buffer> = [];

  MqttMetricsBatcher.queue = async (data: { body: Buffer }): Promise<void> => {
    bodies.push(data.body);
  };

  await Promise.all(
    PUBLISHES.map((publish: { topic: string; payload: string }) => {
      return MqttMetricsBatcher.add({
        projectId: PROJECT_ID,
        resourceMetricsJson: JSON.stringify(
          buildOtlpResourceMetrics(parsed(publish) as never),
        ),
        packetBytes: publish.payload.length,
      });
    }),
  );

  for (const body of bodies) {
    await ingest(await decodeQueued(body));
  }

  return { rows: rowsByTarget.get(MetricService) || [], jobs: bodies.length };
}

/*
 * What two ingests of the very same body may write differently: when the
 * row was written, never what it says. Its own id; the second it was
 * written in (createdAt); and the second it is kept until (retentionDate),
 * which is that second plus the project's retention window, so two ingests
 * written in different seconds differ in it as well. Left out of the
 * comparisons, never unchecked: daysKept holds retentionDate to the window.
 */
const WRITE_TIME_KEYS: Set<string> = new Set([
  "_id",
  "createdAt",
  "retentionDate",
]);

function differingKeys(
  first: Array<JSONObject>,
  second: Array<JSONObject>,
): Set<string> {
  const keys: Set<string> = new Set();

  first.forEach((row: JSONObject, index: number) => {
    for (const key of Object.keys(row)) {
      if (JSON.stringify(row[key]) !== JSON.stringify(second[index]![key])) {
        keys.add(key);
      }
    }
  });

  return keys;
}

function withoutKeys(
  rows: Array<JSONObject>,
  keys: Set<string>,
): Array<string> {
  return rows
    .map((row: JSONObject) => {
      const kept: JSONObject = {};

      for (const key of Object.keys(row).sort()) {
        if (!keys.has(key)) {
          kept[key] = row[key]!;
        }
      }

      return JSON.stringify(kept);
    })
    .sort();
}

// The seconds the rows were written in.
function secondsWrittenIn(rows: Array<JSONObject>): Set<string> {
  return new Set(
    rows.map((row: JSONObject): string => {
      return row["createdAt"] as string;
    }),
  );
}

// How many days past the second it was written in each row is kept.
function daysKept(rows: Array<JSONObject>): Set<number> {
  return new Set(
    rows.map((row: JSONObject): number => {
      const writtenAt: Date = OneUptimeDate.fromString(
        row["createdAt"] as string,
      );
      const keptUntil: Date = OneUptimeDate.fromString(
        row["retentionDate"] as string,
      );

      return (
        (keptUntil.getTime() - writtenAt.getTime()) / (24 * 60 * 60 * 1000)
      );
    }),
  );
}

beforeEach(() => {
  MqttMetricsBatcher.reset();
  rowsByTarget = new Map();
  storedBodies.clear();

  jest
    .spyOn(TelemetryBodyStore, "storeBody")
    .mockImplementation(async (body: Buffer): Promise<string> => {
      const key: string = `telemetry:body:${ObjectID.generate().toString()}`;
      storedBodies.set(key, Buffer.from(body));
      return key;
    });
  jest
    .spyOn(TelemetryBodyStore, "readBody")
    .mockImplementation(async (key: string): Promise<Buffer | null> => {
      return storedBodies.get(key) || null;
    });

  const discoveryMethods: Array<string> = Object.getOwnPropertyNames(
    OtelIngestBaseService,
  ).filter((property: string): boolean => {
    return (
      property.startsWith("autoDiscover") &&
      typeof baseService[property] === "function"
    );
  });

  /* eslint-disable @typescript-eslint/no-explicit-any */
  const service: Record<string, any> =
    OtelMetricsIngestService as unknown as Record<string, any>;
  /* eslint-enable @typescript-eslint/no-explicit-any */

  for (const method of discoveryMethods) {
    jest.spyOn(service, method).mockResolvedValue(null);
  }

  jest
    .spyOn(service, "resolveTelemetryResource")
    .mockImplementation(
      async (...args: Array<unknown>): Promise<TelemetryServiceMetadata> => {
        return serviceMetadata(
          serviceNameOf(
            (args[0] as { attributes: JSONArray }).attributes || [],
          ),
        );
      },
    );
  jest.spyOn(service, "runBatchHostEnrichment").mockResolvedValue(undefined);

  jest
    .spyOn(MetricPipelineRuleService, "loadRules")
    .mockResolvedValue({ projectRules: [], rulesByServiceId: new Map() });
  jest
    .spyOn(TelemetryUtil, "indexMetricNameServiceNameMap")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(TelemetryFanInWriter, "submit")
    .mockImplementation(
      async (target: FanInInsertTarget, batch: Array<JSONObject>) => {
        rowsByTarget.set(target, [
          ...(rowsByTarget.get(target) || []),
          ...batch,
        ]);
        return { flushed: Promise.resolve() };
      },
    );
});

afterEach(async () => {
  await MqttMetricsBatcher.flushAll();
  MqttMetricsBatcher.reset();
  jest.restoreAllMocks();
});

describe("a batch of publishes, through the real metrics ingest", () => {
  test("is one job, and writes the very rows each publish's own job wrote", async () => {
    const before: Array<JSONObject> = await ingestOneJobEach();
    const again: Array<JSONObject> = await ingestOneJobEach();
    const batched: { rows: Array<JSONObject>; jobs: number } =
      await ingestOneBatch();

    expect(batched.jobs).toBe(1);

    /*
     * Every datapoint of every publish, the iot_device_up each reading
     * stamps with it included.
     */
    const datapoints: number = PUBLISHES.reduce(
      (sum: number, publish: { topic: string; payload: string }) => {
        return sum + (parsed(publish)["points"] as JSONArray).length;
      },
      0,
    );

    expect(datapoints).toBe(17);
    expect(before).toHaveLength(datapoints);
    expect(batched.rows).toHaveLength(datapoints);

    /*
     * What differs between two ingests of the very same bodies is when
     * each row was written (WRITE_TIME_KEYS): nothing a datapoint says.
     * These run on the real clock, so they may be written in one second or
     * across the end of one; the next test writes them a second apart.
     */
    const notWriteTime: Array<string> = Array.from(
      differingKeys(before, again),
    ).filter((key: string): boolean => {
      return !WRITE_TIME_KEYS.has(key);
    });

    expect(notWriteTime).toEqual([]);

    expect(withoutKeys(batched.rows, WRITE_TIME_KEYS)).toEqual(
      withoutKeys(before, WRITE_TIME_KEYS),
    );

    for (const rows of [before, again, batched.rows]) {
      expect(daysKept(rows)).toEqual(new Set([RETENTION_IN_DAYS]));
    }
  });

  test("written a second later, the rows differ only in when they were written, and each is kept the project's window from then", async () => {
    /*
     * Each ingest in a second of its own: the first in the last millisecond
     * of 16:00:00, the next a millisecond later, and the batch a second on.
     * Only Date.now, the clock a row's stamp is read from, is held: the
     * batcher waits on performance.now and setTimeout, which run on.
     */
    let nowMs: number = NOW_MS + 999;

    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowMs;
    });

    const before: Array<JSONObject> = await ingestOneJobEach();
    nowMs = NOW_MS + 1_000;
    const again: Array<JSONObject> = await ingestOneJobEach();
    nowMs = NOW_MS + 2_000;
    const batched: { rows: Array<JSONObject>; jobs: number } =
      await ingestOneBatch();

    expect(secondsWrittenIn(before)).toEqual(new Set(["2025-11-24 16:00:00"]));
    expect(secondsWrittenIn(again)).toEqual(new Set(["2025-11-24 16:00:01"]));
    expect(secondsWrittenIn(batched.rows)).toEqual(
      new Set(["2025-11-24 16:00:02"]),
    );

    // Every one of WRITE_TIME_KEYS differs, and nothing else does.
    expect(differingKeys(before, again)).toEqual(WRITE_TIME_KEYS);
    expect(withoutKeys(batched.rows, WRITE_TIME_KEYS)).toEqual(
      withoutKeys(before, WRITE_TIME_KEYS),
    );

    for (const rows of [before, again, batched.rows]) {
      expect(daysKept(rows)).toEqual(new Set([RETENTION_IN_DAYS]));
    }
  });

  test("each fleet's datapoints are its own service's, as before", async () => {
    const batched: { rows: Array<JSONObject>; jobs: number } =
      await ingestOneBatch();

    const servicesByDevice: Map<string, Set<string>> = new Map();

    for (const row of batched.rows) {
      const attributes: JSONObject = row["attributes"] as JSONObject;
      const device: string = String(attributes["device.id"]);
      const services: Set<string> = servicesByDevice.get(device) || new Set();
      services.add(String(row["primaryEntityId"]));
      servicesByDevice.set(device, services);
    }

    expect(servicesByDevice.get("sensor-1")).toEqual(
      new Set([serviceIds.get("iot/building-a")!.toString()]),
    );
    expect(servicesByDevice.get("pump-7")).toEqual(
      new Set([serviceIds.get("iot/building-b")!.toString()]),
    );
  });
});
