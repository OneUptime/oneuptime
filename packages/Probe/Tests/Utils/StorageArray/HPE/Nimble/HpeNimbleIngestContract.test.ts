import { describe, expect, test } from "@jest/globals";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import {
  StorageArrayCollectionJob,
  StorageArrayCollectionReport,
} from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import HpeNimblePlatform from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimblePlatform";
import {
  HPE_NIMBLE_METRICS,
  HpeNimbleKind,
} from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";
import StorageArrayResourceKind from "Common/Types/StorageArray/StorageArrayResourceKind";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import {
  StorageArrayHealthStatus,
  StorageArrayResourceBufferEntry,
  StorageArraySnapshotBufferEntry,
  StorageArraySnapshotDerivedExtras,
  bufferStorageArraySnapshotMetric,
  deriveStorageArrayCountsByKind,
  deriveStorageArraySnapshotExtras,
  getStorageArrayResourceRows,
} from "Common/Server/Utils/Telemetry/StorageArraySnapshotScan";
import { HpeNimblePoller } from "../../../../../Utils/StorageArray/HPE/Nimble/HpeNimblePoller";
import { StorageArrayPollerDependencies } from "../../../../../Utils/StorageArray/StorageArrayTransport";
import {
  FakeHpeNimbleServer,
  createFakeHpeNimble,
} from "./Helpers/FakeHpeNimble";

interface OtlpPoint {
  value: number;
  labels: Record<string, string>;
}

function pointsOf(
  resourceMetric: JSONObject,
  metricName: string,
): Array<OtlpPoint> {
  const scopeMetrics: JSONArray =
    (resourceMetric["scopeMetrics"] as JSONArray) || [];
  const results: Array<OtlpPoint> = [];
  for (const sm of scopeMetrics) {
    const metrics: JSONArray =
      ((sm as JSONObject)["metrics"] as JSONArray) || [];
    for (const metric of metrics) {
      const m: JSONObject = metric as JSONObject;
      if (m["name"] !== metricName) {
        continue;
      }
      const dps: JSONArray =
        (((m["gauge"] as JSONObject) || {})["dataPoints"] as JSONArray) || [];
      for (const dp of dps) {
        const dpObj: JSONObject = dp as JSONObject;
        const labels: Record<string, string> = {};
        for (const attr of (dpObj["attributes"] as JSONArray) || []) {
          const attrObj: JSONObject = attr as JSONObject;
          const valObj: JSONObject = (attrObj["value"] as JSONObject) || {};
          if (typeof valObj["stringValue"] === "string") {
            labels[String(attrObj["key"])] = valObj["stringValue"];
          }
        }
        results.push({
          value: Number(dpObj["asDouble"] ?? dpObj["asInt"] ?? 0),
          labels,
        });
      }
    }
  }
  return results;
}

function ingestResource(resourceMetric: JSONObject): {
  rows: Array<StorageArrayResourceBufferEntry>;
  extras: StorageArraySnapshotDerivedExtras;
  counts: Record<string, number> | null;
} {
  const arrayIdStr: string = "nimble-array-1";
  const resourceBuffer: Map<
    string,
    Map<string, StorageArrayResourceBufferEntry>
  > = new Map();
  const arrayBuffer: Map<string, StorageArraySnapshotBufferEntry> = new Map();

  for (const sm of (resourceMetric["scopeMetrics"] as JSONArray) || []) {
    for (const metric of ((sm as JSONObject)["metrics"] as JSONArray) || []) {
      const m: JSONObject = metric as JSONObject;
      const metricName: string = String(m["name"]);
      const dps: JSONArray =
        (((m["gauge"] as JSONObject) || {})["dataPoints"] as JSONArray) || [];
      for (const dp of dps) {
        bufferStorageArraySnapshotMetric({
          arrayIdStr,
          metricName,
          datapoint: dp as JSONObject,
          resourceBuffer,
          arrayBuffer,
          declaredStorageSystem: StorageSystem.HpeNimble,
        });
      }
    }
  }

  const snap: StorageArraySnapshotBufferEntry | undefined =
    arrayBuffer.get(arrayIdStr);
  const folded: Array<StorageArrayResourceBufferEntry> = Array.from(
    resourceBuffer.get(arrayIdStr)?.values() || [],
  );
  const rows: Array<StorageArrayResourceBufferEntry> =
    getStorageArrayResourceRows(folded, snap);
  return {
    rows,
    extras: deriveStorageArraySnapshotExtras(rows, snap),
    counts: deriveStorageArrayCountsByKind(rows, snap),
  };
}

describe("HPE Alletra 6000 / Nimble probe-to-server ingest contract", () => {
  test("an Alletra 6030 collection round-trips cleanly through OTLP into StorageArray snapshot and inventory", async () => {
    const fake: FakeHpeNimbleServer = createFakeHpeNimble();
    const deps: Partial<StorageArrayPollerDependencies> = {
      resolve: async (): Promise<Array<string>> => {
        return ["198.51.100.10"];
      },
      createTransport: () => {
        return {
          transport: fake.transport,
          close: (): void => {
            // no-op
          },
        };
      },
      now: (): Date => {
        return new Date("2026-12-01T11:00:00.000Z");
      },
      scopeVersion: "1.0.0",
    };

    const poller: HpeNimblePoller = new HpeNimblePoller({ dependencies: deps });
    const job: StorageArrayCollectionJob = {
      storageArrayConnectionId: "conn-1",
      connectionName: "Alletra 6030",
      storageSystem: StorageSystem.HpeNimble,
      address: "https://alletra6030.example.com:5392",
      username: "oneuptime",
      password: "secret-password",
      collectionIntervalInMinutes: 5,
      settingsVersion: 1,
    };

    const report: StorageArrayCollectionReport = await poller.collect(job);
    expect(report.status).toBe("Succeeded");
    expect(report.resourceMetrics).toHaveLength(1);

    const resource: JSONObject = report.resourceMetrics![0] as JSONObject;
    const ingested: ReturnType<typeof ingestResource> =
      ingestResource(resource);

    expect(ingested.extras).toMatchObject({
      storageSystem: StorageSystem.HpeNimble,
      systemId: "AF-209999",
      reportedName: "alletra6030-prod",
      osName: "HPE Alletra OS",
      osVersion: "6.1.2.100",
      dataReductionRatio: 4.5,
      openAlertCount: 2,
      criticalAlertCount: 1,
      warningAlertCount: 1,
      unhealthyHardwareCount: 2, // Controller B + Head Slot 2
      healthStatus: StorageArrayHealthStatus.Critical,
    });
    expect(ingested.extras.capacityUsedPercent).toBeCloseTo(40, 1);

    expect(ingested.counts).toEqual({
      [StorageArrayResourceKind.Controller]: 2,
      [StorageArrayResourceKind.Drive]: 2,
      [StorageArrayResourceKind.Hardware]: 1,
      [StorageArrayResourceKind.Host]: 1,
      [StorageArrayResourceKind.NetworkInterface]: 4,
      [HpeNimbleKind.Pool]: 1,
      [HpeNimbleKind.ReplicationPartner]: 1,
      [StorageArrayResourceKind.Volume]: 2,
    });

    // Unconfigured down NIC (A:eth3c) must NOT emit hpenimble_port_offline, while configured down NIC (B:eth2b) MUST.
    const offlinePorts: Array<OtlpPoint> = pointsOf(
      resource,
      HPE_NIMBLE_METRICS.portOffline,
    );
    expect(
      offlinePorts.map((p: OtlpPoint): string | undefined => {
        return p.labels["component"];
      }),
    ).toEqual(["B:eth2b"]);

    // Unhealthy controller (Controller B) emits hpenimble_controller_unhealthy.
    expect(
      pointsOf(resource, HPE_NIMBLE_METRICS.controllerUnhealthy).map(
        (p: OtlpPoint): string | undefined => {
          return p.labels["component"];
        },
      ),
    ).toEqual(["Controller B"]);

    // Failed physical disk (Head Slot 2) emits hpenimble_disk_unhealthy.
    expect(
      pointsOf(resource, HPE_NIMBLE_METRICS.diskUnhealthy).map(
        (p: OtlpPoint): string | undefined => {
          return p.labels["component"];
        },
      ),
    ).toEqual(["Head Slot 2"]);

    // Unreachable replication partner emits hpenimble_partner_unhealthy.
    expect(
      pointsOf(resource, HPE_NIMBLE_METRICS.partnerUnhealthy).map(
        (p: OtlpPoint): string | undefined => {
          return p.labels["partner"];
        },
      ),
    ).toEqual(["dr-alletra-02"]);

    // Every emitted metric carries HPE Nimble's metric prefix.
    const allMetricNames: Array<string> = (
      (resource["scopeMetrics"] as Array<JSONObject>)[0]![
        "metrics"
      ] as Array<JSONObject>
    ).map((m: JSONObject): string => {
      return String(m["name"]);
    });
    for (const name of allMetricNames) {
      expect(name.startsWith(HpeNimblePlatform.metricPrefix!)).toBe(true);
    }
  });
});
