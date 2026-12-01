import { HpeNimbleGroupReading } from "./HpeNimbleReading";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import StorageSystem from "Common/Types/StorageArray/StorageSystem";
import {
  HPE_NIMBLE_ENDPOINTS,
  HPE_NIMBLE_ID_ATTRIBUTE,
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
  HPE_NIMBLE_OPERATIONS,
} from "Common/Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";

/*
 * HPE ALLETRA 6000 / 5000 & NIMBLE STORAGE READING -> OTLP RESOURCE METRICS
 * (#11856).
 *
 * Emits one OTLP `resourceMetrics` entry per array group stamped with
 * `storage.array.name`, `storage.system = "hpe.nimble"`, and
 * `hpe.nimble.group_id`. Every metric name and label key comes from
 * HpeNimbleSeries so the probe, extractor, catalog and templates stay in step.
 */

const L: typeof HPE_NIMBLE_LABELS = HPE_NIMBLE_LABELS;
const M: typeof HPE_NIMBLE_METRICS = HPE_NIMBLE_METRICS;

interface PointSpec {
  metricName: string;
  value: number;
  labels: Record<string, string | null | undefined>;
}

export interface BuiltHpeNimbleResource {
  resourceMetric: JSONObject;
  datapointCount: number;
  droppedKinds: Array<string>;
}

function stringAttribute(key: string, value: string): JSONObject {
  return {
    key,
    value: { stringValue: value },
  };
}

function buildAttributes(
  labels: Record<string, string | null | undefined>,
): JSONArray {
  const attrs: JSONArray = [];
  for (const [key, val] of Object.entries(labels)) {
    if (val !== null && val !== undefined && val !== "") {
      attrs.push(stringAttribute(key, val));
    }
  }
  return attrs;
}

function toOtlpMetrics(
  points: Array<PointSpec>,
  timeUnixNano: string,
): { metrics: JSONArray; datapointCount: number } {
  const byName: Map<string, JSONArray> = new Map();
  let datapointCount: number = 0;

  for (const point of points) {
    if (!Number.isFinite(point.value)) {
      continue;
    }
    let dataPoints: JSONArray | undefined = byName.get(point.metricName);
    if (!dataPoints) {
      dataPoints = [];
      byName.set(point.metricName, dataPoints);
    }
    dataPoints.push({
      timeUnixNano,
      asDouble: point.value,
      attributes: buildAttributes(point.labels),
    });
    datapointCount++;
  }

  const metrics: JSONArray = [];
  for (const [name, dataPoints] of byName.entries()) {
    metrics.push({
      name,
      gauge: { dataPoints },
    });
  }
  return { metrics, datapointCount };
}

function buildResourceMetric(data: {
  reading: HpeNimbleGroupReading;
  timeUnixNano: string;
  scopeVersion: string;
  includeVolumes: boolean;
  includeDisks: boolean;
}): { resourceMetric: JSONObject; datapointCount: number } {
  const r: HpeNimbleGroupReading = data.reading;
  const points: Array<PointSpec> = [];

  const push: (
    metricName: string,
    value: number | null,
    labels?: Record<string, string | null | undefined>,
  ) => void = (
    metricName: string,
    value: number | null,
    labels: Record<string, string | null | undefined> = {},
  ): void => {
    if (value === null || !Number.isFinite(value)) {
      return;
    }
    points.push({ metricName, value, labels });
  };

  // Array / Group identity
  push(M.arrayInfo, 1, {
    [L.groupId]: r.identity.groupId || r.identity.identifier,
    [L.serialNumber]: r.identity.serialNumber,
    [L.arrayName]: r.identity.name,
    [L.model]: r.identity.model,
    [L.osVersion]: r.identity.osVersion,
    [L.arrayCount]: String(r.identity.arrayCount),
  });

  // Inventory completeness markers
  for (const endpoint of r.listedEndpoints) {
    if (!data.includeVolumes && endpoint === HPE_NIMBLE_ENDPOINTS.volumes) {
      continue;
    }
    if (!data.includeDisks && endpoint === HPE_NIMBLE_ENDPOINTS.disks) {
      continue;
    }
    push(M.inventoryListed, 1, { [L.scrapeEndpoint]: endpoint });
  }

  // Group capacity & efficiency
  push(M.arrayCapacityBytes, r.capacity.totalBytes);
  push(M.arrayUsedBytes, r.capacity.usedBytes);
  push(M.arrayFreeBytes, r.capacity.freeBytes);
  push(M.arrayUsedPercent, r.capacity.usedPercent);
  push(M.arraySnapshotUsedBytes, r.capacity.snapshotUsedBytes);
  push(M.arrayDataReductionRatio, r.capacity.dataReductionRatio);
  push(M.arrayCompressionRatio, r.capacity.compressionRatio);
  push(M.arrayDedupeRatio, r.capacity.dedupeRatio);

  // Array-level 5-minute performance
  if (r.arrayPerf) {
    push(M.arrayLatency, r.arrayPerf.readLatencyUsec, {
      [L.operation]: HPE_NIMBLE_OPERATIONS.read,
    });
    push(M.arrayLatency, r.arrayPerf.writeLatencyUsec, {
      [L.operation]: HPE_NIMBLE_OPERATIONS.write,
    });
    push(M.arrayReadIops, r.arrayPerf.readIops);
    push(M.arrayWriteIops, r.arrayPerf.writeIops);
    push(M.arrayReadThroughput, r.arrayPerf.readBytesPerSec);
    push(M.arrayWriteThroughput, r.arrayPerf.writeBytesPerSec);
  }

  // Active alarms
  for (const alarm of r.alarms) {
    push(M.alarmOpen, 1, {
      [L.alarmId]: alarm.id,
      [L.severity]: alarm.severity,
      [L.category]: alarm.category,
      [L.objectName]: alarm.objectName,
      [L.description]: alarm.description,
    });
  }

  // Storage pools
  for (const pool of r.pools) {
    push(M.poolInfo, 1, {
      [L.pool]: pool.name,
      [L.status]: pool.status,
      [L.allFlash]:
        pool.allFlash === null ? null : pool.allFlash ? "true" : "false",
      [L.dedupeEnabled]:
        pool.dedupeEnabled === null
          ? null
          : pool.dedupeEnabled
            ? "true"
            : "false",
    });
    push(M.poolTotalBytes, pool.totalBytes, { [L.pool]: pool.name });
    push(M.poolUsedBytes, pool.usedBytes, { [L.pool]: pool.name });
    push(M.poolUsedPercent, pool.usedPercent, { [L.pool]: pool.name });
    push(M.poolVolumes, pool.volumeCount, { [L.pool]: pool.name });
  }

  // Volumes
  if (data.includeVolumes) {
    for (const vol of r.volumes) {
      push(M.volumeInfo, 1, {
        [L.volume]: vol.name,
        [L.pool]: vol.pool,
        [L.status]: vol.status,
        [L.provisioningType]: vol.provisioningType,
        [L.serialNumber]: vol.serialNumber,
        [L.perfPolicy]: vol.perfPolicy,
      });
      push(M.volumeCapacityBytes, vol.capacityBytes, { [L.volume]: vol.name });
      push(M.volumeUsedBytes, vol.usedBytes, { [L.volume]: vol.name });
      push(M.volumeSnapshotUsedBytes, vol.snapshotUsedBytes, {
        [L.volume]: vol.name,
      });
      push(M.volumeDataReductionRatio, vol.dataReductionRatio, {
        [L.volume]: vol.name,
      });
      push(M.volumeReadLatency, vol.readLatencyUsec, { [L.volume]: vol.name });
      push(M.volumeWriteLatency, vol.writeLatencyUsec, {
        [L.volume]: vol.name,
      });
      push(M.volumeReadIops, vol.readIops, { [L.volume]: vol.name });
      push(M.volumeWriteIops, vol.writeIops, { [L.volume]: vol.name });
      push(M.volumeReadThroughput, vol.readBytesPerSec, {
        [L.volume]: vol.name,
      });
      push(M.volumeWriteThroughput, vol.writeBytesPerSec, {
        [L.volume]: vol.name,
      });
    }
  }

  // Initiator groups (hosts)
  for (const host of r.hosts) {
    push(M.hostInfo, 1, {
      [L.host]: host.name,
      [L.protocol]: host.protocol,
      [L.status]: host.status,
    });
    push(M.hostInitiators, host.initiatorCount, { [L.host]: host.name });
    push(M.hostVolumes, host.volumeCount, { [L.host]: host.name });
  }

  // Controllers
  for (const ctrl of r.controllers) {
    push(M.controllerInfo, 1, {
      [L.component]: ctrl.name,
      [L.arrayName]: ctrl.arrayName,
      [L.status]: ctrl.status,
      [L.statusDetail]: ctrl.statusDetail,
      [L.model]: ctrl.model,
      [L.osVersion]: ctrl.osVersion,
    });
    if (ctrl.isUnhealthy) {
      push(M.controllerUnhealthy, 1, {
        [L.component]: ctrl.name,
        [L.arrayName]: ctrl.arrayName,
        [L.status]: ctrl.status,
        [L.statusDetail]: ctrl.statusDetail,
      });
    }
    push(M.controllerTemperatureCelsius, ctrl.temperatureCelsius, {
      [L.component]: ctrl.name,
      [L.arrayName]: ctrl.arrayName,
    });
  }

  // Physical disks
  if (data.includeDisks) {
    for (const disk of r.disks) {
      push(M.diskInfo, 1, {
        [L.component]: disk.name,
        [L.arrayName]: disk.arrayName,
        [L.status]: disk.status,
        [L.statusDetail]: disk.statusDetail,
        [L.diskType]: disk.diskType,
        [L.model]: disk.model,
        [L.firmware]: disk.firmware,
        [L.position]: disk.position,
      });
      if (disk.isUnhealthy) {
        push(M.diskUnhealthy, 1, {
          [L.component]: disk.name,
          [L.arrayName]: disk.arrayName,
          [L.status]: disk.status,
          [L.statusDetail]: disk.statusDetail,
        });
      }
      push(M.diskCapacityBytes, disk.capacityBytes, {
        [L.component]: disk.name,
      });
      push(M.diskTemperatureCelsius, disk.temperatureCelsius, {
        [L.component]: disk.name,
      });
    }
  }

  // Drive shelves
  for (const shelf of r.shelves) {
    push(M.shelfInfo, 1, {
      [L.component]: shelf.name,
      [L.arrayName]: shelf.arrayName,
      [L.status]: shelf.status,
      [L.statusDetail]: shelf.statusDetail,
      [L.model]: shelf.model,
      [L.position]: shelf.position,
    });
    if (shelf.isUnhealthy) {
      push(M.shelfUnhealthy, 1, {
        [L.component]: shelf.name,
        [L.arrayName]: shelf.arrayName,
        [L.status]: shelf.status,
        [L.statusDetail]: shelf.statusDetail,
      });
    }
    push(M.shelfTemperatureCelsius, shelf.temperatureCelsius, {
      [L.component]: shelf.name,
    });
  }

  // Network interfaces & FC ports
  for (const port of r.ports) {
    push(M.portInfo, 1, {
      [L.component]: port.name,
      [L.arrayName]: port.arrayName,
      [L.status]: port.status,
      [L.protocol]: port.protocol,
      [L.portType]: port.portType,
      [L.inUse]: port.inUse ? "true" : "false",
    });
    if (port.isOffline) {
      push(M.portOffline, 1, {
        [L.component]: port.name,
        [L.arrayName]: port.arrayName,
        [L.status]: port.status,
        [L.protocol]: port.protocol,
      });
    }
    push(M.portSpeedBytes, port.speedBytesPerSec, { [L.component]: port.name });
  }

  // Replication partners
  for (const partner of r.replicationPartners) {
    push(M.partnerInfo, 1, {
      [L.partner]: partner.name,
      [L.status]: partner.status,
      [L.statusDetail]: partner.statusDetail,
      [L.target]: partner.target,
      [L.partnerType]: partner.partnerType,
      [L.paused]: partner.paused ? "true" : "false",
    });
    if (partner.isUnhealthy) {
      push(M.partnerUnhealthy, 1, {
        [L.partner]: partner.name,
        [L.status]: partner.status,
        [L.target]: partner.target,
        [L.statusDetail]: partner.statusDetail,
      });
    }
  }

  const builtMetrics: { metrics: JSONArray; datapointCount: number } =
    toOtlpMetrics(points, data.timeUnixNano);

  return {
    datapointCount: builtMetrics.datapointCount,
    resourceMetric: {
      resource: {
        attributes: [
          stringAttribute("storage.array.name", r.identity.name),
          stringAttribute("storage.system", StorageSystem.HpeNimble),
          stringAttribute(HPE_NIMBLE_ID_ATTRIBUTE, r.identity.identifier),
        ],
      },
      scopeMetrics: [
        {
          scope: {
            name: "oneuptime.probe.hpe.nimble",
            version: data.scopeVersion,
          },
          metrics: builtMetrics.metrics,
        },
      ],
    },
  };
}

export default class HpeNimbleOtlpBuilder {
  public static build(data: {
    reading: HpeNimbleGroupReading;
    timeMs: number;
    scopeVersion: string;
    maxPayloadBytes?: number | undefined;
  }): BuiltHpeNimbleResource {
    const truncatedMs: number = Math.trunc(data.timeMs);
    const timeUnixNano: string =
      truncatedMs === 0 ? "0" : `${truncatedMs}000000`;
    const limit: number | undefined = data.maxPayloadBytes;

    const full: { resourceMetric: JSONObject; datapointCount: number } =
      buildResourceMetric({
        reading: data.reading,
        timeUnixNano,
        scopeVersion: data.scopeVersion,
        includeVolumes: true,
        includeDisks: true,
      });
    if (
      !limit ||
      Buffer.byteLength(JSON.stringify(full.resourceMetric), "utf8") <= limit
    ) {
      return {
        resourceMetric: full.resourceMetric,
        datapointCount: full.datapointCount,
        droppedKinds: [],
      };
    }

    const withoutVolumes: {
      resourceMetric: JSONObject;
      datapointCount: number;
    } = buildResourceMetric({
      reading: data.reading,
      timeUnixNano,
      scopeVersion: data.scopeVersion,
      includeVolumes: false,
      includeDisks: true,
    });
    if (
      Buffer.byteLength(
        JSON.stringify(withoutVolumes.resourceMetric),
        "utf8",
      ) <= limit
    ) {
      return {
        resourceMetric: withoutVolumes.resourceMetric,
        datapointCount: withoutVolumes.datapointCount,
        droppedKinds: ["volumes"],
      };
    }

    const trimmed: { resourceMetric: JSONObject; datapointCount: number } =
      buildResourceMetric({
        reading: data.reading,
        timeUnixNano,
        scopeVersion: data.scopeVersion,
        includeVolumes: false,
        includeDisks: false,
      });
    return {
      resourceMetric: trimmed.resourceMetric,
      datapointCount: trimmed.datapointCount,
      droppedKinds: ["volumes", "disks"],
    };
  }
}
