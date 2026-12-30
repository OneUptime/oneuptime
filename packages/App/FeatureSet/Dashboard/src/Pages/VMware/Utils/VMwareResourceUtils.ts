import VMwareResourceModel from "Common/Models/DatabaseModels/VMwareResource";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import { formatReaderFigure } from "Common/Types/DateLanguage";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import GreaterThan from "Common/Types/BaseDatabase/GreaterThan";
import {
  KIBIBYTE,
  MEBIBYTE,
  VMwareHealthRules,
} from "Common/Types/VMware/VMwareHealthRules";
import {
  VMWARE_HEALTH_RULE_SCOPE_RULES,
  VMwareHealthRuleBook,
  isVMwareHealthRuleBook,
  readVMwareHealthRuleOverrideValue,
} from "Common/Types/VMware/VMwareHealthRuleOverrides";
import Includes from "Common/Types/BaseDatabase/Includes";
import OneUptimeDate from "Common/Types/Date";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject } from "Common/Types/JSON";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { VMwareResourceKind } from "Common/Types/Monitor/MonitorStepVMwareMonitor";
import {
  LONGEST_SILENT_AFTER_MS,
  getReadingsCountedTo,
} from "Common/Types/Probe/ProbeReadings";
import { InfrastructureResource } from "../../../Components/Infrastructure/ResourceTable";
import { VMWARE_METRIC_STALE_MS } from "./VMwareHostData";

/*
 * Shared helpers for the VMware list/detail pages. The pages read the
 * VMwareResource Postgres inventory table (populated by the OTel metrics
 * ingest path from the collector's `vcenter` receiver stream) instead of
 * groupBy-ing over ClickHouse metric data — same architecture as the
 * Proxmox pages (Pages/Proxmox/Utils/ProxmoxResourceUtils.ts) and the
 * Kubernetes pages.
 */

/*
 * Latest metric values older than this are treated as "no data" by the
 * list views so bars don't lie about an object that's fallen off the
 * metric stream. Matches the cleanup worker's stale-resource cutoff
 * (VMWARE_INVENTORY_STALE_MINUTES default). Kept in VMwareHostData (free
 * of React) so a host's page calls a host Not reporting at the same age.
 */
export const METRIC_STALE_MS: number = VMWARE_METRIC_STALE_MS;

export { VMwareResourceKind };

/** Human-readable singular label per inventory kind. */
export function kindLabel(kind: string | undefined | null): string {
  switch (kind) {
    case VMwareResourceKind.Datacenter:
      return "Datacenter";
    case VMwareResourceKind.Cluster:
      return "Cluster";
    case VMwareResourceKind.Host:
      return "ESXi Host";
    case VMwareResourceKind.VirtualMachine:
      return "Virtual Machine";
    case VMwareResourceKind.Datastore:
      return "Datastore";
    case VMwareResourceKind.ResourcePool:
      return "Resource Pool";
    default:
      return kind || "Resource";
  }
}

/** Human-readable plural label per inventory kind. */
export function kindPluralLabel(kind: string | undefined | null): string {
  switch (kind) {
    case VMwareResourceKind.Datacenter:
      return "Datacenters";
    case VMwareResourceKind.Cluster:
      return "Clusters";
    case VMwareResourceKind.Host:
      return "ESXi Hosts";
    case VMwareResourceKind.VirtualMachine:
      return "Virtual Machines";
    case VMwareResourceKind.Datastore:
      return "Datastores";
    case VMwareResourceKind.ResourcePool:
      return "Resource Pools";
    default:
      return kind || "Resources";
  }
}

/*
 * A size in binary units ("36.2 GiB") and a share ("85.4%"), with the
 * decimals toFixed wrote: in the reader's digits, decimal sign and percent
 * sign where a page draws them ("36,2 GiB", "۸۵٫۴٪"; #9646), and in English
 * for a chart's value axis, which the metric chart writes in the reader's
 * digits itself (writeFigureInLanguage).
 */
function writeBytes(
  bytes: number | null | undefined,
  language: string | undefined,
): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes)) {
    return EMPTY_VALUE_MARK;
  }
  if (bytes < 1024) {
    return `${formatReaderFigure(Math.round(bytes), {
      decimals: 0,
      language: language,
    })}\u00A0B`;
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
    language: language,
  })}\u00A0${units[idx]}`;
}

export function formatBytes(bytes: number | null | undefined): string {
  return writeBytes(bytes, undefined);
}

export function formatPercent(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return formatReaderFigure(value, { decimals: 1, isPercent: true });
}

/*
 * CPU usage / capacity / limits come off the vcenter receiver in MHz.
 * Render GHz once the value is large enough to read comfortably.
 */
function writeMhz(
  value: number | null | undefined,
  language: string | undefined,
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  if (Math.abs(value) >= 1000) {
    return `${formatReaderFigure(value / 1000, {
      decimals: value >= 100000 ? 0 : 2,
      language: language,
    })}\u00A0GHz`;
  }
  return `${formatReaderFigure(Math.round(value), {
    decimals: 0,
    language: language,
  })}\u00A0MHz`;
}

export function formatMhz(value: number | null | undefined): string {
  return writeMhz(value, undefined);
}

// English, for a chart's axis: the chart writes them in the reader's digits.
export function formatBytesForChart(value: number): string {
  return writeBytes(value, "en");
}

export function formatMhzForChart(value: number): string {
  return writeMhz(value, "en");
}

/*
 * The detail-route param is the inventory `externalId` verbatim
 * (`host/<dc>/<host>`, `vm/<instance-uuid>`, `datastore/<dc>/<name>`,
 * `cluster/<dc>/<cluster>`). It contains slashes, and vSphere object
 * names may contain spaces, so it must travel through the URL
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
 * Display name for a resource: prefer the vSphere object name; fall back
 * to the last path segment of the externalId (`esx01.example.com`,
 * `datastore1`, the instance UUID for a VM).
 */
export function displayNameForResource(row: VMwareResourceModel): string {
  if (row.name) {
    return row.name;
  }
  const externalId: string = row.externalId || "";
  const slashIndex: number = externalId.lastIndexOf("/");
  if (slashIndex >= 0) {
    return externalId.substring(slashIndex + 1);
  }
  return externalId;
}

/*
 * Power-state label for a VM row. The vcenter receiver emits
 * `vcenter.vm.cpu.*` only for powered-on VMs, so ingest infers
 * `isPoweredOn` per scrape; it does not distinguish "off" from
 * "suspended", hence the single "Powered off" label. Templates never
 * run, so they render as "Template" rather than a power state.
 */
export function powerStateLabelForVM(row: VMwareResourceModel): string {
  if (row.isTemplate) {
    return "Template";
  }
  if (row.isPoweredOn === true) {
    return "Powered on";
  }
  if (row.isPoweredOn === false) {
    return "Powered off";
  }
  return "";
}

/*
 * Kind-specific display status for the shared ResourceTable status
 * pill. Only VMs have a state the row says by itself — "Running" hits
 * ResourceTable.getStatusBadgeClass's green branch, "Powered off"
 * deliberately renders as the neutral gray pill (a planned shutdown is
 * not an error), "Template" is gray too. A host's, a cluster's and a
 * datastore's status is judged beside the rows around it
 * (VMwareResourceColumns).
 */
export function displayStatusForResource(row: VMwareResourceModel): string {
  if (row.kind !== VMwareResourceKind.VirtualMachine) {
    return "";
  }
  if (row.isTemplate) {
    return "Template";
  }
  if (row.isPoweredOn === true) {
    return "Running";
  }
  if (row.isPoweredOn === false) {
    return "Powered off";
  }
  return "";
}

const INVENTORY_SELECT: Record<string, boolean | Record<string, boolean>> = {
  // Which vCenter's rules judge the part, and its last readings (#11469).
  vmwareVCenterId: true,
  healthReadings: true,
  kind: true,
  externalId: true,
  name: true,
  datacenterName: true,
  clusterName: true,
  hostName: true,
  resourcePoolName: true,
  resourcePoolPath: true,
  virtualAppName: true,
  vmInstanceUuid: true,
  isTemplate: true,
  isPoweredOn: true,
  latestCpuPercent: true,
  latestCpuMhz: true,
  cpuCapacityMhz: true,
  cpuEffectiveMhz: true,
  latestMemoryBytes: true,
  maxMemoryBytes: true,
  memoryEffectiveBytes: true,
  latestMemoryPercent: true,
  latestDiskBytes: true,
  maxDiskBytes: true,
  latestDiskPercent: true,
  cpuReadinessPercent: true,
  memoryBalloonedBytes: true,
  memorySwappedBytes: true,
  memorySwapOutBytesPerSecond: true,
  memorySwapInBytesPerSecond: true,
  memorySwapRateSource: true,
  hostCount: true,
  effectiveHostCount: true,
  poweredOnHostCount: true,
  vmCount: true,
  poweredOnVmCount: true,
  vmTemplateCount: true,
  datastoreCount: true,
  clusterCount: true,
  notRespondingHostCount: true,
  standbyHostCount: true,
  criticalHostCount: true,
  warningHostCount: true,
  criticalVmCount: true,
  criticalClusterCount: true,
  // What vCenter itself reports on the part (#21623).
  criticalProblemCount: true,
  warningProblemCount: true,
  problems: true,
  metricsUpdatedAt: true,
  lastSeenAt: true,
  // What the age of its readings is counted to (getReadingsCountedTo).
  vmwareVCenter: {
    collectionMethod: true,
    otelCollectorStatus: true,
    lastSeenAt: true,
  },
};

/**
 * Fetch all VMwareResource inventory rows for a vCenter, optionally
 * filtered to one kind. This is the authoritative "what exists in this
 * vCenter right now" source — the same rows the sidebar badge counts
 * and the overview cards are computed from, so the pages can never
 * drift from the badges.
 */
export async function fetchVMwareInventoryRows(options: {
  vmwareVCenterId: ObjectID;
  kind?: VMwareResourceKind | undefined;
  // Several kinds at once (the Overview reads every kind but the VMs).
  kinds?: Array<VMwareResourceKind> | undefined;
  /*
   * Only the rows that sit on one ESXi host: the virtual machines it runs
   * (and, on a standalone host, its resource pools). An exact match on the
   * hostName column, the host's vcenter.host.name - and on the datacenter
   * when one is given, since two datacenters may each hold a host of the
   * same name.
   */
  hostName?: string | undefined;
  datacenterName?: string | undefined;
  // Only the rows in one cluster (its hosts, its VMs).
  clusterName?: string | undefined;
}): Promise<Array<VMwareResourceModel>> {
  const query: Record<string, unknown> = {
    vmwareVCenterId: options.vmwareVCenterId,
  };
  if (options.kind) {
    query["kind"] = options.kind;
  } else if (options.kinds && options.kinds.length > 0) {
    query["kind"] =
      options.kinds.length === 1
        ? options.kinds[0]
        : new Includes(options.kinds);
  }
  if (options.clusterName) {
    query["clusterName"] = options.clusterName;
  }
  if (options.hostName) {
    query["hostName"] = options.hostName;
  }
  if ((options.hostName || options.clusterName) && options.datacenterName) {
    query["datacenterName"] = options.datacenterName;
  }

  const result: ListResult<VMwareResourceModel> =
    await ModelAPI.getList<VMwareResourceModel>({
      modelType: VMwareResourceModel,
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

/*
 * How many virtual machines of each kind of trouble a page reads at most:
 * enough to list every one that needs attention in any real vCenter, and a
 * cap on what one read returns.
 */
export const VMWARE_ATTENTION_READ_LIMIT: number = 500;

// The project's rule book, or rules already resolved (VMwareHealth's input).
type VMwareHealthRulesInput = VMwareHealthRules | VMwareHealthRuleBook;

/*
 * The rules a read of a vCenter's VMs must catch every VM of: the
 * project's, with each threshold as low as any override in the vCenter has
 * it (#11469) - a VM with stricter rules of its own, its host's or its
 * cluster's is read too, and each VM's own rules then judge what came back.
 * A rule is off only where it is off everywhere.
 */
export function getVMwareStrictestVirtualMachineRules(
  rules: VMwareHealthRulesInput,
  vmwareVCenterId?: ObjectID | string | null | undefined,
): VMwareHealthRules {
  if (!isVMwareHealthRuleBook(rules)) {
    return rules;
  }
  const strictest: VMwareHealthRules = { ...rules.project };
  const vcenterId: string = vmwareVCenterId ? vmwareVCenterId.toString() : "";
  for (const override of rules.overrides) {
    if (vcenterId && override.vmwareVCenterId !== vcenterId) {
      continue;
    }
    for (const key of VMWARE_HEALTH_RULE_SCOPE_RULES[override.scope]) {
      const read: { isSet: boolean; value: number | null } =
        readVMwareHealthRuleOverrideValue(key, override.rules?.[key]);
      if (!read.isSet || read.value === null) {
        continue;
      }
      const current: number | null = strictest[key];
      strictest[key] =
        current === null ? read.value : Math.min(current, read.value);
    }
  }
  return strictest;
}

/*
 * What to read for each of VMwareHealth's rules for a VM that is on: its
 * swapped memory (any, which covers swapping out and what is left from
 * earlier), swapping out now (vSphere's rate can move with nothing left
 * swapped), reading swapped memory back (a VM that has read all of it back
 * holds none), ballooning and CPU ready past their thresholds - each at
 * the strictest threshold any of the VMs read is judged by. A rule turned
 * off reads nothing.
 */
export function getVMwareAttentionConditions(
  input: VMwareHealthRulesInput,
  vmwareVCenterId?: ObjectID | string | null | undefined,
): Array<Record<string, unknown>> {
  const rules: VMwareHealthRules = getVMwareStrictestVirtualMachineRules(
    input,
    vmwareVCenterId,
  );
  const conditions: Array<Record<string, unknown>> = [];
  if (
    rules.vmSwapOutCriticalKibPerSecond !== null ||
    rules.vmSwappedWarningMebibytes !== null
  ) {
    conditions.push({ memorySwappedBytes: new GreaterThan<number>(0) });
  }
  if (rules.vmSwapOutCriticalKibPerSecond !== null) {
    conditions.push({
      memorySwapOutBytesPerSecond: new GreaterThan<number>(
        rules.vmSwapOutCriticalKibPerSecond * KIBIBYTE,
      ),
    });
  }
  if (rules.vmSwapInWarningKibPerSecond !== null) {
    conditions.push({
      memorySwapInBytesPerSecond: new GreaterThan<number>(
        rules.vmSwapInWarningKibPerSecond * KIBIBYTE,
      ),
    });
  }
  if (rules.vmBalloonedWarningMebibytes !== null) {
    conditions.push({
      memoryBalloonedBytes: new GreaterThan<number>(
        rules.vmBalloonedWarningMebibytes * MEBIBYTE,
      ),
    });
  }
  if (rules.vmCpuReadyWarningPercent !== null) {
    conditions.push({
      cpuReadinessPercent: new GreaterThan<number>(
        rules.vmCpuReadyWarningPercent,
      ),
    });
  }
  return conditions;
}

/*
 * The virtual machines that may need attention (VMwareHealth's rules for a
 * VM): powered on, with a reading that may still be judged, and swapped,
 * reading swapped memory back, ballooned or waiting for a CPU - or with a
 * critical problem vCenter itself reports, on or off (#21623). One read per
 * condition, each by the vCenter's own rows, so a vCenter of thousands of
 * VMs is never read whole for the few that need a look; the rules then
 * judge what came back.
 */
export async function fetchVMwareVirtualMachinesThatMayNeedAttention(options: {
  vmwareVCenterId: ObjectID;
  now: Date;
  // Only the VMs on one host, or in one cluster (with their datacenter).
  hostName?: string | undefined;
  clusterName?: string | undefined;
  datacenterName?: string | undefined;
  // The project's rule book, or rules already resolved.
  rules: VMwareHealthRulesInput;
}): Promise<Array<VMwareResourceModel>> {
  const base: Record<string, unknown> = {
    vmwareVCenterId: options.vmwareVCenterId,
    kind: VMwareResourceKind.VirtualMachine,
    metricsUpdatedAt: new GreaterThan<Date>(
      new Date(options.now.getTime() - LONGEST_SILENT_AFTER_MS),
    ),
  };
  if (options.hostName) {
    base["hostName"] = options.hostName;
  }
  if (options.clusterName) {
    base["clusterName"] = options.clusterName;
  }
  if ((options.hostName || options.clusterName) && options.datacenterName) {
    base["datacenterName"] = options.datacenterName;
  }

  const conditions: Array<Record<string, unknown>> = [
    ...getVMwareAttentionConditions(
      options.rules,
      options.vmwareVCenterId,
    ).map((condition: Record<string, unknown>): Record<string, unknown> => {
      return { isPoweredOn: true, ...condition };
    }),
    { criticalProblemCount: new GreaterThan<number>(0) },
  ];

  const results: Array<ListResult<VMwareResourceModel>> = await Promise.all(
    conditions.map(
      (
        condition: Record<string, unknown>,
      ): Promise<ListResult<VMwareResourceModel>> => {
        return ModelAPI.getList<VMwareResourceModel>({
          modelType: VMwareResourceModel,
          query: { ...base, ...condition },
          skip: 0,
          limit: VMWARE_ATTENTION_READ_LIMIT,
          select: INVENTORY_SELECT,
          sort: {
            externalId: SortOrder.Ascending,
          },
        });
      },
    ),
  );

  // A VM that is swapped and ballooned comes back from both reads once.
  const byExternalId: Map<string, VMwareResourceModel> = new Map();
  for (const result of results) {
    for (const row of result.data) {
      byExternalId.set(row.externalId || row.id?.toString() || "", row);
    }
  }
  return Array.from(byExternalId.values());
}

/*
 * The powered-on virtual machines that wait longest for a CPU, most first:
 * the Overview's top consumers by CPU ready, read sorted from the vCenter's
 * rows rather than from all of them.
 */
export async function fetchVMwareVirtualMachinesByCpuReady(options: {
  vmwareVCenterId: ObjectID;
  now: Date;
  limit: number;
}): Promise<Array<VMwareResourceModel>> {
  const result: ListResult<VMwareResourceModel> =
    await ModelAPI.getList<VMwareResourceModel>({
      modelType: VMwareResourceModel,
      query: {
        vmwareVCenterId: options.vmwareVCenterId,
        kind: VMwareResourceKind.VirtualMachine,
        isPoweredOn: true,
        metricsUpdatedAt: new GreaterThan<Date>(
          new Date(options.now.getTime() - LONGEST_SILENT_AFTER_MS),
        ),
        cpuReadinessPercent: new GreaterThan<number>(0),
      },
      skip: 0,
      limit: options.limit,
      select: INVENTORY_SELECT,
      sort: {
        cpuReadinessPercent: SortOrder.Descending,
      },
    });

  return result.data;
}

/*
 * How many of each kind of object a vCenter holds, counted in Postgres in
 * one read (POST /vmware-resource/inventory-summary/:vcenterId): the side
 * menu's badges and the Overview's count chips read the same numbers.
 */
export interface VMwareInventorySummary {
  datacenterCount: number;
  clusterCount: number;
  hostCount: number;
  // Templates left out.
  virtualMachineCount: number;
  poweredOnVirtualMachineCount: number;
  virtualMachineTemplateCount: number;
  datastoreCount: number;
  resourcePoolCount: number;
}

export async function fetchVMwareInventorySummary(
  vmwareVCenterId: ObjectID,
): Promise<VMwareInventorySummary | null> {
  const summaryUrl: URL = URL.fromString(APP_API_URL.toString())
    .addRoute("/vmware-resource/inventory-summary/")
    .addRoute(vmwareVCenterId.toString());

  const response: HTTPResponse<JSONObject> | HTTPErrorResponse = await API.post(
    {
      url: summaryUrl,
      data: {},
      headers: {
        ...ModelAPI.getCommonHeaders(),
      },
    },
  );

  if (response instanceof HTTPErrorResponse) {
    return null;
  }

  const summary: JSONObject = response.data;
  const readNumber: (key: string) => number = (key: string): number => {
    const value: unknown = summary[key];
    return typeof value === "number" && Number.isFinite(value) ? value : 0;
  };

  return {
    datacenterCount: readNumber("datacenterCount"),
    clusterCount: readNumber("clusterCount"),
    hostCount: readNumber("hostCount"),
    virtualMachineCount: readNumber("virtualMachineCount"),
    poweredOnVirtualMachineCount: readNumber("poweredOnVirtualMachineCount"),
    virtualMachineTemplateCount: readNumber("virtualMachineTemplateCount"),
    datastoreCount: readNumber("datastoreCount"),
    resourcePoolCount: readNumber("resourcePoolCount"),
  };
}

/*
 * Whether the row's latest metric snapshot is fresh enough to show as a
 * live value (see METRIC_STALE_MS).
 */
export function hasFreshMetrics(
  row: VMwareResourceModel,
  now: Date = OneUptimeDate.getCurrentDate(),
): boolean {
  if (!row.metricsUpdatedAt) {
    return false;
  }
  const ageMs: number =
    getReadingsCountedTo(row.vmwareVCenter, now).getTime() -
    new Date(row.metricsUpdatedAt as Date).getTime();
  return Number.isFinite(ageMs) && ageMs <= METRIC_STALE_MS;
}

function toNumberOrNull(value: number | null | undefined): number | null {
  if (value === null || value === undefined) {
    return null;
  }
  const n: number = Number(value);
  return Number.isFinite(n) ? n : null;
}

/**
 * Map an inventory row to the product-neutral view-model consumed by
 * Components/Infrastructure/ResourceTable. Latest CPU/memory values
 * older than METRIC_STALE_MS render as N/A rather than stale numbers
 * (K8s fetchInventoryResources contract).
 *
 * `namespace` carries the generic group dimension: the parent ESXi host
 * for VMs, the datacenter for hosts / datastores / clusters, and the
 * owning cluster (or host, for standalone-host pools) for resource
 * pools. Pass showGroupColumn={false} when the page does not want it.
 */
export function toInfrastructureResource(
  row: VMwareResourceModel,
): InfrastructureResource {
  let cpu: number | null = null;
  let mem: number | null = null;
  if (hasFreshMetrics(row)) {
    cpu = toNumberOrNull(row.latestCpuPercent);
    mem = toNumberOrNull(row.latestMemoryBytes);
  }

  const additionalAttributes: Record<string, string> = {
    externalId: row.externalId || "",
    kind: row.kind || "",
  };
  // Whose rules judge the row (#11469).
  if (row.vmwareVCenterId) {
    additionalAttributes["vmwareVCenterId"] = row.vmwareVCenterId.toString();
  }
  if (row.datacenterName) {
    additionalAttributes["datacenterName"] = row.datacenterName;
  }
  if (row.clusterName) {
    additionalAttributes["clusterName"] = row.clusterName;
  }
  if (row.hostName) {
    additionalAttributes["hostName"] = row.hostName;
  }
  if (row.resourcePoolName) {
    additionalAttributes["resourcePoolName"] = row.resourcePoolName;
  }
  if (row.resourcePoolPath) {
    additionalAttributes["resourcePoolPath"] = row.resourcePoolPath;
  }
  if (row.virtualAppName) {
    additionalAttributes["virtualAppName"] = row.virtualAppName;
  }
  if (row.vmInstanceUuid) {
    additionalAttributes["vmInstanceUuid"] = row.vmInstanceUuid;
  }
  if (row.isTemplate !== null && row.isTemplate !== undefined) {
    additionalAttributes["isTemplate"] = row.isTemplate ? "true" : "false";
  }
  /*
   * Tri-state on purpose: unset means the receiver has not shipped a
   * scrape for this VM yet (or the row is a template), which must render
   * as "unknown", never as "powered off".
   */
  if (row.isPoweredOn !== null && row.isPoweredOn !== undefined) {
    additionalAttributes["poweredOn"] = row.isPoweredOn ? "true" : "false";
  }
  const powerState: string = powerStateLabelForVM(row);
  if (powerState) {
    additionalAttributes["powerState"] = powerState;
  }
  if (row.latestCpuMhz !== null && row.latestCpuMhz !== undefined) {
    additionalAttributes["cpuMhz"] = String(row.latestCpuMhz);
  }
  if (row.cpuCapacityMhz !== null && row.cpuCapacityMhz !== undefined) {
    additionalAttributes["cpuCapacityMhz"] = String(row.cpuCapacityMhz);
  }
  if (row.cpuEffectiveMhz !== null && row.cpuEffectiveMhz !== undefined) {
    additionalAttributes["cpuEffectiveMhz"] = String(row.cpuEffectiveMhz);
  }
  if (
    row.memoryEffectiveBytes !== null &&
    row.memoryEffectiveBytes !== undefined
  ) {
    additionalAttributes["memoryEffectiveBytes"] = String(
      row.memoryEffectiveBytes,
    );
  }
  if (row.latestDiskBytes !== null && row.latestDiskBytes !== undefined) {
    additionalAttributes["diskBytes"] = String(row.latestDiskBytes);
  }
  if (row.maxDiskBytes !== null && row.maxDiskBytes !== undefined) {
    additionalAttributes["maxDiskBytes"] = String(row.maxDiskBytes);
  }
  if (row.latestDiskPercent !== null && row.latestDiskPercent !== undefined) {
    additionalAttributes["diskPercent"] = String(row.latestDiskPercent);
  }
  if (
    row.cpuReadinessPercent !== null &&
    row.cpuReadinessPercent !== undefined
  ) {
    additionalAttributes["cpuReadinessPercent"] = String(
      row.cpuReadinessPercent,
    );
  }
  if (
    row.memoryBalloonedBytes !== null &&
    row.memoryBalloonedBytes !== undefined
  ) {
    additionalAttributes["memoryBalloonedBytes"] = String(
      row.memoryBalloonedBytes,
    );
  }
  if (row.memorySwappedBytes !== null && row.memorySwappedBytes !== undefined) {
    additionalAttributes["memorySwappedBytes"] = String(row.memorySwappedBytes);
  }
  if (
    row.memorySwapOutBytesPerSecond !== null &&
    row.memorySwapOutBytesPerSecond !== undefined
  ) {
    additionalAttributes["memorySwapOutBytesPerSecond"] = String(
      row.memorySwapOutBytesPerSecond,
    );
  }
  if (
    row.memorySwapInBytesPerSecond !== null &&
    row.memorySwapInBytesPerSecond !== undefined
  ) {
    additionalAttributes["memorySwapInBytesPerSecond"] = String(
      row.memorySwapInBytesPerSecond,
    );
  }
  const countColumns: Array<[keyof VMwareResourceModel & string, string]> = [
    ["hostCount", "hostCount"],
    ["effectiveHostCount", "effectiveHostCount"],
    ["poweredOnHostCount", "poweredOnHostCount"],
    ["vmCount", "vmCount"],
    ["poweredOnVmCount", "poweredOnVmCount"],
    ["vmTemplateCount", "vmTemplateCount"],
    ["datastoreCount", "datastoreCount"],
    ["clusterCount", "clusterCount"],
  ];
  for (const [column, key] of countColumns) {
    const value: unknown = row[column];
    if (value !== null && value !== undefined) {
      additionalAttributes[key] = String(value);
    }
  }

  let groupName: string = "";
  switch (row.kind) {
    case VMwareResourceKind.VirtualMachine:
      groupName = row.hostName || "";
      break;
    case VMwareResourceKind.ResourcePool:
      groupName = row.clusterName || row.hostName || "";
      break;
    default:
      groupName = row.datacenterName || "";
  }

  return {
    name: displayNameForResource(row),
    namespace: groupName,
    cpuUtilization: cpu,
    memoryUsageBytes: mem,
    memoryLimitBytes: toNumberOrNull(row.maxMemoryBytes),
    status: displayStatusForResource(row),
    // The receiver reports no uptime / boot time — leave the age column empty.
    age: "",
    additionalAttributes: additionalAttributes,
  };
}

/**
 * Fetch + map in one call, K8s-style: an optional `transform` lets the
 * page enrich the view-model from the raw row (best-effort; a throwing
 * transform never drops the row).
 */
export async function fetchVMwareInventoryResources(options: {
  vmwareVCenterId: ObjectID;
  kind: VMwareResourceKind;
  transform?: (
    resource: InfrastructureResource,
    row: VMwareResourceModel,
  ) => void;
}): Promise<Array<InfrastructureResource>> {
  const rows: Array<VMwareResourceModel> = await fetchVMwareInventoryRows({
    vmwareVCenterId: options.vmwareVCenterId,
    kind: options.kind,
  });

  return toInfrastructureResources(rows, options.transform);
}

/*
 * The rows a page already fetched, mapped for ResourceTable (with the same
 * best-effort `transform` as fetchVMwareInventoryResources).
 */
export function toInfrastructureResources(
  rows: Array<VMwareResourceModel>,
  transform?:
    | ((resource: InfrastructureResource, row: VMwareResourceModel) => void)
    | undefined,
): Array<InfrastructureResource> {
  return rows.map((row: VMwareResourceModel): InfrastructureResource => {
    const resource: InfrastructureResource = toInfrastructureResource(row);
    if (transform) {
      try {
        transform(resource, row);
      } catch {
        // transform is best-effort enrichment; don't drop the row.
      }
    }
    return resource;
  });
}

/**
 * Fetch a single inventory row by its externalId (the detail-route
 * param). Returns null when the object has been pruned or never
 * reported.
 */
export async function fetchVMwareInventoryRow(options: {
  vmwareVCenterId: ObjectID;
  kind: VMwareResourceKind;
  externalId: string;
}): Promise<VMwareResourceModel | null> {
  const result: ListResult<VMwareResourceModel> =
    await ModelAPI.getList<VMwareResourceModel>({
      modelType: VMwareResourceModel,
      query: {
        vmwareVCenterId: options.vmwareVCenterId,
        kind: options.kind,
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

/*
 * ClickHouse attribute filter that pins a chart to exactly one vSphere
 * object. Identity lives in RESOURCE attributes for the vcenter receiver
 * (unlike Proxmox, whose identity rides datapoint labels), so every key
 * is `resource.`-prefixed. The vCenter name is always included — the
 * same object name can exist in two vCenters of one project.
 */
export function identityAttributesForResource(
  vcenterName: string,
  row: VMwareResourceModel,
): Record<string, string> {
  const attributes: Record<string, string> = {
    "resource.vmware.vcenter.name": vcenterName,
  };
  switch (row.kind) {
    case VMwareResourceKind.Host:
      if (row.datacenterName) {
        attributes["resource.vcenter.datacenter.name"] = row.datacenterName;
      }
      if (row.hostName || row.name) {
        attributes["resource.vcenter.host.name"] = row.hostName || row.name!;
      }
      break;
    case VMwareResourceKind.VirtualMachine:
      if (row.vmInstanceUuid) {
        attributes[
          row.isTemplate
            ? "resource.vcenter.vm_template.id"
            : "resource.vcenter.vm.id"
        ] = row.vmInstanceUuid;
      } else if (row.name) {
        attributes[
          row.isTemplate
            ? "resource.vcenter.vm_template.name"
            : "resource.vcenter.vm.name"
        ] = row.name;
      }
      break;
    case VMwareResourceKind.Datastore:
      if (row.datacenterName) {
        attributes["resource.vcenter.datacenter.name"] = row.datacenterName;
      }
      if (row.name) {
        attributes["resource.vcenter.datastore.name"] = row.name;
      }
      break;
    case VMwareResourceKind.Cluster:
      if (row.datacenterName) {
        attributes["resource.vcenter.datacenter.name"] = row.datacenterName;
      }
      if (row.clusterName || row.name) {
        attributes["resource.vcenter.cluster.name"] =
          row.clusterName || row.name!;
      }
      break;
    case VMwareResourceKind.ResourcePool:
      if (row.resourcePoolPath) {
        attributes["resource.vcenter.resource_pool.inventory_path"] =
          row.resourcePoolPath;
      }
      break;
    case VMwareResourceKind.Datacenter:
      if (row.name) {
        attributes["resource.vcenter.datacenter.name"] = row.name;
      }
      break;
    default:
      break;
  }
  return attributes;
}

export default {
  METRIC_STALE_MS,
  kindLabel,
  kindPluralLabel,
  formatBytes,
  formatPercent,
  formatMhz,
  formatBytesForChart,
  routeParamFromExternalId,
  externalIdFromRouteParam,
  displayNameForResource,
  displayStatusForResource,
  powerStateLabelForVM,
  hasFreshMetrics,
  fetchVMwareInventoryRows,
  fetchVMwareInventoryResources,
  fetchVMwareInventoryRow,
  toInfrastructureResource,
  toInfrastructureResources,
  identityAttributesForResource,
};
