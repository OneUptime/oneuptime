import IoTDeviceModel from "Common/Models/DatabaseModels/IoTDevice";
import { formatReaderFigure } from "Common/Types/DateLanguage";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  getGlobalTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { formatCompactDuration } from "../../../Utils/Milliseconds";

/*
 * Shared helpers for the IoT fleet list/detail pages. The pages read the
 * IoTDevice Postgres inventory table (populated by the OTel metrics
 * ingest path from the device/gateway OTLP push stream) instead of
 * groupBy-ing over ClickHouse metric data — same architecture as the
 * Proxmox pages (Pages/Proxmox/Utils/ProxmoxResourceUtils.ts).
 */

/*
 * Latest metric values older than this are treated as "no data" by the
 * list views so cells don't lie about a device that's fallen off the
 * metric stream. Matches the cleanup worker's stale-device cutoff.
 */
export const METRIC_STALE_MS: number = 15 * 60 * 1000;

export type IoTDeviceKind = "Device" | "Sensor" | "Gateway";

/*
 * A size and a share in the reader's digits, decimal sign and percent sign
 * ("1,5 GiB", "۸۵٫۴٪"; #22160) with the decimals toFixed wrote, so English
 * reads exactly as it always has.
 */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes)) {
    return EMPTY_VALUE_MARK;
  }
  if (bytes < 1024) {
    return `${formatReaderFigure(Math.round(bytes), { decimals: 0 })}\u00A0B`;
  }
  const units: Array<string> = ["KiB", "MiB", "GiB", "TiB", "PiB"];
  let value: number = bytes / 1024;
  let idx: number = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx++;
  }
  return `${formatReaderFigure(value, {
    decimals: value >= 100 ? 0 : 1,
  })}\u00A0${units[idx]}`;
}

export function formatPercent(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return formatReaderFigure(value, { decimals: 1, isPercent: true });
}

// A radio's strength, a whole number: "-72 dBm".
export function formatSignalStrength(dbm: number | null | undefined): string {
  if (dbm === null || dbm === undefined || !Number.isFinite(dbm)) {
    return EMPTY_VALUE_MARK;
  }
  return `${formatReaderFigure(dbm, { decimals: 0 })}\u00A0dBm`;
}

export function formatTemperature(celsius: number | null | undefined): string {
  if (celsius === null || celsius === undefined || !Number.isFinite(celsius)) {
    return EMPTY_VALUE_MARK;
  }
  return `${formatReaderFigure(celsius, { decimals: 1 })}\u00A0°C`;
}

/*
 * How long a device has been up: "3d 4h", "4h 12m", "12m" in English, the
 * reader's short units and digits in their language ("3 T. 4 Std.", "۳ روز
 * ۴ ساعت"; #8455).
 */
export function formatUptime(
  seconds: number | null | undefined,
  translator: Translator = getGlobalTranslator(),
): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds)) {
    return "";
  }
  if (seconds <= 0) {
    return "";
  }
  const days: number = Math.floor(seconds / 86400);
  const hours: number = Math.floor((seconds % 86400) / 3600);
  const minutes: number = Math.floor((seconds % 3600) / 60);
  if (days > 0) {
    return formatCompactDuration(translator, { days, hours });
  }
  if (hours > 0) {
    return formatCompactDuration(translator, { hours, minutes });
  }
  return formatCompactDuration(translator, { minutes });
}

export function formatBytesForChart(value: number): string {
  return formatBytes(value);
}

/*
 * The detail-route param is the device `externalId` verbatim (the
 * `device.id` datapoint label). It can contain characters that are
 * unsafe in a URL path segment, so it must travel through the URL
 * percent-encoded as a single path segment. Always pair these two
 * helpers — RouteUtil.populateRouteParams inserts the value raw.
 */
export function routeParamFromExternalId(externalId: string): string {
  return encodeURIComponent(externalId);
}

export function externalIdFromRouteParam(param: string): string {
  try {
    return decodeURIComponent(param);
  } catch {
    return param;
  }
}

/*
 * Display name for a device: prefer the human name from the
 * iot_device_info series; fall back to the externalId verbatim
 * (the `device.id` label).
 */
export function displayNameForDevice(row: IoTDeviceModel): string {
  if (row.name) {
    return row.name;
  }
  return row.externalId || "";
}

/*
 * A device's state is IoTFleetConnection's getIoTDeviceStatus: Online or
 * Offline while its fleet reports, the fleet disconnected while it does not
 * (#10014).
 */

const INVENTORY_SELECT: Record<string, boolean> = {
  kind: true,
  externalId: true,
  name: true,
  deviceType: true,
  firmwareVersion: true,
  isUp: true,
  uptimeSeconds: true,
  latestCpuPercent: true,
  latestMemoryBytes: true,
  maxMemoryBytes: true,
  latestMemoryPercent: true,
  latestBatteryPercent: true,
  latestSignalStrengthDbm: true,
  latestTemperatureCelsius: true,
  metricsUpdatedAt: true,
  lastSeenAt: true,
};

/**
 * Fetch all IoTDevice inventory rows for a fleet, optionally filtered to
 * one kind. This is the authoritative "what exists in the fleet right
 * now" source — the same rows the sidebar badge counts and the overview
 * cards are computed from, so the pages can never drift from the badges.
 */
export async function fetchIoTInventoryRows(options: {
  iotFleetId: ObjectID;
  kind?: IoTDeviceKind | undefined;
}): Promise<Array<IoTDeviceModel>> {
  const query: Record<string, unknown> = {
    iotFleetId: options.iotFleetId,
  };
  if (options.kind) {
    query["kind"] = options.kind;
  }

  const result: ListResult<IoTDeviceModel> =
    await ModelAPI.getList<IoTDeviceModel>({
      modelType: IoTDeviceModel,
      query: query,
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      select: INVENTORY_SELECT,
      sort: {
        externalId: SortOrder.Ascending,
      },
    });

  return result.data;
}

/**
 * Fetch a single inventory row by its externalId (the detail-route
 * param). Returns null when the device has been pruned or never
 * reported.
 */
export async function fetchIoTInventoryRow(options: {
  iotFleetId: ObjectID;
  externalId: string;
}): Promise<IoTDeviceModel | null> {
  const result: ListResult<IoTDeviceModel> =
    await ModelAPI.getList<IoTDeviceModel>({
      modelType: IoTDeviceModel,
      query: {
        iotFleetId: options.iotFleetId,
        externalId: options.externalId,
      },
      skip: 0,
      limit: 1,
      select: INVENTORY_SELECT,
      sort: {
        externalId: SortOrder.Ascending,
      },
    });

  return result.data[0] || null;
}

export default {
  METRIC_STALE_MS,
  formatBytes,
  formatPercent,
  formatSignalStrength,
  formatTemperature,
  formatUptime,
  formatBytesForChart,
  routeParamFromExternalId,
  externalIdFromRouteParam,
  displayNameForDevice,
  fetchIoTInventoryRows,
  fetchIoTInventoryRow,
};
