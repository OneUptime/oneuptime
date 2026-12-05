import OnlineCheck from "../../OnlineCheck";
import MonitorRetry from "../MonitorRetry";
import logger from "Common/Server/Utils/Logger";
import IP from "Common/Types/IP/IP";
import ObjectID from "Common/Types/ObjectID";
import ProbeAttempt from "Common/Types/Probe/ProbeAttempt";
import Sleep from "Common/Types/Sleep";
import NumberUtil from "Common/Utils/Number";
import ProbeNetworkFailureUtil, {
  ProbeNetworkOperation,
} from "Common/Utils/ProbeNetworkFailureUtil";
import MonitorStepSnmpMonitor from "Common/Types/Monitor/MonitorStepSnmpMonitor";
import SnmpMonitorResponse, {
  SnmpOidResponse,
} from "Common/Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import SnmpVersion from "Common/Types/Monitor/SnmpMonitor/SnmpVersion";
import SnmpDataType from "Common/Types/Monitor/SnmpMonitor/SnmpDataType";
import SnmpSecurityLevel, {
  SnmpSecurityLevelUtil,
} from "Common/Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import SnmpAuthProtocol, {
  SnmpAuthProtocolUtil,
} from "Common/Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol, {
  SnmpPrivProtocolUtil,
} from "Common/Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpInterface from "Common/Types/Monitor/SnmpMonitor/SnmpInterface";
import LldpNeighbor from "Common/Types/Monitor/SnmpMonitor/LldpNeighbor";
import CdpNeighbor from "Common/Types/Monitor/SnmpMonitor/CdpNeighbor";
import {
  CDP_CACHE_ADDRESS_COLUMNS,
  LLDP_REM_MAN_ADDR_COLUMNS,
  LLDP_REM_MAN_ADDR_TABLE_OID,
  cdpAddressFromRow,
  lldpNeighborJoinKey,
  parseLldpManagementAddresses,
} from "../../Snmp/NeighborAddressParsers";
import ArpEntry from "Common/Types/Monitor/SnmpMonitor/ArpEntry";
import FdbEntry from "Common/Types/Monitor/SnmpMonitor/FdbEntry";
import SnmpSystemInfo from "Common/Types/Monitor/SnmpMonitor/SnmpSystemInfo";
import SnmpTrapReceiverUtil from "Common/Types/Probe/SnmpTrapReceiver";
import SnmpEntityInfo from "Common/Types/Monitor/SnmpMonitor/SnmpEntityInfo";
import SnmpHardwareIdentity from "Common/Types/Monitor/SnmpMonitor/SnmpHardwareIdentity";
import SnmpOid from "Common/Types/Monitor/SnmpMonitor/SnmpOid";
import {
  SNMP_VENDOR_IDENTITY_FIELDS,
  SnmpVendorIdentityRead,
  getSnmpVendorIdentityReads,
} from "Common/Types/Monitor/SnmpMonitor/SnmpVendorIdentity";
import {
  DeviceOwnMacCandidate,
  pickDeviceOwnMac,
} from "Common/Utils/NetworkDevice/DeviceOwnMacUtil";
import SnmpV3Auth from "Common/Types/Monitor/SnmpMonitor/SnmpV3Auth";
import {
  SnmpTableResult,
  SnmpTableResultRow,
  SnmpTableWalkRequest,
} from "Common/Types/Monitor/SnmpMonitor/SnmpTable";
import SnmpOidListUtil from "Common/Types/Monitor/SnmpMonitor/SnmpOidListUtil";
import {
  SnmpTransceiverResult,
  TransceiverMibSource,
} from "Common/Types/Monitor/SnmpMonitor/SnmpTransceiver";
import TransceiverWalker, {
  TRANSCEIVER_WALK_BUDGET_MS,
  TransceiverSnmpAccess,
  TransceiverWalkResult,
} from "../../Snmp/TransceiverWalker";
import SnmpInventoryCache, {
  SnmpInventoryPart,
  SnmpInventoryPlan,
} from "../../Snmp/SnmpInventoryCache";
import FibreChannelPortWalker, {
  FIBRE_CHANNEL_WALK_BUDGET_MS,
  FibreChannelWalkInput,
  FibreChannelWalkResult,
} from "../../Snmp/FibreChannelPortWalker";
import { SnmpFibreChannelPort } from "Common/Types/Monitor/SnmpMonitor/SnmpFibreChannel";
import SnmpOidWalker, {
  SnmpOidWalkOutcome,
  SnmpOidWalkSession,
} from "../../Snmp/SnmpOidWalker";
import SnmpWalkErrorClassifier from "../../Snmp/SnmpWalkErrorClassifier";
import { toSnmpWalkRow } from "../../Snmp/SnmpWalkRowFormatter";
import {
  NetworkDeviceDiagnosticSnmpWalkResult,
  NetworkDeviceSnmpWalkRequest,
  SnmpWalkStopReason,
} from "Common/Types/NetworkDevice/NetworkDeviceSnmpWalk";
import { TransceiverInterfaceCandidate } from "../../Snmp/TransceiverParsers";
import {
  DEFAULT_SNMP_TABLE_MAX_ROWS,
  MAX_COLUMNS_PER_TABLE,
  MAX_EFFECTIVE_TABLES_PER_DEVICE,
  MAX_SNMP_TABLE_MAX_ROWS,
} from "Common/Types/Monitor/SnmpMonitor/SnmpTableListUtil";
// Repairs net-snmp's DES privacy on OpenSSL 3 — must load with net-snmp.
import "../../Snmp/SnmpDesPrivacyCompat";
import {
  SnmpTableRows,
  IP_NET_TO_MEDIA_TABLE_OID,
  IP_NET_TO_MEDIA_COLUMNS,
  DOT1Q_TP_FDB_TABLE_OID,
  DOT1Q_TP_FDB_COLUMNS,
  DOT1D_TP_FDB_TABLE_OID,
  DOT1D_TP_FDB_COLUMNS,
  DOT1D_BASE_PORT_TABLE_OID,
  DOT1D_BASE_PORT_COLUMNS,
  MAX_ARP_ENTRIES,
  MAX_FDB_ENTRIES,
  MAX_BASE_PORT_ENTRIES,
  parseArpRows,
  parseFdbRowsQBridge,
  parseFdbRowsDot1d,
  parseBasePortMap,
  applyBasePortMapping,
  toMacAddressString,
} from "../../Snmp/EndpointTableParsers";
import SnmpEngineIdReader from "../../Snmp/SnmpEngineIdReader";
import snmp from "net-snmp";
import { writeProbeTimeoutFailureCause } from "Common/Utils/Monitor/ProbeFailureReading";

/*
 * Retries when neither the caller nor the SNMP config sets any: three
 * attempts, the same as before retries were counted after the first attempt.
 */
const DEFAULT_RETRIES_WHEN_UNSET: number = 2;

/*
 * SNMPv2 system group scalars (1.3.6.1.2.1.1). Read in one GET; sysUpTime is
 * TimeTicks (hundredths of a second) and sysObjectID arrives as an OID
 * string.
 */
const SYSTEM_GROUP_OIDS: {
  sysDescr: string;
  sysObjectId: string;
  sysUpTime: string;
  sysContact: string;
  sysName: string;
  sysLocation: string;
} = {
  sysDescr: "1.3.6.1.2.1.1.1.0",
  sysObjectId: "1.3.6.1.2.1.1.2.0",
  sysUpTime: "1.3.6.1.2.1.1.3.0",
  sysContact: "1.3.6.1.2.1.1.4.0",
  sysName: "1.3.6.1.2.1.1.5.0",
  sysLocation: "1.3.6.1.2.1.1.6.0",
};

/*
 * IF-MIB table OIDs and the column numbers walked for interface monitoring.
 * ifXTable carries the 64-bit HC counters and human-friendly names; it is
 * optional — very old devices only implement ifTable.
 */
const IF_TABLE_OID: string = "1.3.6.1.2.1.2.2";
const IF_TABLE_COLUMNS: {
  ifDescr: number;
  ifType: number;
  ifSpeed: number;
  ifPhysAddress: number;
  ifAdminStatus: number;
  ifOperStatus: number;
  ifInOctets: number;
  ifInDiscards: number;
  ifInErrors: number;
  ifOutOctets: number;
  ifOutDiscards: number;
  ifOutErrors: number;
} = {
  ifDescr: 2,
  ifType: 3,
  ifSpeed: 5,
  ifPhysAddress: 6,
  ifAdminStatus: 7,
  ifOperStatus: 8,
  ifInOctets: 10,
  ifInDiscards: 13,
  ifInErrors: 14,
  ifOutOctets: 16,
  ifOutDiscards: 19,
  ifOutErrors: 20,
};

const IF_X_TABLE_OID: string = "1.3.6.1.2.1.31.1.1";
const IF_X_TABLE_COLUMNS: {
  ifName: number;
  ifHCInOctets: number;
  ifHCOutOctets: number;
  ifHighSpeed: number;
  ifAlias: number;
} = {
  ifName: 1,
  ifHCInOctets: 6,
  ifHCOutOctets: 10,
  ifHighSpeed: 15,
  ifAlias: 18,
};

/*
 * LLDP-MIB lldpRemTable — one row per discovered neighbor. The row index is
 * a composite "timeMark.localPortNum.remIndex", so the local port number is
 * the second-to-last component of the row key. Columns are relative to
 * lldpRemEntry (1.0.8802.1.1.2.1.4.1).
 */
const LLDP_REM_TABLE_OID: string = "1.0.8802.1.1.2.1.4.1";
const LLDP_REM_COLUMNS: {
  lldpRemChassisId: number;
  lldpRemPortId: number;
  lldpRemSysName: number;
} = {
  lldpRemChassisId: 5,
  lldpRemPortId: 7,
  lldpRemSysName: 9,
};

/*
 * CISCO-CDP-MIB cdpCacheTable — one row per CDP neighbor. The row index is
 * "cdpCacheIfIndex.cdpCacheDeviceIndex", so the local ifIndex is the first
 * component of the row key. Walked as an LLDP complement: CDP-only Cisco
 * estates otherwise produce an empty topology.
 */
const CDP_CACHE_TABLE_OID: string = "1.3.6.1.4.1.9.9.23.1.2.1";
const CDP_CACHE_COLUMNS: {
  cdpCacheAddressType: number;
  cdpCacheAddress: number;
  cdpCacheDeviceId: number;
  cdpCacheDevicePort: number;
  cdpCachePlatform: number;
} = {
  /*
   * The two address columns come from the shared parser so the column
   * numbers and the code that decodes them cannot drift apart.
   */
  cdpCacheAddressType: CDP_CACHE_ADDRESS_COLUMNS.cdpCacheAddressType,
  cdpCacheAddress: CDP_CACHE_ADDRESS_COLUMNS.cdpCacheAddress,
  cdpCacheDeviceId: 6,
  cdpCacheDevicePort: 7,
  cdpCachePlatform: 8,
};

/*
 * ENTITY-MIB entPhysicalTable — hardware inventory. The chassis row
 * (entPhysicalClass == 3) carries the device's manufacturer, model, serial
 * number, and firmware/software revisions; modular devices expose one row
 * per component.
 */
const ENT_PHYSICAL_TABLE_OID: string = "1.3.6.1.2.1.47.1.1.1";
const ENT_PHYSICAL_COLUMNS: {
  entPhysicalClass: number;
  entPhysicalHardwareRev: number;
  entPhysicalFirmwareRev: number;
  entPhysicalSoftwareRev: number;
  entPhysicalSerialNum: number;
  entPhysicalMfgName: number;
  entPhysicalModelName: number;
} = {
  entPhysicalClass: 5,
  entPhysicalHardwareRev: 8,
  entPhysicalFirmwareRev: 9,
  entPhysicalSoftwareRev: 10,
  entPhysicalSerialNum: 11,
  entPhysicalMfgName: 12,
  entPhysicalModelName: 13,
};

const ENT_PHYSICAL_CLASS_CHASSIS: number = 3;

/*
 * GETBULK max-repetitions for the row-bounded endpoint walks; matches
 * net-snmp's own default so the on-wire behavior is unchanged and only the
 * stopping rule differs.
 */
const SNMP_TABLE_MAX_REPETITIONS: number = 20;

/*
 * Wall-clock budget for the WHOLE endpoint phase (ARP + both FDB tables +
 * the base-port map) of a single poll. The row caps bound how many PDUs a
 * walk issues, but not how slow each one is; without a deadline a device
 * that answers just inside the per-PDU timeout can still hold the session
 * open for far longer than the check interval.
 */
const ENDPOINT_WALK_BUDGET_MS: number = 30000;

/*
 * Wall-clock budget for every SNMP table of one check, together. Same
 * reasoning as the endpoint budget: row caps bound how many PDUs a walk
 * issues, not how slowly each one comes back, and a device that answers
 * just inside the per-PDU timeout must not hold the poll open for minutes.
 * A table that runs out of budget reports why instead of returning half its
 * rows.
 */
const TABLE_WALK_BUDGET_MS: number = 30000;

/*
 * Wall-clock budget for a discovery scan's follow-up read of one host
 * (probeHardwareIdentity). A scan's requests time out after 2 seconds and are
 * not retried, so two parts of the read can go unanswered and the third still
 * has a second. A device that answers spends a few hundred milliseconds of it.
 */
const HARDWARE_IDENTITY_BUDGET_MS: number = 5000;

/*
 * Rows of a table the same read looks at: at most two GETBULKs a column. The
 * first Ethernet port and the chassis row sit near the top of their tables, and
 * a modular router's thousands of rows are the poll's to read, not a sweep's.
 */
const MAX_HARDWARE_IDENTITY_TABLE_ROWS: number = 2 * SNMP_TABLE_MAX_REPETITIONS;

// One cell of a GET built from a table OID, a column and a row index.
interface TableCellRequest {
  oid: string;
  column: string;
  rowIndex: string;
}

export interface SnmpWalkResult {
  interfaces: Array<SnmpInterface>;
  systemInfo?: SnmpSystemInfo | undefined;
  entityInfo?: SnmpEntityInfo | undefined;
  lldpNeighbors?: Array<LldpNeighbor> | undefined;
  cdpNeighbors?: Array<CdpNeighbor> | undefined;
  arpEntries?: Array<ArpEntry> | undefined;
  fdbEntries?: Array<FdbEntry> | undefined;
  transceiverResults?: Array<SnmpTransceiverResult> | undefined;
  transceiverSource?: TransceiverMibSource | undefined;
  transceiverWalkFailure?: string | undefined;
}

export interface SnmpQueryOptions {
  timeout?: number | undefined;
  retry?: number | undefined;
  currentRetryCount?: number | undefined;
  monitorId?: ObjectID | undefined;
  isOnlineCheckRequest?: boolean | undefined;
  attempts?: Array<ProbeAttempt> | undefined;
  /*
   * ARP + FDB endpoint collection during the interface walk. Defaults OFF
   * (only an explicit true collects) to mirror the monitor step's
   * strictly-opt-in collectEndpoints flag; only meaningful when
   * monitorInterfaces is on, exactly like the LLDP/CDP walks it rides
   * alongside.
   */
  collectEndpoints?: boolean | undefined;
  /*
   * Transceiver (SFP/SFP+/QSFP) health during the interface walk. Only an
   * explicit true reads them - device polling sets it for every device that
   * walks its interfaces - and only once the interface walk has answered,
   * since optics are matched to the interfaces it found.
   */
  collectTransceivers?: boolean | undefined;
  /*
   * Who the device is, so the static part of its transceivers (thresholds,
   * identity, entity tree) is read once and reused between polls.
   */
  transceiverCacheKey?: string | undefined;
  /*
   * Who the device is, so what it is and what it is cabled to - ENTITY-MIB
   * and the vendor's identity objects, LLDP and CDP - is read once an hour
   * and after a restart, not on every poll (SnmpInventoryCache, #12307).
   * Device polls set it; without it everything is read every time.
   */
  inventoryCacheKey?: string | undefined;
  /*
   * Read the agent's SNMP engine ID on a v1 or v2c walk too (#11405): what
   * tells a device's SNMPv3 traps from its neighbours' at one address.
   * Network device polls set it, the poll whose result keeps it
   * (NetworkDevice.snmpEngineId); a monitor's walk does not, so no
   * monitor's response time changes. An SNMPv3 walk reads it either way.
   */
  readEngineId?: boolean | undefined;
}

export default class SnmpMonitor {
  // What each device is, kept between its polls: one per probe process.
  public static readonly inventoryCache: SnmpInventoryCache =
    new SnmpInventoryCache();

  public static async query(
    config: MonitorStepSnmpMonitor,
    options?: SnmpQueryOptions,
  ): Promise<SnmpMonitorResponse | null> {
    if (!options) {
      options = {};
    }

    if (options?.currentRetryCount === undefined) {
      options.currentRetryCount = 1;
    }

    if (!options.attempts) {
      options.attempts = [];
    }

    logger.debug(
      `SNMP Query: ${options?.monitorId?.toString()} ${config.hostname}:${config.port} - Retry: ${options?.currentRetryCount}`,
    );

    const startTime: [number, number] = process.hrtime();
    const attemptedAt: Date = new Date();

    try {
      const shouldWalkInterfaces: boolean = Boolean(config.monitorInterfaces);

      /*
       * The OID GET is skipped when the user configured no OIDs and enabled
       * interface monitoring — the interface walk is the check then. With
       * neither configured, executeSnmpQuery keeps its "No OIDs configured"
       * error.
       */
      let oidResponses: Array<SnmpOidResponse> = [];
      if (config.oids.length > 0 || !shouldWalkInterfaces) {
        oidResponses = await SnmpMonitor.executeSnmpQuery(config, options);
      }

      let interfaces: Array<SnmpInterface> | undefined = undefined;
      let systemInfo: SnmpSystemInfo | undefined = undefined;
      let entityInfo: SnmpEntityInfo | undefined = undefined;
      let lldpNeighbors: Array<LldpNeighbor> | undefined = undefined;
      let cdpNeighbors: Array<CdpNeighbor> | undefined = undefined;
      let arpEntries: Array<ArpEntry> | undefined = undefined;
      let fdbEntries: Array<FdbEntry> | undefined = undefined;
      let transceiverResults: Array<SnmpTransceiverResult> | undefined =
        undefined;
      let transceiverSource: TransceiverMibSource | undefined = undefined;
      let transceiverWalkFailure: string | undefined = undefined;
      let interfaceWalkFailure: string | undefined = undefined;

      if (shouldWalkInterfaces) {
        try {
          const walkResult: SnmpWalkResult = await SnmpMonitor.walkInterfaces(
            config,
            options,
          );
          interfaces = walkResult.interfaces;
          systemInfo = walkResult.systemInfo;
          entityInfo = walkResult.entityInfo;
          lldpNeighbors = walkResult.lldpNeighbors;
          cdpNeighbors = walkResult.cdpNeighbors;
          arpEntries = walkResult.arpEntries;
          fdbEntries = walkResult.fdbEntries;
          transceiverResults = walkResult.transceiverResults;
          transceiverSource = walkResult.transceiverSource;
          transceiverWalkFailure = walkResult.transceiverWalkFailure;
        } catch (err: unknown) {
          if (config.oids.length === 0) {
            // The walk was the only check — treat as device unreachable.
            throw err;
          }

          /*
           * OID GET succeeded, so the device is up; record why interface
           * data is missing without failing the check.
           */
          interfaceWalkFailure =
            (err as Error).message || (err as Error).toString();
          logger.debug(
            `SNMP interface walk failed for ${options?.monitorId?.toString()} ${config.hostname}:${config.port}: ${interfaceWalkFailure}`,
          );
        }
      }

      /*
       * SNMP tables are best-effort in the same way as the interface walk's
       * extras: each table reports its own failure, and nothing here can
       * fail a check whose OIDs or interfaces already answered. They run on
       * their own session after the interface walk, so a slow table never
       * delays the data the check is judged on.
       */
      let tableResults: Array<SnmpTableResult> | undefined = undefined;

      if (config.tables && config.tables.length > 0) {
        tableResults = await SnmpMonitor.walkTables(config, options);
      }

      const endTime: [number, number] = process.hrtime(startTime);
      const responseTimeInMs: number = Math.ceil(
        (endTime[0] * 1000000000 + endTime[1]) / 1000000,
      );

      logger.debug(
        `SNMP Query success: ${options?.monitorId?.toString()} ${config.hostname}:${config.port} - Response Time: ${responseTimeInMs}ms`,
      );

      const responseReceivedAt: Date = new Date();
      options.attempts.push({
        attemptNumber: options.currentRetryCount,
        attemptedAt,
        responseReceivedAt,
        responseTimeInMs,
        isOnline: true,
      });

      return {
        isOnline: true,
        responseTimeInMs: responseTimeInMs,
        failureCause: "",
        oidResponses: oidResponses,
        probeAttempts: options.attempts,
        totalAttempts: options.attempts.length,
        interfaces: interfaces,
        interfaceWalkFailure: interfaceWalkFailure,
        systemInfo: systemInfo,
        entityInfo: entityInfo,
        lldpNeighbors: lldpNeighbors,
        cdpNeighbors: cdpNeighbors,
        arpEntries: arpEntries,
        fdbEntries: fdbEntries,
        ...(tableResults ? { tableResults: tableResults } : {}),
        ...(transceiverResults
          ? { transceiverResults: transceiverResults }
          : {}),
        ...(transceiverSource ? { transceiverSource: transceiverSource } : {}),
        ...(transceiverWalkFailure
          ? { transceiverWalkFailure: transceiverWalkFailure }
          : {}),
      };
    } catch (err: unknown) {
      logger.debug(
        `SNMP Query error: ${options?.monitorId?.toString()} ${config.hostname}:${config.port}`,
      );
      logger.debug(err);

      if (!options) {
        options = {};
      }

      if (!options.currentRetryCount) {
        options.currentRetryCount = 0;
      }

      if (!options.attempts) {
        options.attempts = [];
      }

      const endTime: [number, number] = process.hrtime(startTime);
      const responseTimeInMs: number = Math.ceil(
        (endTime[0] * 1000000000 + endTime[1]) / 1000000,
      );

      const failureCause: string = SnmpMonitor.getFailureCause(
        config.hostname,
        err,
      );

      const responseReceivedAt: Date = new Date();
      options.attempts.push({
        attemptNumber: options.currentRetryCount || 1,
        attemptedAt,
        responseReceivedAt,
        responseTimeInMs,
        isOnline: false,
        failureCause: failureCause,
      });

      if (
        MonitorRetry.canRetry({
          attemptNumber: options.currentRetryCount,
          retries: options.retry ?? config.retries,
          defaultRetries: DEFAULT_RETRIES_WHEN_UNSET,
        })
      ) {
        options.currentRetryCount++;
        await Sleep.sleep(1000);
        return await SnmpMonitor.query(config, options);
      }

      // Check if the probe is online
      if (!options.isOnlineCheckRequest) {
        if (!(await OnlineCheck.canProbeMonitorPortMonitors())) {
          logger.error(
            `SnmpMonitor - Probe is not online. Cannot query ${options?.monitorId?.toString()} ${config.hostname}:${config.port} - ERROR: ${err}`,
          );
          return null;
        }
      }

      // Check if timeout
      const isTimeout: boolean =
        (err as Error).message?.toLowerCase().includes("timeout") ||
        (err as Error).message?.toLowerCase().includes("timed out");

      if (isTimeout) {
        return {
          isOnline: false,
          isTimeout: true,
          responseTimeInMs: responseTimeInMs,
          failureCause: writeProbeTimeoutFailureCause(
            options.currentRetryCount,
          ),
          oidResponses: [],
          probeAttempts: options.attempts,
          totalAttempts: options.attempts.length,
        };
      }

      return {
        isOnline: false,
        isTimeout: false,
        responseTimeInMs: responseTimeInMs,
        failureCause: failureCause,
        oidResponses: [],
        probeAttempts: options.attempts,
        totalAttempts: options.attempts.length,
      };
    }
  }

  /*
   * Why a query failed, as the operator should read it. A send that failed
   * on the probe gets the shared probe-side wording: a probe with no usable
   * IPv6 answers every IPv6 device with "send EADDRNOTAVAIL ...", and on its
   * own that became "Device is unreachable" for a device nobody contacted.
   *
   * Classified as a ping is, not as a TCP connect. net-snmp sends on an
   * unconnected UDP socket, so a send error is the probe's own source
   * address or route lookup failing before anything left it, and a router's
   * ICMP error is never delivered to such a socket: "certain" is accurate.
   */
  private static getFailureCause(hostname: string, err: unknown): string {
    const probeSideCause: string | null = ProbeNetworkFailureUtil.describeError(
      {
        host: hostname,
        error: err,
        operation: ProbeNetworkOperation.PingOrTraceroute,
      },
    );

    if (probeSideCause) {
      return probeSideCause;
    }

    return (err as Error)?.message || String(err);
  }

  /*
   * Single-host system-group probe used by subnet discovery. Returns null
   * when the host does not answer SNMP within the timeout — the normal
   * case for most addresses in a swept subnet, so no retries and no logs.
   *
   * `onError` exists because "returned null" covers two very different
   * things: an address with nothing on it (a timeout) and an address whose
   * agent actively refused us (bad v3 credentials, unknown user, wrong
   * security level, refused port). Collapsing both into null is what let a
   * whole subnet of credential rejections be reported as a clean "0 hosts
   * found". The callback hands the caller the failure it would otherwise
   * never see; the return value is unchanged, so callers that do not care
   * keep the old behaviour.
   */
  public static async probeSystemInfo(
    config: MonitorStepSnmpMonitor,
    onError?: ((error: unknown) => void) | undefined,
    scanSignal?: AbortSignal,
  ): Promise<SnmpSystemInfo | null> {
    const signal: AbortSignal | undefined = scanSignal
      ? AbortSignal.any([scanSignal])
      : undefined;
    signal?.throwIfAborted();
    let session: snmp.Session;

    try {
      session = SnmpMonitor.createSnmpSession(config, {});
    } catch (err) {
      /*
       * Session construction itself throws for an unusable configuration —
       * v3 selected with no username, an unrecognized auth/priv protocol.
       * That is a scan-wide misconfiguration, not a quiet host, so it must
       * reach onError rather than look like one more silent address.
       */
      onError?.(err);
      return null;
    }

    /*
     * SNMP v3 may exchange discovery/time-sync PDUs before the GET. A
     * per-PDU timeout alone cannot bound a session repeatedly receiving
     * Reports; give the whole operation room for those three exchanges.
     */
    const timeoutInMs: number =
      (config.timeout || 5000) *
        (config.snmpVersion === SnmpVersion.V3 ? 3 : 1) +
      500;

    try {
      signal?.throwIfAborted();
      return await SnmpMonitor.raceDeadline({
        work: SnmpMonitor.readSystemInfo(session),
        timeoutInMs: timeoutInMs,
        timeoutMessage: "SNMP discovery probe timed out",
        signal: signal,
      });
    } catch (err) {
      signal?.throwIfAborted();
      onError?.(err);
      return null;
    } finally {
      session.close();
    }
  }

  /*
   * `work`, unless its time runs out or the scan aborts first. Closing the
   * session it runs on is the caller's, and is what ends whatever it still has
   * in flight.
   */
  private static async raceDeadline<T>(data: {
    work: Promise<T>;
    timeoutInMs: number;
    timeoutMessage: string;
    signal: AbortSignal | undefined;
  }): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let onAbort: (() => void) | undefined;
    const deadline: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (error: unknown) => void) => {
        timer = setTimeout(() => {
          reject(new Error(data.timeoutMessage));
        }, data.timeoutInMs);
        onAbort = (): void => {
          reject(data.signal?.reason || new Error("Discovery scan aborted"));
        };
        data.signal?.addEventListener("abort", onAbort, { once: true });
        if (data.signal?.aborted) {
          onAbort();
        }
      },
    );

    try {
      return await Promise.race([data.work, deadline]);
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
      if (onAbort) {
        data.signal?.removeEventListener("abort", onAbort);
      }
    }
  }

  /*
   * What a discovery scan asks a host next, once the host has answered the
   * scan's read of its system group: the MAC of one of its own ports, ENTITY-
   * MIB's chassis row, and what its platform keeps in its own MIB
   * (SnmpHardwareIdentity). A device with no SNMP credentials of its own is
   * never walked, so a scan is the only thing that can read these from it.
   *
   * A sweep pays for this once per host that answers, so it stays small: at
   * most two GETBULKs for each of two interface columns and for entPhysicalClass,
   * a GET of the chassis row when there is one, and a GET of the vendor's scalars
   * for a listed platform. A device with neither costs three requests. SNMP v1
   * has no GETBULK, so its walks are a request per row, which the budget bounds.
   *
   * In that order because an agent asked for an object it lacks may not answer
   * at all ("the MS/MR fails to respond", Meraki's SNMP guide), and IF-MIB is
   * the one a Meraki device does answer. Each part stands alone: one that fails
   * or times out loses only its own values, and the time the rest may take is
   * bounded by HARDWARE_IDENTITY_BUDGET_MS, not by what they would have cost.
   * What was read before the budget ran out is kept.
   *
   * The host has already answered, and nothing here may say otherwise: this
   * reports no failure, and throws only for the scan's abort, which it obeys at
   * once (closing the session ends the request in flight). A key is absent for
   * whatever it did not get - see SnmpHardwareIdentity.
   */
  public static async probeHardwareIdentity(
    config: MonitorStepSnmpMonitor,
    sysObjectId: string | undefined,
    scanSignal?: AbortSignal,
  ): Promise<SnmpHardwareIdentity> {
    const signal: AbortSignal | undefined = scanSignal
      ? AbortSignal.any([scanSignal])
      : undefined;
    signal?.throwIfAborted();

    const identity: SnmpHardwareIdentity = {};
    let session: snmp.Session;

    try {
      session = SnmpMonitor.createSnmpSession(config, {});
    } catch (err) {
      logger.debug(
        `Discovery could not open an SNMP session to read ${config.hostname}'s hardware identity: ${err}`,
      );
      return identity;
    }

    const deadlineAt: number = Date.now() + HARDWARE_IDENTITY_BUDGET_MS;

    try {
      await SnmpMonitor.raceDeadline({
        work: SnmpMonitor.readHardwareIdentity({
          session: session,
          hostname: config.hostname,
          sysObjectId: sysObjectId,
          deadlineAt: deadlineAt,
          identity: identity,
        }),
        timeoutInMs: HARDWARE_IDENTITY_BUDGET_MS,
        timeoutMessage: "SNMP hardware identity read ran out of time",
        signal: signal,
      });
    } catch (err) {
      signal?.throwIfAborted();
      logger.debug(
        `Discovery read of ${config.hostname}'s hardware identity stopped: ${err}`,
      );
    } finally {
      session.close();
    }

    // A copy: a request failing after the budget cannot change what was returned.
    return { ...identity };
  }

  /*
   * The three parts of probeHardwareIdentity, each filling in `identity` as it
   * finishes so that a later one running out of time cannot lose what it read.
   * Never rejects.
   */
  private static async readHardwareIdentity(data: {
    session: snmp.Session;
    hostname: string;
    sysObjectId: string | undefined;
    deadlineAt: number;
    identity: SnmpHardwareIdentity;
  }): Promise<void> {
    try {
      const macAddress: string | undefined =
        await SnmpMonitor.readOwnMacAddress(data.session, data.deadlineAt);

      if (macAddress) {
        data.identity.scannedMacAddress = macAddress;
      }
    } catch (err) {
      logger.debug(
        `SNMP interface read failed for ${data.hostname} (discovery): ${err}`,
      );
    }

    let entityInfo: SnmpEntityInfo | undefined = undefined;

    try {
      entityInfo = await SnmpMonitor.readChassisInfo(
        data.session,
        data.deadlineAt,
      );
      SnmpMonitor.fillHardwareIdentity(data.identity, entityInfo);
    } catch (err) {
      logger.debug(
        `SNMP ENTITY-MIB read failed for ${data.hostname} (discovery; device may not implement it): ${err}`,
      );
    }

    try {
      SnmpMonitor.fillHardwareIdentity(
        data.identity,
        await SnmpMonitor.readVendorIdentity(
          data.session,
          data.sysObjectId,
          entityInfo,
        ),
      );
    } catch (err) {
      logger.debug(
        `SNMP vendor identity read failed for ${data.hostname} (discovery): ${err}`,
      );
    }
  }

  private static fillHardwareIdentity(
    identity: SnmpHardwareIdentity,
    entityInfo: SnmpEntityInfo | undefined,
  ): void {
    for (const field of SNMP_VENDOR_IDENTITY_FIELDS) {
      const value: string | undefined = entityInfo?.[field];

      if (value) {
        identity[field] = value;
      }
    }
  }

  // The device's own MAC, out of the first rows of its interface table.
  private static async readOwnMacAddress(
    session: snmp.Session,
    deadlineAt: number,
  ): Promise<string | undefined> {
    const ifTable: SnmpTableRows = await SnmpMonitor.getBoundedTableColumns(
      session,
      IF_TABLE_OID,
      [IF_TABLE_COLUMNS.ifType, IF_TABLE_COLUMNS.ifPhysAddress],
      MAX_HARDWARE_IDENTITY_TABLE_ROWS,
      deadlineAt,
    );

    return pickDeviceOwnMac(
      Object.keys(ifTable).map(
        (interfaceIndex: string): DeviceOwnMacCandidate => {
          const row: Record<string, unknown> = ifTable[interfaceIndex]!;

          return {
            interfaceIndex: parseInt(interfaceIndex, 10),
            macAddress: SnmpMonitor.toMacAddress(
              row[IF_TABLE_COLUMNS.ifPhysAddress.toString()],
            ),
            interfaceType: SnmpMonitor.toMetricNumber(
              row[IF_TABLE_COLUMNS.ifType.toString()],
            ),
          };
        },
      ),
    );
  }

  /*
   * ENTITY-MIB's chassis row: entPhysicalClass finds it, and one GET reads it.
   * Reading the whole table as a poll does would be seven walks per host, and
   * the first of them is all a device without ENTITY-MIB needs to say so.
   *
   * The chassis row only, not pickEntityInfo's other choice of the first row
   * with a serial number. This reads a table's first rows, so a row that looks
   * like the first may be a module's or an optic's, and a wrong serial number
   * is worse than none. A device with no chassis row keeps that for its poll.
   */
  private static async readChassisInfo(
    session: snmp.Session,
    deadlineAt: number,
  ): Promise<SnmpEntityInfo | undefined> {
    const classColumn: string =
      ENT_PHYSICAL_COLUMNS.entPhysicalClass.toString();
    const classes: SnmpTableRows = await SnmpMonitor.getBoundedTableColumns(
      session,
      ENT_PHYSICAL_TABLE_OID,
      [ENT_PHYSICAL_COLUMNS.entPhysicalClass],
      MAX_HARDWARE_IDENTITY_TABLE_ROWS,
      deadlineAt,
    );

    const chassisRow: string | undefined = Object.keys(classes)
      .sort((a: string, b: string) => {
        return parseInt(a, 10) - parseInt(b, 10);
      })
      .find((rowIndex: string): boolean => {
        return (
          SnmpMonitor.toMetricNumber(classes[rowIndex]![classColumn]) ===
          ENT_PHYSICAL_CLASS_CHASSIS
        );
      });

    if (!chassisRow) {
      return undefined;
    }

    return SnmpMonitor.pickEntityInfo(
      await SnmpMonitor.getTableCells({
        session: session,
        tableOid: ENT_PHYSICAL_TABLE_OID,
        columns: [
          ENT_PHYSICAL_COLUMNS.entPhysicalClass,
          ENT_PHYSICAL_COLUMNS.entPhysicalModelName,
          ENT_PHYSICAL_COLUMNS.entPhysicalSerialNum,
          ENT_PHYSICAL_COLUMNS.entPhysicalFirmwareRev,
          ENT_PHYSICAL_COLUMNS.entPhysicalSoftwareRev,
        ],
        rowIndexes: [chassisRow],
        deadlineAt: deadlineAt,
      }),
    );
  }

  /*
   * Reads the full system group in one GET. Some agents fail the whole GET
   * when any single scalar is unsupported, so a varbind-level error just
   * blanks that field rather than failing the read.
   */
  private static async readSystemInfo(
    session: snmp.Session,
  ): Promise<SnmpSystemInfo> {
    const varbinds: Array<snmp.Varbind> = await SnmpMonitor.getOids(session, [
      SYSTEM_GROUP_OIDS.sysDescr,
      SYSTEM_GROUP_OIDS.sysObjectId,
      SYSTEM_GROUP_OIDS.sysUpTime,
      SYSTEM_GROUP_OIDS.sysContact,
      SYSTEM_GROUP_OIDS.sysName,
      SYSTEM_GROUP_OIDS.sysLocation,
    ]);

    const valueAt: (index: number) => unknown = (index: number) => {
      const varbind: snmp.Varbind | undefined = varbinds[index];
      if (!varbind || snmp.isVarbindError(varbind)) {
        return undefined;
      }
      return varbind.value;
    };

    const sysUpTimeTicks: number | undefined = SnmpMonitor.toMetricNumber(
      valueAt(2),
    );

    return {
      sysDescr: SnmpMonitor.toDisplayString(valueAt(0)),
      // OID varbind values arrive as dotted strings from net-snmp.
      sysObjectId: SnmpMonitor.toDisplayString(valueAt(1)),
      sysUpTimeSeconds:
        sysUpTimeTicks !== undefined
          ? Math.floor(sysUpTimeTicks / 100)
          : undefined,
      sysContact: SnmpMonitor.toDisplayString(valueAt(3)),
      sysName: SnmpMonitor.toDisplayString(valueAt(4)),
      sysLocation: SnmpMonitor.toDisplayString(valueAt(5)),
    };
  }

  /*
   * net-snmp defaults to udp4 and never falls back to the other family, so
   * an IPv6-literal target needs an explicit udp6 transport. DNS hostnames
   * keep the udp4 default — net-snmp resolves A records only, so a device
   * reachable solely over AAAA must be configured by its IPv6 literal.
   */
  private static getTransportForHost(hostname: string): "udp4" | "udp6" {
    if (IP.isIP(hostname) && new IP(hostname).isIPv6()) {
      return "udp6";
    }

    return "udp4";
  }

  private static createSnmpSession(
    config: MonitorStepSnmpMonitor,
    options: SnmpQueryOptions,
    // Retries per request inside net-snmp; queries retry whole, so 0 there.
    sessionRetries: number = 0,
  ): snmp.Session {
    if (config.snmpVersion === SnmpVersion.V3) {
      /*
       * A v3 device MUST have auth configured. Falling through to the v2c
       * branch would silently poll it as v2c with community "public" — a
       * false success/failure and an unexpected cleartext community on the
       * wire — so fail loudly instead.
       */
      if (!config.snmpV3Auth || !config.snmpV3Auth.username) {
        throw new Error(
          `SNMP v3 is selected for ${config.hostname} but no v3 credentials (username) are configured.`,
        );
      }
      const sessionOptionsV3: snmp.SessionOptionsV3 = {
        port: config.port || 161,
        timeout: options.timeout || config.timeout || 5000,
        retries: sessionRetries, // We handle retries ourselves
        version: snmp.Version3,
        transport: SnmpMonitor.getTransportForHost(config.hostname),
      };

      /*
       * The context every request names (contextName). A Brocade logical
       * switch of a Virtual Fabric answers only in its own ("VF:128"), and
       * the agent's default context is another logical switch altogether.
       */
      const contextName: string = SnmpMonitor.getV3ContextName(config);

      if (contextName) {
        sessionOptionsV3.context = contextName;
      }

      const user: snmp.User = SnmpMonitor.buildV3User(config);
      return snmp.createV3Session(config.hostname, user, sessionOptionsV3);
    }

    const sessionOptions: snmp.SessionOptions = {
      port: config.port || 161,
      timeout: options.timeout || config.timeout || 5000,
      retries: sessionRetries, // We handle retries ourselves
      version:
        config.snmpVersion === SnmpVersion.V1 ? snmp.Version1 : snmp.Version2c,
      transport: SnmpMonitor.getTransportForHost(config.hostname),
    };
    return snmp.createSession(
      config.hostname,
      config.communityString || "public",
      sessionOptions,
    );
  }

  /*
   * An SNMP walk of a device's OID tree, from the device's SNMP Walk page
   * (issue #5184): every OID under `request.rootOid` (after
   * `request.afterOid`, for a walk that continues another), with its type
   * and value, within the request's bounds - see SnmpOidWalker.
   *
   * Never throws. Whatever goes wrong is part of the answer: credentials
   * that cannot open a session, an agent that refuses them, a device that
   * does not answer. Rows read before a failure are kept, so a walk that
   * timed out halfway shows the half it read and where to continue.
   *
   * One retry per request inside the session: a walk is dozens of requests,
   * and one lost UDP datagram should not end it.
   */
  public static async walkOidTree(
    config: MonitorStepSnmpMonitor,
    request: NetworkDeviceSnmpWalkRequest,
  ): Promise<NetworkDeviceDiagnosticSnmpWalkResult> {
    const startedAt: number = Date.now();

    const result: NetworkDeviceDiagnosticSnmpWalkResult = {
      rootOid: request.rootOid,
      rows: [],
      stopReason: SnmpWalkStopReason.Failed,
      snmpVersion: config.snmpVersion,
      requestCount: 0,
      durationInMs: 0,
    };

    if (request.afterOid) {
      result.afterOid = request.afterOid;
    }

    let session: snmp.Session;

    try {
      /*
       * A v1 / v2c config with no community would be walked as "public"
       * (createSnmpSession's default for monitors): a walk only ever uses
       * the credentials the device was given.
       */
      if (
        config.snmpVersion !== SnmpVersion.V3 &&
        !(config.communityString || "").trim()
      ) {
        throw new Error(
          `No SNMP community string is configured for ${config.hostname}.`,
        );
      }

      session = SnmpMonitor.createSnmpSession(
        config,
        { timeout: request.requestTimeoutInMs },
        1,
      );
    } catch (err) {
      result.failure = SnmpWalkErrorClassifier.configuration(err);
      result.durationInMs = Date.now() - startedAt;
      return result;
    }

    try {
      const outcome: SnmpOidWalkOutcome = await SnmpOidWalker.walk(
        session as unknown as SnmpOidWalkSession,
        {
          rootOid: request.rootOid,
          afterOid: request.afterOid,
          maxOids: request.maxOids,
          timeBudgetInMs: request.timeBudgetInMs,
          maxRepetitions: request.maxRepetitions,
          pauseBetweenRequestsInMs: request.pauseBetweenRequestsInMs,
          useGetNext: config.snmpVersion === SnmpVersion.V1,
        },
      );

      result.rows = outcome.varbinds.map((varbind: snmp.Varbind) => {
        return toSnmpWalkRow(varbind);
      });
      result.stopReason = outcome.stopReason;
      result.requestCount = outcome.requestCount;

      if (outcome.nextOid) {
        result.nextOid = outcome.nextOid;
      }

      if (outcome.error !== undefined) {
        result.failure = SnmpWalkErrorClassifier.classify(
          outcome.error,
          config.hostname,
        );
      }
    } catch (err) {
      // SnmpOidWalker turns request failures into outcomes; this is the rest.
      result.failure = SnmpWalkErrorClassifier.classify(err, config.hostname);
    } finally {
      try {
        session.close();
      } catch {
        // A session that broke mid-walk may already be closed.
      }
    }

    result.durationInMs = Date.now() - startedAt;
    return result;
  }

  /*
   * Walks the IF-MIB interface tables and returns one entry per interface.
   * ifXTable (64-bit counters, names, aliases) is best-effort — devices
   * without it fall back to the 32-bit ifTable counters.
   */
  public static async walkInterfaces(
    config: MonitorStepSnmpMonitor,
    options: SnmpQueryOptions,
  ): Promise<SnmpWalkResult> {
    const session: snmp.Session = SnmpMonitor.createSnmpSession(
      config,
      options,
    );

    try {
      // Best-effort system identity (system group scalars).
      let systemInfo: SnmpSystemInfo | undefined = undefined;
      try {
        systemInfo = await SnmpMonitor.readSystemInfo(session);
      } catch (err) {
        logger.debug(
          `SNMP system group read failed for ${config.hostname}: ${err}`,
        );
      }

      /*
       * What the device is and what it is cabled to change when someone
       * swaps hardware or moves a cable, not between polls: where the poll
       * says who the device is, each part is read once an hour and after a
       * restart, and the parts this poll reads whole are kept for the polls
       * that follow (SnmpInventoryCache, #12307).
       */
      const inventoryReadAtMs: number = Date.now();
      const inventory: SnmpInventoryPlan = SnmpMonitor.inventoryCache.plan({
        key: options.inventoryCacheKey,
        systemInfo: systemInfo,
        nowMs: inventoryReadAtMs,
      });
      const inventoryRead: Set<SnmpInventoryPart> =
        new Set<SnmpInventoryPart>();

      // Best-effort hardware identity (ENTITY-MIB chassis row), or the one kept.
      let entityInfo: SnmpEntityInfo | undefined = inventory.entityInfo;
      // The same rows, reused by the transceiver read below.
      let entityRows: SnmpTableRows | undefined = undefined;

      if (inventory.read.has(SnmpInventoryPart.Entity)) {
        let entityTableAnswered: boolean = false;

        try {
          entityRows = await SnmpMonitor.getTableColumns(
            session,
            ENT_PHYSICAL_TABLE_OID,
            Object.values(ENT_PHYSICAL_COLUMNS),
          );
          entityInfo = SnmpMonitor.pickEntityInfo(entityRows);
          entityTableAnswered = true;
        } catch (err) {
          logger.debug(
            `SNMP ENTITY-MIB walk failed for ${config.hostname} (device may not implement it): ${err}`,
          );
        }

        // Best-effort: what ENTITY-MIB left empty, from the vendor's own MIB.
        try {
          entityInfo = await SnmpMonitor.readVendorIdentity(
            session,
            systemInfo?.sysObjectId,
            entityInfo,
          );

          if (entityTableAnswered) {
            inventoryRead.add(SnmpInventoryPart.Entity);
          }
        } catch (err) {
          logger.debug(
            `SNMP vendor identity read failed for ${config.hostname}: ${err}`,
          );
        }
      }

      const ifTable: SnmpTableRows = await SnmpMonitor.getTableColumns(
        session,
        IF_TABLE_OID,
        Object.values(IF_TABLE_COLUMNS),
      );

      let ifXTable: SnmpTableRows = {};
      try {
        ifXTable = await SnmpMonitor.getTableColumns(
          session,
          IF_X_TABLE_OID,
          Object.values(IF_X_TABLE_COLUMNS),
        );
      } catch (err) {
        logger.debug(
          `SNMP ifXTable walk failed for ${config.hostname} (falling back to 32-bit ifTable counters): ${err}`,
        );
      }

      const interfaces: Array<SnmpInterface> = [];
      // Every name each interface goes by, for matching optics to ports.
      const transceiverInterfaces: Array<TransceiverInterfaceCandidate> = [];
      // The same, with each port's ifType, for its Fibre Channel side.
      const fibreChannelInterfaces: FibreChannelWalkInput["interfaces"] = [];

      for (const interfaceIndex of Object.keys(ifTable)) {
        const row: Record<string, unknown> = ifTable[interfaceIndex]!;
        const extendedRow: Record<string, unknown> =
          ifXTable[interfaceIndex] || {};

        const column: (columnNumber: number) => unknown = (
          columnNumber: number,
        ) => {
          return row[columnNumber.toString()];
        };
        const extendedColumn: (columnNumber: number) => unknown = (
          columnNumber: number,
        ) => {
          return extendedRow[columnNumber.toString()];
        };

        /*
         * Speed: ifHighSpeed is in Mbps and required for links >= 4.3 Gbps
         * where the 32-bit ifSpeed (bps) saturates; 0 means "not reported".
         */
        const highSpeedInMbps: number | undefined = SnmpMonitor.toMetricNumber(
          extendedColumn(IF_X_TABLE_COLUMNS.ifHighSpeed),
        );
        const speedInBitsPerSecond: number | undefined =
          highSpeedInMbps && highSpeedInMbps > 0
            ? highSpeedInMbps * 1000000
            : SnmpMonitor.toMetricNumber(column(IF_TABLE_COLUMNS.ifSpeed));

        transceiverInterfaces.push({
          interfaceIndex: parseInt(interfaceIndex, 10),
          names: [
            SnmpMonitor.toDisplayString(
              extendedColumn(IF_X_TABLE_COLUMNS.ifName),
            ),
            SnmpMonitor.toDisplayString(column(IF_TABLE_COLUMNS.ifDescr)),
            SnmpMonitor.toDisplayString(
              extendedColumn(IF_X_TABLE_COLUMNS.ifAlias),
            ),
          ],
        });

        fibreChannelInterfaces.push({
          ...transceiverInterfaces[transceiverInterfaces.length - 1]!,
          interfaceType: SnmpMonitor.toMetricNumber(
            column(IF_TABLE_COLUMNS.ifType),
          ),
        });

        interfaces.push({
          interfaceIndex: parseInt(interfaceIndex, 10),
          name:
            SnmpMonitor.toDisplayString(
              extendedColumn(IF_X_TABLE_COLUMNS.ifName),
            ) ||
            SnmpMonitor.toDisplayString(column(IF_TABLE_COLUMNS.ifDescr)) ||
            `Interface ${interfaceIndex}`,
          alias: SnmpMonitor.toDisplayString(
            extendedColumn(IF_X_TABLE_COLUMNS.ifAlias),
          ),
          macAddress: SnmpMonitor.toMacAddress(
            column(IF_TABLE_COLUMNS.ifPhysAddress),
          ),
          interfaceType: SnmpMonitor.toMetricNumber(
            column(IF_TABLE_COLUMNS.ifType),
          ),
          isOperationallyUp:
            SnmpMonitor.toMetricNumber(
              column(IF_TABLE_COLUMNS.ifOperStatus),
            ) === 1,
          isAdministrativelyUp:
            SnmpMonitor.toMetricNumber(
              column(IF_TABLE_COLUMNS.ifAdminStatus),
            ) === 1,
          speedInBitsPerSecond:
            speedInBitsPerSecond && speedInBitsPerSecond > 0
              ? speedInBitsPerSecond
              : undefined,
          inOctets:
            SnmpMonitor.toMetricNumber(
              extendedColumn(IF_X_TABLE_COLUMNS.ifHCInOctets),
            ) ??
            SnmpMonitor.toMetricNumber(column(IF_TABLE_COLUMNS.ifInOctets)),
          outOctets:
            SnmpMonitor.toMetricNumber(
              extendedColumn(IF_X_TABLE_COLUMNS.ifHCOutOctets),
            ) ??
            SnmpMonitor.toMetricNumber(column(IF_TABLE_COLUMNS.ifOutOctets)),
          inErrors: SnmpMonitor.toMetricNumber(
            column(IF_TABLE_COLUMNS.ifInErrors),
          ),
          outErrors: SnmpMonitor.toMetricNumber(
            column(IF_TABLE_COLUMNS.ifOutErrors),
          ),
          inDiscards: SnmpMonitor.toMetricNumber(
            column(IF_TABLE_COLUMNS.ifInDiscards),
          ),
          outDiscards: SnmpMonitor.toMetricNumber(
            column(IF_TABLE_COLUMNS.ifOutDiscards),
          ),
        });
      }

      interfaces.sort((a: SnmpInterface, b: SnmpInterface) => {
        return a.interfaceIndex - b.interfaceIndex;
      });

      /*
       * Best-effort Fibre Channel side of a SAN switch's ports: type, why a
       * down one is down, and the error counters IF-MIB does not carry.
       * Read only on a device with Fibre Channel interfaces, from its
       * maker's MIB, within its own budget. A read that fails attaches
       * nothing: the next poll's rates span the longer window instead.
       */
      try {
        const fibreChannel: FibreChannelWalkResult =
          await SnmpMonitor.walkFibreChannelPorts({
            session: session,
            sysObjectId: systemInfo?.sysObjectId,
            interfaces: fibreChannelInterfaces,
          });

        SnmpMonitor.attachFibreChannelPorts(interfaces, fibreChannel.ports);
      } catch (err) {
        logger.debug(
          `SNMP Fibre Channel port read failed for ${config.hostname}: ${(err as Error)?.message || err}`,
        );
      }

      /*
       * Neighbours are read when due, and on every poll that reads the
       * forwarding table: the server tells an uplink from an access port by
       * the neighbours of the poll that reports the endpoints
       * (EndpointAttachmentUtil), so that poll reports them too. A poll
       * that reads none sends none, and the server keeps the ones it has.
       */
      const readsEndpoints: boolean = options.collectEndpoints === true;

      // Best-effort LLDP neighbor discovery for the topology graph.
      let lldpNeighbors: Array<LldpNeighbor> | undefined = undefined;
      if (readsEndpoints || inventory.read.has(SnmpInventoryPart.Lldp)) {
        try {
          lldpNeighbors = await SnmpMonitor.walkLldpNeighbors(session);
          inventoryRead.add(SnmpInventoryPart.Lldp);
        } catch (err) {
          logger.debug(
            `SNMP LLDP walk failed for ${config.hostname} (device may not run LLDP): ${err}`,
          );
        }
      }

      /*
       * Best-effort CDP neighbors, read whenever LLDP's are, whatever LLDP
       * found.
       *
       * This used to be skipped on non-Cisco gear that returned ANY LLDP
       * row, to save "a round-trip per poll" — but the two protocols cover
       * different ports, not different devices. A switch that speaks LLDP
       * to its uplink and CDP to the Cisco phones and APs below it reported
       * exactly one neighbor and then had the rest of its edges thrown
       * away, which is one of the ways a device ends up drawn floating.
       *
       * The saving was also smaller than it looked: a device with no
       * CISCO-CDP-MIB answers the first GETNEXT outside the subtree and the
       * walk stops there — one PDU, against the dozens the ifTable walk
       * this rides alongside already costs.
       */
      let cdpNeighbors: Array<CdpNeighbor> | undefined = undefined;
      if (readsEndpoints || inventory.read.has(SnmpInventoryPart.Cdp)) {
        try {
          cdpNeighbors = await SnmpMonitor.walkCdpNeighbors(session);
          inventoryRead.add(SnmpInventoryPart.Cdp);
        } catch (err) {
          logger.debug(
            `SNMP CDP walk failed for ${config.hostname} (device may not run CDP): ${err}`,
          );
        }
      }

      /*
       * Best-effort transceiver health, after the interfaces it is matched
       * to. Its own budget and its own failure: optics that cannot be read
       * this poll leave everything else the walk found untouched, and the
       * failure travels to the server so it keeps the last good readings
       * rather than reading the gap as optics pulled.
       */
      let transceiverResults: Array<SnmpTransceiverResult> | undefined =
        undefined;
      let transceiverSource: TransceiverMibSource | undefined = undefined;
      let transceiverWalkFailure: string | undefined = undefined;

      if (options.collectTransceivers === true) {
        try {
          const transceiverWalk: TransceiverWalkResult =
            await SnmpMonitor.walkTransceivers({
              session: session,
              sysObjectId: systemInfo?.sysObjectId,
              interfaces: transceiverInterfaces,
              entityRows: entityRows,
              inventoryKept: Boolean(options.inventoryCacheKey),
              cacheKey: options.transceiverCacheKey,
            });
          transceiverResults = transceiverWalk.results;
          transceiverSource = transceiverWalk.source;
        } catch (err) {
          transceiverWalkFailure =
            (err as Error)?.message || String(err) || "Unknown error";
          logger.debug(
            `SNMP transceiver read failed for ${config.hostname}: ${transceiverWalkFailure}`,
          );
        }
      }

      /*
       * Best-effort ARP + FDB endpoint collection, gated on the step's
       * collectEndpoints flag. STRICTLY OPT-IN: only an explicit true turns
       * it on, so no existing monitor starts walking extra tables (and
       * writing an endpoint row per MAC per poll) just because it was
       * upgraded. Each walk fails independently — a router with no bridge
       * tables still ships its ARP cache, and vice versa — matching
       * ifXTable's best-effort pattern: a failure leaves the field
       * undefined so the server keeps its stored snapshot.
       */
      let arpEntries: Array<ArpEntry> | undefined = undefined;
      let fdbEntries: Array<FdbEntry> | undefined = undefined;

      if (options.collectEndpoints === true) {
        // One budget for the whole endpoint phase, not one per table.
        const endpointDeadlineAt: number = Date.now() + ENDPOINT_WALK_BUDGET_MS;

        try {
          arpEntries = await SnmpMonitor.walkArpTable(
            session,
            endpointDeadlineAt,
          );
        } catch (err) {
          logger.debug(
            `SNMP ARP walk failed for ${config.hostname} (device may not expose ipNetToMediaTable): ${err}`,
          );
        }

        try {
          fdbEntries = await SnmpMonitor.walkFdb(session, endpointDeadlineAt);
        } catch (err) {
          logger.debug(
            `SNMP FDB walk failed for ${config.hostname} (device may not be a bridge): ${err}`,
          );
        }
      }

      /*
       * The agent's SNMPv3 engine ID (#11172): what the device's SNMPv3
       * traps are sent as, so OneUptime can tell it from devices that send
       * from the same address. An SNMPv3 walk learned it answering its
       * first request, and it is read when the walk is done. A v1 or v2c
       * session learns none: for a network device's poll it is read from
       * the device's own agent, over its community or by SNMPv3 discovery
       * at its polling address (SnmpEngineIdReader, #11405).
       */
      let snmpEngineId: string | undefined =
        SnmpMonitor.readDiscoveredEngineId(session);

      if (
        !snmpEngineId &&
        options.readEngineId === true &&
        config.snmpVersion !== SnmpVersion.V3
      ) {
        snmpEngineId = await SnmpEngineIdReader.readForCommunityPoll({
          session: session,
          target: {
            host: config.hostname,
            port: config.port || 161,
            timeoutMs: options.timeout || config.timeout || 5000,
          },
        });
      }

      if (systemInfo && snmpEngineId) {
        systemInfo.snmpEngineId = snmpEngineId;
      }

      // The walk answered: what it read whole is kept for the next polls.
      SnmpMonitor.inventoryCache.record({
        key: options.inventoryCacheKey,
        systemInfo: systemInfo,
        nowMs: inventoryReadAtMs,
        read: inventoryRead,
        entityInfo: entityInfo,
      });

      return {
        interfaces,
        systemInfo,
        entityInfo,
        lldpNeighbors,
        cdpNeighbors,
        arpEntries,
        fdbEntries,
        transceiverResults,
        transceiverSource,
        transceiverWalkFailure,
      };
    } finally {
      session.close();
    }
  }

  /*
   * The engine ID an SNMPv3 agent answered a session with: net-snmp learns
   * it from the agent's Report to the session's first request (RFC 3414
   * section 4, discovery) and keeps it for the session's later requests. As
   * hex in capitals, as a trap's engine ID is kept; undefined for a v1 or
   * v2c session, which discovers nothing, and for one that never got an
   * answer.
   */
  public static readDiscoveredEngineId(
    session: snmp.Session,
  ): string | undefined {
    const securityParameters:
      | { msgAuthoritativeEngineID?: unknown }
      | undefined = (
      session as unknown as {
        msgSecurityParameters?: { msgAuthoritativeEngineID?: unknown };
      }
    ).msgSecurityParameters;

    const engineId: unknown = securityParameters?.msgAuthoritativeEngineID;

    if (!Buffer.isBuffer(engineId) || engineId.length === 0) {
      return undefined;
    }

    return (
      SnmpTrapReceiverUtil.normalizeEngineId(engineId.toString("hex")) ||
      undefined
    );
  }

  /*
   * Walks the SNMP tables the check asked for, one result per table, in
   * the order they were asked for. Never throws: a table that cannot be
   * walked comes back with a failureCause and no rows, so the server keeps
   * that table's previous rows rather than blanking them, and the other
   * tables are unaffected.
   */
  public static async walkTables(
    config: MonitorStepSnmpMonitor,
    options: SnmpQueryOptions,
  ): Promise<Array<SnmpTableResult>> {
    const tables: Array<SnmpTableWalkRequest> = (config.tables || [])
      .filter((table: SnmpTableWalkRequest) => {
        return Boolean(table && table.key);
      })
      .slice(0, MAX_EFFECTIVE_TABLES_PER_DEVICE);

    if (tables.length === 0) {
      return [];
    }

    let session: snmp.Session;

    try {
      session = SnmpMonitor.createSnmpSession(config, options);
    } catch (err) {
      const failureCause: string = (err as Error)?.message || String(err);

      return tables.map((table: SnmpTableWalkRequest) => {
        return { key: table.key, rows: [], failureCause: failureCause };
      });
    }

    // One budget for every table of the check, not one per table.
    const deadlineAt: number = Date.now() + TABLE_WALK_BUDGET_MS;
    const results: Array<SnmpTableResult> = [];

    try {
      for (const table of tables) {
        results.push(await SnmpMonitor.walkTable(session, table, deadlineAt));
      }
    } finally {
      session.close();
    }

    return results;
  }

  /*
   * One table: every column walked as its own subtree, joined on the row
   * index (everything after the column OID). Columns of one table share an
   * index by definition, and a row-name column borrowed from a sibling table
   * with the same index - rcIsisAdjHostName naming isisISAdjTable's rows -
   * joins the same way.
   */
  public static async walkTable(
    session: snmp.Session,
    table: SnmpTableWalkRequest,
    deadlineAt: number,
  ): Promise<SnmpTableResult> {
    const maxRows: number = SnmpMonitor.clampTableMaxRows(table.maxRows);

    const columnOids: Array<string> = [];

    for (const oid of table.columnOids || []) {
      const normalized: string = SnmpOidListUtil.normalizeOid(oid);

      if (
        SnmpOidListUtil.isValidOid(normalized) &&
        !columnOids.includes(normalized)
      ) {
        columnOids.push(normalized);
      }
    }

    const rowsByIndex: Map<
      string,
      Record<string, string | number | null>
    > = new Map();
    let isTruncated: boolean = false;

    try {
      for (const columnOid of columnOids.slice(0, MAX_COLUMNS_PER_TABLE)) {
        const column: {
          values: Array<[string, string | number | null]>;
          isTruncated: boolean;
        } = await SnmpMonitor.walkColumn(
          session,
          columnOid,
          maxRows,
          deadlineAt,
        );

        if (column.isTruncated) {
          isTruncated = true;
        }

        for (const [index, value] of column.values) {
          const row: Record<string, string | number | null> =
            rowsByIndex.get(index) || {};
          row[columnOid] = value;
          rowsByIndex.set(index, row);
        }
      }
    } catch (err) {
      return {
        key: table.key,
        rows: [],
        failureCause: (err as Error)?.message || String(err),
      };
    }

    /*
     * Each column stops at maxRows, but columns with different index sets
     * (a sparse column, a borrowed row-name column) can still add up to
     * more distinct rows than that.
     */
    if (rowsByIndex.size > maxRows) {
      isTruncated = true;
    }

    const keptRows: Array<[string, Record<string, string | number | null>]> =
      Array.from(rowsByIndex.entries()).slice(0, maxRows);

    /*
     * Name columns read by each row's own index (labelOids): a GET of
     * exactly the rows found, never a walk of a column that names every
     * entity in the chassis. Best effort: a name that cannot be read leaves
     * the row named by its index.
     */
    await SnmpMonitor.readTableLabels({
      session: session,
      labelOids: table.labelOids,
      rows: keptRows,
      deadlineAt: deadlineAt,
    });

    const rows: Array<SnmpTableResultRow> = keptRows.map(
      ([index, values]: [
        string,
        Record<string, string | number | null>,
      ]): SnmpTableResultRow => {
        return { index: index, values: values };
      },
    );

    return {
      key: table.key,
      rows: rows,
      ...(isTruncated ? { isTruncated: true } : {}),
    };
  }

  public static async readTableLabels(data: {
    session: snmp.Session;
    labelOids: Array<string> | undefined;
    rows: Array<[string, Record<string, string | number | null>]>;
    deadlineAt: number;
  }): Promise<void> {
    const labelOids: Array<string> = [];

    for (const oid of data.labelOids || []) {
      const normalized: string = SnmpOidListUtil.normalizeOid(oid);

      if (
        SnmpOidListUtil.isValidOid(normalized) &&
        !labelOids.includes(normalized)
      ) {
        labelOids.push(normalized);
      }
    }

    if (labelOids.length === 0 || data.rows.length === 0) {
      return;
    }

    const cells: Array<{
      oid: string;
      labelOid: string;
      values: Record<string, string | number | null>;
    }> = [];

    for (const [index, values] of data.rows) {
      for (const labelOid of labelOids) {
        cells.push({
          oid: `${labelOid}.${index}`,
          labelOid: labelOid,
          values: values,
        });
      }
    }

    for (
      let offset: number = 0;
      offset < cells.length;
      offset += SnmpMonitor.snmpGetChunkSize
    ) {
      if (Date.now() > data.deadlineAt) {
        return;
      }

      const chunk: typeof cells = cells.slice(
        offset,
        offset + SnmpMonitor.snmpGetChunkSize,
      );

      let varbinds: Array<snmp.Varbind> = [];

      try {
        varbinds = await SnmpMonitor.getOids(
          data.session,
          chunk.map((cell: { oid: string }) => {
            return cell.oid;
          }),
        );
      } catch {
        // The names are a nicety: the rows stand without them.
        return;
      }

      chunk.forEach(
        (
          cell: {
            labelOid: string;
            values: Record<string, string | number | null>;
          },
          position: number,
        ) => {
          const varbind: snmp.Varbind | undefined = varbinds[position];

          if (!varbind || snmp.isVarbindError(varbind)) {
            return;
          }

          cell.values[cell.labelOid] = SnmpMonitor.parseVarbindValue(varbind);
        },
      );
    }
  }

  private static clampTableMaxRows(maxRows: number | undefined): number {
    const parsed: number = Number(maxRows);

    if (!Number.isInteger(parsed) || parsed < 1) {
      return DEFAULT_SNMP_TABLE_MAX_ROWS;
    }

    return Math.min(parsed, MAX_SNMP_TABLE_MAX_ROWS);
  }

  /*
   * Walks one column (a subtree) and returns [rowIndex, value] pairs,
   * stopping at maxRows. Values are parsed exactly as health-OID values are
   * (parseVarbindValue), so a table cell and a scalar of the same type read
   * the same. A column the device does not implement simply has no rows.
   */
  private static walkColumn(
    session: snmp.Session,
    columnOid: string,
    maxRows: number,
    deadlineAt: number,
  ): Promise<{
    values: Array<[string, string | number | null]>;
    isTruncated: boolean;
  }> {
    return new Promise(
      (
        resolve: (value: {
          values: Array<[string, string | number | null]>;
          isTruncated: boolean;
        }) => void,
        reject: (reason?: Error) => void,
      ) => {
        if (Date.now() > deadlineAt) {
          reject(
            new Error(
              "SNMP table walk exceeded its time budget before this table was read",
            ),
          );
          return;
        }

        const prefix: string = `${columnOid}.`;
        const values: Array<[string, string | number | null]> = [];
        let isTruncated: boolean = false;
        let failure: Error | undefined = undefined;

        const feedCb: (varbinds: Array<snmp.Varbind>) => boolean = (
          varbinds: Array<snmp.Varbind>,
        ): boolean => {
          if (Date.now() > deadlineAt) {
            failure = new Error(
              "SNMP table walk exceeded its time budget before this table was read",
            );
            return true;
          }

          for (const varbind of varbinds) {
            /*
             * net-snmp already drops endOfMibView; any other error varbind
             * inside a walk means the agent has nothing more to give for
             * this column, which is the end of it rather than a failure.
             */
            if (snmp.isVarbindError(varbind)) {
              return true;
            }

            if (!varbind.oid.startsWith(prefix)) {
              continue;
            }

            const index: string = varbind.oid.substring(prefix.length);

            if (!index) {
              continue;
            }

            if (values.length >= maxRows) {
              // Cap reached mid-walk: stop asking the device for more rows.
              isTruncated = true;
              return true;
            }

            values.push([index, SnmpMonitor.parseVarbindValue(varbind)]);
          }

          return false;
        };

        try {
          (session as any).subtree(
            columnOid,
            SNMP_TABLE_MAX_REPETITIONS,
            feedCb,
            (error: Error | null) => {
              if (error) {
                reject(error);
                return;
              }
              if (failure) {
                reject(failure);
                return;
              }
              resolve({ values: values, isTruncated: isTruncated });
            },
          );
        } catch (dispatchError) {
          reject(dispatchError as Error);
        }
      },
    );
  }

  /*
   * Walks IP-MIB ipNetToMediaTable — the device's ARP cache. Returns an
   * EMPTY array (not undefined) when the walk succeeds but the cache has no
   * rows, for the same stale-snapshot reason as walkCdpNeighbors.
   */
  private static async walkArpTable(
    session: snmp.Session,
    deadlineAt: number = Date.now() + ENDPOINT_WALK_BUDGET_MS,
  ): Promise<Array<ArpEntry>> {
    const table: SnmpTableRows = await SnmpMonitor.getBoundedTableColumns(
      session,
      IP_NET_TO_MEDIA_TABLE_OID,
      Object.values(IP_NET_TO_MEDIA_COLUMNS),
      MAX_ARP_ENTRIES,
      deadlineAt,
    );

    return parseArpRows(table);
  }

  /*
   * Walks the bridge forwarding database: Q-BRIDGE-MIB dot1qTpFdbTable
   * first (per-VLAN, so it carries vlanIds), falling back to BRIDGE-MIB
   * dot1dTpFdbTable when the Q-BRIDGE walk yields nothing. Bridge ports are
   * then translated to ifIndexes via dot1dBasePortTable — a DIFFERENT
   * number space, so entries without a mapping row keep interfaceIndex
   * undefined. Throws only when NEITHER FDB table is walkable; an empty
   * result from a successful walk is returned as [] (stale-snapshot rule).
   */
  private static async walkFdb(
    session: snmp.Session,
    deadlineAt: number = Date.now() + ENDPOINT_WALK_BUDGET_MS,
  ): Promise<Array<FdbEntry>> {
    let entries: Array<FdbEntry> = [];
    let qBridgeError: unknown = undefined;

    try {
      const qBridgeTable: SnmpTableRows =
        await SnmpMonitor.getBoundedTableColumns(
          session,
          DOT1Q_TP_FDB_TABLE_OID,
          Object.values(DOT1Q_TP_FDB_COLUMNS),
          MAX_FDB_ENTRIES,
          deadlineAt,
        );
      entries = parseFdbRowsQBridge(qBridgeTable);
    } catch (err) {
      qBridgeError = err;
    }

    if (entries.length === 0) {
      try {
        const dot1dTable: SnmpTableRows =
          await SnmpMonitor.getBoundedTableColumns(
            session,
            DOT1D_TP_FDB_TABLE_OID,
            Object.values(DOT1D_TP_FDB_COLUMNS),
            MAX_FDB_ENTRIES,
            deadlineAt,
          );
        entries = parseFdbRowsDot1d(dot1dTable);
      } catch (err) {
        if (qBridgeError !== undefined) {
          // Neither table walkable — the device has no readable FDB.
          throw err;
        }
        // Q-BRIDGE answered (empty); treat the FDB as genuinely empty.
        logger.debug(
          `SNMP dot1dTpFdbTable walk failed after an empty Q-BRIDGE result: ${err}`,
        );
      }
    }

    if (entries.length === 0) {
      return entries;
    }

    // Best-effort bridgePort -> ifIndex translation.
    try {
      const basePortTable: SnmpTableRows =
        await SnmpMonitor.getBoundedTableColumns(
          session,
          DOT1D_BASE_PORT_TABLE_OID,
          Object.values(DOT1D_BASE_PORT_COLUMNS),
          MAX_BASE_PORT_ENTRIES,
          deadlineAt,
        );
      entries = applyBasePortMapping(entries, parseBasePortMap(basePortTable));
    } catch (err) {
      logger.debug(
        `SNMP dot1dBasePortTable walk failed (FDB bridge ports left untranslated): ${err}`,
      );
    }

    return entries;
  }

  /*
   * The device's transceivers, read within their own budget through the
   * bounded walks and chunked GETs below (TransceiverWalker).
   */
  private static async walkFibreChannelPorts(data: {
    session: snmp.Session;
    sysObjectId: string | undefined;
    interfaces: FibreChannelWalkInput["interfaces"];
  }): Promise<FibreChannelWalkResult> {
    const deadlineAt: number = Date.now() + FIBRE_CHANNEL_WALK_BUDGET_MS;

    return await FibreChannelPortWalker.collect({
      sysObjectId: data.sysObjectId,
      interfaces: data.interfaces,
      access: SnmpMonitor.boundAccess(data.session, deadlineAt),
    });
  }

  // Each port's Fibre Channel side onto the interface it was joined to.
  public static attachFibreChannelPorts(
    interfaces: Array<SnmpInterface>,
    ports: Map<number, SnmpFibreChannelPort>,
  ): void {
    for (const snmpInterface of interfaces) {
      const port: SnmpFibreChannelPort | undefined = ports.get(
        snmpInterface.interfaceIndex,
      );

      if (port) {
        snmpInterface.fibreChannel = port;
      }
    }
  }

  // Table reads bound to one session and one deadline.
  private static boundAccess(
    session: snmp.Session,
    deadlineAt: number,
  ): TransceiverSnmpAccess {
    return {
      walkColumns: (
        tableOid: string,
        columns: Array<number>,
        maxRows: number,
      ): Promise<SnmpTableRows> => {
        return SnmpMonitor.getBoundedTableColumns(
          session,
          tableOid,
          columns,
          maxRows,
          deadlineAt,
        );
      },
      getCells: (
        tableOid: string,
        columns: Array<number>,
        rowIndexes: Array<string>,
      ): Promise<SnmpTableRows> => {
        return SnmpMonitor.getTableCells({
          session: session,
          tableOid: tableOid,
          columns: columns,
          rowIndexes: rowIndexes,
          deadlineAt: deadlineAt,
        });
      },
    };
  }

  private static async walkTransceivers(data: {
    session: snmp.Session;
    sysObjectId: string | undefined;
    interfaces: Array<TransceiverInterfaceCandidate>;
    entityRows: SnmpTableRows | undefined;
    inventoryKept: boolean;
    cacheKey: string | undefined;
  }): Promise<TransceiverWalkResult> {
    const deadlineAt: number = Date.now() + TRANSCEIVER_WALK_BUDGET_MS;

    return await TransceiverWalker.collect({
      sysObjectId: data.sysObjectId,
      interfaces: data.interfaces,
      entityRows: data.entityRows,
      inventoryKept: data.inventoryKept,
      cacheKey: data.cacheKey,
      access: SnmpMonitor.boundAccess(data.session, deadlineAt),
    });
  }

  /*
   * Exactly these cells of a table, with GETs of up to snmpGetChunkSize
   * varbinds each - for the readings of known sensors, where walking the
   * whole column would read every fan and power supply too, and for a scan's
   * read of the chassis row. A cell the agent does not have (noSuchInstance)
   * is left out of the result.
   */
  private static async getTableCells(data: {
    session: snmp.Session;
    tableOid: string;
    columns: Array<number>;
    rowIndexes: Array<string>;
    deadlineAt: number;
  }): Promise<SnmpTableRows> {
    const cells: Array<TableCellRequest> = [];

    for (const rowIndex of data.rowIndexes) {
      for (const columnNumber of data.columns) {
        cells.push({
          oid: `${data.tableOid}.1.${columnNumber}.${rowIndex}`,
          column: columnNumber.toString(),
          rowIndex: rowIndex,
        });
      }
    }

    const table: SnmpTableRows = {};

    for (
      let offset: number = 0;
      offset < cells.length;
      offset += SnmpMonitor.snmpGetChunkSize
    ) {
      if (Date.now() > data.deadlineAt) {
        throw new Error(
          "SNMP cell read exceeded its time budget before every cell was read",
        );
      }

      const chunk: Array<TableCellRequest> = cells.slice(
        offset,
        offset + SnmpMonitor.snmpGetChunkSize,
      );

      const varbinds: Array<snmp.Varbind> = await SnmpMonitor.getOids(
        data.session,
        chunk.map((cell: TableCellRequest) => {
          return cell.oid;
        }),
      );

      chunk.forEach((cell: TableCellRequest, position: number) => {
        const varbind: snmp.Varbind | undefined = varbinds[position];

        if (!varbind || snmp.isVarbindError(varbind)) {
          return;
        }

        if (!table[cell.rowIndex]) {
          table[cell.rowIndex] = {};
        }

        table[cell.rowIndex]![cell.column] = varbind.value;
      });
    }

    return table;
  }

  /*
   * Picks the device's hardware identity out of entPhysicalTable: the
   * chassis row when present, otherwise the lowest-indexed row that carries
   * a serial number (some devices only serialize their supervisor module).
   */
  private static pickEntityInfo(
    table: SnmpTableRows,
  ): SnmpEntityInfo | undefined {
    const rowKeys: Array<string> = Object.keys(table).sort(
      (a: string, b: string) => {
        return parseInt(a, 10) - parseInt(b, 10);
      },
    );

    let chosenRow: Record<string, unknown> | undefined = undefined;

    for (const rowKey of rowKeys) {
      const row: Record<string, unknown> = table[rowKey]!;
      const physicalClass: number | undefined = SnmpMonitor.toMetricNumber(
        row[ENT_PHYSICAL_COLUMNS.entPhysicalClass.toString()],
      );

      if (physicalClass === ENT_PHYSICAL_CLASS_CHASSIS) {
        chosenRow = row;
        break;
      }

      if (
        !chosenRow &&
        SnmpMonitor.toDisplayString(
          row[ENT_PHYSICAL_COLUMNS.entPhysicalSerialNum.toString()],
        )
      ) {
        chosenRow = row;
      }
    }

    if (!chosenRow) {
      return undefined;
    }

    const field: (columnNumber: number) => string | undefined = (
      columnNumber: number,
    ) => {
      return SnmpMonitor.toDisplayString(chosenRow![columnNumber.toString()]);
    };

    const entityInfo: SnmpEntityInfo = {
      manufacturer: field(ENT_PHYSICAL_COLUMNS.entPhysicalMfgName),
      model: field(ENT_PHYSICAL_COLUMNS.entPhysicalModelName),
      serialNumber: field(ENT_PHYSICAL_COLUMNS.entPhysicalSerialNum),
      hardwareRevision: field(ENT_PHYSICAL_COLUMNS.entPhysicalHardwareRev),
      firmwareVersion: field(ENT_PHYSICAL_COLUMNS.entPhysicalFirmwareRev),
      softwareVersion: field(ENT_PHYSICAL_COLUMNS.entPhysicalSoftwareRev),
    };

    const hasAnyField: boolean = Object.values(entityInfo).some(
      (value: string | undefined) => {
        return Boolean(value);
      },
    );

    return hasAnyField ? entityInfo : undefined;
  }

  /*
   * ENTITY-MIB's answer with what it left empty filled in from the vendor's
   * own MIB, for a platform that keeps them there (SnmpVendorIdentity, issue
   * #5384). One GET, and none at all for a device with nothing to fill or a
   * platform that is not on the list - a Meraki device above all, which may
   * not answer a GET for an object it lacks.
   *
   * What ENTITY-MIB said is never replaced. An object the agent lacks, or a
   * value that is not text, says nothing rather than a blob of hex: a serial
   * number that is not printable is not one.
   */
  private static async readVendorIdentity(
    session: snmp.Session,
    sysObjectId: string | undefined,
    entityInfo: SnmpEntityInfo | undefined,
  ): Promise<SnmpEntityInfo | undefined> {
    const reads: Array<SnmpVendorIdentityRead> = getSnmpVendorIdentityReads({
      sysObjectId: sysObjectId,
      entityInfo: entityInfo,
    });

    if (reads.length === 0) {
      return entityInfo;
    }

    const oids: Array<string> = Array.from(
      new Set<string>(
        reads.map((read: SnmpVendorIdentityRead): string => {
          return read.oid;
        }),
      ),
    );
    const varbinds: Array<snmp.Varbind> = await SnmpMonitor.getOids(
      session,
      oids,
    );
    const filled: SnmpEntityInfo = { ...entityInfo };

    for (const read of reads) {
      const varbind: snmp.Varbind | undefined =
        varbinds[oids.indexOf(read.oid)];
      const value: unknown =
        varbind && !snmp.isVarbindError(varbind) ? varbind.value : undefined;

      if (!Buffer.isBuffer(value) || !SnmpMonitor.isPrintableBuffer(value)) {
        continue;
      }

      const text: string = value.toString("utf8").trim();
      const fieldValue: string | undefined = read.read ? read.read(text) : text;

      if (fieldValue) {
        filled[read.field] = fieldValue;
      }
    }

    return Object.keys(filled).length > 0 ? filled : entityInfo;
  }

  /*
   * Returns an EMPTY array (not undefined) when the walk succeeds but the
   * cache has no rows: the inventory writer treats undefined as "walk did
   * not run, keep the stored snapshot", so returning undefined here would
   * fossilize stale CDP neighbors as ghost topology edges after a link is
   * unplugged or CDP is disabled. A failed walk still surfaces as the
   * caller's catch → undefined → snapshot kept.
   */
  private static async walkCdpNeighbors(
    session: snmp.Session,
  ): Promise<Array<CdpNeighbor>> {
    const table: SnmpTableRows = await SnmpMonitor.getTableColumns(
      session,
      CDP_CACHE_TABLE_OID,
      Object.values(CDP_CACHE_COLUMNS),
    );

    const neighbors: Array<CdpNeighbor> = [];

    for (const rowKey of Object.keys(table)) {
      const row: Record<string, unknown> = table[rowKey]!;

      // Row key is "cdpCacheIfIndex.cdpCacheDeviceIndex".
      const localPart: string | undefined = rowKey.split(".")[0];
      const localInterfaceIndex: number = parseInt(localPart || "", 10);

      neighbors.push({
        localInterfaceIndex: isNaN(localInterfaceIndex)
          ? undefined
          : localInterfaceIndex,
        remoteDeviceId: SnmpMonitor.toDisplayString(
          row[CDP_CACHE_COLUMNS.cdpCacheDeviceId.toString()],
        ),
        remotePortId: SnmpMonitor.toDisplayString(
          row[CDP_CACHE_COLUMNS.cdpCacheDevicePort.toString()],
        ),
        remotePlatform: SnmpMonitor.toDisplayString(
          row[CDP_CACHE_COLUMNS.cdpCachePlatform.toString()],
        ),
        /*
         * NOT toDisplayString: cdpCacheAddress is four raw bytes, which
         * that helper would render as a MAC ("0a:00:00:05") because it is
         * not printable text. The address parser knows it is an address.
         */
        remoteIpAddress: cdpAddressFromRow(row),
      });
    }

    return neighbors;
  }

  private static async walkLldpNeighbors(
    session: snmp.Session,
  ): Promise<Array<LldpNeighbor>> {
    const table: SnmpTableRows = await SnmpMonitor.getTableColumns(
      session,
      LLDP_REM_TABLE_OID,
      Object.values(LLDP_REM_COLUMNS),
    );

    /*
     * Only worth a second table walk once we know there is a neighbour to
     * decorate. A device with LLDP enabled and nothing plugged into it is
     * the common case across a fleet, and this walk would otherwise cost
     * one wasted round trip per device per poll for an empty answer.
     */
    const addressByJoinKey: Map<string, string> =
      Object.keys(table).length > 0
        ? await SnmpMonitor.walkLldpManagementAddresses(session)
        : new Map<string, string>();

    const neighbors: Array<LldpNeighbor> = [];

    for (const rowKey of Object.keys(table)) {
      const row: Record<string, unknown> = table[rowKey]!;

      /*
       * Row key is "timeMark.localPortNum.remIndex"; the local port number
       * (which equals ifIndex on most gear) is the second-to-last part.
       */
      const parts: Array<string> = rowKey.split(".");
      const localPortPart: string | undefined =
        parts.length >= 2 ? parts[parts.length - 2] : undefined;
      const localInterfaceIndex: number | undefined = localPortPart
        ? parseInt(localPortPart, 10)
        : undefined;

      const joinKey: string | undefined = lldpNeighborJoinKey(rowKey);

      neighbors.push({
        localInterfaceIndex:
          localInterfaceIndex !== undefined && !isNaN(localInterfaceIndex)
            ? localInterfaceIndex
            : undefined,
        remoteChassisId: SnmpMonitor.toDisplayString(
          row[LLDP_REM_COLUMNS.lldpRemChassisId.toString()],
        ),
        remotePortId: SnmpMonitor.toDisplayString(
          row[LLDP_REM_COLUMNS.lldpRemPortId.toString()],
        ),
        remoteSysName: SnmpMonitor.toDisplayString(
          row[LLDP_REM_COLUMNS.lldpRemSysName.toString()],
        ),
        remoteIpAddress: joinKey ? addressByJoinKey.get(joinKey) : undefined,
      });
    }

    return neighbors;
  }

  /*
   * The neighbors' management addresses, keyed for the join above.
   *
   * Its own walk because lldpRemManAddrTable is its own table, and its own
   * try/catch because it is the OPTIONAL half of LLDP: agents that do not
   * implement it return noSuchObject, and a neighbour list is worth far
   * more than the addresses decorating it. Failing here would take the
   * whole LLDP walk down with it and empty the device's topology.
   */
  private static async walkLldpManagementAddresses(
    session: snmp.Session,
  ): Promise<Map<string, string>> {
    try {
      const table: SnmpTableRows = await SnmpMonitor.getTableColumns(
        session,
        LLDP_REM_MAN_ADDR_TABLE_OID,
        Object.values(LLDP_REM_MAN_ADDR_COLUMNS),
      );

      return parseLldpManagementAddresses(table);
    } catch (err) {
      logger.debug(
        `SNMP LLDP management-address walk failed (device may not implement lldpRemManAddrTable): ${err}`,
      );
      return new Map<string, string>();
    }
  }

  private static getOids(
    session: snmp.Session,
    oids: Array<string>,
  ): Promise<Array<snmp.Varbind>> {
    return new Promise(
      (
        resolve: (value: Array<snmp.Varbind>) => void,
        reject: (reason?: Error) => void,
      ) => {
        session.get(
          oids,
          (error: Error | null, varbinds: Array<snmp.Varbind> | undefined) => {
            if (error || !varbinds) {
              reject(error || new Error("No varbinds returned"));
              return;
            }
            resolve(varbinds);
          },
        );
      },
    );
  }

  private static getTableColumns(
    session: snmp.Session,
    tableOid: string,
    columns: Array<number>,
  ): Promise<SnmpTableRows> {
    return new Promise(
      (
        resolve: (value: SnmpTableRows) => void,
        reject: (reason?: Error) => void,
      ) => {
        (session as any).tableColumns(
          tableOid,
          columns,
          (error: Error | null, table?: unknown) => {
            if (error) {
              reject(error);
              return;
            }

            resolve((table as SnmpTableRows) || {});
          },
        );
      },
    );
  }

  /*
   * Row-bounded alternative to getTableColumns, used for the endpoint
   * tables. net-snmp's session.tableColumns buffers the ENTIRE subtree
   * before it calls back and exposes no way to stop early — fine for
   * ifTable/ifXTable/LLDP/CDP/entPhysicalTable, which are bounded by port
   * and neighbor count, but not for ARP caches and forwarding databases,
   * which are bounded by adjacent-host and learned-MAC count and routinely
   * run to five figures on aggregation gear (or on any switch someone
   * MAC-floods). Capping the parsed output cannot help: by then the probe
   * has already buffered every row and spent thousands of sequential
   * GETBULKs fetching them.
   *
   * So drive session.subtree per column instead, whose feed callback can
   * return true to abort the walk, and stop at maxRows rows per column. The
   * caller passes the TABLE oid; the ".1." Entry subid is appended here and
   * the OID -> row/column split mirrors net-snmp's own tableColumnsFeedCb,
   * so the produced SnmpTableRows is identical in shape to what
   * tableColumns would have returned.
   *
   * Exceeding deadlineAt rejects rather than returning a partial table: a
   * truncated-by-cap walk is intentional, but a truncated-by-slowness walk
   * is degraded data, and the callers' best-effort catch turns a rejection
   * into "keep the stored snapshot" instead of half-clearing it.
   */
  private static async getBoundedTableColumns(
    session: snmp.Session,
    tableOid: string,
    columns: Array<number>,
    maxRows: number,
    deadlineAt: number,
  ): Promise<SnmpTableRows> {
    const rowOid: string = `${tableOid}.1.`;
    const table: SnmpTableRows = {};

    for (const column of columns) {
      await SnmpMonitor.walkTableColumn(
        session,
        rowOid,
        column,
        maxRows,
        deadlineAt,
        table,
      );
    }

    return table;
  }

  // Walks one column of a table into `table`, stopping at maxRows rows.
  private static walkTableColumn(
    session: snmp.Session,
    rowOid: string,
    column: number,
    maxRows: number,
    deadlineAt: number,
    table: SnmpTableRows,
  ): Promise<void> {
    return new Promise(
      (resolve: () => void, reject: (reason?: Error) => void) => {
        if (Date.now() > deadlineAt) {
          reject(
            new Error(
              "SNMP endpoint walk exceeded its time budget before the table was read",
            ),
          );
          return;
        }

        let rowsForColumn: number = 0;
        let failure: Error | undefined = undefined;

        const feedCb: (varbinds: Array<snmp.Varbind>) => boolean = (
          varbinds: Array<snmp.Varbind>,
        ): boolean => {
          if (Date.now() > deadlineAt) {
            failure = new Error(
              "SNMP endpoint walk exceeded its time budget before the table was read",
            );
            return true;
          }

          for (const varbind of varbinds) {
            if (snmp.isVarbindError(varbind)) {
              failure = new Error(snmp.varbindError(varbind));
              return true;
            }

            /*
             * Residue of "<rowOid><column>.<rowIndex>" is
             * "<column>.<rowIndex>"; the row index may itself be composite.
             */
            const residue: string = varbind.oid.replace(rowOid, "");
            if (!residue || residue === varbind.oid) {
              continue;
            }

            const match: RegExpMatchArray | null =
              residue.match(/^(\d+)\.(.+)$/);
            if (!match || !match[1] || !match[2]) {
              continue;
            }

            const columnKey: string = match[1];
            const rowKey: string = match[2];
            if (parseInt(columnKey, 10) <= 0) {
              continue;
            }

            if (!table[rowKey]) {
              table[rowKey] = {};
            }
            table[rowKey]![columnKey] = varbind.value;

            rowsForColumn++;
            if (rowsForColumn >= maxRows) {
              // Cap reached mid-walk: stop asking the device for more rows.
              return true;
            }
          }

          return false;
        };

        (session as any).subtree(
          `${rowOid}${column}`,
          SNMP_TABLE_MAX_REPETITIONS,
          feedCb,
          (error: Error | null) => {
            if (error) {
              reject(error);
              return;
            }
            if (failure) {
              reject(failure);
              return;
            }
            resolve();
          },
        );
      },
    );
  }

  /*
   * net-snmp returns Counter64 values as 8-byte big-endian Buffers (there is
   * no native 64-bit varbind decoding); smaller integer types come through
   * as plain numbers.
   */
  private static toMetricNumber(value: unknown): number | undefined {
    if (typeof value === "number" && isFinite(value)) {
      return value;
    }

    if (typeof value === "bigint") {
      return Number(value);
    }

    if (Buffer.isBuffer(value)) {
      if (value.length === 0) {
        return undefined;
      }

      // Native fast paths.
      if (value.length <= 6) {
        return value.readUIntBE(0, value.length);
      }
      if (value.length === 8) {
        return Number(value.readBigUInt64BE());
      }

      /*
       * net-snmp hands Counter64 varbinds over as minimal-length big-endian
       * buffers, so 7-byte (2^48..2^56-1) and 9-byte (a leading 0x00 pad on
       * values >= 2^63) encodings both occur. Accumulate as BigInt over all
       * bytes so those aren't dropped; >8 significant bytes can't fit a
       * Counter64, so bail rather than return a wrong number.
       */
      let accumulator: bigint = BigInt(0);
      const eight: bigint = BigInt(8);
      for (const byte of value) {
        accumulator = (accumulator << eight) | BigInt(byte);
      }
      // Max Counter64 is 2^64 - 1; anything larger can't be a valid counter.
      if (accumulator > BigInt("18446744073709551615")) {
        return undefined;
      }
      return Number(accumulator);
    }

    return undefined;
  }

  private static toDisplayString(value: unknown): string | undefined {
    if (Buffer.isBuffer(value)) {
      /*
       * Binary OctetStrings (LLDP/CDP chassis and port IDs are usually raw
       * MAC addresses) decode to NUL bytes and mojibake as UTF-8. Postgres
       * cannot store a NUL inside a jsonb column, so the neighbor snapshot
       * write fails with "unsupported Unicode escape sequence" and takes
       * the whole NetworkDevice inventory update down with it - leaving the
       * device stuck without sysName/lastSeenAt and with no interface rows.
       * Render them as colon-separated hex, the same as parseVarbindValue.
       */
      if (!SnmpMonitor.isPrintableBuffer(value)) {
        return SnmpMonitor.toMacAddress(value);
      }

      return value.toString("utf8").trim() || undefined;
    }

    if (typeof value === "string") {
      return value.trim() || undefined;
    }

    return undefined;
  }

  /*
   * ifPhysAddress arrives as a raw octet buffer. Loopbacks/tunnels report an
   * empty or all-zero address — treat those as "no MAC". Shared with the
   * endpoint-table parsers so ARP/FDB MACs format identically and join
   * cleanly server-side.
   */
  private static toMacAddress(value: unknown): string | undefined {
    return toMacAddressString(value);
  }

  private static isPrintableBuffer(value: Buffer): boolean {
    return value.every((byte: number) => {
      return (
        (byte >= 0x20 && byte <= 0x7e) ||
        byte === 0x09 ||
        byte === 0x0a ||
        byte === 0x0d
      );
    });
  }

  /*
   * How many OIDs go into one SNMP GET.
   *
   * Every configured OID used to go into a SINGLE get, i.e. a single UDP
   * datagram. At ~40 bytes per varbind a hundred OIDs is ~4 KB, past a
   * 1500-byte MTU and past most agents' maximum message size, so the agent
   * answers tooBig (or nothing at all), the whole GET is rejected, the outer
   * retry loop burns three attempts, and the device is reported OFFLINE.
   * Configuring more health OIDs did not collect more data - it took the
   * router down. That is the defect behind issue #3507, where the reporter
   * was asked to add "100+ items" per device.
   *
   * Twenty varbinds is ~800 bytes plus header, comfortably inside an Ethernet
   * MTU and inside what every agent in practice accepts. It is deliberately
   * NOT sized to the 484-byte minimum an SNMPv1 agent is only required to
   * accept - meeting that would mean chunks of about ten and twice the
   * round-trips for every long list, to serve agents that would also have
   * failed on the unbounded GET this replaces. PROBE_SNMP_GET_CHUNK_SIZE
   * lowers it for one that genuinely needs it.
   *
   * A device with a short list still gets exactly one GET, so nothing changes
   * for anyone who is not affected.
   */
  private static readonly snmpGetChunkSize: number =
    NumberUtil.parseNumberWithDefault({
      value: process.env["PROBE_SNMP_GET_CHUNK_SIZE"],
      defaultValue: 20,
      min: 1,
    });

  /*
   * One SNMP GET for one slice of the configured OIDs.
   *
   * `offset` is the slice's start in `config.oids`, and it is load-bearing:
   * net-snmp answers positionally, so the varbind at index i in this response
   * describes `config.oids[offset + i]`. Pairing against `config.oids[i]`
   * instead would attach the wrong name to every OID past the first chunk -
   * and it would fail silently, as correct-looking metrics under wrong
   * labels.
   */
  private static getOidChunk(data: {
    session: snmp.Session;
    config: MonitorStepSnmpMonitor;
    offset: number;
    oids: Array<string>;
  }): Promise<Array<SnmpOidResponse>> {
    return new Promise(
      (
        resolve: (value: Array<SnmpOidResponse>) => void,
        reject: (reason?: Error) => void,
      ) => {
        try {
          data.session.get(
            data.oids,
            (
              error: Error | null,
              varbinds: Array<snmp.Varbind> | undefined,
            ) => {
              /*
               * This callback runs outside the caller's try block, so it owns
               * its own failure handling: an unhandled throw here would leave
               * the outer promise pending forever and hang the whole walk.
               */
              try {
                if (error || !varbinds) {
                  reject(error || new Error("No varbinds returned"));
                  return;
                }

                const chunkResponses: Array<SnmpOidResponse> = [];

                for (let i: number = 0; i < varbinds.length; i++) {
                  const varbind: snmp.Varbind = varbinds[i]!;
                  const configOid: SnmpOid | undefined =
                    data.config.oids[data.offset + i];

                  if (snmp.isVarbindError(varbind)) {
                    chunkResponses.push({
                      oid: varbind.oid,
                      name: configOid?.name,
                      value: null,
                      type: SnmpMonitor.mapSnmpErrorType(varbind.type),
                    });
                  } else {
                    chunkResponses.push({
                      oid: varbind.oid,
                      name: configOid?.name,
                      value: SnmpMonitor.parseVarbindValue(varbind),
                      type: SnmpMonitor.mapSnmpDataType(varbind.type),
                    });
                  }
                }

                resolve(chunkResponses);
              } catch (callbackError) {
                reject(callbackError as Error);
              }
            },
          );
        } catch (dispatchError) {
          // A synchronous throw from session.get on a broken session.
          reject(dispatchError as Error);
        }
      },
    );
  }

  private static async executeSnmpQuery(
    config: MonitorStepSnmpMonitor,
    options: SnmpQueryOptions,
  ): Promise<Array<SnmpOidResponse>> {
    if (config.oids.length === 0) {
      throw new Error("No OIDs configured for SNMP monitor");
    }

    let session: snmp.Session | undefined;

    try {
      session = SnmpMonitor.createSnmpSession(config, options);

      const oidResponses: Array<SnmpOidResponse> = [];

      /*
       * Whether this query is split at all decides whether the in-place retry
       * below applies - see the comment there.
       */
      const isSplitAcrossChunks: boolean =
        config.oids.length > SnmpMonitor.snmpGetChunkSize;

      for (
        let offset: number = 0;
        offset < config.oids.length;
        offset += SnmpMonitor.snmpGetChunkSize
      ) {
        const chunkOids: Array<string> = config.oids
          .slice(offset, offset + SnmpMonitor.snmpGetChunkSize)
          .map((oid: SnmpOid) => {
            return oid.oid;
          });

        /*
         * Retry the failing CHUNK once, but ONLY when the query is actually
         * split.
         *
         * The session is created with retries: 0 because retries live at the
         * whole-query level, which was right when a query was one datagram.
         * Splitting a long list into ten sequential GETs multiplies the
         * per-attempt exposure to a single dropped UDP packet by ten, and the
         * outer retry re-issues every chunk from scratch, so one in-place
         * retry puts that back roughly where it was.
         *
         * None of that reasoning applies to a single-chunk query: there is no
         * multiplication to compensate for, the outer loop already retries it,
         * and retrying here would simply DOUBLE the time an unreachable device
         * takes to be reported down - for every SNMP device in the product,
         * including every one this feature never touches.
         */
        try {
          oidResponses.push(
            ...(await SnmpMonitor.getOidChunk({
              session: session,
              config: config,
              offset: offset,
              oids: chunkOids,
            })),
          );
        } catch (chunkError) {
          if (!isSplitAcrossChunks) {
            throw chunkError as Error;
          }

          logger.debug(
            `SNMP GET chunk at offset ${offset} failed for ${config.hostname}, retrying once: ${chunkError}`,
          );

          /*
           * A persistent chunk error still rejects the whole query, which
           * keeps today's isOnline contract exactly: a device whose health
           * OIDs cannot be read is reported down, as it always was. Note it
           * rejects on the FIRST failing chunk rather than working through the
           * rest, so a down device costs at most two round-trips here, not one
           * per chunk.
           */
          oidResponses.push(
            ...(await SnmpMonitor.getOidChunk({
              session: session,
              config: config,
              offset: offset,
              oids: chunkOids,
            })),
          );
        }
      }

      session.close();
      return oidResponses;
    } catch (err) {
      /*
       * Close the session if it was created before the throw so we don't leak
       * the socket - including when a chunk failed halfway through a list.
       */
      try {
        session?.close();
      } catch {
        // ignore close errors on an already-broken session
      }
      throw err as Error;
    }
  }

  /*
   * The SNMPv3 context to poll in: the device's, trimmed, or empty for the
   * agent's default context. SNMPv1 and v2c have no context.
   */
  public static getV3ContextName(config: MonitorStepSnmpMonitor): string {
    if (config.snmpVersion !== SnmpVersion.V3) {
      return "";
    }

    const contextName: unknown = config.snmpV3Auth?.contextName;

    return typeof contextName === "string" ? contextName.trim() : "";
  }

  private static buildV3User(config: MonitorStepSnmpMonitor): snmp.User {
    const v3Auth: SnmpV3Auth = config.snmpV3Auth!;

    /*
     * Resolved once and reused: the level decides which credentials go on the
     * wire, so the branches below and the level handed to net-snmp must agree.
     * Comparing the raw stored string against the enum here would let a
     * differently-spelled "AuthPriv" take the noAuthNoPriv branch and strip
     * the device's credentials.
     */
    const securityLevel: SnmpSecurityLevel = SnmpMonitor.resolveSecurityLevel(
      v3Auth.securityLevel,
      config.hostname,
    );

    const user: snmp.User = {
      name: v3Auth.username,
      level: SnmpMonitor.mapSecurityLevel(securityLevel),
    };

    if (
      securityLevel === SnmpSecurityLevel.AuthNoPriv ||
      securityLevel === SnmpSecurityLevel.AuthPriv
    ) {
      user.authProtocol = SnmpMonitor.mapAuthProtocol(
        v3Auth.authProtocol,
        config.hostname,
      );
      user.authKey = v3Auth.authKey || "";
    }

    if (securityLevel === SnmpSecurityLevel.AuthPriv) {
      user.privProtocol = SnmpMonitor.mapPrivProtocol(
        v3Auth.privProtocol,
        config.hostname,
      );
      user.privKey = v3Auth.privKey || "";
    }

    return user;
  }

  /*
   * The three resolvers below share one rule, and the distinction they draw is
   * the point of them.
   *
   * An UNSET protocol keeps the historical default — plenty of devices were
   * configured before these columns were mandatory, and silently breaking them
   * would be a worse bug than the one being fixed.
   *
   * A protocol that is SET but matches nothing is refused. There is no safe
   * guess available: the stored value says the operator intended *something*,
   * and quietly substituting the weakest algorithm is how a device meant for
   * AES ends up encrypted with DES, or an authPriv device ends up polled with
   * no credentials at all. Throwing here is caught by SnmpMonitor.query and
   * surfaces as the monitor's failure cause, so the operator sees the bad
   * value instead of an unexplained timeout — the same treatment the missing
   * v3 username already gets.
   */
  private static resolveSecurityLevel(
    level: SnmpSecurityLevel | undefined,
    hostname: string,
  ): SnmpSecurityLevel {
    if (SnmpSecurityLevelUtil.isUnrecognized(level)) {
      throw new Error(
        `SNMP v3 security level "${level}" configured for ${hostname} is not a recognized value. Expected one of: ${Object.values(
          SnmpSecurityLevel,
        ).join(", ")}.`,
      );
    }

    return SnmpSecurityLevelUtil.parse(level) || SnmpSecurityLevel.NoAuthNoPriv;
  }

  private static mapSecurityLevel(
    level: SnmpSecurityLevel,
  ): snmp.SecurityLevel {
    switch (level) {
      case SnmpSecurityLevel.NoAuthNoPriv:
        return snmp.SecurityLevel.noAuthNoPriv;
      case SnmpSecurityLevel.AuthNoPriv:
        return snmp.SecurityLevel.authNoPriv;
      case SnmpSecurityLevel.AuthPriv:
        return snmp.SecurityLevel.authPriv;
      default:
        return snmp.SecurityLevel.noAuthNoPriv;
    }
  }

  private static mapAuthProtocol(
    protocol: SnmpAuthProtocol | undefined,
    hostname: string,
  ): snmp.AuthProtocols {
    if (SnmpAuthProtocolUtil.isUnrecognized(protocol)) {
      throw new Error(
        `SNMP v3 authentication protocol "${protocol}" configured for ${hostname} is not a recognized value. Expected one of: ${Object.values(
          SnmpAuthProtocol,
        ).join(", ")}.`,
      );
    }

    switch (SnmpAuthProtocolUtil.parse(protocol)) {
      case SnmpAuthProtocol.MD5:
        return snmp.AuthProtocols.md5;
      case SnmpAuthProtocol.SHA:
        return snmp.AuthProtocols.sha;
      case SnmpAuthProtocol.SHA256:
        return snmp.AuthProtocols.sha256;
      case SnmpAuthProtocol.SHA512:
        return snmp.AuthProtocols.sha512;
      default:
        // Unset only — anything unrecognized threw above.
        return snmp.AuthProtocols.md5;
    }
  }

  private static mapPrivProtocol(
    protocol: SnmpPrivProtocol | undefined,
    hostname: string,
  ): snmp.PrivProtocols {
    if (SnmpPrivProtocolUtil.isUnrecognized(protocol)) {
      throw new Error(
        `SNMP v3 privacy protocol "${protocol}" configured for ${hostname} is not a recognized value. Expected one of: ${Object.values(
          SnmpPrivProtocol,
        ).join(", ")}.`,
      );
    }

    switch (SnmpPrivProtocolUtil.parse(protocol)) {
      case SnmpPrivProtocol.DES:
        return snmp.PrivProtocols.des;
      case SnmpPrivProtocol.AES:
        return snmp.PrivProtocols.aes;
      case SnmpPrivProtocol.AES256:
        return snmp.PrivProtocols.aes256b;
      default:
        // Unset only — anything unrecognized threw above.
        return snmp.PrivProtocols.des;
    }
  }

  private static parseVarbindValue(varbind: snmp.Varbind): string | number {
    if (varbind.value === null || varbind.value === undefined) {
      return "";
    }

    if (Buffer.isBuffer(varbind.value)) {
      /*
       * net-snmp hands Counter64 values over as raw 8-byte buffers — decode
       * them numerically so user-configured HC-counter OIDs (ifHCInOctets
       * and friends) produce values criteria can compare, not mojibake.
       */
      if (varbind.type === snmp.ObjectType.Counter64) {
        return SnmpMonitor.toMetricNumber(varbind.value) ?? "";
      }

      /*
       * Binary OctetStrings (MAC addresses, vendor blobs) are unreadable as
       * UTF-8 — render them as colon-separated hex instead.
       */
      if (!SnmpMonitor.isPrintableBuffer(varbind.value)) {
        return SnmpMonitor.toMacAddress(varbind.value) || "";
      }

      return varbind.value.toString();
    }

    // Handle numeric values
    if (
      typeof varbind.value === "number" ||
      typeof varbind.value === "bigint"
    ) {
      return Number(varbind.value);
    }

    // Default to string conversion
    return String(varbind.value);
  }

  private static mapSnmpDataType(
    type: snmp.ObjectType | undefined,
  ): SnmpDataType {
    switch (type) {
      case snmp.ObjectType.Integer:
        return SnmpDataType.Integer;
      case snmp.ObjectType.OctetString:
        return SnmpDataType.OctetString;
      case snmp.ObjectType.OID:
        return SnmpDataType.ObjectIdentifier;
      case snmp.ObjectType.IpAddress:
        return SnmpDataType.IpAddress;
      case snmp.ObjectType.Counter:
        return SnmpDataType.Counter;
      case snmp.ObjectType.Counter32:
        return SnmpDataType.Counter32;
      case snmp.ObjectType.Gauge:
        return SnmpDataType.Gauge;
      case snmp.ObjectType.Gauge32:
        return SnmpDataType.Gauge32;
      case snmp.ObjectType.TimeTicks:
        return SnmpDataType.TimeTicks;
      case snmp.ObjectType.Opaque:
        return SnmpDataType.Opaque;
      case snmp.ObjectType.Counter64:
        return SnmpDataType.Counter64;
      case snmp.ObjectType.Null:
        return SnmpDataType.Null;
      case snmp.ObjectType.Boolean:
        return SnmpDataType.Boolean;
      default:
        return SnmpDataType.Unknown;
    }
  }

  private static mapSnmpErrorType(
    type: snmp.ObjectType | undefined,
  ): SnmpDataType {
    switch (type) {
      case snmp.ObjectType.NoSuchObject:
        return SnmpDataType.NoSuchObject;
      case snmp.ObjectType.NoSuchInstance:
        return SnmpDataType.NoSuchInstance;
      case snmp.ObjectType.EndOfMibView:
        return SnmpDataType.EndOfMibView;
      default:
        return SnmpDataType.Unknown;
    }
  }
}
