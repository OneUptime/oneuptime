import StorageArrayOtlpResource from "../../StorageArrayOtlp";
import { HpeWsapiArrayReading } from "./HpeWsapiReading";
import { JSONObject } from "Common/Types/JSON";
import {
  HPE_WSAPI_ENDPOINTS,
  HPE_WSAPI_LABELS,
  HPE_WSAPI_METRICS,
  HPE_WSAPI_OPERATIONS,
  HPE_WSAPI_SERIAL_ATTRIBUTE,
} from "Common/Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";

/*
 * Turns an HpeWsapiArrayReading into one OTLP/JSON resource of gauges in the
 * exact shape StorageArraySnapshotScan + HpeWsapiExtractor expect (#11842).
 *
 * Never writes literal vendor metric strings directly — every metric and
 * label name comes from HpeWsapiSeries.
 */

const M: typeof HPE_WSAPI_METRICS = HPE_WSAPI_METRICS;
const L: typeof HPE_WSAPI_LABELS = HPE_WSAPI_LABELS;
const E: typeof HPE_WSAPI_ENDPOINTS = HPE_WSAPI_ENDPOINTS;

export interface BuiltHpeWsapiResource {
  resourceMetric: JSONObject;
  datapointCount: number;
  droppedKinds: Array<string>;
}

export default class HpeWsapiOtlpBuilder {
  public static build(data: {
    reading: HpeWsapiArrayReading;
    timeMs: number;
    scopeVersion: string;
    maxPayloadBytes?: number | undefined;
  }): BuiltHpeWsapiResource {
    const reading: HpeWsapiArrayReading = data.reading;
    const resource: StorageArrayOtlpResource = new StorageArrayOtlpResource({
      resourceAttributes: {
        [HPE_WSAPI_SERIAL_ATTRIBUTE]: reading.system.identifier,
      },
      timeMs: data.timeMs,
    });

    // ---- Array identity & heartbeat ----
    resource.gauge(M.arrayInfo, 1, {
      [L.serialNumber]: reading.system.identifier,
      [L.arrayName]: reading.system.name || reading.system.identifier,
      [L.model]: reading.system.model || "",
      [L.systemVersion]: reading.system.systemVersion || "",
      [L.wsapiVersion]: reading.wsapiVersion || "",
    });

    resource.gauge(
      M.arrayPerformanceCollection,
      reading.isPerformanceCollected ? 1 : 0,
    );

    // ---- Listed endpoints (inventory completeness marks) ----
    const endpointCounts: Record<string, number> = {
      [E.array]: reading.alerts.length,
      [E.cpgs]: reading.cpgs.length,
      [E.volumes]: reading.volumes.length,
      [E.hosts]: reading.hosts.length,
      [E.nodes]: reading.nodes.length,
      [E.disks]: reading.disks.length,
      [E.ports]: reading.ports.length,
      [E.remoteCopyGroups]: reading.remoteCopyGroups.length,
    };
    for (const endpoint of reading.listedEndpoints) {
      resource.gauge(M.inventoryListed, endpointCounts[endpoint] ?? 0, {
        [L.scrapeEndpoint]: endpoint,
      });
    }

    // ---- Array capacity ----
    resource.gauge(M.arrayCapacityBytes, reading.capacity.totalBytes);
    resource.gauge(M.arrayUsedBytes, reading.capacity.usedBytes);
    resource.gauge(M.arrayFreeBytes, reading.capacity.freeBytes);
    resource.gauge(M.arrayFailedBytes, reading.capacity.failedBytes);
    resource.gauge(M.arrayUsedPercent, reading.capacity.usedPercent);
    resource.gauge(
      M.arrayDataReductionRatio,
      reading.capacity.dataReductionRatio,
    );
    resource.gauge(M.arrayCompactionRatio, reading.capacity.compactionRatio);

    // ---- Array performance ----
    if (reading.arrayPerf) {
      resource.gauge(M.arrayReadIops, reading.arrayPerf.readIops);
      resource.gauge(M.arrayWriteIops, reading.arrayPerf.writeIops);
      resource.gauge(M.arrayReadThroughput, reading.arrayPerf.readBytesPerSec);
      resource.gauge(
        M.arrayWriteThroughput,
        reading.arrayPerf.writeBytesPerSec,
      );
      if (reading.arrayPerf.readLatencyUsec !== null) {
        resource.gauge(M.arrayLatency, reading.arrayPerf.readLatencyUsec, {
          [L.operation]: HPE_WSAPI_OPERATIONS.read,
        });
      }
      if (reading.arrayPerf.writeLatencyUsec !== null) {
        resource.gauge(M.arrayLatency, reading.arrayPerf.writeLatencyUsec, {
          [L.operation]: HPE_WSAPI_OPERATIONS.write,
        });
      }
    }
    resource.gauge(M.arrayCpuPercent, reading.peakCpuPercent);

    // ---- Open alerts ----
    for (const alert of reading.alerts) {
      resource.gauge(M.alertOpen, 1, {
        [L.alertId]: alert.id,
        [L.severity]: alert.severity,
        [L.component]: alert.component || "",
        [L.messageCode]: alert.messageCode || "",
        [L.description]: alert.description,
      });
    }

    // ---- CPGs ----
    for (const cpg of reading.cpgs) {
      const cpgLabels: Record<string, string> = { [L.cpg]: cpg.name };
      resource.gauge(M.cpgInfo, 1, {
        ...cpgLabels,
        [L.status]: cpg.status,
        [L.statusDetail]: cpg.statusDetail || "",
        [L.domain]: cpg.domain || "",
        [L.raidType]: cpg.raidType || "",
        [L.diskType]: cpg.diskType || "",
      });
      if (cpg.isNotNormal) {
        resource.gauge(M.cpgNotNormal, 1, {
          ...cpgLabels,
          [L.status]: cpg.status,
        });
      }
      resource.gauge(M.cpgTotalBytes, cpg.totalBytes, cpgLabels);
      resource.gauge(M.cpgUsedBytes, cpg.usedBytes, cpgLabels);
      resource.gauge(M.cpgGrowthLimitBytes, cpg.growthLimitBytes, cpgLabels);
      resource.gauge(M.cpgUsedPercent, cpg.usedPercent, cpgLabels);
      resource.gauge(M.cpgVolumes, cpg.volumeCount, cpgLabels);
    }

    // ---- Volumes ----
    for (const vol of reading.volumes) {
      const volLabels: Record<string, string> = { [L.volume]: vol.name };
      resource.gauge(M.volumeInfo, 1, {
        ...volLabels,
        [L.status]: vol.status,
        [L.cpg]: vol.cpg || "",
        [L.provisioningType]: vol.provisioningType || "",
        [L.wwn]: vol.wwn || "",
      });
      resource.gauge(M.volumeCapacityBytes, vol.capacityBytes, volLabels);
      resource.gauge(M.volumeUsedBytes, vol.usedBytes, volLabels);
      resource.gauge(
        M.volumeSnapshotUsedBytes,
        vol.snapshotUsedBytes,
        volLabels,
      );
      resource.gauge(
        M.volumeDataReductionRatio,
        vol.dataReductionRatio,
        volLabels,
      );
      resource.gauge(M.volumeReadLatency, vol.readLatencyUsec, volLabels);
      resource.gauge(M.volumeWriteLatency, vol.writeLatencyUsec, volLabels);
      resource.gauge(M.volumeReadIops, vol.readIops, volLabels);
      resource.gauge(M.volumeWriteIops, vol.writeIops, volLabels);
      resource.gauge(M.volumeReadThroughput, vol.readBytesPerSec, volLabels);
      resource.gauge(M.volumeWriteThroughput, vol.writeBytesPerSec, volLabels);
    }

    // ---- Hosts ----
    for (const host of reading.hosts) {
      const hostLabels: Record<string, string> = { [L.host]: host.name };
      resource.gauge(M.hostInfo, 1, {
        ...hostLabels,
        [L.status]: host.status,
        [L.persona]: host.persona || "",
        [L.domain]: host.domain || "",
        [L.os]: host.os || "",
      });
      resource.gauge(M.hostActivePaths, host.activePaths, hostLabels);
      resource.gauge(M.hostVluns, host.vlunCount, hostLabels);
    }

    // ---- Controller Nodes ----
    for (const node of reading.nodes) {
      const nodeLabels: Record<string, string> = {
        [L.node]: node.name,
        [L.component]: node.name,
      };
      resource.gauge(M.nodeInfo, 1, {
        ...nodeLabels,
        [L.status]: node.status,
        [L.isMaster]: node.isMaster ? "true" : "false",
        [L.model]: node.model || "",
        [L.systemVersion]: node.systemVersion || "",
      });
      if (node.isOffline) {
        resource.gauge(M.nodeOffline, 1, {
          ...nodeLabels,
          [L.status]: node.status,
        });
      }
      resource.gauge(M.nodeCpuPercent, node.cpuBusyPercent, nodeLabels);
    }

    // ---- Physical Disks ----
    for (const disk of reading.disks) {
      const diskLabels: Record<string, string> = {
        [L.disk]: disk.name,
        [L.component]: disk.name,
      };
      resource.gauge(M.diskInfo, 1, {
        ...diskLabels,
        [L.status]: disk.status,
        [L.diskType]: disk.diskType || "",
        [L.manufacturer]: disk.manufacturer || "",
        [L.model]: disk.model || "",
        [L.firmware]: disk.firmware || "",
        [L.position]: disk.position || "",
      });
      if (disk.isUnhealthy) {
        resource.gauge(M.diskUnhealthy, 1, {
          ...diskLabels,
          [L.status]: disk.status,
        });
      }
      resource.gauge(M.diskCapacityBytes, disk.capacityBytes, diskLabels);
      resource.gauge(
        M.diskTemperatureCelsius,
        disk.temperatureCelsius,
        diskLabels,
      );
    }

    // ---- Ports ----
    for (const port of reading.ports) {
      const portLabels: Record<string, string> = {
        [L.port]: port.portId,
        [L.component]: port.portId,
      };
      resource.gauge(M.portInfo, 1, {
        ...portLabels,
        [L.status]: port.linkState,
        [L.failoverState]: port.failoverState || "",
        [L.mode]: port.mode || "",
        [L.portType]: port.portType || "",
        [L.protocol]: port.protocol || "",
        [L.inUse]: port.inUse ? "true" : "false",
      });
      if (port.isOffline) {
        resource.gauge(M.portOffline, 1, {
          ...portLabels,
          [L.status]: port.linkState,
          [L.protocol]: port.protocol || "",
        });
      }
      resource.gauge(M.portSpeedBytes, port.speedBytesPerSec, portLabels);
      resource.gauge(M.portReadThroughput, port.readBytesPerSec, portLabels);
      resource.gauge(M.portWriteThroughput, port.writeBytesPerSec, portLabels);
      resource.gauge(M.portIops, port.iops, portLabels);
      resource.gauge(M.portBusyPercent, port.busyPercent, portLabels);
    }

    // ---- Remote Copy Groups ----
    for (const rcg of reading.remoteCopyGroups) {
      const rcgLabels: Record<string, string> = { [L.rcg]: rcg.name };
      resource.gauge(M.rcgInfo, 1, {
        ...rcgLabels,
        [L.status]: rcg.status,
        [L.mode]: rcg.mode || "",
        [L.role]: rcg.role || "",
        [L.target]: rcg.target || "",
        [L.syncStatus]: rcg.syncStatus || "",
      });
      if (rcg.isNotHealthy) {
        resource.gauge(M.rcgNotHealthy, 1, {
          ...rcgLabels,
          [L.status]: rcg.status,
          [L.syncStatus]: rcg.syncStatus || "",
        });
      }
      resource.gauge(M.rcgVolumes, rcg.volumeCount, rcgLabels);
    }

    const droppedKinds: Array<string> = [];
    let built: JSONObject = resource.build(data.scopeVersion);

    if (
      data.maxPayloadBytes !== undefined &&
      Buffer.byteLength(JSON.stringify(built), "utf8") > data.maxPayloadBytes
    ) {
      // Trim the largest optional per-object families first to stay under the upload cap.
      const volumePrefix: string = M.volumeInfo.replace(/info$/, "");
      if (resource.dropMetrics(volumePrefix) > 0) {
        resource.dropDatapoints(M.inventoryListed, L.scrapeEndpoint, E.volumes);
        droppedKinds.push("volumes");
        built = resource.build(data.scopeVersion);
      }
    }

    if (
      data.maxPayloadBytes !== undefined &&
      Buffer.byteLength(JSON.stringify(built), "utf8") > data.maxPayloadBytes
    ) {
      const diskPrefix: string = M.diskInfo.replace(/info$/, "");
      if (resource.dropMetrics(diskPrefix) > 0) {
        resource.dropDatapoints(M.inventoryListed, L.scrapeEndpoint, E.disks);
        droppedKinds.push("physical disks");
        built = resource.build(data.scopeVersion);
      }
    }

    return {
      resourceMetric: built,
      datapointCount: resource.getDatapointCount(),
      droppedKinds,
    };
  }
}
