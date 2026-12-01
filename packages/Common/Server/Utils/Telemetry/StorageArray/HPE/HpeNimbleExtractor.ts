import StorageArrayResourceKind from "../../../../../Types/StorageArray/StorageArrayResourceKind";
import HpeNimblePlatform from "../../../../../Types/StorageArray/Platforms/HPE/Nimble/HpeNimblePlatform";
import {
  HPE_NIMBLE_CONTROLLER_KIND,
  HPE_NIMBLE_DISK_KIND,
  HPE_NIMBLE_LABELS,
  HPE_NIMBLE_METRICS,
  HPE_NIMBLE_PORT_KIND,
  HPE_NIMBLE_SHELF_KIND,
  HpeNimbleKind,
} from "../../../../../Types/StorageArray/Platforms/HPE/Nimble/HpeNimbleSeries";
import {
  StorageArrayExtractor,
  StorageArrayResourceBufferEntry,
  StorageArraySeries,
  markScrapedEndpoint,
} from "../StorageArrayExtractor";

/*
 * HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE (NIMBLE OS REST API v1):
 * one hpenimble_* datapoint into the array's inventory and snapshot (#11856).
 *
 * A probe reads the group over HTTPS port 5392 (`/v1`) every 5 to 10 minutes
 * and emits one OTLP resource batch (packages/Probe/Utils/StorageArray/HPE/
 * Nimble): group/array identity, capacity, data reduction and open alarms,
 * plus pools, volumes (with 5-minute performance averages), initiator groups,
 * controllers, physical disks, drive shelves, network/FC ports and replication
 * partners. Each kind listed in full carries an hpenimble_inventory_listed
 * series so counts drop to 0 cleanly when the last object is removed.
 */

const L: typeof HPE_NIMBLE_LABELS = HPE_NIMBLE_LABELS;
const M: typeof HPE_NIMBLE_METRICS = HPE_NIMBLE_METRICS;

function lowerOrNull(value: string | null): string | null {
  return value ? value.toLowerCase() : null;
}

function nonNegative(value: number): number | null {
  return Number.isFinite(value) && value >= 0 ? value : null;
}

/*
 * Identify the OS branding from model and version: Alletra 6000 / 5000 models
 * run HPE Alletra OS (6.x Nimble OS lineage), while Nimble AF/HF/CS arrays run
 * HPE Nimble OS.
 */
export function getHpeNimbleOsName(
  model: string | null,
  osVersion: string | null,
): string {
  const lowerModel: string = (model || "").toLowerCase();
  if (lowerModel.includes("alletra 6") || lowerModel.includes("alletra 5")) {
    return "HPE Alletra OS";
  }
  if (lowerModel.includes("alletra")) {
    return "HPE Alletra OS";
  }
  void osVersion;
  return "HPE Nimble OS";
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
      const groupId: string | null = series.label(L.groupId);
      const arrayName: string | null = series.label(L.arrayName);
      const model: string | null = series.label(L.model);
      const version: string | null = series.label(L.osVersion);
      array.systemId = array.systemId || serial || groupId;
      array.reportedName = array.reportedName || arrayName || serial || groupId;
      array.osName = array.osName || getHpeNimbleOsName(model, version);
      array.osVersion = array.osVersion || version;
      return true;
    }
    case M.inventoryListed:
      markScrapedEndpoint(
        array,
        series.label(L.scrapeEndpoint),
        HpeNimblePlatform,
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
    case M.alarmOpen: {
      array.sawAlerts = true;
      const key: string =
        series.label(L.alarmId) ||
        `${series.label(L.objectName) || ""}|${series.label(L.description) || ""}`;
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

function readPool(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpenimble_pool_")) {
    return false;
  }
  const pool: string | null = series.label(L.pool);
  if (!pool) {
    return true;
  }

  fold(
    series,
    HpeNimbleKind.Pool,
    pool,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = pool;
      switch (series.metricName) {
        case M.poolInfo: {
          row.status = lowerOrNull(series.label(L.status)) || "online";
          const parts: Array<string> = [];
          const allFlash: string | null = series.label(L.allFlash);
          if (allFlash === "true") {
            parts.push("All-Flash");
          } else if (allFlash === "false") {
            parts.push("Hybrid");
          }
          if (series.label(L.dedupeEnabled) === "true") {
            parts.push("Dedup");
          }
          if (parts.length > 0) {
            row.componentType = parts.join(" · ");
          }
          return;
        }
        case M.poolTotalBytes:
          row.capacityBytes = nonNegative(series.value);
          return;
        case M.poolUsedBytes:
          row.usedBytes = nonNegative(series.value);
          return;
        case M.poolVolumes:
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
  if (!series.metricName.startsWith("hpenimble_volume_")) {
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
          row.groupName = series.label(L.pool);
          const serial: string | null = series.label(L.serialNumber);
          if (serial) {
            row.details["serialNumber"] = serial;
          }
          const perfPolicy: string | null = series.label(L.perfPolicy);
          if (perfPolicy) {
            row.details["perfPolicy"] = perfPolicy;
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
  if (!series.metricName.startsWith("hpenimble_host_")) {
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
        case M.hostInfo:
          row.status = lowerOrNull(series.label(L.status));
          row.componentType = series.label(L.protocol);
          return;
        case M.hostInitiators: {
          const initiators: number | null = nonNegative(series.value);
          row.connectionCount =
            initiators === null ? null : Math.round(initiators);
          return;
        }
        case M.hostVolumes:
          row.details["volumes"] = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readController(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpenimble_controller_")) {
    return false;
  }
  const controller: string | null = series.label(L.component);
  if (!controller) {
    return true;
  }

  fold(
    series,
    HPE_NIMBLE_CONTROLLER_KIND,
    controller,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = controller;
      switch (series.metricName) {
        case M.controllerInfo:
          row.status = lowerOrNull(series.label(L.status));
          row.statusDetail = series.label(L.statusDetail);
          row.groupName = series.label(L.arrayName);
          row.model = series.label(L.model);
          row.firmwareVersion = series.label(L.osVersion);
          return;
        case M.controllerTemperatureCelsius:
          row.temperatureCelsius = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readDisk(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpenimble_disk_")) {
    return false;
  }
  const disk: string | null = series.label(L.component);
  if (!disk) {
    return true;
  }

  fold(
    series,
    HPE_NIMBLE_DISK_KIND,
    disk,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = disk;
      switch (series.metricName) {
        case M.diskInfo:
          row.status = lowerOrNull(series.label(L.status));
          row.statusDetail = series.label(L.statusDetail);
          row.componentType = series.label(L.diskType);
          row.model = series.label(L.model);
          row.firmwareVersion = series.label(L.firmware);
          row.groupName =
            series.label(L.position) || series.label(L.arrayName);
          return;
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

function readShelf(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpenimble_shelf_")) {
    return false;
  }
  const shelf: string | null = series.label(L.component);
  if (!shelf) {
    return true;
  }

  fold(
    series,
    HPE_NIMBLE_SHELF_KIND,
    shelf,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = shelf;
      switch (series.metricName) {
        case M.shelfInfo:
          row.status = lowerOrNull(series.label(L.status));
          row.statusDetail = series.label(L.statusDetail);
          row.componentType = "Shelf";
          row.model = series.label(L.model);
          row.groupName =
            series.label(L.arrayName) || series.label(L.position);
          return;
        case M.shelfTemperatureCelsius:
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
  if (!series.metricName.startsWith("hpenimble_port_")) {
    return false;
  }
  const port: string | null = series.label(L.component);
  if (!port) {
    return true;
  }

  fold(
    series,
    HPE_NIMBLE_PORT_KIND,
    port,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = port;
      switch (series.metricName) {
        case M.portInfo:
          row.status = lowerOrNull(series.label(L.status));
          row.componentType = series.label(L.protocol);
          row.groupName =
            series.label(L.portType) || series.label(L.arrayName);
          row.details["inUse"] = series.label(L.inUse) === "true";
          return;
        case M.portSpeedBytes:
          row.details["speedBytesPerSec"] = nonNegative(series.value);
          return;
        default:
          return;
      }
    },
  );
  return true;
}

function readReplicationPartner(series: StorageArraySeries): boolean {
  if (!series.metricName.startsWith("hpenimble_partner_")) {
    return false;
  }
  const partner: string | null = series.label(L.partner);
  if (!partner) {
    return true;
  }

  fold(
    series,
    HpeNimbleKind.ReplicationPartner,
    partner,
    (row: StorageArrayResourceBufferEntry) => {
      row.name = partner;
      if (series.metricName === M.partnerInfo) {
        row.status = lowerOrNull(series.label(L.status));
        row.statusDetail = series.label(L.statusDetail);
        row.componentType = series.label(L.partnerType);
        row.groupName = series.label(L.target);
        row.details["paused"] =
          series.label(L.paused) === "true" ? "Yes" : "No";
      }
    },
  );
  return true;
}

const HpeNimbleExtractor: StorageArrayExtractor = {
  storageSystem: HpeNimblePlatform.storageSystem,
  extract: (series: StorageArraySeries): void => {
    if (readArray(series)) {
      return;
    }
    if (readPool(series)) {
      return;
    }
    if (readVolume(series)) {
      return;
    }
    if (readHost(series)) {
      return;
    }
    if (readController(series)) {
      return;
    }
    if (readDisk(series)) {
      return;
    }
    if (readShelf(series)) {
      return;
    }
    if (readPort(series)) {
      return;
    }
    readReplicationPartner(series);
  },
};

export default HpeNimbleExtractor;
