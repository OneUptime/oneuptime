import StorageArrayResourceKind from "../../../../../Types/StorageArray/StorageArrayResourceKind";
import HpeWsapiPlatform from "../../../../../Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiPlatform";
import {
  HPE_WSAPI_DISK_KIND,
  HPE_WSAPI_LABELS,
  HPE_WSAPI_METRICS,
  HPE_WSAPI_NODE_KIND,
  HPE_WSAPI_PORT_KIND,
  HpeWsapiKind,
} from "../../../../../Types/StorageArray/Platforms/HPE/Wsapi/HpeWsapiSeries";
import {
  StorageArrayExtractor,
  StorageArrayResourceBufferEntry,
  StorageArraySeries,
  markScrapedEndpoint,
} from "../StorageArrayExtractor";

/*
 * HPE 3PAR / PRIMERA / ALLETRA 9000 (WSAPI): one hpewsapi_* datapoint into
 * the array's inventory and snapshot (#11842).
 *
 * A probe reads the array over WSAPI (`/api/v1`) every 5 to 10 minutes and
 * emits one OTLP resource batch (packages/Probe/Utils/StorageArray/HPE/Wsapi):
 * array identity, capacity and open alerts, plus CPGs, virtual volumes, hosts,
 * controller nodes, physical drives, ports and Remote Copy groups. Each kind
 * listed in full carries an hpewsapi_inventory_listed series so counts drop to
 * 0 cleanly when the last object is removed.
 */

const L: typeof HPE_WSAPI_LABELS = HPE_WSAPI_LABELS;
const M: typeof HPE_WSAPI_METRICS = HPE_WSAPI_METRICS;

function lowerOrNull(value: string | null): string | null {
  return value ? value.toLowerCase() : null;
}

function nonNegative(value: number): number | null {
  return Number.isFinite(value) && value >= 0 ? value : null;
}

/*
 * Identify the HPE OS generation from the array's model and systemVersion:
 * Alletra 9000 / Alletra MP run Alletra OS (9.x / 10.x), Primera runs
 * Primera OS (4.x), and 3PAR StoreServ runs 3PAR OS (3.x).
 */
export function getHpeWsapiOsName(
  model: string | null,
  systemVersion: string | null,
): string {
  const lowerModel: string = (model || "").toLowerCase();
  if (lowerModel.includes("alletra")) {
    return "HPE Alletra OS";
  }
  if (lowerModel.includes("primera")) {
    return "HPE Primera OS";
  }
  const majorMatch: RegExpMatchArray | null = (systemVersion || "").match(
    /^(\d+)\./,
  );
  if (majorMatch) {
    const major: number = Number(majorMatch[1]);
    if (major >= 9) {
      return "HPE Alletra OS";
    }
    if (major >= 4) {
      return "HPE Primera OS";
    }
  }
  return "HPE 3PAR OS";
}

function fold(
  series: StorageArraySeries,
  kind: string,
  externalId: string,
  apply: (row: StorageArrayResourceBufferEntry) => void,
): void {
  const row: StorageArrayResourceBufferEntry = series.newResource(
    kind,
    externalId,
  );
  apply(row);
  series.fold(row);
}

function readArray(series: StorageArraySeries): boolean {
  const array: StorageArraySeries["array"] = series.array;

  switch (series.metricName) {
    case M.arrayInfo: {
      const serial: string | null = series.label(L.serialNumber);
      const arrayName: string | null = series.label(L.arrayName);
      const model: string | null = series.label(L.model);
      const version: string | null = series.label(L.systemVersion);
      array.systemId = array.systemId || serial;
      array.reportedName = array.reportedName || arrayName || serial;
      array.osName = array.osName || getHpeWsapiOsName(model, version);
      array.osVersion = array.osVersion || version;
      return true;
    }
    case M.inventoryListed:
      markScrapedEndpoint(
        array,
        series.label(L.scrapeEndpoint),
        HpeWsapiPlatform,
      );
      return true;
    case M.arrayCapacityBytes:
      array.capacityBytes = nonNegative(series.value);
      return true;
    case M.arrayFreeBytes:
      array.emptyBytes = nonNegative(series.value);
      return true;
    case M.arrayUsedBytes:
      if (
        array.capacityBytes !== null &&
        array.emptyBytes === null &&
        series.value >= 0
      ) {
        array.emptyBytes = Math.max(0, array.capacityBytes - series.value);
      }
      return true;
    case M.arrayUsedPercent:
      array.utilizationPercent = nonNegative(series.value);
      return true;
    case M.arrayDataReductionRatio:
      array.dataReductionRatio = nonNegative(series.value);
      return true;
    case M.alertOpen: {
      array.sawAlerts = true;
      const key: string =
        series.label(L.alertId) ||
        `${series.label(L.component) || ""}|${series.label(L.description) || ""}`;
      array.openAlertKeys.add(key);
      const severity: string | null = lowerOrNull(series.label(L.severity));
      if (severity === "critical") {
        array.criticalAlertKeys.add(key);
      } else if (severity === "warning") {
        array.warningAlertKeys.add(key);
      }
      return true;
    }
    default:
      return false;
  }
}

function readCpg(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpewsapi_cpg_")) {
    return false;
  }
  const cpg: string | null = series.label(L.cpg);
  if (!cpg) {
    return true;
  }

  fold(
    series,
    HpeWsapiKind.Cpg,
    cpg,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = cpg;
      switch (series.metricName) {
        case M.cpgInfo: {
          row.status = lowerOrNull(series.label(L.status));
          row.statusDetail = series.label(L.statusDetail);
          row.groupName = series.label(L.domain);
          const layoutParts: Array<string> = [
            series.label(L.raidType),
            series.label(L.diskType),
          ].filter((part: string | null): part is string => {
            return Boolean(part);
          });
          if (layoutParts.length > 0) {
            row.componentType = layoutParts.join(" · ");
          }
          return;
        }
        case M.cpgTotalBytes: {
          const total: number | null = nonNegative(series.value);
          if (total !== null) {
            row.details["allocatedBytes"] = total;
            if (row.capacityBytes === null) {
              row.capacityBytes = total;
            }
          }
          return;
        }
        case M.cpgGrowthLimitBytes: {
          const limit: number | null = nonNegative(series.value);
          if (limit !== null && limit > 0) {
            row.details["growthLimitBytes"] = limit;
            row.capacityBytes = limit;
          }
          return;
        }
        case M.cpgUsedBytes:
          row.usedBytes = nonNegative(series.value);
          return;
        case M.cpgVolumes:
          row.details["volumes"] = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readVolume(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpewsapi_volume_")) {
    return false;
  }
  const volume: string | null = series.label(L.volume);
  if (!volume) {
    return true;
  }

  fold(
    series,
    StorageArrayResourceKind.Volume,
    volume,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = volume;
      switch (series.metricName) {
        case M.volumeInfo: {
          row.status = lowerOrNull(series.label(L.status));
          row.componentType = series.label(L.provisioningType);
          row.groupName = series.label(L.cpg);
          const wwn: string | null = series.label(L.wwn);
          if (wwn) {
            row.details["wwn"] = wwn;
          }
          return;
        }
        case M.volumeCapacityBytes:
          row.capacityBytes = nonNegative(series.value);
          return;
        case M.volumeUsedBytes:
          row.usedBytes = nonNegative(series.value);
          return;
        case M.volumeDataReductionRatio:
          row.dataReductionRatio = nonNegative(series.value);
          return;
        case M.volumeReadLatency:
          row.readLatencyUsec = nonNegative(series.value);
          return;
        case M.volumeWriteLatency:
          row.writeLatencyUsec = nonNegative(series.value);
          return;
        case M.volumeReadIops:
          row.readIops = nonNegative(series.value);
          return;
        case M.volumeWriteIops:
          row.writeIops = nonNegative(series.value);
          return;
        case M.volumeReadThroughput:
          row.readBytesPerSec = nonNegative(series.value);
          return;
        case M.volumeWriteThroughput:
          row.writeBytesPerSec = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readHost(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpewsapi_host_")) {
    return false;
  }
  const host: string | null = series.label(L.host);
  if (!host) {
    return true;
  }

  fold(
    series,
    StorageArrayResourceKind.Host,
    host,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = host;
      switch (series.metricName) {
        case M.hostInfo: {
          row.status = lowerOrNull(series.label(L.status));
          row.componentType = series.label(L.persona);
          row.groupName = series.label(L.domain);
          const os: string | null = series.label(L.os);
          if (os) {
            row.details["os"] = os;
          }
          return;
        }
        case M.hostActivePaths: {
          const paths: number | null = nonNegative(series.value);
          row.connectionCount = paths === null ? null : Math.round(paths);
          return;
        }
        case M.hostVluns:
          row.details["vluns"] = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readNode(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpewsapi_node_")) {
    return false;
  }
  const node: string | null =
    series.label(L.node) || series.label(L.component);
  if (!node) {
    return true;
  }

  fold(
    series,
    HPE_WSAPI_NODE_KIND,
    node,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = node;
      switch (series.metricName) {
        case M.nodeInfo:
          row.status = lowerOrNull(series.label(L.status));
          row.statusDetail =
            series.label(L.isMaster) === "true" ? "Master" : null;
          row.model = series.label(L.model);
          row.firmwareVersion = series.label(L.systemVersion);
          return;
        case M.nodeCpuPercent:
          row.details["cpuBusyPercent"] = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readDisk(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpewsapi_disk_")) {
    return false;
  }
  const disk: string | null =
    series.label(L.disk) || series.label(L.component);
  if (!disk) {
    return true;
  }

  fold(
    series,
    HPE_WSAPI_DISK_KIND,
    disk,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = disk;
      switch (series.metricName) {
        case M.diskInfo: {
          row.status = lowerOrNull(series.label(L.status));
          row.componentType = series.label(L.diskType);
          row.model = series.label(L.model);
          row.firmwareVersion = series.label(L.firmware);
          row.groupName = series.label(L.position);
          const manufacturer: string | null = series.label(L.manufacturer);
          if (manufacturer) {
            row.details["manufacturer"] = manufacturer;
          }
          return;
        }
        case M.diskCapacityBytes:
          row.capacityBytes = nonNegative(series.value);
          return;
        case M.diskTemperatureCelsius:
          row.temperatureCelsius = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readPort(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpewsapi_port_")) {
    return false;
  }
  const port: string | null =
    series.label(L.port) || series.label(L.component);
  if (!port) {
    return true;
  }

  fold(
    series,
    HPE_WSAPI_PORT_KIND,
    port,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = port;
      switch (series.metricName) {
        case M.portInfo: {
          row.status = lowerOrNull(series.label(L.status));
          row.statusDetail = series.label(L.failoverState);
          row.componentType = series.label(L.protocol);
          row.groupName = series.label(L.portType);
          const mode: string | null = series.label(L.mode);
          if (mode) {
            row.details["mode"] = mode;
          }
          row.details["inUse"] = series.label(L.inUse) === "true";
          return;
        }
        case M.portSpeedBytes:
          row.details["speedBytesPerSec"] = nonNegative(series.value);
          return;
        case M.portReadThroughput:
          row.details["transmittedBytesPerSec"] = nonNegative(series.value);
          return;
        case M.portWriteThroughput:
          row.details["receivedBytesPerSec"] = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readRemoteCopyGroup(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpewsapi_rcg_")) {
    return false;
  }
  const rcg: string | null = series.label(L.rcg);
  if (!rcg) {
    return true;
  }

  fold(
    series,
    HpeWsapiKind.RemoteCopyGroup,
    rcg,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = rcg;
      switch (series.metricName) {
        case M.rcgInfo: {
          row.status = lowerOrNull(series.label(L.status));
          row.statusDetail = series.label(L.mode);
          row.componentType = series.label(L.role);
          row.groupName = series.label(L.target);
          const syncStatus: string | null = series.label(L.syncStatus);
          if (syncStatus) {
            row.details["syncStatus"] = syncStatus;
          }
          return;
        }
        case M.rcgVolumes:
          row.details["volumes"] = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

const HpeWsapiExtractor: StorageArrayExtractor = {
  storageSystem: HpeWsapiPlatform.storageSystem,
  extract: (series: StorageArraySeries): void => {
    if (readArray(series)) {
      return;
    }
    if (readCpg(series)) {
      return;
    }
    if (readVolume(series)) {
      return;
    }
    if (readHost(series)) {
      return;
    }
    if (readNode(series)) {
      return;
    }
    if (readDisk(series)) {
      return;
    }
    if (readPort(series)) {
      return;
    }
    readRemoteCopyGroup(series);
  },
};

export default HpeWsapiExtractor;
