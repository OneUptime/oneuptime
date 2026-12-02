import { describe, expect, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import {
  StorageArrayResourceBufferEntry,
  StorageArraySnapshotBufferEntry,
} from "Common/Server/Utils/Telemetry/StorageArray/StorageArrayExtractor";
import {
  StorageArraySnapshotDerivedExtras,
  bufferStorageArraySnapshotMetric,
  deriveStorageArrayCountsByKind,
  deriveStorageArraySnapshotExtras,
  getStorageArrayResourceRows,
  isStorageArraySnapshotMetric,
} from "Common/Server/Utils/Telemetry/StorageArraySnapshotScan";
import { StorageArrayCollectionReport } from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import HpeWsapiPlatform from "Common/Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiPlatform";
import {
  HPE_WSAPI_METRICS,
  HPE_WSAPI_SERIAL_ATTRIBUTE,
  HpeWsapiKind,
} from "Common/Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";
import StorageArrayResourceKind from "Common/Types/StorageArray/StorageArrayResourceKind";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import { HpeWsapiPoller } from "../../../../../Utils/StorageArray/HPE/Wsapi/HpeWsapiPoller";
import {
  StorageArrayPollerDependencies,
  StorageArrayTransportHandle,
} from "../../../../../Utils/StorageArray/StorageArrayTransport";
import {
  OtlpPoint,
  pointsOf,
  resourceAttributesOf,
} from "../../Dell/PowerMax/Helpers/OtlpPoints";
import FakeHpeWsapi, {
  DEFAULT_PASSWORD,
  DEFAULT_USER,
  makeAlletra9040Options,
} from "./Helpers/FakeHpeWsapi";

/*
 * End-to-end contract test (#11842):
 *   FakeHpeWsapi -> HpeWsapiPoller.collect() -> OTLP/JSON resourceMetrics ->
 *   StorageArraySnapshotScan + HpeWsapiExtractor -> StorageArray snapshot &
 *   inventory rows.
 */

interface Ingested {
  rows: Array<StorageArrayResourceBufferEntry>;
  snapshot: StorageArraySnapshotBufferEntry | undefined;
  extras: StorageArraySnapshotDerivedExtras;
  counts: Record<string, number> | null;
}

function ingest(resource: JSONObject): Ingested {
  const arrayId: string =
    resourceAttributesOf(resource)[HPE_WSAPI_SERIAL_ATTRIBUTE]!;
  const resourceBuffer: Map<
    string,
    Map<string, StorageArrayResourceBufferEntry>
  > = new Map();
  const arrayBuffer: Map<string, StorageArraySnapshotBufferEntry> = new Map();

  for (const scope of resource["scopeMetrics"] as Array<JSONObject>) {
    for (const metric of scope["metrics"] as Array<JSONObject>) {
      const name: string = String(metric["name"]);
      if (!isStorageArraySnapshotMetric(name)) {
        continue;
      }
      for (const datapoint of (metric["gauge"] as JSONObject)[
        "dataPoints"
      ] as Array<JSONObject>) {
        bufferStorageArraySnapshotMetric({
          arrayIdStr: arrayId,
          metricName: name,
          datapoint,
          resourceBuffer,
          arrayBuffer,
          declaredStorageSystem: StorageSystem.Hpe3par,
        });
      }
    }
  }

  const snapshot: StorageArraySnapshotBufferEntry | undefined =
    arrayBuffer.get(arrayId);
  const rows: Array<StorageArrayResourceBufferEntry> =
    getStorageArrayResourceRows(
      Array.from(resourceBuffer.get(arrayId)?.values() || []),
      snapshot,
    );
  return {
    rows,
    snapshot,
    extras: deriveStorageArraySnapshotExtras(rows, snapshot),
    counts: deriveStorageArrayCountsByKind(rows, snapshot),
  };
}

describe("HPE WSAPI probe-to-server ingest contract", () => {
  test("an Alletra 9040 collection round-trips cleanly through OTLP into StorageArray snapshot and inventory", async () => {
    const server: FakeHpeWsapi = new FakeHpeWsapi(makeAlletra9040Options());
    const dependencies: Partial<StorageArrayPollerDependencies> = {
      resolve: async (): Promise<Array<string>> => {
        return ["10.20.30.40"];
      },
      createTransport: (): StorageArrayTransportHandle => {
        return {
          transport: server.transport(),
          close: (): void => {},
        };
      },
      now: (): Date => {
        return new Date("2026-12-01T10:00:00.000Z");
      },
    };

    const report: StorageArrayCollectionReport = await new HpeWsapiPoller({
      dependencies,
    }).collect({
      storageArrayConnectionId: "contract-1",
      connectionName: "Alletra Prod",
      storageSystem: StorageSystem.Hpe3par,
      address: "https://alletra.example.com",
      username: DEFAULT_USER,
      password: DEFAULT_PASSWORD,
      collectionIntervalInMinutes: 5,
      settingsVersion: 1,
    });

    expect(report.status).toBe("Succeeded");
    expect(report.resourceMetrics).toHaveLength(1);
    const resource: JSONObject = report.resourceMetrics![0]!;
    expect(resourceAttributesOf(resource)[HPE_WSAPI_SERIAL_ATTRIBUTE]).toBe(
      "4UW0012345",
    );

    const ingested: Ingested = ingest(resource);

    expect(ingested.extras).toMatchObject({
      storageSystem: StorageSystem.Hpe3par,
      systemId: "4UW0012345",
      reportedName: "alletra-prod-01",
      osName: "HPE Alletra OS",
      osVersion: "9.5.12.5",
      dataReductionRatio: 3.6,
      openAlertCount: 2,
      criticalAlertCount: 1,
      warningAlertCount: 1,
    });
    expect(ingested.extras.capacityUsedPercent).toBeCloseTo(45, 1);

    expect(ingested.counts).toEqual({
      [StorageArrayResourceKind.Controller]: 2,
      [HpeWsapiKind.Cpg]: 2,
      [StorageArrayResourceKind.Drive]: 2,
      [StorageArrayResourceKind.Host]: 1,
      [StorageArrayResourceKind.NetworkInterface]: 3,
      [HpeWsapiKind.RemoteCopyGroup]: 1,
      [StorageArrayResourceKind.Volume]: 2,
    });

    // Free port (0:2:1) must NOT emit hpewsapi_port_offline, while down host port (1:1:1) MUST.
    const offlinePorts: Array<OtlpPoint> = pointsOf(
      resource,
      HPE_WSAPI_METRICS.portOffline,
    );
    expect(
      offlinePorts.map((p: OtlpPoint): string | undefined => {
        return p.labels["component"];
      }),
    ).toEqual(["1:1:1"]);

    // Degraded CPG (NVMe_r6) emits hpewsapi_cpg_not_normal; normal CPG (SSD_r6) does not.
    const badCpgs: Array<OtlpPoint> = pointsOf(
      resource,
      HPE_WSAPI_METRICS.cpgNotNormal,
    );
    expect(
      badCpgs.map((p: OtlpPoint): string | undefined => {
        return p.labels["cpg"];
      }),
    ).toEqual(["NVMe_r6"]);

    // Failed physical disk (id 1 -> PD 1) emits hpewsapi_disk_unhealthy.
    const badDisks: Array<OtlpPoint> = pointsOf(
      resource,
      HPE_WSAPI_METRICS.diskUnhealthy,
    );
    expect(
      badDisks.map((p: OtlpPoint): string | undefined => {
        return p.labels["component"];
      }),
    ).toEqual(["PD 1"]);

    // Every emitted metric carries HPE's metric prefix.
    const allMetricNames: Array<string> = (
      (resource["scopeMetrics"] as Array<JSONObject>)[0]![
        "metrics"
      ] as Array<JSONObject>
    ).map((m: JSONObject): string => {
      return String(m["name"]);
    });
    for (const name of allMetricNames) {
      expect(name.startsWith(HpeWsapiPlatform.metricPrefix!)).toBe(true);
    }
  });
});
