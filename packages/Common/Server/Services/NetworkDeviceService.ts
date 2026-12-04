import ProjectReferencesService from "./ProjectReferencesService";
import ProbePendingWorkHints from "../Utils/Probe/ProbePendingWorkHints";
import SnmpTrapReceiverUsersGeneration from "../Utils/Monitor/SnmpTrapReceiverUsersGeneration";
import { ProbePendingWorkFeature } from "../../Types/Probe/ProbePendingWork";
import MonitorService from "./MonitorService";
import NetworkAlertPolicyEngineService, {
  MAX_INLINE_RECONCILE_DEVICES,
} from "./NetworkAlertPolicyEngineService";
import NetworkDeviceLabelRuleEngineService from "./NetworkDeviceLabelRuleEngineService";
import NetworkDeviceOwnerRuleEngineService from "./NetworkDeviceOwnerRuleEngineService";
import NetworkSiteAssignmentRuleService from "./NetworkSiteAssignmentRuleService";
import NetworkSiteService, { SiteOfProject } from "./NetworkSiteService";
import ProbeService from "./ProbeService";
import Model from "../../Models/DatabaseModels/NetworkDevice";
import Monitor from "../../Models/DatabaseModels/Monitor";
import NetworkSite from "../../Models/DatabaseModels/NetworkSite";
import NetworkSiteAssignmentRule from "../../Models/DatabaseModels/NetworkSiteAssignmentRule";
import { OnCreate, OnDelete, OnUpdate } from "../Types/Database/Hooks";
import CreateBy from "../Types/Database/CreateBy";
import { fillDeviceNameOnCreate } from "../../Utils/NetworkDevice/DeviceNameDefault";
import NetworkDeviceOtherAddressesUtil from "../../Utils/NetworkDevice/NetworkDeviceOtherAddresses";
import {
  DEVICE_NAME_SOURCES_BEST_FIRST,
  readDeviceNameSource,
} from "../../Types/NetworkDevice/DeviceNameSource";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import PartialEntity from "../../Types/Database/PartialEntity";
import Query from "../Types/Database/Query";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger, { LogAttributes } from "../Utils/Logger";
import { isPostgresLockContentionError } from "../Utils/Database/PostgresLockContention";
import LIMIT_MAX, { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import DatabaseCommonInteractionProps from "../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { RuleRunWriteProps } from "../Utils/Rules/RuleRun/RuleApplication";
import BadDataException from "../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../Types/Exception/NotAuthorizedException";
import ObjectID from "../../Types/ObjectID";
import IP from "../../Types/IP/IP";
import URL from "../../Types/API/URL";
import DatabaseConfig from "../DatabaseConfig";
import OneUptimeDate from "../../Types/Date";
import CidrMatchUtil from "../../Utils/NetworkSite/CidrMatchUtil";
import { normalizeMac } from "../../Utils/Monitor/EndpointAttachmentUtil";
import MonitoringOff, {
  MONITORED_SELECT,
} from "../../Utils/Monitor/MonitoringOff";
import { SiteAssignmentRuleRunResult } from "../../Types/NetworkAutomation/RuleRunResult";
import { NetworkDeviceMonitoringMethodUtil } from "../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import SnmpOid from "../../Types/Monitor/SnmpMonitor/SnmpOid";
import SnmpOidListUtil, {
  MAX_DEVICE_SPECIFIC_OIDS,
  MAX_EFFECTIVE_OIDS_PER_DEVICE,
} from "../../Types/Monitor/SnmpMonitor/SnmpOidListUtil";
import {
  SnmpTableDefinition,
  SnmpTableSnapshot,
} from "../../Types/Monitor/SnmpMonitor/SnmpTable";
import { NetworkDeviceTransceiver } from "../../Types/Monitor/SnmpMonitor/SnmpTransceiver";
import { JSONObject } from "../../Types/JSON";
import SnmpTableListUtil, {
  MAX_DEVICE_SPECIFIC_TABLES,
} from "../../Types/Monitor/SnmpMonitor/SnmpTableListUtil";
import ModelPermission from "../Types/Database/Permissions/Index";
import QueryHelper from "../Types/Database/QueryHelper";
import Select from "../Types/Database/Select";
import { AggregateRow } from "../Types/Database/AggregateBy";
import AggregateResultUtil from "../Types/Database/AggregateResultUtil";
import {
  DEVICE_FLEET_SCAN_AGGREGATES,
  DEVICE_FLEET_SCAN_GROUP_COLUMNS,
  DEVICE_FLEET_SCAN_ORDER,
  DEVICE_FLEET_SUMMARY_AGGREGATES,
  DEVICE_HEALTH_AGGREGATES,
  DEVICE_HEALTH_GROUP_COLUMNS,
  DEVICE_HEALTH_GROUP_ORDER,
  DEVICE_HEALTH_GROUP_COLUMNS_BY_SITE,
  DEVICE_HEALTH_NOW_PARAMETER,
  DEVICE_ROLLUP_AGGREGATES,
  DEVICE_VENDOR_GROUP_COLUMN,
  DeviceFleetScan,
  DeviceFleetSummary,
  DeviceHealthGroup,
  parseDeviceHealthGroup,
  readDeviceFleetScan,
} from "../Utils/NetworkDevice/DeviceHealthAggregation";
import { SubscriptionStatusUtil } from "../../Types/Billing/SubscriptionStatus";
import {
  SET_ASIDE_FOR_MINUTES,
  SET_ASIDE_PER_CLAIM,
  SET_ASIDE_ROUNDS_PER_CLAIM,
  SET_ASIDE_SPREAD_IN_MINUTES,
} from "../Utils/Probe/ClaimSetAside";
import {
  getClaimNextDueParameters,
  getClaimNextDueStatement,
  readClaimNextDue,
} from "../Utils/Probe/ClaimNextDue";
import {
  isDiscoveredDetailsKey,
  readNetworkDeviceDiscoveredDetails,
  sanitizeDiscoveredDetailsOnWrite,
  toDiscoveredDetailsJson,
} from "../../Types/NetworkDevice/NetworkDeviceDiscoveredDetails";
import {
  getStoredNetworkDeviceManufacturer,
  isNetworkDeviceManufacturerDiscoveredPatch,
  isNetworkDeviceManufacturerInputWrite,
} from "../../Utils/NetworkDevice/NetworkDeviceStoredManufacturer";
import { RuleEvaluation } from "../Utils/PatternWorkScope";
import OldestKeyMap from "../../Utils/OldestKeyMap";
import {
  DeviceSeenFrom,
  NO_SITE_KEY,
  ProbeReach,
  WhenReachUnknown,
  getProbeIdKeys,
  getSiteKey,
  isDecidedByPolledDevice,
  pickDeviceSeenFrom,
  toIdKey,
  toProbeReach,
} from "../../Utils/NetworkDevice/DeviceAddressScope";

/*
 * Where a scan or a monitor looks at addresses from (issue #9677): the
 * probes it is seen through - a scan's probe, the probes a monitor runs on -
 * and what an address is when where they look cannot be known. Two sites
 * can each have a 10.0.0.5; see Utils/NetworkDevice/DeviceAddressScope.
 */
export interface DeviceAddressViewpoint {
  probeIds: Array<ObjectID | string | null | undefined>;
  whenReachUnknown: WhenReachUnknown;
}

/*
 * What a viewpoint sees at one address, and every device in the project
 * there (issue #9905): enough to say why a host at an address several
 * devices share is the one it is, or why it cannot be named.
 */
export interface AddressSeen<T> {
  seen: DeviceSeenFrom<T>;
  devices: Array<T>;
}

/*
 * The fleet's numbers, defined beside the scan that counts them
 * (DeviceHealthAggregation) and named here too, where callers find them.
 */
export type { DeviceFleetScan, DeviceFleetSummary };

/*
 * The most due network devices a probe's pending count reports
 * (countDevicesDueForPolling). Mirrors PENDING_MONITOR_PROBE_COUNT_CAP on
 * MonitorProbeService so KEDA probe autoscaling sees network-device backlogs
 * without ever scanning unbounded rows (#11921).
 */
export const PENDING_NETWORK_DEVICE_POLL_COUNT_CAP: number = 10000;

/*
 * Columns a NetworkSiteAssignmentRule's hostname pattern is matched against.
 * A write to any of them can change which rule wins for the device, so
 * onUpdateSuccess re-evaluates the rules. `sysName` matters most in practice:
 * a discovery import stores the responding IP in `hostname` and only the SNMP
 * walk fills `sysName` in later, so a device's real identity usually lands
 * AFTER creation.
 *
 * `dnsName` is on the list because the matcher tries hostname patterns
 * against it too (see RuleMatchTarget): the bulk "shorten names" action
 * writes `{ name, dnsName }`, and a later write that fills or corrects only
 * the DNS name can equally move the device into or out of a `*.corp.com`
 * rule. It is compared through normalizeIdentityValue like the others, so
 * re-writing the same FQDN in a different case is not a change.
 */
const SITE_RULE_IDENTITY_COLUMNS: Array<string> = [
  "hostname",
  "name",
  "sysName",
  "dnsName",
];

/*
 * Both spellings of "the device's site" in a write payload - see
 * RelationIdUtil for why a hook has to watch for both.
 */
const SITE_KEYS: Array<string> = ["siteId", "site"];

/*
 * How long before a claim a device's next poll is counted from
 * (getPollScheduleStart, OneUptime issues #9499 and #12300).
 */
export const POLL_SCHEDULE_LEAD_MS: number = 30 * 1000;

/*
 * How many probes one statement of getOldestWaitingPollDueAt reads: each is
 * one short index range, so a server with thousands of probes still reads
 * them in a few statements a minute.
 */
export const PROBES_PER_LATE_POLL_READ: number = 500;

/*
 * findDevicesAtAddressesOnProbe: how many addresses one read asks about
 * (a report carries at most 50 refused sources) and how many devices it
 * reads back - devices sharing one address are a few, and past this many a
 * split would be told nothing more.
 */
export const MAX_ADDRESSES_PER_PROBE_ADDRESS_READ: number = 100;
export const MAX_DEVICES_PER_PROBE_ADDRESS_READ: number = 5000;

/*
 * Null, undefined and "  Core-SW " all mean the same thing to a
 * case-insensitive wildcard match, so compare identity values normalised -
 * otherwise a no-op rewrite of sysName on every SNMP walk would look like a
 * change and re-run the rules for the whole fleet every polling cycle.
 */
/*
 * The MAC address column, normalised on the way in.
 *
 * Every spelling an operator is likely to paste - AA-BB-CC-DD-EE-FF,
 * aabb.ccdd.eeff, aa:bb:cc:dd:ee:ff, twelve bare hex digits, with or
 * without 0x - is stored as lowercase colon form, because that is the form
 * every endpoint row already holds and the topology builder compares the
 * two as plain strings. Anything that is not twelve hex digits once the
 * separators are gone is refused outright rather than stored to match
 * nothing forever. Blank clears the column, so "delete what I typed"
 * works from a form that cannot post null.
 *
 * Shared by create and update, so it takes the raw payload: a create's
 * data is a model instance and an update's is a QueryDeepPartialEntity, and
 * on the latter a column may hold a SQL-expression function, which is left
 * alone - nothing in the tree writes this column that way, and refusing it
 * would only make a future caller's life harder for no safety gained.
 *
 * Every value that lands this way is the operator's, so the provenance flag
 * is cleared beside it: the ARP pass writes hook-free and never comes
 * through here, and it may only correct a value it wrote itself.
 */
function normalizeMacAddressOnWrite(data: Record<string, unknown>): void {
  if (!("macAddress" in data)) {
    return;
  }

  const raw: unknown = data["macAddress"];

  // TypeORM drops undefined before it builds the SET list; null clears.
  if (raw === undefined || raw === null || typeof raw === "function") {
    return;
  }

  if (typeof raw !== "string") {
    throw new BadDataException("MAC Address must be text.");
  }

  if (raw.trim().length === 0) {
    data["macAddress"] = null;
    data["isMacAddressLearned"] = false;
    return;
  }

  const normalized: string | undefined = normalizeMac(raw);
  if (!normalized) {
    throw new BadDataException(
      "MAC Address must be six pairs of hex digits, for example aa:bb:cc:dd:ee:ff. Dashes, dots and bare hex are accepted too.",
    );
  }

  data["macAddress"] = normalized;
  data["isMacAddressLearned"] = false;
}

/*
 * The device's Other Addresses, normalised on the way in: IP addresses only,
 * canonical, each once (NetworkDeviceOtherAddressesUtil). A value with
 * something that is not an address is refused with what was wrong, rather
 * than stored to match nothing; blank clears the column. Like the MAC above,
 * a SQL-expression function is left alone.
 */
function normalizeOtherAddressesOnWrite(data: Record<string, unknown>): void {
  if (!("otherAddresses" in data)) {
    return;
  }

  const raw: unknown = data["otherAddresses"];

  if (raw === undefined || raw === null || typeof raw === "function") {
    return;
  }

  if (typeof raw !== "string") {
    throw new BadDataException("Other Addresses must be text.");
  }

  try {
    data["otherAddresses"] = NetworkDeviceOtherAddressesUtil.normalize(raw);
  } catch (err) {
    throw new BadDataException((err as Error).message);
  }
}

/*
 * The source a write gives a device's discovered name (OneUptime issue
 * #4518), checked on every write shape: only the four sources the naming rule
 * knows, or nothing. A value nobody can read would make the device look named
 * by discovery to some readers and not to others; refusing it is clearer than
 * quietly storing it. Null and undefined pass (no source, or not written), and
 * so does a SQL-expression function, which nothing writes here and which is
 * left alone for the reason normalizeMacAddressOnWrite gives.
 *
 * Blank text is no source, written as null, the way a client clears any
 * optional text field — so an import that sends "" creates its device rather
 * than failing on it. A known source with spaces around it is stored without
 * them.
 */
function normalizeDiscoveredNameSourceOnWrite(
  data: Record<string, unknown>,
): void {
  if (!("discoveredNameSource" in data)) {
    return;
  }

  const raw: unknown = data["discoveredNameSource"];

  if (raw === undefined || raw === null || typeof raw === "function") {
    return;
  }

  if (typeof raw === "string" && raw.trim().length === 0) {
    data["discoveredNameSource"] = null;
    return;
  }

  const source: string | undefined = readDeviceNameSource(
    typeof raw === "string" ? raw.trim() : raw,
  );

  if (!source) {
    throw new BadDataException(
      `Discovered Name Source must be one of: ${DEVICE_NAME_SOURCES_BEST_FIRST.join(", ")}.`,
    );
  }

  data["discoveredNameSource"] = source;
}

/*
 * A device a discovery scan creates carries the source of its name; this
 * records the name it is created UNDER as its discovered name (OneUptime issue
 * #4518). Server-side, rather than trusted from the payload, so the pair can
 * only ever say "the device was created with this name, from this source" —
 * the condition a later scan's rename depends on. It also covers the import's
 * collision retry, which renames the device after the first create fails.
 *
 * A payload with no source gets no discovered name either: a device made by
 * hand, or through the API without a source, is a person's to name.
 *
 * Runs after fillDeviceNameOnCreate, so a nameless create's address-name is
 * the name recorded.
 */
function recordDiscoveredNameOnCreate(data: Record<string, unknown>): void {
  normalizeDiscoveredNameSourceOnWrite(data);

  const source: string | undefined = readDeviceNameSource(
    data["discoveredNameSource"],
  );
  const name: string =
    typeof data["name"] === "string" ? data["name"].trim() : "";

  /*
   * A device a naming rule named (OneUptime issue #6619) is created under
   * the rule's name, which it records as its rule-assigned name - and only
   * when it IS created under it: the import's collision fallback renames the
   * device, and a name that is not the rule's is not marked as the rule's.
   */
  const ruleAssignedName: string =
    typeof data["ruleAssignedName"] === "string"
      ? data["ruleAssignedName"].trim()
      : "";
  const isNamedByRule: boolean = Boolean(name) && ruleAssignedName === name;

  data["ruleAssignedName"] = isNamedByRule ? name : undefined;

  if (!source || !name) {
    data["discoveredNameSource"] = undefined;
    data["discoveredName"] = undefined;
    return;
  }

  /*
   * Named by a rule, the device keeps the name discovery found as its
   * discovered name - the original hostname the issue asks to keep - rather
   * than the rule's name, which a later scan would otherwise take for
   * discovery's and "improve". Without one, it records no source either:
   * a source with no discovered name is a pair nobody can read.
   */
  if (isNamedByRule) {
    const discoveredName: string =
      typeof data["discoveredName"] === "string"
        ? data["discoveredName"].trim()
        : "";

    if (!discoveredName) {
      data["discoveredNameSource"] = undefined;
      data["discoveredName"] = undefined;
      return;
    }

    data["discoveredName"] = discoveredName;
    return;
  }

  data["discoveredName"] = name;
}

/*
 * What a discovery import may create a device with in its discovered details
 * (OneUptime issue #5185): exactly what OneUptime itself would have written,
 * read back through the same reader every other reader uses. Anything else -
 * an unknown key, a value its normaliser refuses, a reader that does not
 * read that field - is dropped rather than refused, so an import never fails
 * over bookkeeping. A SQL-expression function is left alone, for the reason
 * normalizeMacAddressOnWrite gives.
 */
function sanitizeDiscoveredDetailsOnCreate(
  data: Record<string, unknown>,
): void {
  if (!("discoveredDetails" in data)) {
    return;
  }

  const raw: unknown = data["discoveredDetails"];

  if (raw === undefined || typeof raw === "function") {
    return;
  }

  data["discoveredDetails"] = sanitizeDiscoveredDetailsOnWrite(raw);
}

/*
 * One device's change to its discovered details: whole entries to set, and
 * keys to drop. See NetworkDeviceService.mergeDiscoveredDetails.
 */
export interface DiscoveredDetailsMerge {
  deviceId: ObjectID | string;
  set?: Record<string, unknown> | undefined;
  unset?: Array<string> | undefined;
}

/*
 * Patches per mergeDiscoveredDetails statement. Every patch rides in ONE
 * jsonb parameter, so the bound is on the statement's size (a few hundred
 * bytes per device), not on Postgres's parameter count.
 */
export const DISCOVERED_DETAILS_MERGE_CHUNK_SIZE: number = 500;

/*
 * Devices per read of NetworkDeviceService.refreshManufacturer: the columns
 * the maker is worked out from, discovered details included, for this many
 * devices at a time.
 */
export const MANUFACTURER_REFRESH_CHUNK_SIZE: number = 500;

/*
 * How many times refreshManufacturer reads a device whose details changed
 * between its read and its write. Each write lands only on the details it
 * was worked out from, so a write that loses that race reads the device
 * again rather than store a maker worked out from what it no longer holds.
 */
export const MANUFACTURER_REFRESH_ATTEMPTS: number = 3;

/*
 * What the maker is worked out from, as one value Postgres writes for the
 * row aliased `alias`: the five columns, in a jsonb array, as text, hashed.
 * jsonb keeps each value as stored - a NULL as null, a string quoted, the
 * discovered details as the column holds them - and the poll time as the
 * exact number of seconds since the epoch, so two reads of the same row give
 * the same fingerprint and a change to any of the five gives another.
 * refreshManufacturer reads it beside the columns and writes a maker only
 * while the row still has it, so neither JavaScript's millisecond Dates nor
 * the typing of a jsonb parameter come into the comparison.
 */
export function getManufacturerInputsFingerprintSql(alias: string): string {
  return `md5(jsonb_build_array(${alias}."vendor", ${alias}."sysDescr", ${alias}."sysObjectId", extract(epoch from ${alias}."lastSnmpSeenAt"), ${alias}."discoveredDetails")::text)`;
}

// One device as refreshManufacturer reads it.
interface ManufacturerInputsRow {
  _id?: unknown;
  vendor?: unknown;
  sysDescr?: unknown;
  sysObjectId?: unknown;
  lastSnmpSeenAt?: unknown;
  discoveredDetails?: unknown;
  manufacturer?: unknown;
  inputsFingerprint?: unknown;
}

// One page of the manufacturer backfill. See backfillManufacturerPage.
export interface ManufacturerBackfillPage {
  read: number;
  written: number;
  // Where the next page starts; undefined when this one read nothing.
  lastId?: string | undefined;
}

// A walk's cached interface counts, as the device list reads them.
export interface NetworkDeviceInterfaceCounts {
  total: number | null;
  up: number | null;
  down: number | null;
}

/*
 * What one poll found about a device's health. See
 * NetworkDeviceService.writePollVerdict.
 */
export interface NetworkDevicePollVerdict {
  // Did the device answer the ping or the walk?
  isReachable: boolean;
  /*
   * The walk's own verdict: true or false when one ran, null when none did
   * (a ping-only poll).
   */
  isSnmpReachable: boolean | null;
  /*
   * Undefined leaves the stored counts as they are: a failed walk keeps the
   * last good counts. Null clears them: a ping-only poll walks nothing.
   */
  interfaceCounts?: NetworkDeviceInterfaceCounts | null | undefined;
}

/*
 * What a poll read that only the poll pipeline and the device's own pages
 * use (OneUptime issue #7393): the rate baseline the next poll's interface
 * and counter rates are worked out against, and the SNMP table and
 * transceiver snapshots. Written with the poll's verdict, in its one
 * statement (NetworkDeviceService.writePollVerdict). Undefined leaves a
 * column as it is; an empty snapshot clears it.
 */
export interface NetworkDevicePollDetails {
  lastWalkLog?: JSONObject | undefined;
  snmpTableSnapshot?: Array<SnmpTableSnapshot> | undefined;
  transceiverSnapshot?: Array<NetworkDeviceTransceiver> | undefined;
}

// The columns of NetworkDevicePollDetails, as writePollVerdict writes them.
export const NETWORK_DEVICE_POLL_DETAIL_COLUMNS: ReadonlyArray<
  keyof NetworkDevicePollDetails
> = ["lastWalkLog", "snmpTableSnapshot", "transceiverSnapshot"];

// Whether a poll has any detail to write.
export function hasPollDetails(
  details: NetworkDevicePollDetails | undefined,
): boolean {
  return NETWORK_DEVICE_POLL_DETAIL_COLUMNS.some(
    (column: keyof NetworkDevicePollDetails): boolean => {
      return details?.[column] !== undefined;
    },
  );
}

// One patch as mergeDiscoveredDetails sends it: re-read, and its id checked.
interface DiscoveredDetailsMergeRow {
  id: string;
  set: Record<string, unknown>;
  unset: Array<string>;
}

function normalizeIdentityValue(value: unknown): string {
  if (value === null || value === undefined) {
    return "";
  }

  return String(value).trim().toLowerCase();
}

// True when the payload sets the device's site, under either spelling.
function isSiteWrite(dataKeys: Array<string>): boolean {
  return RelationIdUtil.isWritten(dataKeys, SITE_KEYS);
}

/*
 * The columns of a device, its site aside, whose write changes what its
 * site rolls up with no status change to say so (#12374):
 *
 *   - isArchived: a site rolls up only the devices not archived
 *     (getHealthGroupsForSites);
 *   - monitoringMethod: between Probe and Monitor, the device's poll facts
 *     stop or start counting (DeviceReachabilityUtil);
 *   - pollingIntervalInMinutes: it moves the moment a device on the
 *     freshness fallback goes stale, which its site's next rollup is set by
 *     (NetworkSiteRollupDue).
 *
 * The stale-rollup sweep used to catch each of them within ten minutes, by
 * rolling every site up again.
 */
const ROLLUP_INPUT_KEYS: ReadonlyArray<string> = [
  "isArchived",
  "monitoringMethod",
  "pollingIntervalInMinutes",
];

function isRollupInputWrite(dataKeys: Array<string>): boolean {
  return ROLLUP_INPUT_KEYS.some((key: string): boolean => {
    return dataKeys.includes(key);
  });
}

/*
 * The devices of an update whose site's rollup it may have changed
 * (ROLLUP_INPUT_KEYS), from the snapshot onBeforeUpdate took: every one on
 * a write of isArchived or pollingIntervalInMinutes; on a write of
 * monitoringMethod without them, only those it moved between Probe and
 * Monitor, since the Settings form sends the method on every save. A device
 * whose method before the write was not recorded is counted in.
 */
function devicesWithRollupInputsWritten(data: {
  dataKeys: Array<string>;
  data: Record<string, unknown>;
  carryForward: DeviceUpdateCarryForward | null;
}): Array<Model> {
  const previousDevices: Array<Model> =
    data.carryForward?.previousDevices || [];

  if (
    data.dataKeys.includes("isArchived") ||
    data.dataKeys.includes("pollingIntervalInMinutes")
  ) {
    return previousDevices;
  }

  if (!data.dataKeys.includes("monitoringMethod")) {
    return [];
  }

  // Read as onUpdateSuccess's re-stamp reads it: only a plain string is a method.
  const writtenMethod: unknown = data.data["monitoringMethod"];
  const becomesMonitorBacked: boolean =
    typeof writtenMethod === "string" &&
    NetworkDeviceMonitoringMethodUtil.isMonitorBacked(writtenMethod);
  const wasMonitorBackedByDeviceId: Record<string, boolean> =
    data.carryForward?.wasMonitorBackedByDeviceId || {};

  return previousDevices.filter((device: Model): boolean => {
    return (
      !device.id ||
      wasMonitorBackedByDeviceId[device.id.toString()] !== becomesMonitorBacked
    );
  });
}

/*
 * The sites these devices are at, each with its project, to be rolled up
 * again (NetworkSiteService.requestRollupsForSitesAndAncestors): only the
 * devices in `onlyIds` - the ones a write or a delete actually touched -
 * and only those at a site.
 */
function sitesOfDevices(data: {
  devices: Array<Model>;
  onlyIds: Array<ObjectID>;
}): Array<SiteOfProject> {
  const touched: Set<string> = new Set(
    data.onlyIds.map((id: ObjectID): string => {
      return id.toString();
    }),
  );
  const sites: Array<SiteOfProject> = [];

  for (const device of data.devices) {
    if (
      device.id &&
      device.projectId &&
      device.siteId &&
      touched.has(device.id.toString())
    ) {
      sites.push({ projectId: device.projectId, siteId: device.siteId });
    }
  }

  return sites;
}

/*
 * The site a payload moves the device to, or null when it clears the site (or
 * carries no resolvable id). readConsistent for the reason the references
 * below use it: a payload writing `siteId` and `site` at different sites
 * would have one of them acted on and the other stored, so it is refused.
 */
function readSiteIdFromData(data: Record<string, unknown>): ObjectID | null {
  return RelationIdUtil.readConsistent(data, SITE_KEYS, "Network Site");
}

// Both spellings of "the monitor that reports this device's health".
const MONITOR_KEYS: Array<string> = ["monitorId", "monitor"];

/*
 * Both spellings of "the OID Collection Template this device collects". The
 * settings page posts the `oidTemplate` relation and the bulk action posts
 * the `oidTemplateId` column, so a guard that watched only one of them would
 * be trivially bypassable from the UI.
 */
const OID_TEMPLATE_KEYS: Array<string> = ["oidTemplateId", "oidTemplate"];

function readOidTemplateIdFromData(
  data: Record<string, unknown>,
): ObjectID | null {
  /*
   * readConsistent, not read: a payload that writes BOTH spellings with
   * different ids would otherwise have one of them validated and the other
   * persisted, which turns the cross-project guard below into something a
   * caller can steer. It refuses the contradiction instead of picking.
   */
  return RelationIdUtil.readConsistent(
    data,
    OID_TEMPLATE_KEYS,
    "OID Collection Template",
  );
}

/*
 * readConsistent for the same reason as the OID template above: the create
 * and update guards validate the id this returns, and TypeORM's precedence
 * between `monitorId` and `monitor` is not a security boundary. A payload
 * that writes both spellings with different ids would have one of them
 * validated and the other persisted, so the contradiction is refused
 * instead of picked from.
 */
function readMonitorIdFromData(data: Record<string, unknown>): ObjectID | null {
  return RelationIdUtil.readConsistent(data, MONITOR_KEYS, "Monitor");
}

/*
 * Both spellings of "the probe that polls this device", and of "the SNMP
 * credentials it is walked with".
 *
 * These two are the tenancy boundary of device polling. The probe decides
 * WHO reaches into the customer's network on this device's behalf, and the
 * credential profile decides WHAT is put on the wire when it gets there —
 * so a cross-project value in either is not a mislabelled row, it is one
 * project's infrastructure being pointed at another's. Both are read
 * through readConsistent for the reason the monitor reference above is: a
 * payload writing the FK and the relation at different rows would otherwise
 * have one validated and the other persisted.
 */
const PROBE_KEYS: Array<string> = ["probeId", "probe"];
const PROFILE_KEYS: Array<string> = [
  "snmpCredentialProfileId",
  "snmpCredentialProfile",
];

/*
 * Both spellings of "what kind of thing this device is". A role is one of
 * the three axes a Network Alert Policy's scope selects on, so a write to it
 * can add a device to a policy or take it out of one.
 */
const ROLE_KEYS: Array<string> = ["networkDeviceRoleId", "networkDeviceRole"];

/*
 * Every write that can change which Network Alert Policies cover a device,
 * or whether it may carry a policy monitor at all.
 *
 * The first three are the scope axes (site, role, labels); the last three
 * are provisionability — an archived device, a monitor-backed device and a
 * device with no probe each keep no policy monitors (see the engine).
 *
 * Writing any of them makes onUpdateSuccess reconcile, and reconciling needs
 * each matched device's PROJECT, which only the pre-write snapshot carries
 * for a root caller with no tenant in props. That is why these are named in
 * onBeforeUpdate's early return as well: without them a bulk re-label would
 * skip the snapshot and the success hook would have no project to reconcile
 * against.
 */
function isAlertPolicyRelevantWrite(dataKeys: Array<string>): boolean {
  return (
    isSiteWrite(dataKeys) ||
    RelationIdUtil.isWritten(dataKeys, ROLE_KEYS) ||
    dataKeys.includes("labels") ||
    dataKeys.includes("isArchived") ||
    dataKeys.includes("monitoringMethod") ||
    RelationIdUtil.isWritten(dataKeys, PROBE_KEYS)
  );
}

function readProbeIdFromData(data: Record<string, unknown>): ObjectID | null {
  return RelationIdUtil.readConsistent(data, PROBE_KEYS, "Probe");
}

function readSnmpCredentialProfileIdFromData(
  data: Record<string, unknown>,
): ObjectID | null {
  return RelationIdUtil.readConsistent(
    data,
    PROFILE_KEYS,
    "SNMP Credential Profile",
  );
}

/*
 * The poll columns a probe's poll writes and nothing else ever should. On a
 * device switched to monitor-backed they are residue — the last thing a
 * probe found before it stopped asking — and left in place they keep
 * describing a device nothing polls: DeviceReachabilityUtil's legacy branch
 * judges a row with `lastSeenAt` and no `isReachable` by freshness, and the
 * network summary's "degraded" query is `isReachable = true AND
 * interfacesDown > 0`. The SNMP pair goes with them: a monitor-backed device
 * has no walk, so `isSnmpReachable` and `lastSnmpSeenAt` can only ever be
 * what the last walk left behind. Cleared on the Probe -> Monitor transition
 * (onUpdateSuccess) and once on upgrade
 * (BackfillMonitorBackedDeviceReachability), as a root write in both places:
 * these columns are updatable by fewer roles than `monitoringMethod` is, so
 * putting them on the caller's own payload would refuse a project member's
 * legitimate switch.
 */
function pollResidueReset(): PartialEntity<Model> {
  return {
    lastSeenAt: null,
    lastPolledAt: null,
    isReachable: null,
    isSnmpReachable: null,
    lastSnmpSeenAt: null,
    interfacesUp: null,
    interfacesDown: null,
  };
}

/*
 * What onBeforeUpdate hands onUpdateSuccess.
 *
 * `previousDevices` is the pre-write snapshot of every matched device, for
 * the site and identity maintenance. `wasMonitorBackedByDeviceId` is only
 * present on a write that carries `monitoringMethod`, and records which of
 * those devices were monitor-backed BEFORE the write. By the time
 * onUpdateSuccess runs only the NEW method is on the row, and the payload
 * alone cannot tell a real Monitor -> Probe transition from the Settings form
 * re-sending "Probe" on a Probe device — which it does on every save, and
 * which used to wipe the stamp that device's Network Device monitor had put
 * there.
 */
interface DeviceUpdateCarryForward {
  previousDevices: Array<Model>;
  wasMonitorBackedByDeviceId?: Record<string, boolean>;
}

// What onBeforeDelete hands onDeleteSuccess: each device's probe, by device.
interface DeviceDeleteCarryForward {
  probeIdByDeviceId: Record<string, string | null>;
  // The devices the delete removes, with their sites (#12374).
  devices: Array<Model>;
}

/*
 * How many devices a single manual "Run now" of an assignment rule walks.
 * The automatic path only ever sees one device at a time, so this cap is the
 * only thing standing between a rule run and a full-fleet table scan inside
 * one HTTP request. Runs that hit it report isTruncated so the caller can say
 * "run it again" rather than quietly leave half the estate unassigned.
 */
export const MAX_DEVICES_PER_RULE_RUN: number = LIMIT_PER_PROJECT;

// Devices are read in pages so a large estate never lands in memory at once.
const RULE_RUN_PAGE_SIZE: number = 1000;

/*
 * How many addresses one "are these already registered" lookup asks about.
 * Bounded because the list is rendered into the statement as a literal IN.
 */
const HOSTNAME_LOOKUP_CHUNK_SIZE: number = 500;

/*
 * The identity a rule is matched against. The hostname column holds an IP
 * address or a DNS name depending on how the device got here, so it is passed
 * as both — ipInCidr rejects non-IP strings safely. Mirrors the single-device
 * path in applySiteAssignmentRulesToDevice; both must stay in step or a
 * manual run would disagree with what discovery does.
 *
 * `dnsName` rides along so a device named by its short hostname still
 * matches the patterns written against its FQDN (OneUptime/oneuptime#3678).
 * Every device read that feeds this function has to select it, or the
 * candidate is silently undefined and the match quietly disappears.
 */
function toRuleMatchTarget(device: Model): {
  ip: string | undefined;
  hostname: string | undefined;
  sysName: string | undefined;
  name: string | undefined;
  dnsName: string | undefined;
} {
  return {
    ip: device.hostname,
    hostname: device.hostname,
    sysName: device.sysName,
    name: device.name,
    dnsName: device.dnsName,
  };
}

/*
 * How long "this project has no site-assignment rules at all" is trusted
 * without asking Postgres again.
 *
 * Every successful walk writes `sysName`, an identity column, so
 * onUpdateSuccess re-evaluates the rules for every device that has no site.
 * That rule is correct and stays (see shouldReapplySiteAssignmentRules), but
 * on a project mid-rollout — devices imported, rules not written yet — it is
 * EVERY device, and each one re-read the same empty rule set to conclude
 * nothing: a findOneById plus an uncached findBy per device per poll, i.e.
 * ~160,000 queries per five-minute cycle on an 80,000-device fleet.
 *
 * Ten seconds is measured against the thing a user would actually notice.
 * The earliest a newly saved rule can reach an already-imported device is
 * that device's next poll — five minutes by default — or the rule's "Run
 * now" button, which never consults this cache. Ten seconds is a rounding
 * error against that window, so this can never be the reason a rule looks
 * like it did not take.
 */
export const EMPTY_SITE_ASSIGNMENT_RULE_CACHE_TTL_IN_MS: number = 10 * 1000;

/*
 * Bounded so an instance serving many projects cannot grow this forever.
 * Only ever holds projects that had NO rules, so in practice it is small.
 */
const EMPTY_SITE_ASSIGNMENT_RULE_CACHE_MAX_PROJECTS: number = 10000;

/*
 * Remembers ONLY the negative answer: "this project had zero site-assignment
 * rules when we last looked."
 *
 * Deliberately not a cache of the rules themselves. A stale rule set causes a
 * WRONG WRITE — a device assigned to a site by a rule that was edited or
 * deleted seconds ago, and nothing ever moves it back — whereas a stale "no
 * rules" only defers work that the polling interval already defers by
 * minutes. The two failure modes are not comparable, so only the safe half is
 * cached.
 *
 * Every read of the rule set feeds `record`, so the instant any code path in
 * this process observes that the project does have rules, the skip is
 * dropped. Across replicas nothing is invalidated by another replica's write
 * — which is precisely why the TTL, not the invalidation, is the guarantee.
 */
export class EmptySiteAssignmentRuleCache {
  private knownEmptyUntil: OldestKeyMap<string, number> = new OldestKeyMap<
    string,
    number
  >();

  private ttlInMs: number;
  private maxProjects: number;
  private now: () => number;

  public constructor(options?: {
    ttlInMs?: number | undefined;
    maxProjects?: number | undefined;
    now?: (() => number) | undefined;
  }) {
    this.ttlInMs =
      options?.ttlInMs ?? EMPTY_SITE_ASSIGNMENT_RULE_CACHE_TTL_IN_MS;
    this.maxProjects =
      options?.maxProjects ?? EMPTY_SITE_ASSIGNMENT_RULE_CACHE_MAX_PROJECTS;
    /*
     * Wrapped rather than stored as `Date.now` itself, so moving the clock
     * (a test, or a future injected clock) is actually observed here.
     */
    this.now =
      options?.now ??
      ((): number => {
        return Date.now();
      });
  }

  public isKnownEmpty(projectId: ObjectID): boolean {
    const key: string = projectId.toString();
    const expiresAt: number | undefined = this.knownEmptyUntil.get(key);

    if (expiresAt === undefined) {
      return false;
    }

    if (expiresAt <= this.now()) {
      // Dropped on read, so an idle project's entry does not linger.
      this.knownEmptyUntil.delete(key);
      return false;
    }

    return true;
  }

  public record(data: { projectId: ObjectID; isEmpty: boolean }): void {
    const key: string = data.projectId.toString();

    if (!data.isEmpty) {
      this.knownEmptyUntil.delete(key);
      return;
    }

    if (
      this.knownEmptyUntil.size >= this.maxProjects &&
      !this.knownEmptyUntil.has(key)
    ) {
      // Evict the oldest — a Map iterates in insertion order.
      const oldestKey: string | undefined = this.knownEmptyUntil.oldestKey();

      if (oldestKey !== undefined) {
        this.knownEmptyUntil.delete(oldestKey);
      }
    }

    this.knownEmptyUntil.set(key, this.now() + this.ttlInMs);
  }

  public clear(): void {
    this.knownEmptyUntil.clear();
  }
}

export class Service extends ProjectReferencesService<Model> {
  /*
   * The projects known to have no site-assignment rules. Exposed so tests can
   * reset it between cases, and so a future invalidation hook on
   * NetworkSiteAssignmentRuleService has something to call — note that such a
   * hook only clears the replica that ran the write, which is why the TTL
   * above is what actually bounds staleness.
   */
  public readonly emptySiteAssignmentRuleCache: EmptySiteAssignmentRuleCache =
    new EmptySiteAssignmentRuleCache();

  public constructor() {
    super(Model);
  }

  /*
   * A device's SNMP credentials are stored encrypted (#9014): the create's
   * answer carries them as they were written, as a read of the device gives
   * them to whom may read them, never the ciphertext stored
   * (handBackAsGiven).
   */
  @CaptureSpan()
  public override async create(createBy: CreateBy<Model>): Promise<Model> {
    return this.handBackAsGiven(await super.create(createBy), [
      "snmpCommunityString",
      "snmpV3Auth",
      "snmpV3AuthKey",
      "snmpV3PrivKey",
    ]);
  }

  /*
   * A hook-free write of a column the maker is worked out from - the poll
   * residue a switch to monitor-backed clears, the discovered details an
   * address change takes away - works the maker the lists file the device
   * under out again (issue #9363), as a write through the service does in
   * onUpdateSuccess. Every other hook-free write - a liveness stamp, a site's
   * rollup - reads nothing more. Never fatal: the write is done.
   */
  @CaptureSpan()
  public override async updateColumnsByIdWithoutHooks(
    input: Parameters<
      ProjectReferencesService<Model>["updateColumnsByIdWithoutHooks"]
    >[0],
  ): Promise<void> {
    await super.updateColumnsByIdWithoutHooks(input);

    if (!isNetworkDeviceManufacturerInputWrite(Object.keys(input.data || {}))) {
      return;
    }

    try {
      await this.refreshManufacturer({ deviceIds: [input.id] });
    } catch (error) {
      logger.error(
        `The maker of network device ${input.id.toString()} was not worked out again after a write of its details: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }

  /*
   * The probe is checked by this service's own hooks below with
   * ProbeService.isProbeAttachableToProject: the project's own probes and
   * the global ones, in one answer for an id from another project and one
   * that matches nothing. Everything else a device names - its site, its OID
   * Collection Template, its SNMP Credential Profile, its monitor, its role
   * and labels - is checked by ProjectReferencesService.
   */
  protected override getRelationsCheckedByService(): Array<string> {
    return ["probe"];
  }

  /*
   * A device put in a site with no probe of its own takes the site's
   * default probe (onBeforeCreate, and a move to another site): copied from
   * the site the write names, which its caller may read, and set on the
   * site by someone allowed to. A probe the caller names is asked about as
   * theirs (DatabaseService.checkNamedLists).
   */
  protected override getReferencesFilledFromNamedRecords(): Array<string> {
    return ["probe"];
  }

  /*
   * The device's page in the dashboard: where an incident's or an alert's
   * Resources Affected line links a network device it names
   * (LinkedAffectedResources).
   */
  @CaptureSpan()
  public async getNetworkDeviceLinkInDashboard(
    projectId: ObjectID,
    networkDeviceId: ObjectID,
  ): Promise<URL> {
    const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();

    return URL.fromString(dashboardUrl.toString()).addRoute(
      `/${projectId.toString()}/network-devices/${networkDeviceId.toString()}`,
    );
  }

  /**
   * The four numbers in the summary strip above the device list, in one
   * round trip and one SQL statement.
   *
   * The three status counts partition the fleet exactly — `isReachable` is
   * true, false, or NULL — which is what lets the strip agree with the rows
   * underneath it: the Status chip filters on the same column, so clicking a
   * tile opens exactly the devices it counted.
   *
   * `interfacesDown` is a real SUM over the whole fleet. It used to be
   * computed by fetching every device with a down interface and adding them
   * up in the browser, which was not only slow but WRONG past ten thousand
   * such devices — the fetch was capped, so the tile understated the fleet
   * without saying so.
   */
  @CaptureSpan()
  public async getFleetSummary(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<DeviceFleetSummary> {
    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: {
        projectId: data.projectId,
        isArchived: false,
      },
      select: DEVICE_FLEET_SUMMARY_AGGREGATES,
      props: data.props,
    });

    const row: AggregateRow | undefined = rows[0];

    return {
      devicesUp: AggregateResultUtil.toNumber(row, "devicesUp"),
      devicesDown: AggregateResultUtil.toNumber(row, "devicesDown"),
      devicesPending: AggregateResultUtil.toNumber(row, "devicesPending"),
      interfacesDown: AggregateResultUtil.toNumber(row, "interfacesDown"),
      totalDevices: AggregateResultUtil.toNumber(row, "totalDevices"),
      devicesWithoutSite: AggregateResultUtil.toNumber(
        row,
        "devicesWithoutSite",
      ),
    };
  }

  /**
   * The fleet, counted once: everything the Network Overview and the two
   * summary strips need, from ONE scan of the project's devices.
   *
   * The Overview used to count the fleet four times at once - the health
   * buckets (getHealthGroups), the vendors (getVendorBreakdown), the devices
   * whose SNMP walk is failing (a count of its own) - and the Devices and
   * Sites strips each a fifth time (getFleetSummary): every one a pass over
   * every device of the project, each holding a connection. Here one GROUP
   * BY reads them once, bucketing by the facts the health rule reads AND the
   * vendor, and counting in each bucket its devices, their dark ports, those
   * attached to no site and those answering ping with a failing walk
   * (DeviceHealthAggregation's fleet-scan columns). Then:
   *
   *  - the health buckets are those buckets merged across vendors - exactly
   *    the buckets getHealthGroups returns, in its order;
   *  - the vendors are those buckets merged across health facts, biggest
   *    first; the database orders the buckets by vendor, so a tie of counts
   *    keeps the order getVendorBreakdown broke it by;
   *  - the summary strip's numbers add up over every bucket: up, down and
   *    pending by the bucket's isReachable, as getFleetSummary counts them.
   *
   * The buckets number a few per vendor: tens to hundreds of rows for a
   * fleet of 100,000 devices. NetworkSummaryCache keeps the answer for half
   * a minute, for the Overview and both strips together.
   */
  @CaptureSpan()
  public async getFleetScan(data: {
    projectId: ObjectID;
    now: Date;
    props: DatabaseCommonInteractionProps;
  }): Promise<DeviceFleetScan> {
    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: {
        projectId: data.projectId,
        isArchived: false,
      },
      groupBy: DEVICE_FLEET_SCAN_GROUP_COLUMNS,
      select: DEVICE_FLEET_SCAN_AGGREGATES,
      orderBy: DEVICE_FLEET_SCAN_ORDER,
      parameters: {
        [DEVICE_HEALTH_NOW_PARAMETER]: data.now,
      },
      props: data.props,
    });

    return readDeviceFleetScan(rows);
  }

  /**
   * How many devices of each vendor, biggest first.
   *
   * `GROUP BY vendor` in the database rather than a Map built over every
   * device row in the browser. Unenriched devices — no SNMP walk yet, so no
   * vendor — group under the empty string here and are named by the caller,
   * because "Unknown" is a label rather than a fact about the row.
   */
  @CaptureSpan()
  public async getVendorBreakdown(data: {
    projectId: ObjectID;
    limit: number;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<{ vendor: string; count: number }>> {
    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: {
        projectId: data.projectId,
        isArchived: false,
      },
      groupBy: [DEVICE_VENDOR_GROUP_COLUMN],
      select: [
        {
          expression: `COUNT(*)`,
          alias: "deviceCount",
        },
      ],
      orderBy: [
        // Ties break by name so the list is stable across refreshes.
        { expression: `"deviceCount"`, sortOrder: SortOrder.Descending },
        { expression: `"vendor"`, sortOrder: SortOrder.Ascending },
      ],
      limit: data.limit,
      props: data.props,
    });

    return rows.map((row: AggregateRow) => {
      return {
        vendor: AggregateResultUtil.toStringOrNull(row, "vendor") || "",
        count: AggregateResultUtil.toNumber(row, "deviceCount"),
      };
    });
  }

  /**
   * Which of these addresses already have a device in this project.
   *
   * Answers "is 10.4.2.17 already registered" for the few hundred hosts a
   * discovery sweep actually found, rather than by loading every hostname in
   * the project into a Set and asking the Set.
   *
   * That walk was not just expensive — it was WRONG in the exact scenario it
   * served. It paged `ORDER BY createdAt`, and a bulk discovery import stamps
   * every device it creates with the same `createdAt`: on a fleet of 80,000
   * devices, all 80,000 shared one value, so `LIMIT 10000 OFFSET n` over a
   * single-valued sort key returned an arbitrary, non-deterministic slice per
   * call. Pages overlapped and skipped, and a skipped hostname reads as "not
   * registered" — which creates a duplicate device, the very thing the paging
   * was added to prevent.
   *
   * `hostname` is indexed, so each chunk here is an index lookup.
   */
  @CaptureSpan()
  public async getRegisteredHostnames(data: {
    projectId: ObjectID;
    hostnames: Array<string>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Set<string>> {
    return new Set<string>(
      (
        await this.getDevicesByHostnames({
          projectId: data.projectId,
          hostnames: data.hostnames,
          select: { hostname: true },
          props: data.props,
        })
      ).keys(),
    );
  }

  /**
   * The devices at these addresses, keyed by hostname.
   *
   * The row-returning form of `getRegisteredHostnames`, for callers that need
   * more than "does it exist" — the auto-import engine reads back the device's
   * id and monitoring method to decide whether it also needs a monitor
   * provisioned. Same chunked, indexed lookup; same reason for existing.
   *
   * Two sites can each have a 10.0.0.5 (issue #9677). Given `seenFrom` - a
   * scan's probe, a monitor's probes - each address answers the device those
   * probes see there (Utils/NetworkDevice/DeviceAddressScope), or nothing
   * when the host they see is another site's; devices there they cannot
   * tell apart answer nothing either, and their address is added to
   * `ambiguousHostnames`, since a device is there all the same. Without
   * `seenFrom`, any device at the address answers: the last one read.
   *
   * With `seenFrom`, `seenInto` is given each address that has a device:
   * what the probes see there and why, and every device there (issue
   * #9905).
   */
  @CaptureSpan()
  public async getDevicesByHostnames(data: {
    projectId: ObjectID;
    hostnames: Array<string>;
    select: Select<Model>;
    props: DatabaseCommonInteractionProps;
    seenFrom?: DeviceAddressViewpoint | undefined;
    ambiguousHostnames?: Set<string> | undefined;
    seenInto?: Map<string, AddressSeen<Model>> | undefined;
  }): Promise<Map<string, Model>> {
    const registered: Map<string, Model> = new Map<string, Model>();

    const atHostnames: Map<
      string,
      Array<Model>
    > = await this.getAllDevicesAtHostnames({
      projectId: data.projectId,
      hostnames: data.hostnames,
      // What tells two sites' devices apart, when it is asked.
      select: data.seenFrom
        ? { ...data.select, _id: true, siteId: true, probeId: true }
        : data.select,
      props: data.props,
    });

    if (!data.seenFrom) {
      for (const [hostname, devices] of atHostnames) {
        const last: Model | undefined = devices[devices.length - 1];

        if (last) {
          registered.set(hostname, last);
        }
      }

      return registered;
    }

    const seen: Map<
      string,
      DeviceSeenFrom<Model>
    > = await this.resolveDevicesSeenFrom({
      projectId: data.projectId,
      devicesByAddress: atHostnames,
      seenFrom: data.seenFrom,
    });

    for (const [hostname, match] of seen) {
      if (match.kind === "device") {
        registered.set(hostname, match.device);
      } else if (match.kind === "ambiguous") {
        data.ambiguousHostnames?.add(hostname);
      }

      data.seenInto?.set(hostname, {
        seen: match,
        devices: atHostnames.get(hostname) || [],
      });
    }

    return registered;
  }

  /**
   * Every device at these addresses, by the address each is at as stored,
   * in the order read: two sites can each have a 10.0.0.5 (issue #9677).
   * The chunked, indexed read `getDevicesByHostnames` answers from.
   */
  @CaptureSpan()
  public async getAllDevicesAtHostnames(data: {
    projectId: ObjectID;
    hostnames: Array<string>;
    select: Select<Model>;
    props: DatabaseCommonInteractionProps;
  }): Promise<Map<string, Array<Model>>> {
    const atHostnames: Map<string, Array<Model>> = new Map<
      string,
      Array<Model>
    >();

    const wanted: Array<string> = Array.from(
      new Set<string>(
        data.hostnames.filter((hostname: string): boolean => {
          return Boolean(hostname);
        }),
      ),
    );

    /*
     * Chunked, because the whole list becomes a literal `IN (...)` in the
     * statement text. A scan may cover tens of thousands of addresses
     * (ScanTargetUtil.MAX_SCAN_HOSTS), and a single IN list that long costs
     * more to parse and plan than the lookups it saves.
     */
    for (
      let offset: number = 0;
      offset < wanted.length;
      offset += HOSTNAME_LOOKUP_CHUNK_SIZE
    ) {
      const chunk: Array<string> = wanted.slice(
        offset,
        offset + HOSTNAME_LOOKUP_CHUNK_SIZE,
      );

      const found: Array<Model> = await this.findBy({
        query: {
          projectId: data.projectId,
          hostname: QueryHelper.any(chunk),
        },
        select: {
          ...data.select,
          hostname: true,
        },
        sort: {},
        limit: LIMIT_MAX,
        skip: 0,
        props: data.props,
      });

      for (const device of found) {
        if (device.hostname) {
          const devices: Array<Model> = atHostnames.get(device.hostname) || [];
          devices.push(device);
          atHostnames.set(device.hostname, devices);
        }
      }
    }

    return atHostnames;
  }

  /**
   * The device each address is, seen from a scan's or a monitor's probes
   * (Utils/NetworkDevice/DeviceAddressScope), from every device at it. An
   * address one of whose devices the probes poll is decided by that alone;
   * for the rest, where the probes look is read once, for every site their
   * devices are in.
   */
  @CaptureSpan()
  public async resolveDevicesSeenFrom<T extends Model>(data: {
    projectId: ObjectID;
    devicesByAddress: Map<string, Array<T>>;
    seenFrom: DeviceAddressViewpoint;
  }): Promise<Map<string, DeviceSeenFrom<T>>> {
    const siteKeys: Set<string> = new Set<string>();
    let needsReach: boolean = false;

    for (const devices of data.devicesByAddress.values()) {
      if (
        devices.length === 0 ||
        isDecidedByPolledDevice({
          candidates: devices,
          probeIds: data.seenFrom.probeIds,
        })
      ) {
        continue;
      }

      needsReach = true;

      for (const device of devices) {
        siteKeys.add(getSiteKey(device.siteId));
      }
    }

    /*
     * Read only when some address needs it; an address its probes' own
     * device decides never looks past step 1.
     */
    const reach: ProbeReach = needsReach
      ? await this.readProbeReach({
          projectId: data.projectId,
          probeIds: data.seenFrom.probeIds,
          siteKeys: Array.from(siteKeys),
        })
      : {
          probeIds: getProbeIdKeys(data.seenFrom.probeIds),
          siteKeys: new Set<string>(),
          isKnown: true,
        };

    const seen: Map<string, DeviceSeenFrom<T>> = new Map<
      string,
      DeviceSeenFrom<T>
    >();

    for (const [address, devices] of data.devicesByAddress) {
      seen.set(
        address,
        pickDeviceSeenFrom<T>({
          candidates: devices,
          reach: reach,
          whenReachUnknown: data.seenFrom.whenReachUnknown,
        }),
      );
    }

    return seen;
  }

  /**
   * Where these probes look (issue #9677): the sites asked about that they
   * poll a device in or that name one of them their default probe, and
   * whether they are any site's at all - see DeviceAddressScope. Read as
   * OneUptime and held to the project: a probe another project's devices
   * use says nothing about this one's addresses. Each answer is one
   * indexed "is there one" read.
   */
  @CaptureSpan()
  public async readProbeReach(data: {
    projectId: ObjectID;
    probeIds: Array<ObjectID | string | null | undefined>;
    siteKeys: Array<string>;
  }): Promise<ProbeReach> {
    const probeIds: Array<string> = Array.from(getProbeIdKeys(data.probeIds));

    if (probeIds.length === 0) {
      return toProbeReach({
        probeIds: [],
        sites: [],
        pollsDeviceInASite: false,
        pollsDeviceInNoSite: false,
        isDefaultProbeOfASite: false,
      });
    }

    const pollsDeviceWhere: (query: Query<Model>) => Promise<boolean> = async (
      query: Query<Model>,
    ): Promise<boolean> => {
      const device: Model | null = await this.findOneBy({
        query: {
          ...query,
          projectId: data.projectId,
          probeId: QueryHelper.any(probeIds),
        },
        select: { _id: true },
        props: { isRoot: true },
      });

      return Boolean(device);
    };

    const [pollsDeviceInASite, pollsDeviceInNoSite, siteWithProbeAsDefault]: [
      boolean,
      boolean,
      unknown,
    ] = await Promise.all([
      pollsDeviceWhere({ siteId: QueryHelper.notNull() }),
      pollsDeviceWhere({ siteId: QueryHelper.isNull() }),
      NetworkSiteService.findOneBy({
        query: {
          projectId: data.projectId,
          probeId: QueryHelper.any(probeIds),
        },
        select: { _id: true },
        props: { isRoot: true },
      }),
    ]);

    const namedSiteKeys: Array<string> = Array.from(
      new Set<string>(data.siteKeys.map(getSiteKey)),
    ).filter((siteKey: string): boolean => {
      return siteKey !== NO_SITE_KEY;
    });

    const sites: Array<{
      siteKey: string;
      hasDevicePolled: boolean;
      hasProbeAsDefault: boolean;
    }> = await Promise.all(
      namedSiteKeys.map(
        async (
          siteKey: string,
        ): Promise<{
          siteKey: string;
          hasDevicePolled: boolean;
          hasProbeAsDefault: boolean;
        }> => {
          const siteId: ObjectID = new ObjectID(siteKey);
          const [hasDevicePolled, defaultProbeId]: [boolean, ObjectID | null] =
            await Promise.all([
              pollsDeviceInASite
                ? pollsDeviceWhere({ siteId: siteId })
                : Promise.resolve(false),
              NetworkSiteService.resolveDefaultProbeIdForSite(siteId),
            ]);

          return {
            siteKey: siteKey,
            hasDevicePolled: hasDevicePolled,
            hasProbeAsDefault:
              Boolean(defaultProbeId) &&
              probeIds.includes(toIdKey(defaultProbeId)),
          };
        },
      ),
    );

    return toProbeReach({
      probeIds: probeIds,
      sites: sites,
      pollsDeviceInASite: pollsDeviceInASite,
      pollsDeviceInNoSite: pollsDeviceInNoSite,
      isDefaultProbeOfASite: Boolean(siteWithProbeAsDefault),
    });
  }

  /**
   * How many live devices are attached to each site in the project — one row
   * per site that has any, counted in the database.
   *
   * The Sites page's hierarchy tree used to work this out by fetching every
   * device in the project and tallying `siteId` in the browser. Capped at
   * LIMIT_PER_PROJECT, that is not slow so much as WRONG: on a fleet of
   * 80,000 devices across 1,188 sites it returned an arbitrary 10,000 of them
   * — no ORDER BY, so which 10,000 was up to Postgres — and every store in the
   * tree read "8 devices" when it had 65.
   *
   * Sites with no devices are simply absent, which is what the caller's
   * `count || 0` already assumed.
   */
  @CaptureSpan()
  public async getDeviceCountsBySite(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<{ siteId: string; deviceCount: number }>> {
    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: {
        projectId: data.projectId,
        isArchived: false,
        siteId: QueryHelper.notNull(),
      },
      groupBy: [
        {
          expression: `"NetworkDevice"."siteId"`,
          alias: "siteId",
        },
      ],
      select: [
        {
          expression: `COUNT(*)`,
          alias: "deviceCount",
        },
      ],
      props: data.props,
    });

    const counts: Array<{ siteId: string; deviceCount: number }> = [];

    for (const row of rows) {
      const siteId: string | null = AggregateResultUtil.toStringOrNull(
        row,
        "siteId",
      );

      if (!siteId) {
        continue;
      }

      counts.push({
        siteId: siteId,
        deviceCount: AggregateResultUtil.toNumber(row, "deviceCount"),
      });
    }

    return counts;
  }

  /**
   * Device health, bucketed by the discriminating columns and broken down by
   * site — the input a per-site rollup needs, without reading the devices.
   *
   * The buckets are NOT verdicts: they are the raw facts
   * `DeviceHealthStateUtil` classifies, so the caller runs the one real
   * classifier over a few hundred buckets instead of eighty thousand rows.
   * See DeviceHealthAggregation for why the rule is not reimplemented in SQL.
   */
  @CaptureSpan()
  public async getHealthGroups(data: {
    projectId: ObjectID;
    // Restricts to devices attached to a site. Off by default.
    onlyAttachedToSite?: boolean | undefined;
    groupBySite: boolean;
    now: Date;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<DeviceHealthGroup>> {
    const query: Query<Model> = {
      projectId: data.projectId,
      isArchived: false,
    };

    if (data.onlyAttachedToSite) {
      query.siteId = QueryHelper.notNull();
    }

    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: query,
      groupBy: data.groupBySite
        ? DEVICE_HEALTH_GROUP_COLUMNS_BY_SITE
        : DEVICE_HEALTH_GROUP_COLUMNS,
      select: DEVICE_HEALTH_AGGREGATES,
      orderBy: DEVICE_HEALTH_GROUP_ORDER,
      parameters: {
        [DEVICE_HEALTH_NOW_PARAMETER]: data.now,
      },
      props: data.props,
    });

    return rows.map(parseDeviceHealthGroup);
  }

  /**
   * Health buckets for the devices attached to a specific set of sites — the
   * subtree read the persisted rollup engine runs on.
   *
   * Not broken down by site: the caller wants one verdict for the whole
   * subtree, so bucketing across all of it produces the fewest rows that can
   * still answer the question.
   */
  @CaptureSpan()
  public async getHealthGroupsForSites(data: {
    projectId: ObjectID;
    siteIds: Array<ObjectID>;
    /*
     * Whether each bucket is labelled with the site it came from. The site
     * rollup engine wants one verdict for the whole subtree and does not care
     * (fewer buckets); the hierarchy drill-down needs a breakdown per site.
     */
    groupBySite?: boolean | undefined;
    /*
     * Whether each bucket says when its first device on the freshness
     * fallback goes stale (DeviceHealthGroup.freshUntil): the site rollup
     * engine schedules its next rollup by it (#12374).
     */
    withFreshUntil?: boolean | undefined;
    now: Date;
    props: DatabaseCommonInteractionProps;
  }): Promise<Array<DeviceHealthGroup>> {
    if (data.siteIds.length === 0) {
      return [];
    }

    const rows: Array<AggregateRow> = await this.aggregateBy({
      query: {
        projectId: data.projectId,
        siteId: QueryHelper.any(data.siteIds),
        isArchived: false,
      },
      groupBy: data.groupBySite
        ? DEVICE_HEALTH_GROUP_COLUMNS_BY_SITE
        : DEVICE_HEALTH_GROUP_COLUMNS,
      select: data.withFreshUntil
        ? DEVICE_ROLLUP_AGGREGATES
        : DEVICE_HEALTH_AGGREGATES,
      orderBy: DEVICE_HEALTH_GROUP_ORDER,
      parameters: {
        [DEVICE_HEALTH_NOW_PARAMETER]: data.now,
      },
      props: data.props,
    });

    return rows.map(parseDeviceHealthGroup);
  }

  /*
   * The provenance FK uses RESTRICT as a final race backstop: PostgreSQL must
   * never silently remove an active monitor with its device. An ordinary
   * service deletion therefore authorizes and resolves the exact device rows
   * first, then deletes their automatic monitors through MonitorService so
   * Monitor delete permissions, workspace cleanup, workflows, audit,
   * realtime, and billing hooks all run before the devices are removed.
   *
   * POLICY-OWNED MONITORS ARE HANDLED SEPARATELY, and deliberately so. A
   * monitor a Network Alert Policy provisioned is system-managed — the API
   * can neither set nor clear its `networkAlertPolicyId` — so nobody chose
   * it individually and nobody should need monitor-delete permission on it
   * individually to remove the device it describes. They are excluded from
   * the caller-authorized preflight below and removed as root by the engine,
   * once every device in the request has cleared that preflight.
   */
  @CaptureSpan()
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<Model>,
  ): Promise<OnDelete<Model>> {
    /*
     * The devices the delete removes - the ones the caller may delete, in the
     * delete's own window - and the delete held to them, so the monitors
     * cleaned up below are those of the devices that go.
     */
    const devices: Array<Model> = await this.findRowsAndHoldDeleteToThem(
      deleteBy,
      {
        _id: true,
        projectId: true,
        // Whose trap receivers take their SNMPv3 users (onDeleteSuccess).
        probeId: true,
        // Their sites are rolled up again once they are gone (onDeleteSuccess).
        siteId: true,
      },
    );

    const countAutomaticMonitors: (
      query: Query<Monitor>,
    ) => Promise<number> = async (query: Query<Monitor>): Promise<number> => {
      return (
        await MonitorService.countBy({
          query,
          props: { isRoot: true },
        })
      ).toNumber();
    };
    const cleanupPlans: Array<{
      automaticMonitorQuery: Query<Monitor>;
      monitorDeleteProps: DatabaseCommonInteractionProps;
      monitorCount: number;
    }> = [];

    /*
     * Preflight every device in the bulk request before deleting the first
     * monitor. Otherwise a later inaccessible device could abort the request
     * after earlier devices had already lost their automatic monitors.
     */
    for (const device of devices) {
      if (!device.id || !device.projectId) {
        continue;
      }

      const automaticMonitorQuery: Query<Monitor> = {
        projectId: device.projectId,
        autoProvisionedNetworkDeviceId: device.id,
        /*
         * Rule-provisioned and hand-made monitors only. A policy's monitors
         * go through the engine as root (see the hook comment), so requiring
         * the caller's permission on them here would refuse a device delete
         * over rows the caller never chose to own.
         */
        networkAlertPolicyId: QueryHelper.isNull(),
      };
      const monitorDeleteProps: DatabaseCommonInteractionProps = {
        ...deleteBy.props,
        tenantId: device.projectId,
      };
      const monitorCount: number = await countAutomaticMonitors(
        automaticMonitorQuery,
      );

      if (monitorCount === 0) {
        continue;
      }

      /*
       * Prove access BEFORE deleting anything. Without this preflight an
       * access-control query could delete only the monitors visible to the
       * caller before the RESTRICT constraint rejects the device deletion,
       * leaving a partially cleaned-up request. The authorized query is a
       * subset of automaticMonitorQuery, so equal counts prove that it covers
       * the full set at this instant.
       */
      const authorizedMonitorQuery: Query<Monitor> =
        await ModelPermission.checkDeleteQueryPermission(
          Monitor,
          automaticMonitorQuery,
          monitorDeleteProps,
        );
      const authorizedMonitorCount: number = await countAutomaticMonitors(
        authorizedMonitorQuery,
      );

      if (authorizedMonitorCount !== monitorCount) {
        throw new NotAuthorizedException(
          "You do not have permission to delete every auto-provisioned monitor linked to this Network Device.",
        );
      }

      cleanupPlans.push({
        automaticMonitorQuery,
        monitorDeleteProps,
        monitorCount,
      });
    }

    /*
     * Every device in the request has now proved the caller may delete its
     * ordinary automatic monitors, so nothing after this point can throw for
     * an authorization reason. That is the moment to remove the policy-owned
     * monitors: doing it earlier would let a later device's failed preflight
     * abort the request after a policy's monitors — and their incident
     * history — were already gone from devices that then survived.
     */
    const devicesByProjectId: Map<string, Array<ObjectID>> = new Map<
      string,
      Array<ObjectID>
    >();

    for (const device of devices) {
      if (!device.id || !device.projectId) {
        continue;
      }

      const key: string = device.projectId.toString();
      const deviceIds: Array<ObjectID> = devicesByProjectId.get(key) || [];
      deviceIds.push(device.id);
      devicesByProjectId.set(key, deviceIds);
    }

    for (const [projectIdString, deviceIds] of devicesByProjectId) {
      await NetworkAlertPolicyEngineService.deletePolicyMonitorsForDevices({
        projectId: new ObjectID(projectIdString),
        deviceIds: deviceIds,
      });
    }

    for (const cleanupPlan of cleanupPlans) {
      /*
       * LIMIT_MAX is a per-service-call cap, not a lifecycle cap. Always
       * delete from offset zero because each successful batch shrinks the
       * result set. Recount as root after every batch: a permission change or
       * concurrent inaccessible insert must fail closed, with the FK's
       * RESTRICT policy remaining the last guard before device deletion.
       */
      let remainingMonitorCount: number = cleanupPlan.monitorCount;
      while (remainingMonitorCount > 0) {
        await MonitorService.deleteBy({
          query: cleanupPlan.automaticMonitorQuery,
          limit: LIMIT_MAX,
          skip: 0,
          props: cleanupPlan.monitorDeleteProps,
        });

        const previousMonitorCount: number = remainingMonitorCount;
        remainingMonitorCount = await countAutomaticMonitors(
          cleanupPlan.automaticMonitorQuery,
        );

        if (remainingMonitorCount >= previousMonitorCount) {
          throw new NotAuthorizedException(
            "Could not delete every auto-provisioned monitor linked to this Network Device.",
          );
        }
      }
    }

    // Held to the devices read above (findRowsAndHoldDeleteToThem).
    return {
      deleteBy: deleteBy,
      carryForward: {
        probeIdByDeviceId: Object.fromEntries(
          devices.map((device: Model): [string, string | null] => {
            return [
              device.id?.toString() || "",
              device.probeId?.toString() || null,
            ];
          }),
        ),
        devices: devices,
      } as DeviceDeleteCarryForward,
    };
  }

  /*
   * A device gone takes its SNMPv3 credentials with it - and its addresses
   * from a credential other devices share - from its probe's trap receiver
   * at the probe's next ask (SnmpTrapReceiverUsersGeneration, #12308). Only
   * the devices the delete removed. Never fatal: they are gone.
   *
   * And it no longer votes in its site's rollup, and no status change says
   * so: the stale-rollup sweep used to catch it within ten minutes, by
   * rolling every site up again (#12374). The sites of the devices the
   * delete removed, and the sites above them, are marked due for their
   * project's rollup job. Never fails the delete either.
   */
  @CaptureSpan()
  protected override async onDeleteSuccess(
    onDelete: OnDelete<Model>,
    itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<Model>> {
    const carryForward: DeviceDeleteCarryForward | null =
      (onDelete.carryForward as DeviceDeleteCarryForward | null) || null;
    const probeIdByDeviceId: Record<string, string | null> =
      carryForward?.probeIdByDeviceId || {};

    await SnmpTrapReceiverUsersGeneration.bumpProbes(
      itemIdsBeforeDelete.map((deviceId: ObjectID): string | null => {
        return probeIdByDeviceId[deviceId.toString()] || null;
      }),
    );

    try {
      await NetworkSiteService.requestRollupsForSitesAndAncestors(
        sitesOfDevices({
          devices: carryForward?.devices || [],
          onlyIds: itemIdsBeforeDelete,
        }),
      );
    } catch (error) {
      logger.error(
        `Error in NetworkDeviceService.onDeleteSuccess marking the sites of removed devices due: ${error}`,
      );
    }

    return onDelete;
  }

  /*
   * The FK behind `probeId` only requires the Probe row to exist. Probe ids
   * reach the server from the browser — the device create form, the settings
   * page and the bulk "Set probe" action all post one — so without this
   * check a device can be pointed at another project's probe, and that probe
   * then claims it on its next poll: it reads the device's hostname and its
   * SNMP credentials, and reports status back into this project. That is a
   * cross-tenant read of both configuration and network position.
   *
   * A GLOBAL probe has no project and is attachable anywhere, so this
   * delegates to ProbeService rather than comparing projectIds — the same
   * predicate that decides which probes a monitor may use.
   *
   * `claimDevicesForPolling` re-checks the pairing in SQL as a backstop, for
   * rows written before this guard existed. Both halves are load-bearing:
   * this one gives the operator an error at the point of the mistake, the
   * other one makes a stale row unpollable rather than merely unwritable.
   */
  @CaptureSpan()
  private async assertProbeIsAttachableToProject(data: {
    probeId: ObjectID;
    projectId: ObjectID | undefined;
  }): Promise<void> {
    if (!data.projectId) {
      return;
    }

    const isAttachable: boolean = await ProbeService.isProbeAttachableToProject(
      {
        probeId: data.probeId,
        projectId: data.projectId,
      },
    );

    if (!isAttachable) {
      throw new BadDataException(
        "Probe not found or it does not belong to this project.",
      );
    }
  }

  /*
   * The site's default probe, resolved for a device that is landing in that
   * site without one of its own — this site's `probeId`, or the nearest
   * ancestor that has one.
   *
   * Returns null rather than throwing when the inherited probe is not
   * attachable to the device's project. A site row written before the
   * tenancy guards existed must not be able to fail an unrelated device
   * write; the honest outcome is that the device is created with NO probe
   * (it reads Pending, and the operator picks one) rather than silently
   * copying another project's probe onto it.
   */
  @CaptureSpan()
  private async resolveInheritedSiteProbeId(data: {
    siteId: ObjectID;
    projectIds: Array<ObjectID>;
  }): Promise<ObjectID | null> {
    const inheritedProbeId: ObjectID | null =
      await NetworkSiteService.resolveDefaultProbeIdForSite(data.siteId);

    if (!inheritedProbeId) {
      return null;
    }

    for (const projectId of data.projectIds) {
      const isAttachable: boolean =
        await ProbeService.isProbeAttachableToProject({
          probeId: inheritedProbeId,
          projectId: projectId,
        });

      if (!isAttachable) {
        logger.error(
          `Network site ${data.siteId.toString()} names default probe ${inheritedProbeId.toString()}, which is not attachable to project ${projectId.toString()}. Not inheriting it; the device is left without a probe.`,
        );
        return null;
      }
    }

    return inheritedProbeId;
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    /*
     * The site, the OID Collection Template, the SNMP Credential Profile, the
     * monitor and the rest must be the project's own: a device pointed at
     * another project's site would drive rollup writes there, its template
     * would ship that project's OIDs to this project's probe, and its profile
     * would put that project's credentials on the wire. Both spellings of
     * each are read (the dashboard posts the relation, not the id column).
     */
    await super.onBeforeCreate(createBy);

    normalizeMacAddressOnWrite(
      createBy.data as unknown as Record<string, unknown>,
    );

    normalizeOtherAddressesOnWrite(
      createBy.data as unknown as Record<string, unknown>,
    );

    /*
     * A device added without a name is named after its address. The Add
     * Device form asks for the address first and leaves the name optional,
     * and the same rule here means a device created through the API is named
     * the same way rather than refused (the required-name check runs after
     * this hook). A payload with neither is left for that check to name.
     */
    fillDeviceNameOnCreate(createBy.data);

    // The name a discovery import created the device under, and from where.
    recordDiscoveredNameOnCreate(
      createBy.data as unknown as Record<string, unknown>,
    );

    // What the scan it is imported from read about it, and nothing else.
    sanitizeDiscoveredDetailsOnCreate(
      createBy.data as unknown as Record<string, unknown>,
    );

    /*
     * The maker the lists file it under, from what it is created with: the
     * Discovered Devices list's maker for a device imported from that list,
     * a scan's reading of its SNMP identity for one imported from a scan
     * (issue #9363). Whatever a create sends there is the server's to
     * replace (a computed column), so it is worked out here every time.
     */
    (createBy.data as unknown as Record<string, unknown>)["manufacturer"] =
      getStoredNetworkDeviceManufacturer(createBy.data) || undefined;

    const siteId: ObjectID | null = readSiteIdFromData(
      createBy.data as unknown as Record<string, unknown>,
    );

    /*
     * DatabaseService stamps the tenant column AFTER this hook runs, so a
     * device created from the dashboard reaches here with `projectId` still
     * unset and only `props.tenantId` to go on. The guards below are the
     * tenancy boundary of polling, so they must not be skipped for the one
     * write shape every UI create takes.
     */
    const createProjectId: ObjectID | undefined =
      RelationIdUtil.readConsistent(
        createBy.data as unknown as Record<string, unknown>,
        ["projectId", "project"],
        "Project",
      ) ||
      createBy.props.tenantId ||
      undefined;

    const createProbeId: ObjectID | null = readProbeIdFromData(
      createBy.data as unknown as Record<string, unknown>,
    );

    if (createProbeId) {
      await this.assertProbeIsAttachableToProject({
        probeId: createProbeId,
        projectId: createProjectId,
      });
    }

    /*
     * Read, and for conflicting spellings refused, even though the generic
     * check above has already checked the profile is the project's.
     */
    readSnmpCredentialProfileIdFromData(
      createBy.data as unknown as Record<string, unknown>,
    );

    const createOidTemplateId: ObjectID | null = readOidTemplateIdFromData(
      createBy.data as unknown as Record<string, unknown>,
    );

    if (createBy.data.snmpOids !== undefined) {
      // Same budget rule as onBeforeUpdate: the tight cap is what linking costs.
      createBy.data.snmpOids = SnmpOidListUtil.validateOidList(
        createBy.data.snmpOids,
        {
          max: createOidTemplateId
            ? MAX_DEVICE_SPECIFIC_OIDS
            : MAX_EFFECTIVE_OIDS_PER_DEVICE,
          label: "Device-Specific Health OIDs",
        },
      );
    }

    if (createBy.data.snmpTables !== undefined) {
      createBy.data.snmpTables = SnmpTableListUtil.validateTableList(
        createBy.data.snmpTables,
        {
          max: MAX_DEVICE_SPECIFIC_TABLES,
          label: "Device-Specific SNMP Tables",
        },
      );
    }

    /*
     * The monitor is NOT required. Discovery import is why: a subnet sweep
     * finds ping-only hosts in bulk and there is no monitor to bind them to
     * yet. Such a device is still worth recording — it belongs to a site,
     * carries labels, and appears on the topology map — and its status reads
     * Pending, tagged "No monitor", which is exactly true until somebody
     * points a monitor at it.
     *
     * But any binding that IS supplied is the project's own, whatever the
     * monitoring method - the generic check above saw to that, for a
     * Probe-method create as much as a monitor-backed one: a Probe device may
     * legitimately carry a monitorId (NetworkSiteService.onMonitorStatusChanged
     * stamps from it), and a nested select through the relation reads that
     * monitor's configuration. Conflicting spellings are still refused here.
     */
    readMonitorIdFromData(createBy.data as unknown as Record<string, unknown>);

    if (
      NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
        createBy.data.monitoringMethod,
      )
    ) {
      /*
       * Not a preference: nothing polls a monitor-backed device — its bound
       * monitor's status is its status — so leaving polling on would queue
       * a poll whose verdict nothing may read. claimDevicesForPolling
       * refuses these rows too — this is the half that keeps the column
       * honest for anything reading it.
       */
      createBy.data.isPollingEnabled = false;
    } else if (siteId && !createProbeId) {
      /*
       * Site default probe, COPIED AT WRITE.
       *
       * This is what lets an operator register a device with a name and an
       * address and nothing else: the site (or the nearest ancestor site
       * that names one) supplies the probe, and the device polls from its
       * first cycle instead of sitting Pending until somebody notices the
       * empty field.
       *
       * Copied, not read through, and that distinction is the whole design.
       * Nothing re-reads the site later, so editing a site's default probe
       * decides where FUTURE devices poll from and never re-points a fleet
       * that is already polling — a read-through default would turn one
       * dropdown change into a silent migration of every device in the
       * subtree onto a probe that may not even reach them.
       *
       * A device that names its own probe keeps it: `createProbeId` above is
       * the caller's explicit choice and always wins.
       */
      const inheritedProbeId: ObjectID | null =
        await this.resolveInheritedSiteProbeId({
          siteId: siteId,
          projectIds: createProjectId ? [createProjectId] : [],
        });

      if (inheritedProbeId) {
        RelationIdUtil.stamp(
          createBy.data as unknown as Record<string, unknown>,
          PROBE_KEYS,
          inheritedProbeId,
        );
      }
    }

    return { createBy, carryForward: null };
  }

  /*
   * Owner/label rules fire whenever a device is created — manually or via
   * subnet discovery import. Applied out-of-band: rule failures must never
   * fail device creation. Site auto-assignment rides the same chain: a
   * device created without a site is matched against the project's
   * NetworkSiteAssignmentRules, and a device created directly into a site
   * refreshes that site's rollup.
   */
  @CaptureSpan()
  protected override async onCreateSuccess(
    _onCreate: OnCreate<Model>,
    createdItem: Model,
  ): Promise<Model> {
    if (createdItem.projectId && createdItem.id) {
      Promise.resolve()
        .then(async () => {
          await NetworkDeviceLabelRuleEngineService.applyRulesToNetworkDevice(
            createdItem,
          );
        })
        .then(async () => {
          await NetworkDeviceOwnerRuleEngineService.applyRulesToNetworkDevice(
            createdItem,
          );
        })
        .then(async () => {
          /*
           * `site` (relation) or `siteId` (column) - a device created from
           * the dashboard carries only the former.
           */
          const createdSiteId: ObjectID | null =
            createdItem.siteId || createdItem.site?.id || null;

          if (createdSiteId) {
            await NetworkSiteService.requestRollupsForSitesAndAncestors([
              { projectId: createdItem.projectId!, siteId: createdSiteId },
            ]);
          } else {
            await this.applySiteAssignmentRulesToDevice(createdItem.id!);
          }
        })
        .then(async () => {
          /*
           * A device created monitor-backed adopts its monitor's CURRENT
           * status right away rather than waiting for that monitor's next
           * status CHANGE. Skipped for Probe devices, which are judged by
           * their own poll.
           */
          if (
            NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
              createdItem.monitoringMethod,
            )
          ) {
            await this.refreshStampedMonitorStatus({
              deviceId: createdItem.id!,
              clearWhenNotMonitorBacked: false,
            });
          }
        })
        .then(async () => {
          /*
           * LAST, and that ordering is the whole point. A Network Alert
           * Policy can be scoped by site, by role and by LABEL, and the
           * label and site links above are what put those on a newly
           * imported device — a discovery import arrives with neither. Asking
           * the policy engine before they land would reconcile the device
           * against a scope it does not match yet, provision nothing, and
           * leave the device uncovered until the five-minute sweep.
           */
          await NetworkAlertPolicyEngineService.reconcileDevice({
            projectId: createdItem.projectId!,
            deviceId: createdItem.id!,
          });
        })
        .catch((error: Error) => {
          logger.error(
            `Error applying network device rules in NetworkDeviceService.onCreateSuccess: ${error}`,
            {
              projectId: createdItem.projectId?.toString(),
              networkDeviceId: createdItem.id?.toString(),
            } as LogAttributes,
          );
        });
    }
    /*
     * Once its columns are written: its probe polls for it within seconds,
     * not at its next fallback poll (#12300).
     */
    ProbePendingWorkHints.markPendingWithoutWaiting(
      createdItem.probeId,
      ProbePendingWorkFeature.NetworkDevices,
    );

    /*
     * Its SNMPv3 credentials - its own, its profile's or its site's, with
     * its addresses - are its probe's trap receiver's from the probe's next
     * ask (SnmpTrapReceiverUsersGeneration, #12308). Never throws.
     */
    await SnmpTrapReceiverUsersGeneration.bumpProbes([createdItem.probeId]);

    return createdItem;
  }

  /*
   * Capture the previous state of every matched device when an update
   * touches siteId (so onUpdateSuccess can refresh the OLD site's rollup as
   * well as the new one), touches one of the columns site assignment rules
   * match on (so onUpdateSuccess can tell a real rename from the identical
   * sysName the SNMP walk rewrites on every poll), or touches
   * monitoringMethod (so onUpdateSuccess can tell a real Monitor -> Probe
   * transition from a form re-sending the method the device already has).
   * The same read feeds the tenancy guards on the site, monitor and OID
   * template references.
   */
  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<Model>,
  ): Promise<OnUpdate<Model>> {
    /*
     * The site, monitor, OID Collection Template, SNMP Credential Profile and
     * the rest an update adds must be the project's own, for every project
     * the update touches (see onBeforeCreate for why each one matters). Ids
     * the matched devices already hold are left alone, so a device saved
     * before this check stays editable.
     */
    await super.onBeforeUpdate(updateBy);

    const dataKeys: Array<string> = Object.keys(updateBy.data || {});

    /*
     * Above the early return, like the id guards below it: a malformed
     * MAC is refused on every write shape, not only on the ones that
     * happen to need the snapshot.
     */
    normalizeMacAddressOnWrite(
      updateBy.data as unknown as Record<string, unknown>,
    );

    normalizeOtherAddressesOnWrite(
      updateBy.data as unknown as Record<string, unknown>,
    );

    /*
     * Above the early return too, for the same reason. Only the server
     * writes these columns after create (the rename pass, as root; see
     * NetworkDevice.discoveredName), but a root write is held to the same
     * four sources.
     */
    normalizeDiscoveredNameSourceOnWrite(
      updateBy.data as unknown as Record<string, unknown>,
    );

    /*
     * Switching a device to monitor-backed turns polling off with it. The
     * two are one decision, not two: a monitor-backed device's health is
     * its bound monitor's, so leaving the flag on would queue a poll per
     * interval whose verdict nothing may read. The way back is the mirror
     * image — onUpdateSuccess restores polling on a real Monitor -> Probe
     * transition, per device, once the write has committed.
     */
    const isMethodWrite: boolean = dataKeys.includes("monitoringMethod");
    /*
     * An update payload is a QueryDeepPartialEntity, so a column can hold a
     * raw value OR a SQL-expression function. Only a plain string is a
     * method we can reason about; anything else falls through to the Probe
     * default, which changes nothing.
     */
    const writtenMethod: unknown = (
      updateBy.data as unknown as Record<string, unknown>
    )["monitoringMethod"];
    const becomesMonitorBacked: boolean =
      isMethodWrite &&
      typeof writtenMethod === "string" &&
      NetworkDeviceMonitoringMethodUtil.isMonitorBacked(writtenMethod);

    if (becomesMonitorBacked) {
      /*
       * Only the polling flag is forced onto the payload, deliberately. The
       * poll residue the device carries over from its probe-polled days has to go
       * too, but the column-permission check runs on this payload AFTER the
       * hook, and those columns are updatable by fewer roles than
       * monitoringMethod is — so adding them here would turn a project
       * member's legitimate switch into a permission failure.
       * onUpdateSuccess clears them as root once the transition has
       * committed; see pollResidueReset.
       */
      updateBy.data.isPollingEnabled = false;
    }

    /*
     * Turning polling back ON is the other direction, and it has to be
     * refused rather than quietly ignored: claimDevicesForPolling skips
     * monitor-backed rows whatever this column says, so a device left with
     * the flag on would read "polling enabled" in the UI forever while
     * nothing ever polled it. Only checked when the payload actually asks
     * for it, so the ordinary update path costs no extra query.
     */
    const isPollingTurnOn: boolean =
      !becomesMonitorBacked &&
      dataKeys.includes("isPollingEnabled") &&
      updateBy.data.isPollingEnabled === true;

    /*
     * Read — and, for conflicting spellings, refused — before the early
     * return below, so a payload that points `monitorId` and `monitor` at
     * different rows is rejected on every write shape rather than only on
     * the ones that happen to need the snapshot. Null means the write
     * unbinds the monitor, or does not mention it; neither needs a lookup.
     */
    const newMonitorId: ObjectID | null = readMonitorIdFromData(
      updateBy.data as unknown as Record<string, unknown>,
    );

    /*
     * Read here, above the early return, for the same reason the monitor id
     * is: a payload that points `probeId` and `probe` (or the two credential
     * profile spellings) at different rows is a contradiction, and it is
     * refused on every write shape rather than only on the ones that happen
     * to need the snapshot below.
     */
    const newProbeId: ObjectID | null = readProbeIdFromData(
      updateBy.data as unknown as Record<string, unknown>,
    );
    readSnmpCredentialProfileIdFromData(
      updateBy.data as unknown as Record<string, unknown>,
    );

    const isSiteChange: boolean = isSiteWrite(dataKeys);
    const isIdentityChange: boolean = SITE_RULE_IDENTITY_COLUMNS.some(
      (column: string) => {
        return dataKeys.includes(column);
      },
    );
    /*
     * The OID writes have to get past this return too, and that is the whole
     * reason they are named here.
     *
     * The early return exists so a write that changes neither site nor
     * identity skips a read it does not need — but linking a template and
     * editing snmpOids are EXACTLY such writes, so a guard placed below the
     * return would be dead code on the only path it exists for. Both need the
     * read: the tenancy check needs each matched device's projectId, and the
     * OID cap needs to know whether the device is linked to a template.
     *
     * `!== undefined` rather than truthiness for the OID list: every poll
     * writes device columns through this path (NetworkInventoryUtil), and an
     * explicit empty array is a legitimate "collect nothing device-specific"
     * edit.
     */
    const isOidTemplateChange: boolean = RelationIdUtil.isWritten(
      dataKeys,
      OID_TEMPLATE_KEYS,
    );
    const isDeviceOidsChange: boolean = updateBy.data.snmpOids !== undefined;
    /*
     * The polling tenancy pair, named in the early return for exactly the
     * reason the OID template is: assigning a probe or a credential profile
     * changes neither site nor identity, so a guard placed below the return
     * would be dead code on the only writes it exists for — the settings
     * page's Monitoring section and the device-list bulk actions, which post
     * precisely these columns and nothing else.
     */
    const isProbeChange: boolean = RelationIdUtil.isWritten(
      dataKeys,
      PROBE_KEYS,
    );
    const isSnmpCredentialProfileChange: boolean = RelationIdUtil.isWritten(
      dataKeys,
      PROFILE_KEYS,
    );

    /*
     * One snapshot read serves every guard and carry-forward below, and the
     * SNMP walk's per-poll column writes — the hot path through here — need
     * none of them. Binding a monitor is on the list for the same reason the
     * OID template is: it is exactly the write shape that changes neither
     * site nor identity, so a tenancy guard placed below a narrower return
     * would never run on the only write it exists for.
     */
    /*
     * The alert-policy axes ride the same return, and for the same reason
     * the OID template does: re-labelling a device or moving it to a role
     * changes neither its site nor its identity, so a snapshot taken below a
     * narrower return would be absent on exactly the writes onUpdateSuccess
     * needs it for. See isAlertPolicyRelevantWrite.
     */
    const isAlertPolicyChange: boolean = isAlertPolicyRelevantWrite(dataKeys);

    /*
     * A write of the polling interval moves the moment a device on the
     * freshness fallback goes stale, which its site's next rollup is set by
     * (#12374): onUpdateSuccess marks the devices' sites due, and needs the
     * snapshot to know them.
     */
    const isRollupInputChange: boolean = isRollupInputWrite(dataKeys);

    /*
     * Validated ABOVE the early return below, which a tables-only write
     * would otherwise take straight past this check - the dead-guard trap
     * the OID writes above describe. Unlike the OID cap, the table cap needs
     * no read: it does not change with linking, because a template's tables
     * and a device's own are capped separately and the two caps already
     * compose to what one device walks.
     */
    if (updateBy.data.snmpTables !== undefined) {
      updateBy.data.snmpTables = SnmpTableListUtil.validateTableList(
        updateBy.data.snmpTables as Array<SnmpTableDefinition>,
        {
          max: MAX_DEVICE_SPECIFIC_TABLES,
          label: "Device-Specific SNMP Tables",
        },
      );
    }

    if (
      !isMethodWrite &&
      !isPollingTurnOn &&
      !newMonitorId &&
      !isSiteChange &&
      !isIdentityChange &&
      !isOidTemplateChange &&
      !isDeviceOidsChange &&
      !isProbeChange &&
      !isSnmpCredentialProfileChange &&
      !isAlertPolicyChange &&
      !isRollupInputChange
    ) {
      return { updateBy, carryForward: null };
    }

    const previousDevices: Array<Model> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        projectId: true,
        siteId: true,
        hostname: true,
        name: true,
        sysName: true,
        // An identity column too; shouldReapplySiteAssignmentRules compares it.
        dnsName: true,
        /*
         * Whether the device already has a probe. The site-default
         * inheritance below must never overwrite one, and this column is
         * the only way to tell "no probe yet" from "a probe the operator
         * chose" once the write has committed.
         */
        probeId: true,
        // Decide which OID budget applies below, and whether a link would truncate.
        oidTemplateId: true,
        snmpOids: true,
        // The polling guard and the method transition both need the OLD method.
        monitoringMethod: true,
      });

    if (isPollingTurnOn) {
      const isTargetMonitorBacked: boolean = previousDevices.some(
        (target: Model) => {
          return NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
            target.monitoringMethod,
          );
        },
      );

      // Unless the same write is moving it back to Probe, which is allowed.
      if (isTargetMonitorBacked && !(isMethodWrite && !becomesMonitorBacked)) {
        throw new BadDataException(
          "This device is monitor-backed, so there is nothing to poll — its bound monitor's status is its status. Switch its monitoring method to Probe first.",
        );
      }
    }

    /*
     * Which of the matched devices were monitor-backed BEFORE this write.
     * Only recorded on a method write, because only a method write can be a
     * transition; see DeviceUpdateCarryForward for what onUpdateSuccess does
     * with it and why the payload alone is not enough.
     */
    let wasMonitorBackedByDeviceId: Record<string, boolean> | undefined =
      undefined;

    if (isMethodWrite) {
      wasMonitorBackedByDeviceId = {};

      for (const previousDevice of previousDevices) {
        if (!previousDevice.id) {
          continue;
        }

        wasMonitorBackedByDeviceId[previousDevice.id.toString()] =
          NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
            previousDevice.monitoringMethod,
          );
      }
    }

    const newSiteId: ObjectID | null = readSiteIdFromData(
      updateBy.data as unknown as Record<string, unknown>,
    );

    const newOidTemplateId: ObjectID | null = readOidTemplateIdFromData(
      updateBy.data as unknown as Record<string, unknown>,
    );

    /*
     * The probe on the UPDATE path - the site, monitor, template and
     * credential profile were checked by the generic check above. A device
     * created clean and then re-pointed with a plain update is the same
     * breach as one created that way. One check per distinct project in the
     * matched set: a single updateBy can span projects when a root caller
     * issues it, and the payload names ONE probe for all of them.
     *
     * A clear (null) points at nothing and has nothing to check.
     */
    const distinctProjectIds: Array<ObjectID> = [];
    const seenProjectIds: Set<string> = new Set();

    for (const previousDevice of previousDevices) {
      if (
        !previousDevice.projectId ||
        seenProjectIds.has(previousDevice.projectId.toString())
      ) {
        continue;
      }
      seenProjectIds.add(previousDevice.projectId.toString());
      distinctProjectIds.push(previousDevice.projectId);
    }

    for (const projectId of distinctProjectIds) {
      if (newProbeId) {
        await this.assertProbeIsAttachableToProject({
          probeId: newProbeId,
          projectId: projectId,
        });
      }
    }

    await this.applySiteDefaultProbeOnMove({
      updateBy: updateBy,
      previousDevices: previousDevices,
      distinctProjectIds: distinctProjectIds,
      newSiteId: newSiteId,
      isProbeChange: isProbeChange,
      isMethodWrite: isMethodWrite,
      becomesMonitorBacked: becomesMonitorBacked,
    });

    /*
     * How many OIDs a device may carry of its own.
     *
     * The tight budget is a consequence of ADOPTING a template, not a
     * retroactive limit on every device that already exists. A device with no
     * template collects only its own list, so its ceiling is the full
     * per-device budget; the moment it links to one, template plus
     * device-specific has to fit inside that same ceiling, and the
     * device-specific half is what gives.
     *
     * Enforcing the tight budget unconditionally would have been hostile in
     * exactly the wrong direction: a device that predates this feature, with a
     * long hand-built list, could no longer save ANY polling setting — the
     * fleet in issue #3507 being the likeliest example.
     */
    /*
     * Linking a device whose STORED list already exceeds the device-specific
     * budget would leave the merge over the effective ceiling, and truncation
     * drops from the end — so the operator's own OIDs would silently stop
     * being polled, on a write that never mentioned them. Refuse the link and
     * say what to trim, rather than accepting it and losing data at poll time.
     */
    if (isOidTemplateChange && newOidTemplateId && !isDeviceOidsChange) {
      for (const previousDevice of previousDevices) {
        const storedOidCount: number = (previousDevice.snmpOids || []).length;

        if (storedOidCount > MAX_DEVICE_SPECIFIC_OIDS) {
          throw new BadDataException(
            `This device has ${storedOidCount} device-specific Health OIDs, and a device linked to an OID Collection Template may keep at most ${MAX_DEVICE_SPECIFIC_OIDS} of its own. Remove ${storedOidCount - MAX_DEVICE_SPECIFIC_OIDS} of them - or move them onto the template - before linking it.`,
          );
        }
      }
    }

    if (isDeviceOidsChange) {
      const becomesLinked: boolean = isOidTemplateChange
        ? Boolean(newOidTemplateId)
        : previousDevices.some((previousDevice: Model) => {
            return Boolean(previousDevice.oidTemplateId);
          });

      updateBy.data.snmpOids = SnmpOidListUtil.validateOidList(
        updateBy.data.snmpOids as Array<SnmpOid>,
        {
          max: becomesLinked
            ? MAX_DEVICE_SPECIFIC_OIDS
            : MAX_EFFECTIVE_OIDS_PER_DEVICE,
          label: "Device-Specific Health OIDs",
        },
      );
    }

    const carryForward: DeviceUpdateCarryForward = {
      previousDevices: previousDevices,
    };

    if (wasMonitorBackedByDeviceId) {
      carryForward.wasMonitorBackedByDeviceId = wasMonitorBackedByDeviceId;
    }

    return {
      updateBy,
      carryForward: carryForward,
    };
  }

  /*
   * Site default probe on a MOVE: a device with no probe of its own that is
   * moved into a site inherits that site's default (or the nearest
   * ancestor's), copied onto this same write.
   *
   * The create path's twin, and the same copy-at-write rule: this runs only
   * because the payload moves the device, never because a site's default
   * changed. Editing a site's probe re-points nothing — the device-list bulk
   * "Set probe" action is the deliberate way to move a fleet.
   *
   * Three things stop it: the caller writing a probe of its own (their
   * choice wins, including an explicit clear), the device already having one
   * (a probe an operator chose must survive being filed under a site), and
   * the device being monitor-backed after this write (nothing polls it, so a
   * probe would be a lie on the row).
   *
   * "Already having one" is judged across the WHOLE matched set, because a
   * single payload writes one probeId to every row it matches: if any
   * matched device has a probe, inheriting would re-point it, so the
   * inheritance is skipped for the batch rather than applied to some of it.
   * The bulk path a user actually takes — "move these devices to this site"
   * — is overwhelmingly devices in the same state.
   */
  private async applySiteDefaultProbeOnMove(data: {
    updateBy: UpdateBy<Model>;
    previousDevices: Array<Model>;
    distinctProjectIds: Array<ObjectID>;
    newSiteId: ObjectID | null;
    isProbeChange: boolean;
    isMethodWrite: boolean;
    becomesMonitorBacked: boolean;
  }): Promise<void> {
    if (
      !data.newSiteId ||
      data.isProbeChange ||
      data.previousDevices.length === 0
    ) {
      return;
    }

    for (const previousDevice of data.previousDevices) {
      if (previousDevice.probeId) {
        return;
      }

      /*
       * The method AFTER this write: what the payload sets when it sets one,
       * otherwise what the row already says. A device that stays (or
       * becomes) monitor-backed is not polled by a probe at all.
       */
      const isMonitorBackedAfterWrite: boolean = data.isMethodWrite
        ? data.becomesMonitorBacked
        : NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
            previousDevice.monitoringMethod,
          );

      if (isMonitorBackedAfterWrite) {
        return;
      }
    }

    const inheritedProbeId: ObjectID | null =
      await this.resolveInheritedSiteProbeId({
        siteId: data.newSiteId,
        projectIds: data.distinctProjectIds,
      });

    if (inheritedProbeId) {
      RelationIdUtil.stamp(
        data.updateBy.data as unknown as Record<string, unknown>,
        PROBE_KEYS,
        inheritedProbeId,
      );
    }
  }

  /*
   * Re-derives one device's stamped `currentMonitorStatusId` — and, for a
   * monitor-backed device, its `isReachable` — from its binding, and
   * refreshes its site chain if either moved.
   *
   * The stamp is what every monitor-backed surface reads — the device list
   * pill, the site rollup, the topology node — and until this existed the
   * ONLY thing that ever wrote it was
   * `NetworkSiteService.onMonitorStatusChanged`, which fires on a monitor's
   * next status CHANGE. Bind a device to a Ping monitor that is already Up
   * and staying Up and nothing writes the stamp at all, so the device sits
   * on "Pending" until the monitor happens to go down — which is
   * OneUptime/oneuptime#3392. Binding is itself an event that decides the
   * device's status, so it stamps here.
   *
   * `isReachable` rides along because the device list's summary tiles and
   * its Status facet count and filter in SQL, over that column alone — they
   * cannot evaluate the stamp's ladder per row — so a monitor-backed device
   * whose stamp said Operational still counted as "Pending" there. The
   * value written is `!MonitorStatus.isOfflineState`: the OFFLINE end of the
   * ladder, not the operational one, because that is exactly what
   * DeviceReachabilityUtil reads for the pill (a "Degraded" row is neither
   * operational nor offline, and reads as reachable on both). NULL when
   * nothing is bound or the monitor has no status, which is the honest
   * "Pending" the util renders for `undefined`. For a Probe device the poll
   * owns `isReachable`, and this method never touches it.
   *
   * A bound monitor that is not checked - its monitoring turned off, or
   * archived (MonitoringOff.isMonitored) - gives no verdict either: its
   * status is only what its last check saw, frozen until it is checked
   * again, so the device gets NULL for both, as if nothing were bound. That
   * keeps the frozen status - "Offline", say - off the device list, the
   * topology node, the site's roll-up and the site's alerts (issue #6965).
   * When a monitor is turned off or on, archived or unarchived,
   * MonitorService.onUpdateSuccess comes back here for every device bound
   * to it (refreshStampsOfDevicesBoundToMonitors).
   *
   * `clearWhenNotMonitorBacked` is for the write that moves a device OFF
   * monitor-backed: the ping monitor's verdict must not outlive the binding
   * (DeviceHealthStateUtil lets a stamped status beat reachability, so a
   * stale one would poison the site rollup of a device that is now walked).
   * It is deliberately NOT set when a write only touches the monitor
   * binding of a Probe device, nor when a form re-sends "Probe" on a device
   * that already is one, because a Probe device's stamp comes from the
   * Network Device monitor that watches it, and that binding lives in the
   * monitor's step data rather than in this column. onBeforeUpdate records
   * the old method so onUpdateSuccess can tell the two apart.
   *
   * Idempotent: everything is re-derived from the binding, nothing from what
   * a previous call wrote, and nothing is written when the row already
   * agrees — which is what makes it safe from every save, from monitor
   * deletion, and from a backfill running twice concurrently.
   */
  @CaptureSpan()
  public async refreshStampedMonitorStatus(data: {
    deviceId: ObjectID;
    clearWhenNotMonitorBacked: boolean;
  }): Promise<void> {
    const device: Model | null = await this.findOneById({
      id: data.deviceId,
      select: {
        _id: true,
        projectId: true,
        siteId: true,
        monitoringMethod: true,
        monitorId: true,
        currentMonitorStatusId: true,
        isReachable: true,
        // Read only to decide whether the clear below has anything to clear.
        isSnmpReachable: true,
        lastSnmpSeenAt: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!device || !device.projectId) {
      return;
    }

    const isMonitorBacked: boolean =
      NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
        device.monitoringMethod,
      );

    if (!isMonitorBacked) {
      if (!data.clearWhenNotMonitorBacked) {
        return;
      }

      /*
       * The device has just left monitor-backed. While it was monitor-backed
       * its `isReachable` could only ever be the bound monitor's mirror: the
       * poll's value was NULLed on the way in (pollResidueReset), and
       * NetworkInventoryUtil never writes it for a monitor-backed row. So the
       * mirror goes with the stamp — otherwise a device switched back to
       * Probe would read "Down — the last poll could not reach it" (or Up)
       * on every surface, from the verdict of a monitor that no longer
       * governs it, until a poll happens to land. NULL is the honest answer:
       * Pending until the first poll decides.
       *
       * The SNMP pair is cleared with them for the same reason: nothing
       * walked the device while it was monitor-backed, so anything on those
       * two columns predates the binding, and a device switched back to
       * Probe starts clean — its first poll decides whether SNMP answers.
       *
       * Nothing to clear means nothing to write — a null-over-null write
       * would still recompute the site chain for nothing.
       */
      const hasStamp: boolean = Boolean(device.currentMonitorStatusId);
      const hasMirroredReachability: boolean =
        typeof device.isReachable === "boolean";
      const hasSnmpResidue: boolean =
        typeof device.isSnmpReachable === "boolean" ||
        (device.lastSnmpSeenAt !== null && device.lastSnmpSeenAt !== undefined);

      if (!hasStamp && !hasMirroredReachability && !hasSnmpResidue) {
        return;
      }

      await this.updateColumnsByIdWithoutHooks({
        id: data.deviceId,
        data: {
          currentMonitorStatusId: null,
          isReachable: null,
          isSnmpReachable: null,
          lastSnmpSeenAt: null,
        },
      });

      if (device.siteId) {
        await NetworkSiteService.requestRollupsForSitesAndAncestors([
          { projectId: device.projectId, siteId: device.siteId },
        ]);
      }

      return;
    }

    let monitorStatusId: ObjectID | null = null;
    let nextReachable: boolean | null = null;

    if (device.monitorId) {
      /*
       * Scoped to the device's project on the read as well as on the write
       * path in onBeforeCreate/onBeforeUpdate: a monitor from another
       * tenant must never be able to stamp a status here.
       */
      const monitor: Monitor | null = await MonitorService.findOneBy({
        query: {
          _id: device.monitorId,
          projectId: device.projectId,
        },
        select: {
          _id: true,
          currentMonitorStatusId: true,
          currentMonitorStatus: {
            isOfflineState: true,
          },
          // Whether its status is live at all - see the note above.
          ...MONITORED_SELECT,
        },
        props: {
          isRoot: true,
        },
      });

      if (monitor && MonitoringOff.isMonitored(monitor)) {
        monitorStatusId = monitor.currentMonitorStatusId || null;
      }

      if (monitorStatusId) {
        nextReachable = monitor?.currentMonitorStatus?.isOfflineState !== true;
      }
    }

    const currentStampId: string | null =
      device.currentMonitorStatusId?.toString() || null;
    const nextStampId: string | null = monitorStatusId?.toString() || null;

    /*
     * A NULL column reads back as undefined on the model; both mean "no
     * verdict", and comparing them as one keeps a device that already
     * agrees from being rewritten on every save.
     */
    const currentReachable: boolean | null =
      typeof device.isReachable === "boolean" ? device.isReachable : null;

    if (currentStampId === nextStampId && currentReachable === nextReachable) {
      return;
    }

    // One write, so the two columns can never be seen disagreeing.
    await this.updateColumnsByIdWithoutHooks({
      id: data.deviceId,
      data: {
        currentMonitorStatusId: monitorStatusId,
        isReachable: nextReachable,
      },
    });

    if (device.siteId) {
      await NetworkSiteService.requestRollupsForSitesAndAncestors([
        { projectId: device.projectId, siteId: device.siteId },
      ]);
    }
  }

  /*
   * Re-stamps every device bound to these monitors (NetworkDevice.monitorId)
   * through refreshStampedMonitorStatus, which re-derives each stamp and its
   * isReachable from the monitor as it is now, and refreshes the device's
   * site chain when either moved.
   *
   * MonitorService.onUpdateSuccess calls it when an update turns a
   * monitor's monitoring off or on, or archives or unarchives it (issue
   * #6965). Turned off or archived, the monitor-backed devices it backs lose
   * the status it was left at: each reads Pending, and its site rolls up
   * without it - recovering, or clearing a site nothing else reports on,
   * which resolves the site's alert either way. Turned on again or
   * unarchived, each device follows the monitor's status at once: the
   * status the monitor itself shows until its next check, so a problem
   * still there counts again, as the monitor's own alerts open again on its
   * next check.
   *
   * A probe-polled device is left as it is: its poll decides its health,
   * and its stamp comes from the Network Device monitors that watch its
   * walk, not from this column (refreshStampedMonitorStatus changes nothing
   * on it without clearWhenNotMonitorBacked).
   *
   * Paged on id, as a monitor can back any number of devices; one device
   * that fails is logged and the others are still re-stamped.
   */
  @CaptureSpan()
  public async refreshStampsOfDevicesBoundToMonitors(data: {
    monitorIds: Array<ObjectID>;
  }): Promise<void> {
    if (data.monitorIds.length === 0) {
      return;
    }

    let skip: number = 0;

    while (true) {
      const devices: Array<Model> = await this.findBy({
        query: {
          monitorId: QueryHelper.any(data.monitorIds),
        },
        select: {
          _id: true,
        },
        sort: {
          _id: SortOrder.Ascending,
        },
        skip: skip,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

      for (const device of devices) {
        if (!device.id) {
          continue;
        }

        try {
          await this.refreshStampedMonitorStatus({
            deviceId: device.id,
            clearWhenNotMonitorBacked: false,
          });
        } catch (error) {
          logger.error(
            `NetworkDeviceService.refreshStampsOfDevicesBoundToMonitors: could not re-stamp network device ${device.id.toString()}: ${error}`,
          );
        }
      }

      if (devices.length < LIMIT_MAX) {
        break;
      }

      skip += devices.length;
    }
  }

  /*
   * Site maintenance after device updates. Resilient by design: a rollup
   * or rule-engine failure must never fail the device update itself.
   */
  @CaptureSpan()
  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<OnUpdate<Model>> {
    /*
     * A write of what a probe's trap receiver users are read from - a
     * device's credentials, addresses, site, credential profile or probe -
     * starts a new generation of them for the probes the devices were on
     * (the snapshot onBeforeUpdate read, which a probe change always has)
     * and are on now, so each is handed the change at its next ask
     * (SnmpTrapReceiverUsersGeneration, #12308). A poll's own column writes
     * touch none of them. Its own try: the devices are saved already.
     */
    if (
      updatedItemIds.length > 0 &&
      SnmpTrapReceiverUsersGeneration.isDeviceWrite(
        Object.keys(onUpdate.updateBy.data || {}),
      )
    ) {
      try {
        const previousDevices: Array<Model> =
          (onUpdate.carryForward as DeviceUpdateCarryForward | null)
            ?.previousDevices || [];

        await SnmpTrapReceiverUsersGeneration.bumpProbes([
          ...previousDevices.map((device: Model): ObjectID | undefined => {
            return device.probeId;
          }),
          ...(await this.findProbeIdsOfDevices(updatedItemIds)),
        ]);
      } catch (error) {
        logger.error(
          `Error in NetworkDeviceService.onUpdateSuccess handing a device change to its probes' trap receivers: ${error}`,
        );
      }
    }

    /*
     * A write that can make a device pollable again - polling turned on, an
     * address or a probe given - makes it due now: while it could not be
     * polled the claim may have set it aside (setAsideUnpollable), and
     * turning polling back on must not wait for that. A new address or
     * probe is worth polling at once anyway. Its own try: the device is
     * saved already.
     */
    if (
      updatedItemIds.length > 0 &&
      Service.mayMakePollable(onUpdate.updateBy.data)
    ) {
      try {
        await this.makeDueNow(updatedItemIds);
      } catch (error) {
        logger.error(
          `Error in NetworkDeviceService.onUpdateSuccess making network devices due after a write that can make them pollable: ${error}`,
        );
      }
    }

    /*
     * Re-stamp before the site maintenance below, and in its own try: the
     * two are independent, and a rollup failure must not cost the device
     * its status (nor the other way round).
     */
    try {
      const dataKeys: Array<string> = Object.keys(onUpdate.updateBy.data || {});
      const isMethodWrite: boolean = dataKeys.includes("monitoringMethod");
      const isMonitorWrite: boolean = RelationIdUtil.isWritten(
        dataKeys,
        MONITOR_KEYS,
      );

      if (isMethodWrite || isMonitorWrite) {
        // Same parse as onBeforeUpdate: only a plain string is a method.
        const writtenMethod: unknown = (
          onUpdate.updateBy.data as unknown as Record<string, unknown>
        )["monitoringMethod"];
        const becomesMonitorBacked: boolean =
          isMethodWrite &&
          typeof writtenMethod === "string" &&
          NetworkDeviceMonitoringMethodUtil.isMonitorBacked(writtenMethod);

        /*
         * Recorded by onBeforeUpdate on every method write. Absent on a
         * binding-only write, where nothing can have transitioned.
         */
        const wasMonitorBackedByDeviceId: Record<string, boolean> =
          (onUpdate.carryForward as DeviceUpdateCarryForward | null)
            ?.wasMonitorBackedByDeviceId || {};

        for (const deviceId of updatedItemIds) {
          const wasMonitorBacked: boolean | undefined =
            wasMonitorBackedByDeviceId[deviceId.toString()];

          /*
           * Probe -> Monitor: the probe's last findings are now residue on a
           * device nothing polls, and they would keep feeding the legacy
           * staleness rule and the "degraded" query. Cleared as root here
           * rather than on the caller's payload (see onBeforeUpdate for the
           * permission reason), and BEFORE the re-stamp, so a device bound
           * in the same write ends up with its monitor's verdict rather
           * than the walk's. A device the snapshot did not record is
           * cleared too: the write is idempotent, and "unknown" must not
           * mean "keep the residue".
           */
          if (becomesMonitorBacked && wasMonitorBacked !== true) {
            try {
              await this.updateColumnsByIdWithoutHooks({
                id: deviceId,
                data: pollResidueReset(),
              });
            } catch (error) {
              /*
               * Bookkeeping, and separable from the re-stamp: the monitor's
               * verdict below still lands, and a set isReachable keeps the
               * legacy freshness branch out of play even with the dates
               * left behind.
               */
              logger.error(
                `Error in NetworkDeviceService.onUpdateSuccess poll residue reset for device ${deviceId.toString()}: ${error}`,
              );
            }
          }

          /*
           * Monitor -> Probe: the mirror image. Arriving at monitor-backed
           * turned polling off (onBeforeUpdate), so leaving it turns polling
           * back on — otherwise the device would sit on "Pending" under a
           * method whose whole point is that the probe polls it. Decided
           * per device from the snapshot, never from the payload: one bulk
           * write of "Probe" also matches devices that already were Probe,
           * and one of those may have had polling turned off on purpose.
           * A root write, like the residue reset above, because the two
           * columns are updatable by fewer roles than the method is.
           * `nextPollAt = now` makes the device due at once rather than at
           * whatever moment its last claim — months ago, or never — left
           * behind. The caller's own word wins when it says the opposite:
           * a payload writing `isPollingEnabled: false` beside the method
           * wants a Probe device that is not polled yet. No probe is
           * required here — the forms require one, the API and Terraform
           * may assign it in a later write — and a Probe device without one
           * is simply not claimed until it has one.
           */
          const isMonitorToProbeTransition: boolean =
            wasMonitorBacked === true && !becomesMonitorBacked;
          const payloadTurnsPollingOff: boolean =
            dataKeys.includes("isPollingEnabled") &&
            (onUpdate.updateBy.data as unknown as Record<string, unknown>)[
              "isPollingEnabled"
            ] === false;

          if (isMonitorToProbeTransition && !payloadTurnsPollingOff) {
            try {
              await this.updateColumnsByIdWithoutHooks({
                id: deviceId,
                data: {
                  isPollingEnabled: true,
                  nextPollAt: OneUptimeDate.getCurrentDate(),
                },
              });

              // Its probe is told within seconds, not at its fallback poll (#12511).
              await ProbePendingWorkHints.markProbesPending({
                features: [ProbePendingWorkFeature.NetworkDevices],
                readProbeIds: async (): Promise<Array<ObjectID>> => {
                  return await this.findProbeIdsOfDevices([deviceId]);
                },
              });
            } catch (error) {
              /*
               * Bookkeeping, and separable from the re-stamp below: the
               * stale stamp still goes, and the operator can turn polling
               * on from Settings if this write was the one that failed.
               */
              logger.error(
                `Error in NetworkDeviceService.onUpdateSuccess polling restore for device ${deviceId.toString()}: ${error}`,
              );
            }
          }

          /*
           * Only a device that WAS monitor-backed and now is not may have
           * its stamp cleared. The Settings form re-sends monitoringMethod
           * on every save, so "the payload says Probe" is not a transition —
           * treating it as one wiped the stamp a Network Device monitor had
           * put on every Probe device that was ever saved.
           */
          await this.refreshStampedMonitorStatus({
            deviceId: deviceId,
            clearWhenNotMonitorBacked:
              wasMonitorBacked === true && !becomesMonitorBacked,
          });
        }
      }
    } catch (error) {
      logger.error(
        `Error in NetworkDeviceService.onUpdateSuccess monitor status refresh: ${error}`,
      );
    }

    try {
      const dataKeys: Array<string> = Object.keys(onUpdate.updateBy.data || {});

      if (isSiteWrite(dataKeys)) {
        /*
         * Manual or rule-driven site change: the old and the new site
         * chains are rolled up again, by the device's project's rollup job.
         * A device can only join a site of its own project
         * (ProjectReferencesService refuses another project's), so the new
         * site is in the device's.
         */
        const sitesToRollUp: Array<SiteOfProject> = [];

        const previousDevices: Array<Model> =
          (onUpdate.carryForward?.previousDevices as Array<Model>) || [];

        /*
         * onUpdateSuccess runs even when the permission-scoped UPDATE matched
         * nothing, so only devices the UPDATE actually touched may drive
         * rollup writes.
         */
        const updatedIds: Set<string> = new Set(
          updatedItemIds.map((id: ObjectID) => {
            return id.toString();
          }),
        );

        const newSiteId: ObjectID | null = readSiteIdFromData(
          onUpdate.updateBy.data as unknown as Record<string, unknown>,
        );

        for (const previousDevice of previousDevices) {
          if (
            !previousDevice.id ||
            !previousDevice.projectId ||
            !updatedIds.has(previousDevice.id.toString())
          ) {
            continue;
          }

          if (previousDevice.siteId) {
            sitesToRollUp.push({
              projectId: previousDevice.projectId,
              siteId: previousDevice.siteId,
            });
          }

          if (newSiteId) {
            sitesToRollUp.push({
              projectId: previousDevice.projectId,
              siteId: newSiteId,
            });
          }
        }

        if (sitesToRollUp.length > 0) {
          await NetworkSiteService.requestRollupsForSitesAndAncestors(
            sitesToRollUp,
          );
        }
      } else if (
        SITE_RULE_IDENTITY_COLUMNS.some((column: string) => {
          return dataKeys.includes(column);
        })
      ) {
        /*
         * The device's address or name changed, so subnet/hostname rules may
         * now resolve differently — re-evaluate each updated device whose
         * identity actually moved (or that has no site yet).
         */
        const previousDevicesById: Map<string, Model> = new Map();

        const previousDevices: Array<Model> =
          (onUpdate.carryForward?.previousDevices as Array<Model>) || [];

        for (const previousDevice of previousDevices) {
          if (previousDevice.id) {
            previousDevicesById.set(
              previousDevice.id.toString(),
              previousDevice,
            );
          }
        }

        for (const deviceId of updatedItemIds) {
          const previousDevice: Model | undefined = previousDevicesById.get(
            deviceId.toString(),
          );

          if (
            previousDevice &&
            !this.shouldReapplySiteAssignmentRules(
              previousDevice,
              onUpdate.updateBy.data as Record<string, unknown>,
            )
          ) {
            continue;
          }

          /*
           * The previous snapshot already carries the device's project, so
           * hand it over: it lets a project with no rules at all skip both
           * the device read and the rule read, which is the whole cost of
           * this branch for a fleet that has not been given rules yet.
           *
           * ...but ONLY for a device with no site, and that distinction is
           * the whole safety of the skip. Those devices are re-evaluated on
           * every poll, so a skip there defers work by one cycle and the next
           * poll picks it up. A device that already HAS a site is re-evaluated
           * only when its identity actually changed — a one-shot event, not a
           * retry. Skipping that is not a deferral, it is a LOSS: the rename
           * never happens again, the device keeps its old site indefinitely,
           * and nothing says so. Ten seconds of staleness is a fine price for
           * a deferral and an unacceptable one for a loss, so the identity
           * path always reads the rules.
           */
          await this.applySiteAssignmentRulesToDevice(
            deviceId,
            previousDevice?.siteId ? undefined : previousDevice?.projectId,
          );
        }
      }
    } catch (error) {
      logger.error(
        `Error in NetworkDeviceService.onUpdateSuccess site maintenance: ${error}`,
      );
    }

    /*
     * A write that changes what a device's site rolls up with no status
     * change to say so (ROLLUP_INPUT_KEYS): the device archived or restored,
     * moved between Probe and Monitor, or given another polling interval.
     * The stale-rollup sweep used to catch it within ten minutes, by rolling
     * every site up again (#12374). So the devices' sites are marked due, as
     * a site write's are above - which already marks them when the same
     * write moves the devices.
     */
    try {
      const dataKeys: Array<string> = Object.keys(onUpdate.updateBy.data || {});

      if (isRollupInputWrite(dataKeys) && !isSiteWrite(dataKeys)) {
        await NetworkSiteService.requestRollupsForSitesAndAncestors(
          sitesOfDevices({
            devices: devicesWithRollupInputsWritten({
              dataKeys: dataKeys,
              data: onUpdate.updateBy.data as unknown as Record<
                string,
                unknown
              >,
              carryForward:
                onUpdate.carryForward as DeviceUpdateCarryForward | null,
            }),
            onlyIds: updatedItemIds,
          }),
        );
      }
    } catch (error) {
      logger.error(
        `Error in NetworkDeviceService.onUpdateSuccess marking due the sites of devices archived, restored, moved between Probe and Monitor or given another polling interval: ${error}`,
      );
    }

    /*
     * Everything discovery read about a device was read at its address. A
     * device moved to a new address keeps none of it: the next scan of the
     * new address, its next poll and the routers' next walks read it again.
     */
    try {
      await this.clearDiscoveredDetailsAfterAddressChange(
        onUpdate,
        updatedItemIds,
      );
    } catch (error) {
      logger.error(
        `Error in NetworkDeviceService.onUpdateSuccess clearing discovered details after an address change: ${error}`,
      );
    }

    /*
     * The maker the lists file the device under (issue #9363): a write of
     * what it is worked out from - the SNMP identity its poll read when it
     * changed, a person's edit of the vendor - works it out again. After the
     * address change above, which may have taken the discovered details with
     * it. Its own try: the device is saved already.
     */
    if (
      updatedItemIds.length > 0 &&
      isNetworkDeviceManufacturerInputWrite(
        Object.keys(onUpdate.updateBy.data || {}),
      )
    ) {
      try {
        await this.refreshManufacturer({ deviceIds: updatedItemIds });
      } catch (error) {
        logger.error(
          `Error in NetworkDeviceService.onUpdateSuccess working out the maker again: ${error}`,
        );
      }
    }

    try {
      await this.reconcileAlertPoliciesAfterUpdate(onUpdate, updatedItemIds);
    } catch (error) {
      /*
       * Isolated from the site maintenance above for the same reason that is
       * isolated from the status re-stamp: a policy that cannot provision
       * must not cost the device its site rollup, and the five-minute sweep
       * recomputes the same difference either way.
       */
      logger.error(
        `Error in NetworkDeviceService.onUpdateSuccess alert policy reconciliation: ${error}`,
      );
    }

    return onUpdate;
  }

  /*
   * Keep the device's policy-provisioned monitors in step with what the
   * update just changed about it.
   *
   * INLINE ONLY FOR A HANDFUL OF DEVICES. Reconciling one device is a few
   * queries and, at most, one monitor create — worth doing inside the write
   * so the monitor is there by the operator's next page load. A BULK write is
   * a different animal: "move 1,200 devices into this site" or "archive the
   * warehouse" matches thousands of rows, and reconciling thousands of
   * devices inside the request would turn one statement into an hour of
   * monitor provisioning with the caller still waiting on it. Past
   * MAX_INLINE_RECONCILE_DEVICES the write returns and the five-minute sweep
   * converges the fleet — it computes the same difference from the same
   * columns, so nothing is lost but latency.
   *
   * The project comes from the pre-write snapshot rather than from
   * props.tenantId, because a root caller (a worker, a data migration) has no
   * tenant and its update can legitimately span projects.
   */
  private async reconcileAlertPoliciesAfterUpdate(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<void> {
    const dataKeys: Array<string> = Object.keys(onUpdate.updateBy.data || {});

    if (!isAlertPolicyRelevantWrite(dataKeys) || updatedItemIds.length === 0) {
      return;
    }

    if (updatedItemIds.length > MAX_INLINE_RECONCILE_DEVICES) {
      logger.debug(
        `NetworkDeviceService.onUpdateSuccess: ${updatedItemIds.length} devices changed an alert-policy scope column; leaving reconciliation to the NetworkAlertPolicy sweep.`,
      );

      return;
    }

    const previousDevices: Array<Model> =
      (onUpdate.carryForward?.previousDevices as Array<Model>) || [];

    const projectIdByDeviceId: Map<string, ObjectID> = new Map<
      string,
      ObjectID
    >();

    for (const previousDevice of previousDevices) {
      if (previousDevice.id && previousDevice.projectId) {
        projectIdByDeviceId.set(
          previousDevice.id.toString(),
          previousDevice.projectId,
        );
      }
    }

    for (const deviceId of updatedItemIds) {
      const projectId: ObjectID | undefined =
        projectIdByDeviceId.get(deviceId.toString()) ||
        onUpdate.updateBy.props.tenantId ||
        undefined;

      if (!projectId) {
        /*
         * No snapshot row and no tenant: the update matched a device this
         * hook cannot attribute to a project, so it cannot be reconciled
         * safely. The sweep, which starts from the policies, will reach it.
         */
        logger.debug(
          `NetworkDeviceService.onUpdateSuccess: no project known for device ${deviceId.toString()}; leaving its alert-policy monitors to the sweep.`,
        );

        continue;
      }

      await NetworkAlertPolicyEngineService.reconcileDevice({
        projectId: projectId,
        deviceId: deviceId,
      });
    }
  }

  /*
   * True when an update that touched an identity column is worth re-running
   * the assignment rules for.
   *
   * A device with no site is always re-evaluated: rules are usually written
   * (or corrected) after the devices were imported, and the SNMP walk is the
   * only thing that ever touches such a device again — without this, a
   * matching rule would never reach it. Assigning a site to a device that has
   * none cannot undo a human's choice.
   *
   * A device that already sits in a site is only re-evaluated when its
   * identity really changed, so the sysName the walk rewrites verbatim every
   * polling cycle does not keep dragging a manually placed device back to
   * whatever a rule prefers.
   */
  private shouldReapplySiteAssignmentRules(
    previousDevice: Model,
    data: Record<string, unknown>,
  ): boolean {
    if (!previousDevice.siteId) {
      return true;
    }

    const dataKeys: Array<string> = Object.keys(data || {});

    return SITE_RULE_IDENTITY_COLUMNS.some((column: string) => {
      if (!dataKeys.includes(column)) {
        return false;
      }

      return (
        normalizeIdentityValue(data[column]) !==
        normalizeIdentityValue((previousDevice as any)[column])
      );
    });
  }

  /*
   * Matches one device against the project's NetworkSiteAssignmentRules
   * (highest priority wins) and assigns the winning site. The assignment
   * goes through updateOneById so onUpdateSuccess refreshes the rollups of
   * both the old and the new site.
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async applySiteAssignmentRulesToDevice(
    deviceId: ObjectID,
    /*
     * The device's project, when the caller already knows it AND the call is
     * one that will happen again if it is skipped. Purely an optimisation,
     * and only ever a SKIP: it lets the known-empty check run before the
     * device read, so a project with no rules costs nothing per poll.
     *
     * Leaving it out gets the unconditional, always-fresh path, and two
     * callers deliberately do: device creation (a rule saved moments ago must
     * apply to the device being imported right now) and the identity-change
     * branch of onUpdateSuccess (a one-shot event — see the note there).
     */
    projectId?: ObjectID | undefined,
  ): Promise<void> {
    if (
      projectId &&
      this.emptySiteAssignmentRuleCache.isKnownEmpty(projectId)
    ) {
      return;
    }

    const device: Model | null = await this.findOneById({
      id: deviceId,
      select: {
        _id: true,
        projectId: true,
        siteId: true,
        hostname: true,
        sysName: true,
        name: true,
        // Read by toRuleMatchTarget; unselected it would never match.
        dnsName: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!device || !device.id || !device.projectId) {
      return;
    }

    const rules: Array<NetworkSiteAssignmentRule> =
      await NetworkSiteAssignmentRuleService.findBy({
        query: {
          projectId: device.projectId,
        },
        select: {
          _id: true,
          siteId: true,
          subnetCidr: true,
          hostnamePattern: true,
          criteria: true,
          priority: true,
          createdAt: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    /*
     * Feed the answer back either way: an empty set starts (or renews) the
     * skip, and a non-empty one cancels it immediately — so a project that
     * gains its first rule stops being skipped on this replica as soon as
     * anything here looks at the rules, without waiting for the TTL.
     */
    this.emptySiteAssignmentRuleCache.record({
      projectId: device.projectId,
      isEmpty: rules.length === 0,
    });

    if (rules.length === 0) {
      return;
    }

    /*
     * `name` is matched on as well as `hostname` because a discovery import
     * puts the responding IP in `hostname` and the device's real identity in
     * `name`, so a hostname pattern that only ever saw `hostname` could not
     * match anything a user recognises. See toRuleMatchTarget.
     */
    const winner: NetworkSiteAssignmentRule | null = CidrMatchUtil.pickRule(
      rules,
      toRuleMatchTarget(device),
    );

    if (!winner || !winner.siteId) {
      return;
    }

    if (
      device.siteId &&
      device.siteId.toString() === winner.siteId.toString()
    ) {
      return;
    }

    await this.updateOneById({
      id: device.id,
      data: {
        siteId: winner.siteId,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * Runs ONE assignment rule against the devices that already exist, which is
   * the half the automatic path cannot do: rules only ever fire on create, on
   * an identity change, or on the next poll of a device that has no site, so
   * a rule written after the estate was imported would never reach it
   * (OneUptime/oneuptime#3191).
   *
   * Two rules of the automatic path are kept deliberately:
   *
   *   - priority still decides. A device this rule matches but a
   *     higher-priority rule also matches is REPORTED, not moved: running one
   *     rule must never quietly do another rule's work, or the button would
   *     produce a placement no rule alone explains.
   *   - a device already in a site is left alone unless the caller explicitly
   *     asks otherwise. Nothing records whether a site was chosen by a human
   *     or by a rule, so overwriting is the caller's decision to make, with
   *     the warning that goes with it — and it is not needed for the case the
   *     button exists for, since a device imported before the rule existed
   *     has no site at all.
   *
   * Each device moved is written on the behalf of whoever ran the rule
   * (RuleRunWriteProps), so the audit log credits them, not System.
   */
  @CaptureSpan()
  @RuleEvaluation()
  public async applySiteAssignmentRuleToExistingDevices(data: {
    ruleId: ObjectID;
    projectId: ObjectID;
    reassignDevicesAlreadyInASite: boolean;
    // Who ran it: their props, from the route.
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<SiteAssignmentRuleRunResult> {
    /*
     * Every rule in the project, not just the one being run — pickRule needs
     * the whole set to answer "does something outrank this rule here?".
     * Loading them by project is also what scopes the run to the tenant: a
     * rule id from another project simply is not in this list.
     */
    const rules: Array<NetworkSiteAssignmentRule> =
      await NetworkSiteAssignmentRuleService.findBy({
        query: {
          projectId: data.projectId,
        },
        select: {
          _id: true,
          siteId: true,
          subnetCidr: true,
          hostnamePattern: true,
          criteria: true,
          priority: true,
          createdAt: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    /*
     * Read fresh above and never from the negative cache: this is the button
     * an operator presses right after saving a rule, so it must see the rule
     * it was pressed for. Recording the answer here also means pressing it
     * lifts any "no rules" skip the poll path had cached for the project.
     */
    this.emptySiteAssignmentRuleCache.record({
      projectId: data.projectId,
      isEmpty: rules.length === 0,
    });

    const rule: NetworkSiteAssignmentRule | undefined = rules.find(
      (candidate: NetworkSiteAssignmentRule) => {
        return candidate._id?.toString() === data.ruleId.toString();
      },
    );

    if (!rule) {
      throw new BadDataException("Assignment rule not found.");
    }

    if (!rule.siteId) {
      throw new BadDataException(
        "This assignment rule has no site to assign devices to.",
      );
    }

    const ruleSiteId: ObjectID = rule.siteId;

    const result: SiteAssignmentRuleRunResult = {
      devicesEvaluated: 0,
      devicesMatched: 0,
      devicesAssigned: 0,
      devicesAlreadyInRuleSite: 0,
      devicesSkippedAlreadyInAnotherSite: 0,
      devicesClaimedByHigherPriorityRule: 0,
      devicesFailed: 0,
      isTruncated: false,
    };

    let skip: number = 0;

    for (;;) {
      const devices: Array<Model> = await this.findBy({
        query: {
          projectId: data.projectId,
        },
        select: {
          _id: true,
          siteId: true,
          hostname: true,
          sysName: true,
          name: true,
          // Read by toRuleMatchTarget, exactly as on the per-device path.
          dnsName: true,
        },
        /*
         * Sorted by id so paging stays stable while the run writes to the
         * very rows it is paging over. Assigning a site never changes an id,
         * so no device can be skipped or seen twice.
         */
        sort: {
          _id: SortOrder.Ascending,
        },
        limit: RULE_RUN_PAGE_SIZE,
        skip: skip,
        props: {
          isRoot: true,
        },
      });

      if (devices.length === 0) {
        break;
      }

      for (const device of devices) {
        result.devicesEvaluated++;

        const target: ReturnType<typeof toRuleMatchTarget> =
          toRuleMatchTarget(device);

        if (!CidrMatchUtil.ruleMatches(rule, target)) {
          continue;
        }

        result.devicesMatched++;

        if (device.siteId?.toString() === ruleSiteId.toString()) {
          result.devicesAlreadyInRuleSite++;
          continue;
        }

        if (device.siteId && !data.reassignDevicesAlreadyInASite) {
          result.devicesSkippedAlreadyInAnotherSite++;
          continue;
        }

        const winner: NetworkSiteAssignmentRule | null = CidrMatchUtil.pickRule(
          rules,
          target,
        );

        if (winner?._id?.toString() !== rule._id?.toString()) {
          result.devicesClaimedByHigherPriorityRule++;
          continue;
        }

        /*
         * Counted as a failure rather than skipped silently: every matched
         * device has to land in exactly one bucket, or the summary the
         * operator reads would not add up.
         */
        if (!device.id) {
          result.devicesFailed++;
          continue;
        }

        /*
         * Through updateOneById, not a bulk UPDATE: onUpdateSuccess is what
         * refreshes the rollups of the site the device left and the site it
         * joined, and a raw write would leave both stale.
         */
        try {
          await this.updateOneById({
            id: device.id,
            data: {
              siteId: ruleSiteId,
            },
            props: RuleRunWriteProps.get(data.props),
          });

          result.devicesAssigned++;
        } catch (error) {
          // One unhappy device must not abandon the rest of the estate.
          result.devicesFailed++;
          logger.error(
            `Error assigning site from assignment rule ${data.ruleId.toString()} to device ${device.id.toString()}: ${error}`,
            {
              projectId: data.projectId.toString(),
              networkDeviceId: device.id.toString(),
            } as LogAttributes,
          );
        }
      }

      skip += devices.length;

      if (devices.length < RULE_RUN_PAGE_SIZE) {
        break;
      }

      if (skip >= MAX_DEVICES_PER_RULE_RUN) {
        /*
         * A full last page does not prove there is an eleventh thousand of
         * devices — an estate of exactly the cap would report a truncation
         * that never happened, and the UI would tell the user to run it
         * again forever. One row is enough to settle it.
         */
        const nextDevice: Array<Model> = await this.findBy({
          query: {
            projectId: data.projectId,
          },
          select: {
            _id: true,
          },
          sort: {
            _id: SortOrder.Ascending,
          },
          limit: 1,
          skip: skip,
          props: {
            isRoot: true,
          },
        });

        result.isTruncated = nextDevice.length > 0;
        break;
      }
    }

    return result;
  }

  /*
   * Atomically claims the devices this probe should poll now and advances
   * each device's nextPollAt by its own polling interval — the device-owned
   * twin of MonitorProbeService.claimMonitorProbesForProbing. SKIP LOCKED
   * keeps horizontally-scaled probe ingest instances from handing the same
   * device to two pollers.
   *
   * ONE auto-committed statement (OneUptime issue #7194). The claim used to
   * be a transaction: a SELECT ... FOR UPDATE of up to DEVICE_POLL_FETCH_
   * LIMIT rows, the next poll times worked out in Node, an UPDATE, then
   * COMMIT. Every claimed row stayed locked across those round trips, and
   * for as long as the app's event loop took to get back to the
   * connection - on a loaded ingest instance, hundreds of milliseconds
   * "idle in transaction". Each poll result the probe had just sent for one
   * of those devices queued behind the lock: the walk pipeline's writes to
   * the device row (the rate baseline, the inventory) and, because FOR
   * UPDATE also blocks the FOR KEY SHARE a foreign key check takes, the
   * interface and endpoint upserts that reference it. On a busy database
   * those waits ran past lock_timeout ("canceling statement due to lock
   * timeout"), the jobs failed, were retried from scratch twice, and the
   * telemetry queue grew - and a backlog makes it worse, since then the
   * results being processed are for the very devices the probe is claiming
   * again. Now the rows are locked only while this one statement runs -
   * Postgres releases them when it ends, whatever the app is doing - and
   * the next poll time is the database's arithmetic on the row's own
   * interval, so nothing needs to come back to Node in between.
   *
   * FOR NO KEY UPDATE, not FOR UPDATE: the lock an UPDATE of non-key
   * columns takes anyway, which a foreign key check (FOR KEY SHARE) does
   * not wait for.
   *
   * Suspended projects are skipped for the same reason monitor claiming
   * skips them; archived devices keep polling on purpose ("archived devices
   * keep collecting telemetry").
   *
   * "Suspended" means a subscription status outside
   * SubscriptionStatusUtil.getActiveSubscriptionStatuses(), bound as $4 -
   * the same list MonitorProbeService and ProjectService use. This query
   * used to spell out its own active / trialing list, which left out
   * past_due: a device stopped being polled the moment ONE autopay attempt
   * failed (including while an India e-mandate card debit was merely still
   * processing), even though Stripe keeps retrying a past_due invoice and
   * the dashboard still called the project active. Polling now stops only
   * when the subscription is truly inactive (unpaid, canceled, incomplete,
   * incomplete_expired, expired, paused).
   *
   * The Probe join is a TENANCY backstop rather than a lookup — nothing from
   * the probe row is selected. See getPollableSql for why the write-time
   * guard is not enough on its own.
   *
   * After the claim, the due devices it stepped over - nothing may poll
   * them now - are set aside (setAsideUnpollable), so the next claim does
   * not step over them again (Utils/Probe/ClaimSetAside).
   *
   * A device's next poll is counted from half a minute before the claim
   * (getPollScheduleStart, OneUptime issues #9499 and #12300), never from
   * the claim's own millisecond. A probe asks once a minute at its own
   * moment of the minute, give or take the few hundred milliseconds its
   * request takes, so a next poll counted from the claim itself came due a
   * moment after the probe's next ask about as often as before it - and
   * that poll then waited a whole minute more.
   */
  @CaptureSpan()
  public async claimDevicesForPolling(data: {
    probeId: ObjectID;
    limit: number;
  }): Promise<Array<ObjectID>> {
    const currentDate: Date = OneUptimeDate.getCurrentDate();
    const activeSubscriptionStatuses: Array<string> =
      SubscriptionStatusUtil.getActiveSubscriptionStatuses();

    const claimQuery: string = `
      WITH "due" AS (
        SELECT nd."_id"
        FROM "NetworkDevice" nd
        INNER JOIN "Project" p ON nd."projectId" = p."_id"
        INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
        WHERE nd."probeId" = $1
          AND nd."nextPollAt" <= $2
          AND ${Service.getPollableSql("$4")}
        -- Plain ASC, which is the order the (probeId, nextPollAt) btree is
        -- already in, so this is a range scan that stops at LIMIT rather than
        -- a scan-and-sort of the probe's whole slice of the fleet. See the
        -- column's NOT NULL note on the model for why there are no NULLs to
        -- order around any more.
        ORDER BY nd."nextPollAt" ASC
        LIMIT $3
        -- Only the device rows: the joined Project and Probe rows are read,
        -- never locked.
        FOR NO KEY UPDATE OF nd SKIP LOCKED
      ),
      "claimed" AS (
        UPDATE "NetworkDevice" AS device
        -- Each device's own interval: NULL (and 0) is the 5-minute default,
        -- and anything below 1 minute is clamped - a walk can take tens of
        -- seconds, so sub-minute schedules would only stack up. Counted from
        -- half a minute before the claim ($5, getPollScheduleStart),
        -- cast as ::timestamptz and never ::timestamp: node-postgres sends a
        -- Date as local wall-clock digits plus an offset, and a ::timestamp
        -- cast would throw the offset away and skew every schedule by the
        -- gap between the app's offset and the database session's timezone.
        SET "nextPollAt" = $5::timestamptz
          + GREATEST(COALESCE(NULLIF(device."pollingIntervalInMinutes", 0), 5), 1)
            * INTERVAL '1 minute'
        FROM "due"
        WHERE device."_id" = "due"."_id"
        RETURNING device."_id"
      ),
      "flags" AS (
        SELECT (
          (SELECT count(*) FROM "due") < $3
          AND EXISTS (
            SELECT 1
            FROM (
              SELECT nd."_id", nd."projectId", nd."probeId",
                nd."isPollingEnabled", nd."deletedAt", nd."hostname",
                nd."monitoringMethod"
              FROM "NetworkDevice" nd
              WHERE nd."probeId" = $1
                AND nd."nextPollAt" <= $2
                AND nd."_id" NOT IN (SELECT "_id" FROM "due")
              ORDER BY nd."nextPollAt" ASC
              LIMIT $6
            ) nd
            LEFT JOIN LATERAL (
              SELECT * FROM "Project" p
              WHERE p."_id" = nd."projectId"
              LIMIT 1
            ) p ON true
            LEFT JOIN LATERAL (
              SELECT * FROM "Probe" pr
              WHERE pr."_id" = nd."probeId"
              LIMIT 1
            ) pr ON true
            WHERE (
              ${Service.getPollableSql("$4")}
            ) IS NOT TRUE
          )
        ) AS "steppedOver"
      )
      SELECT c."_id", f."steppedOver"
      FROM "flags" f
      LEFT JOIN "claimed" c ON true
    `;

    /*
     * A SELECT of the rows the UPDATE wrote, so the answer is those rows:
     * TypeORM hands a top-level UPDATE ... RETURNING back as
     * [rows, rowCount] instead (see updateColumnsByIdIfUnlockedWithoutHooks).
     * One row with no _id when nothing was claimed, for the steppedOver flag.
     */
    const claimedRows: unknown = await this.getRepository().manager.query(
      claimQuery,
      [
        data.probeId.toString(),
        currentDate,
        data.limit,
        activeSubscriptionStatuses,
        Service.getPollScheduleStart(currentDate),
        SET_ASIDE_PER_CLAIM,
      ],
    );

    const rows: Array<{ _id?: string | null; steppedOver?: boolean }> =
      Array.isArray(claimedRows)
        ? (claimedRows as Array<{
            _id?: string | null;
            steppedOver?: boolean;
          }>)
        : [];

    const claimed: Array<ObjectID> = rows
      .filter((row: { _id?: string | null }): boolean => {
        return Boolean(row._id);
      })
      .map((row: { _id?: string | null }) => {
        return new ObjectID(row._id!);
      });

    /*
     * Only run setAsideUnpollable when the claim came up short of `limit` AND
     * stepped over due unpollable rows (matching MonitorProbeService, #12027),
     * eliminating the unconditional second Postgres statement on every healthy
     * poll batch.
     */
    const steppedOver: boolean =
      claimed.length < data.limit &&
      rows.some((row: { steppedOver?: boolean }): boolean => {
        return row.steppedOver === true;
      });

    if (steppedOver) {
      /*
       * Housekeeping that must never cost the probe the devices it was just
       * handed: a failure is logged, the devices stay due, and the next claim
       * tries again.
       */
      try {
        // Another round while a round moved a full batch (Utils/Probe/ClaimSetAside).
        for (
          let round: number = 0;
          round < SET_ASIDE_ROUNDS_PER_CLAIM;
          round++
        ) {
          const setAside: number = await this.setAsideUnpollable({
            probeId: data.probeId,
            currentDate: currentDate,
          });

          if (setAside < SET_ASIDE_PER_CLAIM) {
            break;
          }
        }
      } catch (err) {
        logger.error(
          `claimDevicesForPolling: could not set aside the due network devices of probe ${data.probeId.toString()} that nothing may poll now; the next claim tries again.`,
        );
        logger.error(err);
      }
    }

    return claimed;
  }

  /*
   * How many network devices are waiting for this probe at `dueAt`, by
   * claimDevicesForPolling's own rule (getPollableSql), capped at `limit`
   * (up to PENDING_NETWORK_DEVICE_POLL_COUNT_CAP). Uses the existing
   * (probeId, nextPollAt) index range scan and feeds KEDA probe autoscaling
   * alongside MonitorProbeService.countMonitorProbesDueForProbing (#11921).
   */
  @CaptureSpan()
  public async countDevicesDueForPolling(data: {
    probeId: ObjectID;
    dueAt: Date;
    limit?: number | undefined;
  }): Promise<number> {
    const requestedCap: number =
      data.limit !== undefined
        ? Math.floor(data.limit)
        : PENDING_NETWORK_DEVICE_POLL_COUNT_CAP;

    const cap: number = Math.max(
      0,
      Math.min(requestedCap, PENDING_NETWORK_DEVICE_POLL_COUNT_CAP),
    );

    if (cap === 0) {
      return 0;
    }

    const countQuery: string = `
      SELECT COUNT(*)::int AS "count"
      FROM (
        SELECT 1
        FROM "NetworkDevice" nd
        INNER JOIN "Project" p ON nd."projectId" = p."_id"
        INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
        WHERE nd."probeId" = $1
          AND nd."nextPollAt" <= $2
          AND ${Service.getPollableSql("$4")}
        LIMIT $3
      ) AS "pending"
    `;

    const rows: unknown = await this.getRepository().manager.query(countQuery, [
      data.probeId.toString(),
      data.dueAt,
      cap,
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ]);

    const count: unknown = Array.isArray(rows)
      ? (rows[0] as { count?: unknown } | undefined)?.count
      : undefined;

    return Number(count) || 0;
  }

  /*
   * How many devices this probe polls, by claimDevicesForPolling's own rule
   * (getPollableSql), and how many polls they ask for a minute, each polled
   * on time: a device polled every 5 minutes asks for a fifth of one, by the
   * claim's own reading of its interval (NULL and 0 are 5 minutes, anything
   * under a minute is a minute). What a behind probe's page sizes it by
   * (ProbeDevicePollCapacity, #11880). Reads; locks nothing.
   */
  @CaptureSpan()
  public async getDevicePollDemand(data: {
    probeId: ObjectID;
  }): Promise<{ deviceCount: number; pollsDuePerMinute: number }> {
    const demandQuery: string = `
      SELECT
        COUNT(*)::int AS "deviceCount",
        COALESCE(
          SUM(1.0 / GREATEST(COALESCE(NULLIF(nd."pollingIntervalInMinutes", 0), 5), 1)),
          0
        )::float8 AS "pollsDuePerMinute"
      FROM "NetworkDevice" nd
      INNER JOIN "Project" p ON nd."projectId" = p."_id"
      INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
      WHERE nd."probeId" = $1
        AND ${Service.getPollableSql("$2")}
    `;

    const rows: unknown = await this.getRepository().manager.query(
      demandQuery,
      [
        data.probeId.toString(),
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      ],
    );

    const row: { deviceCount?: unknown; pollsDuePerMinute?: unknown } =
      (Array.isArray(rows)
        ? (rows[0] as
            | { deviceCount?: unknown; pollsDuePerMinute?: unknown }
            | undefined)
        : undefined) || {};

    const deviceCount: number = Number(row.deviceCount);
    const pollsDuePerMinute: number = Number(row.pollsDuePerMinute);

    return {
      deviceCount:
        Number.isFinite(deviceCount) && deviceCount > 0 ? deviceCount : 0,
      pollsDuePerMinute:
        Number.isFinite(pollsDuePerMinute) && pollsDuePerMinute > 0
          ? pollsDuePerMinute
          : 0,
    };
  }

  /*
   * When the first device this probe may poll comes due after `after`, by
   * claimDevicesForPolling's own rule (getPollableSql); null when none of
   * the next ones read may be (Utils/Probe/ClaimNextDue). Read after a
   * claim that handed out nothing, so the probe's pending-work hints can
   * say when to ask again (#12300).
   */
  @CaptureSpan()
  public async getNextPollDueAt(data: {
    probeId: ObjectID;
    after: Date;
  }): Promise<Date | null> {
    const rows: unknown = await this.getRepository().manager.query(
      getClaimNextDueStatement({
        due: `nd."nextPollAt"`,
        sources: [
          {
            from: `"NetworkDevice" nd
            INNER JOIN "Project" p ON nd."projectId" = p."_id"
            INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"`,
            where: `nd."probeId" = $1`,
          },
        ],
        claimable: Service.getPollableSql("$4"),
      }),
      getClaimNextDueParameters({
        probeId: data.probeId,
        after: data.after,
        ruleParameters: [
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ],
      }),
    );

    return readClaimNextDue(rows);
  }

  /*
   * Sets aside the probe's due devices that nothing may poll now
   * (Utils/Probe/ClaimSetAside): polling turned off, no address,
   * monitor-backed, on a probe of another project, or anything of a
   * suspended, blocked or deleted project. Their nextPollAt moves
   * SET_ASIDE_FOR_MINUTES on, plus up to SET_ASIDE_SPREAD_IN_MINUTES, so
   * the claim stops stepping over them on every cycle.
   *
   * Looks at no more than SET_ASIDE_PER_CLAIM of the probe's oldest due
   * devices - the claim has just moved the ones it handed out, so these
   * are what it stepped over, and the pollable ones still waiting behind
   * its limit. Each is judged again here by the claim's own rule
   * (getPollableSql, IS NOT TRUE), so a device the claim would hand out is
   * never moved, and one whose polling was turned back on is left due.
   *
   * One self-committing statement that locks only the devices it moves,
   * FOR NO KEY UPDATE SKIP LOCKED (OneUptime issue #7194): a device a poll
   * result is being written to is left for the next claim.
   *
   * Returns how many devices it set aside.
   */
  @CaptureSpan()
  public async setAsideUnpollable(data: {
    probeId: ObjectID;
    currentDate: Date;
  }): Promise<number> {
    const setAsideQuery: string = `
      WITH "oldestDue" AS (
        SELECT nd."_id"
        FROM "NetworkDevice" nd
        WHERE nd."probeId" = $1
          AND nd."nextPollAt" <= $2
        ORDER BY nd."nextPollAt" ASC
        LIMIT $3
      ),
      "unpollable" AS (
        SELECT nd."_id"
        FROM "NetworkDevice" nd
        LEFT JOIN "Project" p ON nd."projectId" = p."_id"
        LEFT JOIN "Probe" pr ON nd."probeId" = pr."_id"
        WHERE nd."_id" IN (SELECT "_id" FROM "oldestDue")
          AND nd."probeId" = $1
          AND nd."nextPollAt" <= $2
          AND (
            ${Service.getPollableSql("$4")}
          ) IS NOT TRUE
        FOR NO KEY UPDATE OF nd SKIP LOCKED
      ),
      "setAside" AS (
        UPDATE "NetworkDevice" AS device
        SET "nextPollAt" = $2::timestamptz
          + ($5::double precision + random() * $6::double precision)
            * INTERVAL '1 minute'
        FROM "unpollable"
        WHERE device."_id" = "unpollable"."_id"
        RETURNING device."_id"
      )
      SELECT COUNT(*)::int AS "setAside" FROM "setAside"
    `;

    const rows: unknown = await this.getRepository().manager.query(
      setAsideQuery,
      [
        data.probeId.toString(),
        data.currentDate,
        SET_ASIDE_PER_CLAIM,
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        SET_ASIDE_FOR_MINUTES,
        SET_ASIDE_SPREAD_IN_MINUTES,
      ],
    );

    const setAside: number =
      Number(
        Array.isArray(rows)
          ? (rows[0] as { setAside?: unknown } | undefined)?.setAside
          : undefined,
      ) || 0;

    if (setAside > 0) {
      logger.debug(
        `claimDevicesForPolling: probe ${data.probeId.toString()} set aside ${setAside} due network device(s) nothing may poll now.`,
      );
    }

    return setAside;
  }

  /*
   * Whether a network device may be handed to its probe to poll now, as SQL
   * over the aliases the claim's statements use - `nd` (the NetworkDevice),
   * `p` (its Project) and `pr` (its Probe) - with the served subscription
   * statuses bound as `statusesParameter`. The claim hands out the devices
   * it is true for and the set-aside moves the ones it is not true for: one
   * definition, so a device the claim would hand out is never one the
   * set-aside moves. Read through LEFT JOINs, a missing project or probe is
   * NULL here, never true.
   *
   * - Polling on, not deleted, and an address to poll.
   * - The tenancy backstop. onBeforeCreate/onBeforeUpdate refuse a probe
   *   that is not attachable to the device's project, but rows written
   *   before those guards existed are still on disk, and a probe that can
   *   CLAIM a device reads its hostname and its SNMP credentials. A global
   *   probe has no project and may poll anyone; anything else must match
   *   the device's own project or the row is simply never handed out.
   *   isGlobalProbe is NOT NULL DEFAULT false, so there is no third state
   *   here to reason about.
   * - Nothing polls a monitor-backed device. NULL is every device created
   *   before the column existed: those are probe-polled.
   * - The project is served (getActiveProjectStatusQuery): not deleted,
   *   not blocked by a master admin, and its subscriptions not inactive.
   */
  /*
   * The moment a claim at `claimedAt` counts its devices' next polls from:
   * POLL_SCHEDULE_LEAD_MS before it (see claimDevicesForPolling).
   *
   * A probe asks for its devices once a minute, at its own moment of the
   * minute - anywhere in the first 45 seconds (ProbeCronJitter, #11745) -
   * give or take the time its request takes. A device it is handed comes
   * due half a minute before its ask that many minutes on, so that ask
   * finds it due, at whatever moment of the minute the probe asks. A
   * device's polls never come closer than half a minute short of its
   * interval, and one handed out while the probe catches up, mid-minute,
   * waits for the ask after.
   *
   * It was the whole minute nearest the claim (#9499), for probes that all
   * asked at the top of the minute. A probe that asks 30 seconds or more
   * into the minute - about a third of them - counted from the next
   * minute: the device came due just after its next ask, so a 1-minute
   * device was polled every 2 minutes and a 5-minute one every 6 (#12300).
   */
  public static getPollScheduleStart(claimedAt: Date): Date {
    return new Date(claimedAt.getTime() - POLL_SCHEDULE_LEAD_MS);
  }

  /*
   * For each probe, when its longest-waiting device poll was due: the
   * oldest nextPollAt, at or before `dueAt`, of the devices the claim would
   * hand it now (getPollableSql), or null when none waits. What
   * Probe:UpdateBehind reads once a minute to say a probe is behind on its
   * network devices (Types/Probe/ProbeBehind, OneUptime issue #9499): the
   * device twin of MonitorProbeService.getOldestWaitingCheckDueAt.
   *
   * Per probe, the claim's own range of the (probeId, nextPollAt) index,
   * stopped at its first row that may be polled: a probe that keeps up has
   * next to nothing in it, and the claim sets aside the due rows nothing
   * may poll. PROBES_PER_LATE_POLL_READ probes a statement.
   */
  @CaptureSpan()
  public async getOldestWaitingPollDueAt(data: {
    probeIds: Array<ObjectID>;
    dueAt: Date;
  }): Promise<Map<string, Date | null>> {
    const oldest: Map<string, Date | null> = new Map<string, Date | null>();
    const probeIds: Array<string> = Array.from(
      new Set(
        data.probeIds
          .map((id: ObjectID): string => {
            return id.toString();
          })
          .filter((id: string): boolean => {
            return ObjectID.isValidUUID(id);
          }),
      ),
    );

    for (
      let start: number = 0;
      start < probeIds.length;
      start += PROBES_PER_LATE_POLL_READ
    ) {
      const chunk: Array<string> = probeIds.slice(
        start,
        start + PROBES_PER_LATE_POLL_READ,
      );

      // `watched`, not `pr`: getPollableSql names the device's Probe `pr`.
      const rows: unknown = await this.getRepository().manager.query(
        `
          SELECT watched."probeId"::text AS "probeId",
            (
              SELECT nd."nextPollAt"
              FROM "NetworkDevice" nd
              INNER JOIN "Project" p ON nd."projectId" = p."_id"
              INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
              WHERE nd."probeId" = watched."probeId"
                AND nd."nextPollAt" <= $2
                AND ${Service.getPollableSql("$3")}
              ORDER BY nd."nextPollAt" ASC
              LIMIT 1
            ) AS "oldestDueAt"
          FROM unnest($1::uuid[]) AS watched("probeId")
        `,
        [
          chunk,
          data.dueAt,
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ],
      );

      for (const row of Array.isArray(rows) ? rows : []) {
        const probeRow: {
          probeId?: string;
          oldestDueAt?: Date | string | null;
        } = row as { probeId?: string; oldestDueAt?: Date | string | null };

        if (probeRow.probeId) {
          oldest.set(probeRow.probeId, Service.toDate(probeRow.oldestDueAt));
        }
      }
    }

    for (const probeId of probeIds) {
      if (!oldest.has(probeId)) {
        oldest.set(probeId, null);
      }
    }

    return oldest;
  }

  /*
   * The devices whose SNMPv3 users a probe's trap receiver takes (OneUptime
   * issue #11005): the devices assigned to the probe - held to the claim's
   * tenancy backstop and to a project that is served, as polling is - that
   * carry an SNMPv3 credential anywhere: their own, the credential profile
   * they name, or their site's. Only their IDs: the credentials themselves
   * are read through the service, which decrypts them, and only for these
   * devices, so a fleet polled over v2c costs one statement and decrypts
   * nothing.
   *
   * Polling switched off or a monitor-backed device still counts: neither
   * stops a device's traps from being matched to it. A profile of another
   * project is let through here and dropped by the hydration's tenancy check
   * (NetworkDeviceHydrationUtil.resolveSnmpV3Carriers), loudly.
   *
   * The version columns are free text: "V3" as forms write it, "3" as the
   * enum spells it (SnmpVersionUtil.parse reads both).
   */
  @CaptureSpan()
  public async findDeviceIdsWithSnmpV3OnProbe(data: {
    probeId: ObjectID;
    limit: number;
  }): Promise<Array<ObjectID>> {
    const rows: unknown = await this.getRepository().manager.query(
      `
        SELECT nd."_id"::text AS "id"
        FROM "NetworkDevice" nd
        INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
        INNER JOIN "Project" p ON nd."projectId" = p."_id"
        LEFT JOIN "NetworkSnmpCredentialProfile" dp
          ON dp."_id" = nd."snmpCredentialProfileId" AND dp."deletedAt" IS NULL
        LEFT JOIN "NetworkSite" s
          ON s."_id" = nd."siteId" AND s."deletedAt" IS NULL
        LEFT JOIN "NetworkSnmpCredentialProfile" sp
          ON sp."_id" = s."snmpCredentialProfileId" AND sp."deletedAt" IS NULL
        WHERE nd."probeId" = $1
          AND nd."deletedAt" IS NULL
          AND ${Service.getTrapReceiverTenancySql("nd", "$2")}
          AND (
            lower(btrim(coalesce(nd."snmpVersion", ''))) IN ('3', 'v3')
            OR lower(btrim(coalesce(dp."snmpVersion", ''))) IN ('3', 'v3')
            OR lower(btrim(coalesce(sp."snmpVersion", ''))) IN ('3', 'v3')
          )
        ORDER BY nd."_id"
        LIMIT $3
      `,
      [
        data.probeId.toString(),
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        Math.max(0, Math.floor(data.limit)),
      ],
    );

    return Service.readIds(rows);
  }

  /*
   * The sites whose default credential profile a probe's trap receiver
   * takes (OneUptime issue #11174): the sites whose own Default Probe it
   * is, with a default credential profile that is SNMPv3 - so a device not
   * added yet is taken as its neighbours are, and its first trap kept as
   * from an unknown source. Held to the tenancy the devices' read is: a
   * project's own probe only for its own project's sites, a global probe
   * for the sites that name it, and only sites of a project that is
   * served. A site that only inherits its probe from a parent site names
   * none, and is not one: its default profile reaches no probe until a
   * device is added to it, as Add Device fills in the site's own Default
   * Probe.
   *
   * IDs only, with the profile each names: the profile is read through the
   * hydration, which drops one of another project loudly
   * (NetworkDeviceHydrationUtil.resolveSiteDefaultSnmpV3Carriers).
   */
  @CaptureSpan()
  public async findSitesWithSnmpV3DefaultOnProbe(data: {
    probeId: ObjectID;
    limit: number;
  }): Promise<Array<NetworkSite>> {
    const rows: unknown = await this.getRepository().manager.query(
      `
        SELECT s."_id"::text AS "id",
          s."projectId"::text AS "projectId",
          s."snmpCredentialProfileId"::text AS "snmpCredentialProfileId"
        FROM "NetworkSite" s
        INNER JOIN "Probe" pr ON s."probeId" = pr."_id"
        INNER JOIN "Project" p ON s."projectId" = p."_id"
        INNER JOIN "NetworkSnmpCredentialProfile" cp
          ON cp."_id" = s."snmpCredentialProfileId" AND cp."deletedAt" IS NULL
        WHERE s."probeId" = $1
          AND s."deletedAt" IS NULL
          AND ${Service.getTrapReceiverTenancySql("s", "$2")}
          AND lower(btrim(coalesce(cp."snmpVersion", ''))) IN ('3', 'v3')
        ORDER BY s."_id"
        LIMIT $3
      `,
      [
        data.probeId.toString(),
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        Math.max(0, Math.floor(data.limit)),
      ],
    );

    const sites: Array<NetworkSite> = [];

    for (const row of Array.isArray(rows) ? rows : []) {
      const record: {
        id?: unknown;
        projectId?: unknown;
        snmpCredentialProfileId?: unknown;
      } = row as {
        id?: unknown;
        projectId?: unknown;
        snmpCredentialProfileId?: unknown;
      };
      const id: string = String(record.id || "");
      const projectId: string = String(record.projectId || "");
      const profileId: string = String(record.snmpCredentialProfileId || "");

      if (
        !ObjectID.isValidUUID(id) ||
        !ObjectID.isValidUUID(projectId) ||
        !ObjectID.isValidUUID(profileId)
      ) {
        continue;
      }

      const site: NetworkSite = new NetworkSite(new ObjectID(id));
      site.projectId = new ObjectID(projectId);
      site.snmpCredentialProfileId = new ObjectID(profileId);
      sites.push(site);
    }

    return sites;
  }

  /*
   * The devices on a probe at any of a set of addresses, with the columns
   * that say which addresses are theirs: their hostname, when it is one,
   * and their Other Addresses. What a global probe's refused SNMPv3 traps
   * are split by (#11173, SnmpTrapRefusalShares): each goes to the one
   * project whose device has its source address. Held to the same tenancy
   * and served projects as the users a probe takes.
   *
   * The SQL narrows by the address as typed (an exact hostname, an IPv6
   * hostname of any spelling, an Other Addresses text that contains it),
   * and the caller compares canonical forms, as a device's page does.
   */
  @CaptureSpan()
  public async findDevicesAtAddressesOnProbe(data: {
    probeId: ObjectID;
    addresses: Array<string>;
  }): Promise<Array<Model>> {
    const addresses: Array<string> = Array.from(
      new Set(
        data.addresses
          .map((address: string): string => {
            return (address || "").trim();
          })
          .filter((address: string): boolean => {
            return address.length > 0;
          }),
      ),
    ).slice(0, MAX_ADDRESSES_PER_PROBE_ADDRESS_READ);

    if (addresses.length === 0) {
      return [];
    }

    const rows: unknown = await this.getRepository().manager.query(
      `
        SELECT nd."_id"::text AS "id",
          nd."projectId"::text AS "projectId",
          nd."hostname" AS "hostname",
          nd."otherAddresses" AS "otherAddresses"
        FROM "NetworkDevice" nd
        INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
        INNER JOIN "Project" p ON nd."projectId" = p."_id"
        WHERE nd."probeId" = $1
          AND nd."deletedAt" IS NULL
          AND ${Service.getTrapReceiverTenancySql("nd", "$2")}
          AND (
            nd."hostname" = ANY($3::text[])
            OR (strpos(nd."hostname", ':') > 0)
            OR nd."otherAddresses" LIKE ANY($4::text[])
          )
        ORDER BY nd."_id"
        LIMIT $5
      `,
      [
        data.probeId.toString(),
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        addresses,
        addresses.map((address: string): string => {
          // Addresses are digits, hex, dots and colons: nothing LIKE reads as a wildcard.
          return `%${address.replace(/[%_\\]/g, "")}%`;
        }),
        MAX_DEVICES_PER_PROBE_ADDRESS_READ,
      ],
    );

    return Service.readAddressedDevices(rows);
  }

  /*
   * The devices on a probe registered by a DNS name, with the columns that
   * say which addresses are theirs: the name, and their Other Addresses.
   * What a probe's refused SNMPv3 traps are also matched by (#11406): the
   * names are resolved as trap matching resolves them, so a device added
   * as "san-sw-01.example.com" finds its refusals too, and a name that
   * resolves to an address another project's device has gives the refusal
   * to nobody. Held to the same tenancy and served projects as
   * findDevicesAtAddressesOnProbe, in a stable order, at most `limit`.
   *
   * The SQL leaves out what is plainly an address (digits and dots, or a
   * colon); the caller reads what is left with IP.isIP, as trap matching
   * does, and resolves the rest.
   */
  @CaptureSpan()
  public async findDnsNamedDevicesOnProbe(data: {
    probeId: ObjectID;
    limit: number;
  }): Promise<Array<Model>> {
    const rows: unknown = await this.getRepository().manager.query(
      `
        SELECT nd."_id"::text AS "id",
          nd."projectId"::text AS "projectId",
          nd."hostname" AS "hostname",
          nd."otherAddresses" AS "otherAddresses"
        FROM "NetworkDevice" nd
        INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
        INNER JOIN "Project" p ON nd."projectId" = p."_id"
        WHERE nd."probeId" = $1
          AND nd."deletedAt" IS NULL
          AND ${Service.getTrapReceiverTenancySql("nd", "$2")}
          AND nd."hostname" IS NOT NULL
          AND strpos(nd."hostname", ':') = 0
          AND btrim(nd."hostname") !~ '^[0-9.]*$'
        ORDER BY nd."_id"
        LIMIT $3
      `,
      [
        data.probeId.toString(),
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        Math.max(0, Math.floor(data.limit)),
      ],
    );

    return Service.readAddressedDevices(rows).filter(
      (device: Model): boolean => {
        const hostname: string = (device.hostname || "").trim();

        return hostname.length > 0 && !IP.isIP(hostname);
      },
    );
  }

  /*
   * Whether a project uses a probe - has a device on it, or a site whose
   * Default Probe it is - held to the tenancy and the served projects above,
   * and which of `siteIds` are that project's sites whose Default Probe the
   * probe is. What a global probe's SNMPv3 trap from an address no device
   * has is checked by before it is kept in the project whose credential
   * signed it (#11174, SnmpTrapUnmatchedHome): the probe only says whose
   * credential it was, and is held to the projects that use it.
   */
  @CaptureSpan()
  public async findProbeUseByProject(data: {
    probeId: ObjectID;
    projectId: ObjectID;
    siteIds: Array<string>;
  }): Promise<{ isUsed: boolean; siteIds: Array<string> }> {
    const siteIds: Array<string> = data.siteIds
      .filter((id: string): boolean => {
        return ObjectID.isValidUUID(id);
      })
      .slice(0, MAX_ADDRESSES_PER_PROBE_ADDRESS_READ);

    const rows: unknown = await this.getRepository().manager.query(
      `
        SELECT
          (
            EXISTS (
              SELECT 1
              FROM "NetworkDevice" nd
              INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"
              INNER JOIN "Project" p ON nd."projectId" = p."_id"
              WHERE nd."probeId" = $1
                AND nd."projectId" = $2
                AND nd."deletedAt" IS NULL
                AND ${Service.getTrapReceiverTenancySql("nd", "$3")}
            )
            OR EXISTS (
              SELECT 1
              FROM "NetworkSite" s
              INNER JOIN "Probe" pr ON s."probeId" = pr."_id"
              INNER JOIN "Project" p ON s."projectId" = p."_id"
              WHERE s."probeId" = $1
                AND s."projectId" = $2
                AND s."deletedAt" IS NULL
                AND ${Service.getTrapReceiverTenancySql("s", "$3")}
            )
          ) AS "isUsed",
          coalesce(
            (
              SELECT array_agg(s."_id"::text ORDER BY s."_id")
              FROM "NetworkSite" s
              INNER JOIN "Probe" pr ON s."probeId" = pr."_id"
              INNER JOIN "Project" p ON s."projectId" = p."_id"
              WHERE s."_id" = ANY($4::uuid[])
                AND s."probeId" = $1
                AND s."projectId" = $2
                AND s."deletedAt" IS NULL
                AND ${Service.getTrapReceiverTenancySql("s", "$3")}
            ),
            ARRAY[]::text[]
          ) AS "siteIds"
      `,
      [
        data.probeId.toString(),
        data.projectId.toString(),
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        siteIds,
      ],
    );

    const first: { isUsed?: unknown; siteIds?: unknown } | undefined = (
      Array.isArray(rows) ? rows[0] : undefined
    ) as { isUsed?: unknown; siteIds?: unknown } | undefined;

    const verifiedSiteIds: unknown = first?.siteIds;

    return {
      isUsed: first?.isUsed === true,
      siteIds: (Array.isArray(verifiedSiteIds) ? verifiedSiteIds : [])
        .map((id: unknown): string => {
          return String(id || "").toLowerCase();
        })
        .filter((id: string): boolean => {
          return ObjectID.isValidUUID(id);
        }),
    };
  }

  /*
   * Whose records a probe's trap receiver may be handed, and its refusals
   * kept for: the poll claim's tenancy backstop - a project's own probe only
   * its own project's, a global probe any project's - and only a project
   * that is served (not deleted, not blocked, its subscriptions active).
   * `alias` is the table read, joined to its probe as `pr` and its project
   * as `p`; `statusesParameter` binds the active subscription statuses.
   */
  private static getTrapReceiverTenancySql(
    alias: string,
    statusesParameter: string,
  ): string {
    return [
      `(pr."isGlobalProbe" = true OR pr."projectId" = ${alias}."projectId")`,
      `p."deletedAt" IS NULL`,
      `p."isBlocked" = false`,
      `(p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY(${statusesParameter}::text[]))`,
      `(p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY(${statusesParameter}::text[]))`,
    ].join("\n          AND ");
  }

  /*
   * The rows of findDevicesAtAddressesOnProbe and findDnsNamedDevicesOnProbe
   * as devices: ID and project, with the hostname and Other Addresses that
   * say which addresses are theirs. A row whose IDs are not IDs is left out.
   */
  private static readAddressedDevices(rows: unknown): Array<Model> {
    const devices: Array<Model> = [];

    for (const row of Array.isArray(rows) ? rows : []) {
      const record: {
        id?: unknown;
        projectId?: unknown;
        hostname?: unknown;
        otherAddresses?: unknown;
      } = row as {
        id?: unknown;
        projectId?: unknown;
        hostname?: unknown;
        otherAddresses?: unknown;
      };
      const id: string = String(record.id || "");
      const projectId: string = String(record.projectId || "");

      if (!ObjectID.isValidUUID(id) || !ObjectID.isValidUUID(projectId)) {
        continue;
      }

      const device: Model = new Model(new ObjectID(id));
      device.projectId = new ObjectID(projectId);

      if (typeof record.hostname === "string") {
        device.hostname = record.hostname;
      }

      if (typeof record.otherAddresses === "string") {
        device.otherAddresses = record.otherAddresses;
      }

      devices.push(device);
    }

    return devices;
  }

  /*
   * The probes these devices are on, deleted or not, in one statement:
   * whose trap receivers take their SNMPv3 users.
   */
  private async findProbeIdsOfDevices(
    deviceIds: Array<ObjectID>,
  ): Promise<Array<ObjectID>> {
    const rows: unknown = await this.getRepository().manager.query(
      `
        SELECT DISTINCT "probeId"::text AS "id"
        FROM "NetworkDevice"
        WHERE "_id" = ANY($1::uuid[])
          AND "probeId" IS NOT NULL
      `,
      [
        deviceIds.map((deviceId: ObjectID): string => {
          return deviceId.toString();
        }),
      ],
    );

    return Service.readIds(rows);
  }

  private static readIds(rows: unknown): Array<ObjectID> {
    return (Array.isArray(rows) ? rows : [])
      .map((row: unknown): string => {
        return String((row as { id?: unknown }).id || "");
      })
      .filter((id: string): boolean => {
        return ObjectID.isValidUUID(id);
      })
      .map((id: string): ObjectID => {
        return new ObjectID(id);
      });
  }

  private static toDate(value: Date | string | null | undefined): Date | null {
    if (!value) {
      return null;
    }

    const date: Date = value instanceof Date ? value : new Date(value);

    return isNaN(date.getTime()) ? null : date;
  }

  private static getPollableSql(statusesParameter: string): string {
    return [
      `nd."isPollingEnabled" = true`,
      `nd."deletedAt" IS NULL`,
      `nd."hostname" IS NOT NULL`,
      `(pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")`,
      `(nd."monitoringMethod" IS NULL OR nd."monitoringMethod" <> 'Monitor')`,
      `p."deletedAt" IS NULL`,
      `p."isBlocked" = false`,
      `(p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY(${statusesParameter}::text[]))`,
      `(p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY(${statusesParameter}::text[]))`,
    ].join("\n          AND ");
  }

  /*
   * Whether an update can turn a device the claim set aside into one it
   * hands out: polling switched on, an address written, or a probe
   * assigned. A Monitor -> Probe switch makes the device due itself
   * (onUpdateSuccess); a project served again is picked up when its
   * devices next come due (Utils/Probe/ClaimSetAside).
   */
  public static mayMakePollable(data: unknown): boolean {
    if (!data || typeof data !== "object") {
      return false;
    }

    const written: Record<string, unknown> = data as Record<string, unknown>;
    const dataKeys: Array<string> = Object.keys(written);

    return (
      written["isPollingEnabled"] === true ||
      (dataKeys.includes("hostname") && Boolean(written["hostname"])) ||
      (RelationIdUtil.isWritten(dataKeys, PROBE_KEYS) &&
        RelationIdUtil.readConsistent(written, PROBE_KEYS, "Probe") !== null)
    );
  }

  /*
   * Makes these devices due now, unless they are due already: a device that
   * may be polled again - polling turned back on, an address or a probe
   * given - may have been set aside by the claim for up to
   * SET_ASIDE_FOR_MINUTES (setAsideUnpollable), and must not wait for it.
   * Matches every device it names and moves it with LEAST, so a device a
   * claim is setting aside at this moment is waited for and moved back as
   * that claim left it (see MonitorProbeService.makeDueNow for why a
   * filter on the future would miss it).
   */
  private async makeDueNow(deviceIds: Array<ObjectID>): Promise<void> {
    const ids: Array<string> = deviceIds
      .map((id: ObjectID): string => {
        return id.toString();
      })
      .filter((id: string): boolean => {
        return ObjectID.isValidUUID(id);
      });

    if (ids.length === 0) {
      return;
    }

    const rows: unknown = await this.getRepository().manager.query(
      `
        WITH "madeDue" AS (
          UPDATE "NetworkDevice"
          SET "nextPollAt" = LEAST("nextPollAt", $2::timestamptz)
          WHERE "_id" = ANY($1::uuid[])
            AND "deletedAt" IS NULL
          RETURNING "probeId"
        )
        SELECT DISTINCT "probeId"::text AS "id"
        FROM "madeDue"
        WHERE "probeId" IS NOT NULL
      `,
      [ids, OneUptimeDate.getCurrentDate()],
    );

    /*
     * Each probe they are on is told within seconds, not at its fallback
     * poll: one a device was moved to may hold no hint of it at all, or the
     * due time of its own devices (#12511).
     */
    await ProbePendingWorkHints.markProbesPending({
      features: [ProbePendingWorkFeature.NetworkDevices],
      readProbeIds: async (): Promise<Array<ObjectID>> => {
        return Service.readIds(rows);
      },
    });
  }

  /*
   * The devices of this update whose address changed lose their discovered
   * details (issue #5185). Read off the snapshot onBeforeUpdate takes for
   * every write of an identity column, hostname among them. Hook-free and
   * without moving updatedAt: it is the server's bookkeeping, riding on a
   * write that already moved it.
   */
  private async clearDiscoveredDetailsAfterAddressChange(
    onUpdate: OnUpdate<Model>,
    updatedItemIds: Array<ObjectID>,
  ): Promise<void> {
    const data: Record<string, unknown> = (onUpdate.updateBy.data ||
      {}) as unknown as Record<string, unknown>;

    if (!("hostname" in data) || data["hostname"] === undefined) {
      return;
    }

    const newAddress: string = normalizeIdentityValue(data["hostname"]);
    const updatedIds: Set<string> = new Set<string>(
      updatedItemIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );
    const previousDevices: Array<Model> =
      (onUpdate.carryForward?.previousDevices as Array<Model> | undefined) ||
      [];

    for (const previousDevice of previousDevices) {
      if (!previousDevice.id || !updatedIds.has(previousDevice.id.toString())) {
        continue;
      }

      if (normalizeIdentityValue(previousDevice.hostname) === newAddress) {
        continue;
      }

      await this.updateColumnsByIdWithoutHooks({
        id: previousDevice.id,
        data: { discoveredDetails: null } as unknown as PartialEntity<Model>,
        skipUpdateDateColumn: true,
      });
    }
  }

  /*
   * Writes what one poll found about a device's health, unless the device
   * already holds the verdict of a poll received after this one (OneUptime
   * issue #7389).
   *
   * During a queue backlog a poll can wait many minutes before a worker
   * takes it, and polls are not taken in the order they were received: a
   * retried job goes back behind the backlog, and one job can simply wait
   * longer than the poll after it. Before this, the poll processed last won,
   * so an older poll could put its reachability back over a newer one's. The
   * device's status, its site rollup and the topology all read that.
   *
   * So the verdict carries its receipt time (`lastPollReceivedAt`), and the
   * write is one UPDATE whose own WHERE asks for an older one. The check and
   * the write cannot drift apart. An UPDATE that waits for another writer's
   * lock asks again on the row that writer left, so when two polls of a
   * device are written at once, the newer one's verdict stands whichever
   * commits first. Not SKIP LOCKED: the writer holding the row may be an
   * older poll, and skipping would leave its verdict standing.
   *
   * What it writes:
   *   - lastPollReceivedAt: the receipt time, the guard's own column.
   *   - lastPolledAt: when this worker processed the poll. It stays
   *     processing time on purpose. The stale-poll check
   *     (NetworkDeviceStalePoll), the topology's "polling stopped" backstop
   *     and the stale pill (DeviceReachabilityUtil) all read it to tell
   *     whether polls are still arriving, and a backlog does not stop them.
   *     Stamped with the receipt time, a backlog longer than three polling
   *     intervals would page every Network Device monitor as unreachable.
   *   - isReachable and isSnmpReachable: the verdict.
   *   - lastSeenAt (reachable) and lastSnmpSeenAt (walk succeeded): when the
   *     device answered, which is when the poll was received. Never moved
   *     backwards (GREATEST): a time stamped before an upgrade was a
   *     processing time, later than the receipt times of the polls still
   *     queued behind it.
   *   - The cached interface counts, when the poll has any to say. They are
   *     health columns too: the device list and the site overview read
   *     interfacesDown.
   *   - The poll's details (OneUptime issue #7393), when it has any: the
   *     rate baseline (lastWalkLog) and the SNMP table and transceiver
   *     snapshots. Each poll wrote the device row three or four times - the
   *     claim, the baseline, the verdict, and for a device with tables or
   *     optics the hooked write of its snapshots, which change on every
   *     poll - and each write was a new version of the product's most
   *     written row, and one more writer a person's save of the device
   *     queued behind. Now a poll writes the row twice: its claim, and this.
   *     And the details take the verdict's guard, so an older poll's
   *     baseline and snapshots never land over a newer one's either.
   *
   * A monitor-backed device has no verdict (`verdict` null): its bound
   * monitor owns its health, so only the guard and the poll's details are
   * written - they are inventory, not health.
   *
   * Hook-free, as the walk baseline always was: no NetworkDeviceService
   * update hook reads any of these columns (NetworkDeviceWalkLogWritePath
   * pins the list). Scoped to the device's project, and never written to a
   * deleted device. Moves `updatedAt`, as the hooked writes that used to
   * carry these did; `version` stays, as the baseline's write left it.
   *
   * Returns whether it wrote. False means the device holds a newer poll's
   * result, or is gone. A lock timeout or a deadlock is thrown, for the
   * caller to leave to the next poll.
   */
  @CaptureSpan()
  public async writePollVerdict(data: {
    projectId: ObjectID;
    deviceId: ObjectID;
    // When OneUptime's ingest API received the poll.
    receivedAt: Date;
    // When this worker processed it: lastPolledAt (see above).
    processedAt: Date;
    // Null for a monitor-backed device: its bound monitor owns its health.
    verdict: NetworkDevicePollVerdict | null;
    details?: NetworkDevicePollDetails | undefined;
  }): Promise<boolean> {
    const params: Array<unknown> = [
      data.deviceId.toString(),
      data.projectId.toString(),
      data.receivedAt,
    ];

    // The next placeholder, for a value pushed onto params.
    const param: (value: unknown) => string = (value: unknown): string => {
      params.push(value);
      return `$${params.length}`;
    };

    const setClauses: Array<string> = [
      `"lastPollReceivedAt" = $3::timestamptz`,
    ];

    if (data.verdict) {
      setClauses.push(
        `"lastPolledAt" = ${param(data.processedAt)}::timestamptz`,
        `"isReachable" = ${param(data.verdict.isReachable)}::boolean`,
        `"isSnmpReachable" = ${param(data.verdict.isSnmpReachable)}::boolean`,
      );

      if (data.verdict.isReachable) {
        setClauses.push(
          `"lastSeenAt" = GREATEST("lastSeenAt", $3::timestamptz)`,
        );
      }

      if (data.verdict.isSnmpReachable === true) {
        setClauses.push(
          `"lastSnmpSeenAt" = GREATEST("lastSnmpSeenAt", $3::timestamptz)`,
        );
      }

      if (data.verdict.interfaceCounts !== undefined) {
        const counts: NetworkDeviceInterfaceCounts | null =
          data.verdict.interfaceCounts;

        setClauses.push(
          `"interfacesTotal" = ${param(counts?.total ?? null)}::integer`,
          `"interfacesUp" = ${param(counts?.up ?? null)}::integer`,
          `"interfacesDown" = ${param(counts?.down ?? null)}::integer`,
        );
      }
    }

    for (const column of NETWORK_DEVICE_POLL_DETAIL_COLUMNS) {
      const value: unknown = data.details?.[column];

      if (value !== undefined) {
        setClauses.push(
          `"${column}" = ${param(value === null ? null : JSON.stringify(value))}::jsonb`,
        );
      }
    }

    setClauses.push(`"updatedAt" = CURRENT_TIMESTAMP`);

    /*
     * In a CTE so the statement is a SELECT of the rows it wrote: TypeORM
     * answers a top-level UPDATE ... RETURNING with [rows, rowCount], which
     * reads the same whether or not it wrote.
     *
     * With the device's reachability as it was ("before"): a verdict that
     * changes it changes what the device's site rolls up (#12374), and the
     * site is marked due below. Every part of one statement reads the same
     * snapshot, so "before" reads the row as it was when the statement
     * began, never as the UPDATE left it. A poll of the same device written
     * by another statement meanwhile compares against that one's own
     * "before", and marks the site itself.
     */
    const sql: string = `
      WITH "written" AS (
        UPDATE "NetworkDevice"
        SET ${setClauses.join(",\n          ")}
        WHERE "_id" = $1
          AND "projectId" = $2
          AND "deletedAt" IS NULL
          AND ("lastPollReceivedAt" IS NULL OR "lastPollReceivedAt" < $3::timestamptz)
        RETURNING "_id", "siteId", "isReachable"
      ),
      "before" AS (
        SELECT "_id", "isReachable"
        FROM "NetworkDevice"
        WHERE "_id" = $1
      )
      SELECT "written"."_id", "written"."siteId",
        "before"."isReachable" AS "wasReachable", "written"."isReachable"
      FROM "written"
      LEFT JOIN "before" ON "before"."_id" = "written"."_id"
    `;

    const result: unknown = await this.getRepository().manager.query(
      sql,
      params,
    );
    const written: Array<{
      siteId?: unknown;
      wasReachable?: unknown;
      isReachable?: unknown;
    }> = Array.isArray(result) ? result : [];

    if (written.length === 0) {
      return false;
    }

    /*
     * A verdict that changes the device's reachability - up to down, down to
     * up, or its first - changes its site's rollup, and for a probe-polled
     * device no monitor status says so: the stale-rollup sweep used to
     * catch it within ten minutes, by rolling every site up again (#12374).
     * The device's site, and the sites above it, are marked due for the
     * project's rollup job. Never fails the write: the verdict is in.
     */
    const row: {
      siteId?: unknown;
      wasReachable?: unknown;
      isReachable?: unknown;
    } = written[0]!;
    const siteId: string = String(row.siteId || "");

    if (
      data.verdict &&
      ObjectID.isValidUUID(siteId) &&
      (row.wasReachable ?? null) !== (row.isReachable ?? null)
    ) {
      try {
        await NetworkSiteService.requestRollupsForSitesAndAncestors([
          { projectId: data.projectId, siteId: new ObjectID(siteId) },
        ]);
      } catch (error) {
        logger.error(
          `NetworkDeviceService.writePollVerdict: could not mark the site of network device ${data.deviceId.toString()} due for its rollup after its reachability changed: ${error}`,
        );
      }
    }

    return true;
  }

  /*
   * Merges what discovery read into devices' discovered details (OneUptime
   * issue #5185) - the one way the server writes that column after a device
   * is created.
   *
   * Three writers share the column: the discovery engine (what a scan read
   * at each device's address), the ARP learner (the MAC a router's table
   * gave a device) and the poll pipeline (the address a device's DNS name
   * resolves to). Each owns its own top-level keys, and a merge is
   * `(details - unset) || set` inside one UPDATE, so a writer can never
   * overwrite a key another one wrote moments earlier: the row lock
   * serialises the statements, and each reads the column as the one before
   * it left it. No read-modify-write, so no lost update.
   *
   * Batched: every patch of a chunk travels in ONE jsonb parameter and is
   * unpacked by jsonb_to_recordset, so a scan that reports thousands of
   * registered devices costs a statement per DISCOVERED_DETAILS_MERGE_
   * CHUNK_SIZE devices rather than one per device. Scoped to the project the
   * caller names and to devices that are not deleted, so a patch can never
   * reach another tenant's row, nor bring a deleted one back to life.
   *
   * Every entry is re-read through the column's own reader before it is
   * written, and only the column's own keys may be set or dropped: what
   * reaches the database is exactly what the reader accepts.
   *
   * Hook-free and leaves `updatedAt` alone, like the poll's own bookkeeping
   * writes: nothing about the device's settings changed.
   *
   * It never waits for a device while holding another (OneUptime issue
   * #7194). Each chunk is merged into the devices nobody else holds right
   * now - FOR NO KEY UPDATE SKIP LOCKED - so the statement never waits at
   * all. It used to: one UPDATE of up to 500 devices took their row locks in
   * whatever order the plan met them and waited for each device another
   * writer held, holding every device it had already reached. Two routers
   * whose ARP tables name the same devices did that to each other, and to
   * every poll writing one of those devices - lock queues, lock timeouts
   * and deadlocks, and each failure took the whole chunk with it.
   *
   * A device skipped that way is then merged on its own, waiting only for
   * that one device - unless the caller says `skipLockedDevices`: a reading
   * the next poll takes again anyway (the walk's own readings, a router's
   * ARP table) is not worth waiting for, and is simply left for it. A device
   * still held after lock_timeout is logged and left for the next reading
   * rather than failing the devices around it.
   *
   * Returns how many devices it wrote.
   */
  @CaptureSpan()
  public async mergeDiscoveredDetails(data: {
    projectId: ObjectID;
    patches: Array<DiscoveredDetailsMerge>;
    // Leave a device another writer holds to the next reading. See above.
    skipLockedDevices?: boolean | undefined;
  }): Promise<number> {
    const rows: Array<DiscoveredDetailsMergeRow> = [];

    for (const patch of data.patches) {
      const id: string = patch.deviceId ? patch.deviceId.toString() : "";

      if (!ObjectID.isValidUUID(id)) {
        continue;
      }

      const set: Record<string, unknown> = toDiscoveredDetailsJson(
        readNetworkDeviceDiscoveredDetails(patch.set || {}),
      );
      const unset: Array<string> = (patch.unset || []).filter(
        (key: string): boolean => {
          return isDiscoveredDetailsKey(key) && !(key in set);
        },
      );

      if (Object.keys(set).length === 0 && unset.length === 0) {
        continue;
      }

      rows.push({ id: id, set: set, unset: unset });
    }

    let written: number = 0;
    // Every device written, lower case: whose maker may have changed.
    const mergedIds: Set<string> = new Set<string>();
    const leftOver: Array<DiscoveredDetailsMergeRow> = [];

    for (
      let offset: number = 0;
      offset < rows.length;
      offset += DISCOVERED_DETAILS_MERGE_CHUNK_SIZE
    ) {
      const chunk: Array<DiscoveredDetailsMergeRow> = rows.slice(
        offset,
        offset + DISCOVERED_DETAILS_MERGE_CHUNK_SIZE,
      );

      const writtenIds: Set<string> = await this.mergeDiscoveredDetailsRows({
        projectId: data.projectId,
        rows: chunk,
        skipLocked: true,
      });

      written += writtenIds.size;

      for (const id of writtenIds) {
        mergedIds.add(id);
      }

      for (const row of chunk) {
        if (!writtenIds.has(row.id.toLowerCase())) {
          leftOver.push(row);
        }
      }
    }

    /*
     * What the first pass did not write: devices another writer held - and
     * devices that are gone or another project's, which this pass leaves
     * unwritten again at the cost of one indexed read each. Unless the
     * caller leaves those to the next reading.
     */
    if (!data.skipLockedDevices) {
      for (const row of leftOver) {
        try {
          const writtenIds: Set<string> = await this.mergeDiscoveredDetailsRows(
            {
              projectId: data.projectId,
              rows: [row],
              skipLocked: false,
            },
          );

          written += writtenIds.size;

          for (const id of writtenIds) {
            mergedIds.add(id);
          }
        } catch (error) {
          if (!isPostgresLockContentionError(error)) {
            throw error;
          }

          logger.warn(
            `Discovered details of network device ${row.id} were not merged: another writer held the device past the lock timeout. The next reading records them.`,
          );
        }
      }
    }

    await this.refreshManufacturerAfterMerge(rows, mergedIds);

    return written;
  }

  /*
   * The maker the lists file a device under (issue #9363), worked out again
   * for each device a merge wrote one of the keys it reads into: the SNMP
   * identity a scan read, the Discovered Devices list's maker, its
   * controller's reading. A merge of anything else - a MAC an ARP table gave
   * a device, the address its name resolves to - cannot change it and reads
   * nothing more. Never fatal: the details are written, and the device's
   * next write works its maker out again.
   */
  private async refreshManufacturerAfterMerge(
    rows: Array<DiscoveredDetailsMergeRow>,
    mergedIds: Set<string>,
  ): Promise<void> {
    const deviceIds: Array<string> = rows
      .filter((row: DiscoveredDetailsMergeRow): boolean => {
        return (
          mergedIds.has(row.id.toLowerCase()) &&
          isNetworkDeviceManufacturerDiscoveredPatch(row)
        );
      })
      .map((row: DiscoveredDetailsMergeRow): string => {
        return row.id;
      });

    if (deviceIds.length === 0) {
      return;
    }

    try {
      await this.refreshManufacturer({ deviceIds: deviceIds });
    } catch (error) {
      logger.error(
        `The maker of ${deviceIds.length} network device(s) was not worked out again after their discovered details were merged: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }

  /*
   * One statement of mergeDiscoveredDetails: the patches merged into the
   * live devices of the project they name, as `(details - unset) || set`.
   * The devices are locked by the sub-SELECT before the UPDATE reads them
   * (FOR NO KEY UPDATE: the lock the UPDATE takes anyway, which a foreign
   * key check does not wait for), so each is merged into its newest
   * version. With skipLocked, a device another writer holds is left out
   * instead of waited for, and the statement never waits at all. Returns
   * the ids it wrote, lower case.
   */
  private async mergeDiscoveredDetailsRows(data: {
    projectId: ObjectID;
    rows: Array<DiscoveredDetailsMergeRow>;
    skipLocked: boolean;
  }): Promise<Set<string>> {
    const merged: unknown = await this.getRepository().manager.query(
      `
      WITH "locked" AS (
        SELECT device."_id"
        FROM "NetworkDevice" AS device
        WHERE device."_id" IN (
            SELECT "id" FROM jsonb_to_recordset($1::jsonb) AS target("id" uuid)
          )
          AND device."projectId" = $2
          AND device."deletedAt" IS NULL
        FOR NO KEY UPDATE OF device${data.skipLocked ? " SKIP LOCKED" : ""}
      ),
      "merged" AS (
        UPDATE "NetworkDevice" AS nd
        SET "discoveredDetails" =
          (COALESCE(nd."discoveredDetails", '{}'::jsonb) - patch."unset")
          || patch."set"
        FROM jsonb_to_recordset($1::jsonb)
          AS patch("id" uuid, "set" jsonb, "unset" text[])
        WHERE nd."_id" = patch."id"
          AND nd."projectId" = $2
          AND nd."deletedAt" IS NULL
          AND nd."_id" IN (SELECT "_id" FROM "locked")
        RETURNING nd."_id"
      )
      SELECT "_id" FROM "merged"
    `,
      [JSON.stringify(data.rows), data.projectId.toString()],
    );

    const ids: Set<string> = new Set<string>();

    if (Array.isArray(merged)) {
      for (const row of merged as Array<{ _id?: unknown }>) {
        if (row && typeof row._id === "string") {
          ids.add(row._id.toLowerCase());
        }
      }
    }

    return ids;
  }

  /*
   * THE MAKER THE LISTS FILE A DEVICE UNDER, WORKED OUT AGAIN (issue #9363).
   *
   * Writes each device's `manufacturer` as its Vendor / Model column, its
   * page and its Inventory item name its maker
   * (getStoredNetworkDeviceManufacturer), from the columns it is worked out
   * from as the device holds them now. Called after every write of one of
   * them: a create works it out from what it is created with, an update
   * through the service (the poll's reading of a changed SNMP identity, a
   * person's edit) and a hook-free write of one of them come here
   * (onUpdateSuccess, updateColumnsByIdWithoutHooks), and so do a merge of a
   * key of the discovered details it reads (mergeDiscoveredDetails), a
   * connection's controller readings going (forgetControllerReadings), and a
   * poll that makes the device's own SNMP identity the newer reading again
   * (NetworkInventoryUtil).
   *
   * One read per MANUFACTURER_REFRESH_CHUNK_SIZE devices, then one statement
   * per device whose maker changed - none for the others, which is nearly
   * every device nearly every time. Each statement writes one device and
   * waits for that one alone, so it never holds a device while it waits for
   * another (the queues of issue #7194). It writes only while the device
   * still holds what its maker was worked out from (its inputs'
   * fingerprint): a write that lands in between - a poll, a scan, the list's
   * sync - is never undone by a maker worked out from what came before it;
   * the device is read again, up to MANUFACTURER_REFRESH_ATTEMPTS times.
   *
   * Hook-free, like the other bookkeeping writes of the device: no updatedAt,
   * no version, no audit-log entry, as nothing anybody set changed. Archived
   * devices too (the Archived list filters by Vendor), never a deleted one.
   * Returns how many devices it wrote.
   */
  @CaptureSpan()
  public async refreshManufacturer(data: {
    deviceIds: Array<ObjectID | string>;
  }): Promise<number> {
    const ids: Array<string> = Array.from(
      new Set<string>(
        data.deviceIds
          .map((deviceId: ObjectID | string): string => {
            return (deviceId ? deviceId.toString() : "").toLowerCase();
          })
          .filter((deviceId: string): boolean => {
            return ObjectID.isValidUUID(deviceId);
          }),
      ),
    );

    let written: number = 0;

    for (
      let offset: number = 0;
      offset < ids.length;
      offset += MANUFACTURER_REFRESH_CHUNK_SIZE
    ) {
      let pending: Array<string> = ids.slice(
        offset,
        offset + MANUFACTURER_REFRESH_CHUNK_SIZE,
      );

      for (
        let attempt: number = 1;
        attempt <= MANUFACTURER_REFRESH_ATTEMPTS && pending.length > 0;
        attempt++
      ) {
        const outcome: { written: number; changedSinceRead: Array<string> } =
          await this.writeManufacturerOf(
            await this.readManufacturerInputs(pending),
          );

        written += outcome.written;
        pending = outcome.changedSinceRead;
      }

      if (pending.length > 0) {
        logger.warn(
          `The maker of ${pending.length} network device(s) was not written: each changed again every time it was read (${pending.join(", ")}). Their next write works it out again.`,
        );
      }
    }

    return written;
  }

  /*
   * One page of the manufacturer backfill, for the data migration
   * BackfillNetworkDeviceManufacturer: the next `limit` devices by id after
   * `afterId`, of every project, archived ones included, each given the maker
   * refreshManufacturer works out for it. A device written meanwhile was
   * given its maker by that write, which this leaves as it is. Answers how
   * many devices the page read and wrote, and the last id it read, where the
   * next page starts.
   */
  @CaptureSpan()
  public async backfillManufacturerPage(data: {
    afterId?: string | undefined;
    limit: number;
  }): Promise<ManufacturerBackfillPage> {
    const params: Array<unknown> = [Math.max(1, Math.floor(data.limit))];

    if (data.afterId) {
      params.push(data.afterId);
    }

    const rows: unknown = await this.getRepository().manager.query(
      `SELECT nd."_id"::text AS "_id"
        FROM "NetworkDevice" AS nd
        WHERE nd."deletedAt" IS NULL${
          data.afterId ? `\n          AND nd."_id" > $2::uuid` : ""
        }
        ORDER BY nd."_id" ASC
        LIMIT $1`,
      params,
    );

    const ids: Array<string> = (Array.isArray(rows) ? rows : [])
      .map((row: { _id?: unknown }): string => {
        return row && typeof row._id === "string" ? row._id : "";
      })
      .filter((id: string): boolean => {
        return Boolean(id);
      });

    const written: number =
      ids.length > 0 ? await this.refreshManufacturer({ deviceIds: ids }) : 0;

    return {
      read: ids.length,
      written: written,
      lastId: ids.length > 0 ? ids[ids.length - 1] : undefined,
    };
  }

  // What refreshManufacturer works each device's maker out from.
  private async readManufacturerInputs(
    ids: Array<string>,
  ): Promise<Array<ManufacturerInputsRow>> {
    const rows: unknown = await this.getRepository().manager.query(
      `SELECT nd."_id"::text AS "_id", nd."vendor", nd."sysDescr",
          nd."sysObjectId", nd."lastSnmpSeenAt", nd."discoveredDetails",
          nd."manufacturer",
          ${getManufacturerInputsFingerprintSql("nd")} AS "inputsFingerprint"
        FROM "NetworkDevice" AS nd
        WHERE nd."_id" = ANY($1::uuid[])
          AND nd."deletedAt" IS NULL`,
      [ids],
    );

    return Array.isArray(rows) ? (rows as Array<ManufacturerInputsRow>) : [];
  }

  /*
   * Writes the maker of each device read whose maker changed, while it still
   * holds what it was worked out from. Answers how many it wrote, and the
   * devices that changed after they were read, to be read again. A device
   * another writer holds past the lock timeout is left to its next write.
   */
  private async writeManufacturerOf(
    rows: Array<ManufacturerInputsRow>,
  ): Promise<{ written: number; changedSinceRead: Array<string> }> {
    let written: number = 0;
    const changedSinceRead: Array<string> = [];

    for (const row of rows) {
      const id: string = typeof row._id === "string" ? row._id : "";

      if (!ObjectID.isValidUUID(id)) {
        continue;
      }

      const manufacturer: string | null = getStoredNetworkDeviceManufacturer({
        vendor: row.vendor,
        sysDescr: row.sysDescr,
        sysObjectId: row.sysObjectId,
        lastSnmpSeenAt: row.lastSnmpSeenAt,
        discoveredDetails: row.discoveredDetails,
      });

      const stored: string | null =
        typeof row.manufacturer === "string" && row.manufacturer
          ? row.manufacturer
          : null;

      if (manufacturer === stored) {
        continue;
      }

      try {
        const result: unknown = await this.getRepository().manager.query(
          `WITH "written" AS (
            UPDATE "NetworkDevice" AS nd
            SET "manufacturer" = $2
            WHERE nd."_id" = $1::uuid
              AND nd."deletedAt" IS NULL
              AND ${getManufacturerInputsFingerprintSql("nd")} = $3
            RETURNING nd."_id"
          )
          SELECT "_id" FROM "written"`,
          [id, manufacturer, String(row.inputsFingerprint || "")],
        );

        if (Array.isArray(result) && result.length > 0) {
          written++;
        } else {
          changedSinceRead.push(id);
        }
      } catch (error) {
        if (!isPostgresLockContentionError(error)) {
          throw error;
        }

        logger.warn(
          `The maker of network device ${id} was not written: another writer held the device past the lock timeout. Its next write works it out again.`,
        );
      }
    }

    return { written: written, changedSinceRead: changedSinceRead };
  }

  /*
   * The devices of a project a network controller's device list may describe
   * (NetworkControllerInventory): every live device whose serial number,
   * MAC (typed, learned from an ARP table, or one of its own ports), polled
   * address or name is one the list holds - and every device the connection
   * described before, so a device it no longer describes can lose that
   * reading. The columns the matching rules read, nothing else.
   *
   * One statement, scoped to the project, never a deleted or archived
   * device. Serial numbers and names are compared without case or padding,
   * as a person may have typed one; MACs are stored normalised.
   */
  @CaptureSpan()
  public async findControllerMatchCandidates(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
    lookup: {
      serials: Array<string>;
      macs: Array<string>;
      addresses: Array<string>;
      names: Array<string>;
    };
    limit: number;
  }): Promise<
    Array<{
      id: string;
      name: string | null;
      hostname: string | null;
      serialNumber: string | null;
      macAddress: string | null;
      sysName: string | null;
      isArchived: boolean | null;
      discoveredDetails: unknown;
      refreshRequestedAt: Date | null;
      siteId: string | null;
    }>
  > {
    const rows: Array<{
      _id: string;
      name: string | null;
      hostname: string | null;
      serialNumber: string | null;
      macAddress: string | null;
      sysName: string | null;
      isArchived: boolean | null;
      discoveredDetails: unknown;
      refreshRequestedAt: Date | null;
      siteId: string | null;
    }> = await this.getRepository().manager.query(
      `
      SELECT nd."_id", nd."name", nd."hostname", nd."serialNumber",
        nd."macAddress", nd."sysName", nd."isArchived",
        nd."discoveredDetails", nd."refreshRequestedAt", nd."siteId"
      FROM "NetworkDevice" AS nd
      WHERE nd."projectId" = $1
        AND nd."deletedAt" IS NULL
        AND nd."isArchived" = false
        AND (
          upper(btrim(nd."serialNumber")) = ANY($2::text[])
          OR lower(nd."macAddress") = ANY($3::text[])
          OR nd."hostname" = ANY($4::text[])
          OR (nd."discoveredDetails" -> 'macAddress' ->> 'value') = ANY($3::text[])
          OR (nd."discoveredDetails" -> 'ownMacAddress' ->> 'value') = ANY($3::text[])
          OR (nd."discoveredDetails" -> 'scannedMacAddress' ->> 'value') = ANY($3::text[])
          OR (nd."discoveredDetails" -> 'controller' -> 'readBy' ->> 'id') = $5
          OR (nd."discoveredDetails" -> 'controllerLinks' -> 'readBy' ->> 'id') = $5
          OR lower(btrim(nd."name")) = ANY($7::text[])
          OR lower(btrim(nd."sysName")) = ANY($7::text[])
          OR lower(btrim(nd."discoveredDetails" -> 'sysName' ->> 'value')) = ANY($7::text[])
        )
      LIMIT $6
    `,
      [
        data.projectId.toString(),
        data.lookup.serials,
        data.lookup.macs,
        data.lookup.addresses,
        data.connectionId.toString(),
        Math.max(1, Math.floor(data.limit)),
        data.lookup.names,
      ],
    );

    return rows.map(
      (row: {
        _id: string;
        name: string | null;
        hostname: string | null;
        serialNumber: string | null;
        macAddress: string | null;
        sysName: string | null;
        isArchived: boolean | null;
        discoveredDetails: unknown;
        refreshRequestedAt: Date | null;
        siteId: string | null;
      }): {
        id: string;
        name: string | null;
        hostname: string | null;
        serialNumber: string | null;
        macAddress: string | null;
        sysName: string | null;
        isArchived: boolean | null;
        discoveredDetails: unknown;
        refreshRequestedAt: Date | null;
        siteId: string | null;
      } => {
        return {
          id: String(row._id),
          name: row.name,
          hostname: row.hostname,
          serialNumber: row.serialNumber,
          macAddress: row.macAddress,
          sysName: row.sysName,
          isArchived: row.isArchived,
          discoveredDetails: row.discoveredDetails,
          refreshRequestedAt: row.refreshRequestedAt,
          siteId: row.siteId,
        };
      },
    );
  }

  /*
   * The devices of a project whose network controller reading names one of
   * these serial numbers (issue #5762): the devices a Meraki connection's
   * Inventory found to be its devices by any of its rules - their own serial
   * number or MAC, or, for an MX, its name with a MAC of its block or its
   * address (NetworkControllerInventory) - so an appliance's traffic goes to
   * the device its details already went to. Serial numbers are compared as
   * the reading stores them, in upper case, and as given here (the traffic
   * matcher asks for each as Meraki prints it). Live devices, archived ones
   * as the matcher's other lookups find them, and nothing else read.
   */
  @CaptureSpan()
  public async findByControllerSerials(data: {
    projectId: ObjectID;
    serials: Array<string>;
    limit: number;
  }): Promise<Array<{ id: ObjectID; controllerSerial: string }>> {
    if (data.serials.length === 0) {
      return [];
    }

    const rows: Array<{ _id: string; controllerSerial: string | null }> =
      await this.getRepository().manager.query(
        `
      SELECT nd."_id",
        (nd."discoveredDetails" -> 'controller' -> 'values' ->> 'serialNumber') AS "controllerSerial"
      FROM "NetworkDevice" AS nd
      WHERE nd."projectId" = $1
        AND nd."deletedAt" IS NULL
        AND upper(btrim(nd."discoveredDetails" -> 'controller' -> 'values' ->> 'serialNumber')) = ANY($2::text[])
      ORDER BY nd."createdAt" ASC
      LIMIT $3
    `,
        [
          data.projectId.toString(),
          data.serials.map((serial: string): string => {
            return serial.trim().toUpperCase();
          }),
          Math.max(1, Math.floor(data.limit)),
        ],
      );

    return rows
      .filter((row: { _id: string; controllerSerial: string | null }) => {
        return Boolean(row._id) && Boolean(row.controllerSerial);
      })
      .map(
        (row: {
          _id: string;
          controllerSerial: string | null;
        }): { id: ObjectID; controllerSerial: string } => {
          return {
            id: new ObjectID(String(row._id)),
            controllerSerial: String(row.controllerSerial),
          };
        },
      );
  }

  /*
   * The devices of a project that already hold one of a network controller's
   * identities (NetworkControllerDeviceAdd): every device - archived ones
   * too - whose serial number, MAC (typed, or learned from an ARP table) or
   * polled address is one the controller's list holds. What Add devices
   * reads before it adds a device, so it never adds a second device at an
   * address, a box someone archived, or a box another device already is.
   *
   * One statement, scoped to the project, never a deleted device. Serial
   * numbers are compared without case or padding, as a person may have typed
   * one; MACs are stored normalised. The columns the rules read, nothing
   * else.
   */
  @CaptureSpan()
  public async findControllerIdentityHolders(data: {
    projectId: ObjectID;
    serials: Array<string>;
    macs: Array<string>;
    addresses: Array<string>;
    limit: number;
  }): Promise<
    Array<{
      serialNumber: string | null;
      macAddress: string | null;
      learnedMacAddress: string | null;
      hostname: string | null;
      isArchived: boolean | null;
    }>
  > {
    if (
      data.serials.length === 0 &&
      data.macs.length === 0 &&
      data.addresses.length === 0
    ) {
      return [];
    }

    const rows: Array<{
      serialNumber: string | null;
      macAddress: string | null;
      learnedMacAddress: string | null;
      hostname: string | null;
      isArchived: boolean | null;
    }> = await this.getRepository().manager.query(
      `
      SELECT nd."serialNumber", nd."macAddress",
        (nd."discoveredDetails" -> 'macAddress' ->> 'value') AS "learnedMacAddress",
        nd."hostname", nd."isArchived"
      FROM "NetworkDevice" AS nd
      WHERE nd."projectId" = $1
        AND nd."deletedAt" IS NULL
        AND (
          upper(btrim(nd."serialNumber")) = ANY($2::text[])
          OR lower(nd."macAddress") = ANY($3::text[])
          OR (nd."discoveredDetails" -> 'macAddress' ->> 'value') = ANY($3::text[])
          OR nd."hostname" = ANY($4::text[])
        )
      LIMIT $5
    `,
      [
        data.projectId.toString(),
        data.serials,
        data.macs,
        data.addresses,
        Math.max(1, Math.floor(data.limit)),
      ],
    );

    return rows.map(
      (row: {
        serialNumber: string | null;
        macAddress: string | null;
        learnedMacAddress: string | null;
        hostname: string | null;
        isArchived: boolean | null;
      }): {
        serialNumber: string | null;
        macAddress: string | null;
        learnedMacAddress: string | null;
        hostname: string | null;
        isArchived: boolean | null;
      } => {
        return {
          serialNumber: row.serialNumber,
          macAddress: row.macAddress,
          learnedMacAddress: row.learnedMacAddress,
          hostname: row.hostname,
          isArchived: row.isArchived,
        };
      },
    );
  }

  /*
   * A network controller connection was deleted: what it said about the
   * project's devices goes with it (their discovered details' `controller`
   * reading and the links it read, when that connection read them).
   * Hook-free and leaves updatedAt alone, like every other write of that
   * column after a device is made. Returns how many devices lost a reading
   * of what they are; a device with links has one of those too.
   */
  @CaptureSpan()
  public async forgetControllerReadings(data: {
    projectId: ObjectID;
    connectionId: ObjectID;
  }): Promise<number> {
    /*
     * A SELECT of the devices it wrote, in a CTE: a device that loses its
     * controller's reading may lose the maker it was listed under too (the
     * controller's own, "Cisco Meraki"), which is worked out again for each
     * of them below.
     */
    const forgotten: unknown = await this.getRepository().manager.query(
      `
      WITH "forgotten" AS (
        UPDATE "NetworkDevice" AS nd
        SET "discoveredDetails" = nd."discoveredDetails" - 'controller'
        WHERE nd."projectId" = $1
          AND (nd."discoveredDetails" -> 'controller' -> 'readBy' ->> 'id') = $2
        RETURNING nd."_id"
      )
      SELECT "_id" FROM "forgotten"
    `,
      [data.projectId.toString(), data.connectionId.toString()],
    );

    const forgottenIds: Array<string> = (
      Array.isArray(forgotten) ? forgotten : []
    )
      .map((row: { _id?: unknown }): string => {
        return row && typeof row._id === "string" ? row._id : "";
      })
      .filter((id: string): boolean => {
        return Boolean(id);
      });

    await this.getRepository().manager.query(
      `
      UPDATE "NetworkDevice" AS nd
      SET "discoveredDetails" = nd."discoveredDetails" - 'controllerLinks'
      WHERE nd."projectId" = $1
        AND (nd."discoveredDetails" -> 'controllerLinks' -> 'readBy' ->> 'id') = $2
    `,
      [data.projectId.toString(), data.connectionId.toString()],
    );

    /*
     * Never fatal: the readings are gone, and each device's next write works
     * its maker out again.
     */
    if (forgottenIds.length > 0) {
      try {
        await this.refreshManufacturer({ deviceIds: forgottenIds });
      } catch (error) {
        logger.error(
          `The maker of ${forgottenIds.length} network device(s) was not worked out again after their controller's readings were forgotten: ${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }

    return forgottenIds.length;
  }
}

export default new Service();
