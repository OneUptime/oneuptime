import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceService, {
  NetworkDeviceInterfaceCounts,
  NetworkDevicePollDetails,
  hasPollDetails,
} from "../../Services/NetworkDeviceService";
import NetworkEndpointService from "../../Services/NetworkEndpointService";
import NetworkDeviceMacLearningUtil from "./NetworkDeviceMacLearningUtil";
import NetworkInterfaceService, {
  InterfaceWalkUpsertResult,
} from "../../Services/NetworkInterfaceService";
import SnmpInterface from "../../../Types/Monitor/SnmpMonitor/SnmpInterface";
import SnmpMonitorResponse from "../../../Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import { SnmpTableSnapshot } from "../../../Types/Monitor/SnmpMonitor/SnmpTable";
import { NetworkDeviceTransceiver } from "../../../Types/Monitor/SnmpMonitor/SnmpTransceiver";
import LldpNeighbor from "../../../Types/Monitor/SnmpMonitor/LldpNeighbor";
import CdpNeighbor from "../../../Types/Monitor/SnmpMonitor/CdpNeighbor";
import ArpEntry from "../../../Types/Monitor/SnmpMonitor/ArpEntry";
import FdbEntry from "../../../Types/Monitor/SnmpMonitor/FdbEntry";
import EndpointAttachmentUtil, {
  EndpointAttachmentResult,
} from "../../../Utils/Monitor/EndpointAttachmentUtil";
import SnmpSystemInfo from "../../../Types/Monitor/SnmpMonitor/SnmpSystemInfo";
import SnmpTrapReceiverUtil from "../../../Types/Probe/SnmpTrapReceiver";
import SnmpEntityInfo from "../../../Types/Monitor/SnmpMonitor/SnmpEntityInfo";
import SnmpVendorTemplateUtil, {
  SnmpVendorTemplate,
} from "../../../Types/Monitor/SnmpMonitor/SnmpVendorTemplate";
import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import { NetworkDeviceMonitoringMethodUtil } from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import {
  NetworkDeviceDiscoveredField,
  NetworkDeviceDiscoveredValue,
  NetworkDeviceDiscoveryReaderType,
  buildDiscoveredValue,
  getDiscoveredTime,
  normalizeDiscoveredValue,
  readNetworkDeviceDiscoveredDetails,
} from "../../../Types/NetworkDevice/NetworkDeviceDiscoveredDetails";
import Probe from "../../../Models/DatabaseModels/Probe";
import ProbeService from "../../Services/ProbeService";
import IP from "../../../Types/IP/IP";
import { pickDeviceOwnMac } from "../../../Utils/NetworkDevice/DeviceOwnMacUtil";
import { isFirstPollSinceRefresh } from "../../../Utils/NetworkDevice/NetworkDeviceRefresh";
import {
  isNetworkDeviceManufacturerChangedByWalk,
  isNetworkDeviceManufacturerInputWrite,
} from "../../../Utils/NetworkDevice/NetworkDeviceStoredManufacturer";
import { NetworkDevicePollMode } from "./NetworkDeviceHydrationUtil";
import { mirrorInventoryRow } from "../Telemetry/InventoryEntityRegistry";
import { isPostgresLockContentionError } from "../Database/PostgresLockContention";
import stableStringify from "../../../Utils/StableStringify";
import logger from "../Logger";

/*
 * How often an unchanged resolution of a device's DNS name is recorded again
 * (issue #5185). The probe resolves the name on every poll; recording the
 * same answer once an hour keeps "read 20 minutes ago" true to the hour, at
 * one small write per device per hour rather than one per poll.
 */
export const RESOLVED_ADDRESS_REFRESH_INTERVAL_IN_MS: number = 60 * 60 * 1000;

/*
 * The columns of a walk's device enrichment that are compared with what the
 * device already holds before they are written
 * (NetworkInventoryUtil.withoutUnchangedInventory): its system group, its
 * last reboot, vendor, model, serial number, firmware and software, and its
 * LLDP and CDP neighbours - what stays the same from one poll to the next.
 * The vendor template's OIDs and tables are only ever written into an empty
 * list. The SNMP table and transceiver snapshots carry readings that change
 * on every poll, so they are not in the hooked write at all: they ride in
 * the poll's verdict statement (NetworkDeviceService.writePollVerdict).
 */
export const INVENTORY_COMPARED_COLUMNS: Array<keyof NetworkDevice> = [
  "sysDescr",
  "sysName",
  "sysObjectId",
  "sysLocation",
  "sysContact",
  "snmpEngineId",
  "lastRebootedAt",
  "vendor",
  "deviceModel",
  "serialNumber",
  "firmwareVersion",
  "softwareVersion",
  "lldpNeighbors",
  "cdpNeighbors",
];

const INVENTORY_COMPARED_SELECT: Record<string, true> = Object.fromEntries(
  INVENTORY_COMPARED_COLUMNS.map((column: keyof NetworkDevice) => {
    return [column, true];
  }),
);

/*
 * How far a newly read last reboot may sit from the stored one and still be
 * the same reboot. It is counted back from when the poll was received by the
 * device's uptime, which was read during the walk, so it moves by however
 * long each walk took - seconds, or a minute for a long one. A real reboot
 * moves it by the whole time the device had been up.
 */
export const LAST_REBOOT_TOLERANCE_IN_MS: number = 5 * 60 * 1000;

/*
 * What the device's probe resolved the DNS name it polls the device at to,
 * as its ping reported it: the name, and the address.
 */
export interface NetworkDeviceDnsResolution {
  hostname?: string | undefined;
  address?: string | undefined;
}

/*
 * Keeps the NetworkDevice / NetworkInterface inventory in sync with each
 * device poll, then prunes the in-flight response down to MONITORED
 * interfaces so criteria and metrics only consider ports the user cares
 * about. Inventory rows always reflect every walked interface; the
 * isMonitored flag is user-owned and never overwritten here.
 *
 * Called from the device polling pipeline (NetworkDeviceWalkUtil): the
 * device's assigned probe pings it on the device's own schedule - and walks
 * it over SNMP as well when it has credentials - so this runs for every
 * registered device, credentials or not, and no Monitor is required.
 */
export default class NetworkInventoryUtil {
  /*
   * The walk's device enrichment without what the device already holds:
   * each INVENTORY_COMPARED_COLUMNS value is dropped when it equals the
   * stored one - a list or an object by its content whatever order jsonb
   * keeps its keys in (stableStringify), the last reboot within
   * LAST_REBOOT_TOLERANCE_IN_MS. Every other column is kept as it is.
   */
  public static withoutUnchangedInventory(data: {
    update: Record<string, unknown>;
    stored: NetworkDevice;
  }): Record<string, unknown> {
    const changed: Record<string, unknown> = {};
    const stored: Record<string, unknown> = data.stored as unknown as Record<
      string,
      unknown
    >;

    for (const [column, value] of Object.entries(data.update)) {
      if (
        INVENTORY_COMPARED_COLUMNS.includes(column as keyof NetworkDevice) &&
        NetworkInventoryUtil.isSameInventoryValue({
          column: column,
          stored: stored[column],
          value: value,
        })
      ) {
        continue;
      }

      changed[column] = value;
    }

    return changed;
  }

  private static isSameInventoryValue(data: {
    column: string;
    stored: unknown;
    value: unknown;
  }): boolean {
    if (data.stored === undefined || data.stored === null) {
      return data.value === undefined || data.value === null;
    }

    if (data.column === "lastRebootedAt") {
      const storedAt: number = new Date(data.stored as Date | string).getTime();
      const newAt: number = new Date(data.value as Date | string).getTime();

      return (
        !isNaN(storedAt) &&
        !isNaN(newAt) &&
        Math.abs(storedAt - newAt) <= LAST_REBOOT_TOLERANCE_IN_MS
      );
    }

    return stableStringify(data.stored) === stableStringify(data.value);
  }

  /*
   * The LLDP or CDP neighbours a poll's forwarding table is read against
   * (EndpointAttachmentUtil.computeEndpointAttachments): a port a neighbour
   * sits on is an uplink, and a MAC learned on an uplink is passing through
   * the device, not plugged into it.
   *
   * The poll's own, when it read them. Each neighbour walk is best-effort,
   * and one that failed leaves the poll with none for its protocol while the
   * forwarding table still arrived. The device's stored snapshot stands in
   * then: such a poll leaves it as it was, so it holds what the last walk
   * that read the neighbours found (issue #12621). Taking none read as a
   * device with no uplinks, and attached every MAC learned on its uplink to
   * it. A table the poll read stands even when it is empty: that device has
   * no neighbour on that protocol.
   */
  public static neighborsForUplinks<T>(data: {
    polled: Array<T> | undefined;
    stored: Array<T> | null | undefined;
  }): Array<T> | undefined {
    if (data.polled !== undefined) {
      return data.polled;
    }

    return Array.isArray(data.stored) ? data.stored : undefined;
  }

  public static async updateFromWalk(data: {
    projectId: ObjectID;
    deviceId: ObjectID;
    /*
     * The SNMP walk, when one ran (success or failure). Undefined on a
     * ping-only poll - never a synthesized failure.
     */
    snmpResponse: SnmpMonitorResponse | undefined;
    // Device reachability: answered ping OR the walk succeeded.
    isOnline: boolean | undefined;
    /*
     * How the probe polled. Absent from callers that predate ping-first
     * polling (the ingest processor stamps "snmp" for an old probe's walk),
     * and read as "snmp" when absent.
     */
    pollMode?: NetworkDevicePollMode | undefined;
    /*
     * The SNMP table snapshot to store, already joined to its definitions
     * and merged with the previous one (NetworkDeviceWalkUtil). Undefined
     * leaves the stored snapshot alone; an empty array clears it.
     */
    snmpTableSnapshot?: Array<SnmpTableSnapshot> | undefined;
    /*
     * The transceiver snapshot to store, already merged with the previous
     * one (NetworkDeviceWalkUtil.applyTransceivers). Undefined leaves the
     * stored snapshot alone.
     */
    transceiverSnapshot?: Array<NetworkDeviceTransceiver> | undefined;
    /*
     * The rate baseline to keep for the next poll's interface and counter
     * rates, when this poll replaces it (NetworkDeviceWalkUtil). Undefined
     * leaves the stored one alone.
     */
    lastWalkLog?: JSONObject | undefined;
    /*
     * The probe that polled, and - for a device polled at a DNS name - the
     * address its ping resolved the name to (issue #5185). Undefined from a
     * probe that predates reporting it.
     */
    probeId?: ObjectID | undefined;
    dnsResolution?: NetworkDeviceDnsResolution | undefined;
    /*
     * When OneUptime's ingest API received the poll, before the queue it
     * waited in (NetworkDeviceWalkUtil passes the same receipt time its
     * rates use). Undefined, or not a time: the poll is timed when it is
     * processed, as a job queued before the stamp existed is.
     */
    receivedAt?: Date | undefined;
  }): Promise<void> {
    const deviceId: ObjectID = data.deviceId;

    /*
     * Confirm the device belongs to the given project before writing
     * anything with isRoot — the walk pipeline resolves projectId from the
     * device row itself, but keep the guard so no future caller can cross
     * project boundaries.
     */
    const ownedDevice: NetworkDevice | null =
      await NetworkDeviceService.findOneBy({
        query: {
          _id: deviceId,
          projectId: data.projectId,
        },
        select: {
          _id: true,
          siteId: true,
          // For the vendor-template auto-apply below.
          autoApplyVendorHealthTemplate: true,
          snmpOids: true,
          snmpTables: true,
          oidTemplateId: true,
          // For the monitor-backed guard on the poll columns below.
          monitoringMethod: true,
          /*
           * The ARP readings this device's table gives its neighbours are
           * credited to it by name, and the address its probe resolved is
           * recorded only for the name it is still polled at (issue #5185).
           * Its own MAC is recorded only when it changed (issue #5384).
           */
          name: true,
          hostname: true,
          discoveredDetails: true,
          /*
           * Whether this poll answers a Refresh: the first poll since one
           * was asked for copies the device's Inventory item at once.
           */
          refreshRequestedAt: true,
          lastPolledAt: true,
          /*
           * When the walk last succeeded: a walk after a discovery scan makes
           * the device's own SNMP identity the newer reading again, which
           * can change the maker it is listed under (issue #9363).
           */
          lastSnmpSeenAt: true,
          /*
           * What the walk's device enrichment below would write, so only
           * what changed is written (withoutUnchangedInventory). The stored
           * LLDP and CDP neighbours also say where the device's uplinks are
           * when this poll's neighbour walk failed (neighborsForUplinks).
           */
          ...INVENTORY_COMPARED_SELECT,
        },
        props: {
          isRoot: true,
        },
      });

    if (!ownedDevice) {
      return;
    }

    /*
     * A monitor-backed device (monitoringMethod "Monitor") is never meant to
     * be walked: nothing polls it and its bound Monitor's status owns
     * isReachable. But claimDevicesForPolling only excludes such rows at
     * CLAIM time, so a device claimed as SNMP and switched to Monitor before
     * its walk result arrived still lands here. Writing the poll verdict
     * then would overwrite the monitor's reachability with the last thing a
     * probe found before it stopped asking, and the two would fight on the
     * device list until the next status change. The poll and interface-count
     * columns are therefore withheld for such a row; everything else the
     * walk learned (system group, vendor, neighbors, interfaces, endpoints)
     * is still recorded, because it is inventory rather than health.
     */
    const isMonitorBacked: boolean =
      NetworkDeviceMonitoringMethodUtil.isMonitorBacked(
        ownedDevice.monitoringMethod,
      );

    if (isMonitorBacked) {
      logger.warn(
        `Network device ${deviceId.toString()} is monitor-backed (monitoringMethod "Monitor") but a poll result arrived for it - most likely it was switched off probe polling while a poll was in flight. Its bound monitor owns reachability, so lastPolledAt, isReachable, lastSeenAt, isSnmpReachable, lastSnmpSeenAt and the interface counts from this poll are not written.`,
      );
    }

    const pollMode: NetworkDevicePollMode = data.pollMode ?? "snmp";

    /*
     * Did a walk run, and did it succeed? Two separate questions, because a
     * ping-only poll runs no walk at all and must not read as a failed one:
     * the walk columns below go NULL for it, not false.
     *
     * A walk where the probe could not open the SNMP session reports
     * isOnline === false; treat anything else (success, or a walk that
     * reports no verdict at all) as succeeded - the same convention
     * isDeviceReachable uses further down.
     */
    const walkRan: boolean = data.snmpResponse !== undefined;
    const walkSucceeded: boolean =
      data.snmpResponse !== undefined && data.snmpResponse.isOnline !== false;

    /*
     * Inventory comes ONLY from a successful walk. A failed walk carries no
     * system group, no neighbours and no interfaces, and reading whatever a
     * malformed failure did carry would let it clear the LLDP snapshot or
     * rewrite sysName off a session that never really opened.
     */
    const walk: SnmpMonitorResponse | undefined = walkSucceeded
      ? data.snmpResponse
      : undefined;

    const walkedInterfaces: Array<SnmpInterface> = walk?.interfaces || [];
    const systemInfo: SnmpSystemInfo | undefined = walk?.systemInfo;
    const entityInfo: SnmpEntityInfo | undefined = walk?.entityInfo;
    const lldpNeighbors: Array<LldpNeighbor> | undefined = walk?.lldpNeighbors;
    const cdpNeighbors: Array<CdpNeighbor> | undefined = walk?.cdpNeighbors;
    const arpEntries: Array<ArpEntry> | undefined = walk?.arpEntries;
    const fdbEntries: Array<FdbEntry> | undefined = walk?.fdbEntries;

    /*
     * Two times, for two questions (OneUptime issue #7389).
     *
     * `receivedAt` is when OneUptime's ingest API received the poll, which
     * is when the device answered (or did not) to within the probe's own
     * round trip. Everything the poll SAW is stamped with it: when the
     * device and its interfaces and endpoints were last seen, the readAt of
     * its own MAC and of its resolved address, and its last reboot. During a
     * queue backlog a poll can wait many minutes for a worker. Stamped with
     * the time it was processed instead, a device that stopped answering
     * read as seen moments ago for as long as its older polls kept draining.
     *
     * `processedAt` is when this worker took the poll in. Only lastPolledAt
     * keeps it (see NetworkDeviceService.writePollVerdict for why).
     */
    const processedAt: Date = OneUptimeDate.getCurrentDate();
    const receivedAt: Date =
      data.receivedAt && !isNaN(data.receivedAt.getTime())
        ? data.receivedAt
        : processedAt;

    /*
     * A poll where the probe could not reach the device (no ping answer AND
     * no walk) reports isOnline === false; treat anything else (reachable,
     * or a poll that reports no reachability at all) as answered.
     */
    const isDeviceReachable: boolean = data.isOnline !== false;

    try {
      /*
       * --- The poll's verdict ---
       * Five columns, and the difference between them is the whole reason
       * a reachable device used to show as down:
       *
       *   lastPolledAt - when OneUptime last took in a poll of the device.
       *                  Always stamped, success or failure. Without it
       *                  there is no way to tell a device that did not
       *                  answer from one nothing got round to polling,
       *                  which is what made a fleet bigger than one probe's
       *                  claim rate read as a fleet-wide outage.
       *   isReachable  - what the answer WAS. This is what the device list,
       *                  the topology graph and the site rollup read.
       *   lastSeenAt   - when the device last ANSWERED. Only moves when it
       *                  answers, so it stays honest as "last contact" and
       *                  never paints a dead device green.
       *
       * Under ping-first polling the three answer for the DEVICE - "did it
       * answer ping or SNMP" - which is what the status pill shows. The
       * walk gets its own pair:
       *
       *   isSnmpReachable - the verdict of the last WALK: true/false when
       *                     one ran, NULL when none did (a ping-only poll)
       *                     or the device was never polled. NULL is the
       *                     whole point: a credential-less device is not
       *                     "SNMP down", it is "not walked".
       *   lastSnmpSeenAt  - when the walk last SUCCEEDED. Only moves on a
       *                     good walk, like lastSeenAt for the device.
       *
       * An old probe (no pollMode) only ever walked, and the processor
       * stamps its walk verdict as the device verdict, so both columns
       * carry the same value for it - never NULL for a credentialed device.
       *
       * The cached interface counts are health columns too (the device list
       * and the site overview read interfacesDown). On a ping-only poll they
       * go NULL rather than staying put: a device whose credentials were
       * removed would otherwise keep showing the interface counts of its
       * last walk indefinitely, and the list would read "3 interfaces down"
       * on a device nothing is walking any more.
       * A failed walk in snmp mode, by contrast, leaves them alone - the last
       * good counts are the best estimate until the next good walk, exactly
       * as the lastWalkLog baseline is kept across failed polls.
       *
       * Written first, on their own, by one statement that writes them only
       * when the device holds no verdict from a poll received after this one
       * (writePollVerdict). An older poll processed later - a retried job,
       * or one that waited longer in the queue than the poll after it - used
       * to put its answer back over the newer one's.
       *
       * The poll's details ride in the same statement (OneUptime issue
       * #7393): the rate baseline, and the SNMP table and transceiver
       * snapshots. Each was a write of the device row of its own - the
       * baseline on every walk, the snapshots through the hooked write on
       * every poll of a device with tables or optics - and now takes the
       * verdict's guard as well, so an older poll's never land over a newer
       * one's.
       *
       * None of the verdict is written for a monitor-backed device - see the
       * guard above the try. Its bound monitor owns its health. The poll's
       * details are inventory, so they are written for it all the same.
       */
      let isNewestPoll: boolean = true;

      const details: NetworkDevicePollDetails = {
        lastWalkLog: data.lastWalkLog,
        snmpTableSnapshot: data.snmpTableSnapshot,
        transceiverSnapshot: data.transceiverSnapshot,
      };

      if (!isMonitorBacked || hasPollDetails(details)) {
        let interfaceCounts: NetworkDeviceInterfaceCounts | null | undefined =
          undefined;

        if (pollMode === "ping") {
          interfaceCounts = null;
        } else if (walkedInterfaces.length > 0) {
          interfaceCounts = {
            total: walkedInterfaces.length,
            up: walkedInterfaces.filter((walked: SnmpInterface) => {
              return walked.isAdministrativelyUp && walked.isOperationallyUp;
            }).length,
            down: walkedInterfaces.filter((walked: SnmpInterface) => {
              return walked.isAdministrativelyUp && !walked.isOperationallyUp;
            }).length,
          };
        }

        try {
          isNewestPoll = await NetworkDeviceService.writePollVerdict({
            projectId: data.projectId,
            deviceId: deviceId,
            receivedAt: receivedAt,
            processedAt: processedAt,
            verdict: isMonitorBacked
              ? null
              : {
                  isReachable: isDeviceReachable,
                  isSnmpReachable: walkRan ? walkSucceeded : null,
                  interfaceCounts: interfaceCounts,
                },
            details: details,
          });
        } catch (err) {
          if (!isPostgresLockContentionError(err)) {
            throw err;
          }

          /*
           * Another writer held the device past lock_timeout, or a
           * deadlock. Whether this poll is the newest is then unknown, so
           * its device details - its baseline and snapshots, which were in
           * the statement, and its system group below - wait for the next
           * poll too: its rates are then worked out over the longer window.
           * Its interfaces and endpoints, below, are other tables, and are
           * written as usual.
           */
          logger.warn(
            `Network device ${deviceId.toString()}: the result of its poll received at ${OneUptimeDate.toString(receivedAt)} was left for its next poll, because another writer held the device past the lock timeout, or a deadlock (${
              err instanceof Error ? err.message : String(err)
            }).`,
          );
          isNewestPoll = false;
        }

        if (!isNewestPoll) {
          logger.debug(
            `Network device ${deviceId.toString()}: its poll received at ${OneUptimeDate.toString(receivedAt)} did not write the device's reachability or details. The device holds the result of a poll received later, was deleted meanwhile, or was held by another writer. Its interfaces and endpoints are still written where they are newer.`,
          );
        }
      }

      // --- Device enrichment ---
      const deviceUpdate: Record<string, unknown> = {};

      if (systemInfo?.sysDescr) {
        deviceUpdate["sysDescr"] = systemInfo.sysDescr.substring(0, 500);
      }
      if (systemInfo?.sysName) {
        deviceUpdate["sysName"] = systemInfo.sysName.substring(0, 100);
      }
      if (systemInfo?.sysObjectId) {
        deviceUpdate["sysObjectId"] = systemInfo.sysObjectId.substring(0, 100);
      }
      if (systemInfo?.sysLocation) {
        deviceUpdate["sysLocation"] = systemInfo.sysLocation.substring(0, 100);
      }
      if (systemInfo?.sysContact) {
        deviceUpdate["sysContact"] = systemInfo.sysContact.substring(0, 100);
      }

      /*
       * The agent's SNMPv3 engine ID: what the device's SNMPv3 traps are
       * sent as, which tells it apart from devices that send traps from the
       * same address (#11172). An SNMPv3 poll reads it from its own
       * discovery, a v1 or v2c poll from the device's own agent, over its
       * community or by SNMPv3 discovery at its polling address (#11405) -
       * only ever its own poll, never a trap. Taken at every poll that read
       * one, so a replaced device's new ID is taken at its next one; a poll
       * that read none leaves the last one as it was.
       */
      const snmpEngineId: string | null =
        SnmpTrapReceiverUtil.normalizeEngineId(systemInfo?.snmpEngineId);

      if (snmpEngineId) {
        deviceUpdate["snmpEngineId"] = snmpEngineId;
      }
      /*
       * The uptime was read when the poll was, so it is counted back from
       * the receipt time: timed from a late worker, every backlog moved the
       * last reboot forward by the time the poll waited.
       */
      if (systemInfo?.sysUpTimeSeconds !== undefined) {
        deviceUpdate["lastRebootedAt"] = new Date(
          receivedAt.getTime() - systemInfo.sysUpTimeSeconds * 1000,
        );
      }

      /*
       * Vendor: ENTITY-MIB manufacturer when the device implements it,
       * otherwise fingerprinted from the sysObjectID enterprise arc - and
       * the sysDescr, for devices that answer with someone else's arc (a
       * UniFi access point on older firmware reports Net-SNMP's).
       */
      const vendor: string | undefined =
        entityInfo?.manufacturer ||
        SnmpVendorTemplateUtil.getVendorName({
          sysObjectId: systemInfo?.sysObjectId,
          sysDescr: systemInfo?.sysDescr,
        });
      if (vendor) {
        deviceUpdate["vendor"] = vendor.substring(0, 100);
      }

      /*
       * Vendor health template auto-apply — the automatic counterpart of the
       * dashboard's vendor-template banner, for devices that opted in
       * (auto-imported devices do; hand-made ones keep the manual flow).
       *
       * Deliberately narrow: only when the device has NO health OIDs at all.
       * An existing list — template-seeded and pruned, or hand-built — is
       * the operator's, and a poll must never edit it. That also makes this
       * one-shot in practice: the first poll that fingerprints the vendor
       * seeds the list, and every later poll sees a non-empty list and
       * leaves it alone (including after the operator empties it on purpose
       * AND turns the toggle off; with the toggle still on, an emptied list
       * re-seeds next poll, which is what "auto-apply" says on the tin).
       *
       * A device linked to an OID Collection Template is exempt outright.
       * Its effective list already comes from the template, and its own
       * snmpOids column is by design the small set of device-specific
       * ADDITIONS — usually empty, which is exactly the condition below.
       * Without this guard the first poll would write a vendor copy on top
       * of the template and the device would silently collect the union of
       * two sources, only one of which the operator can see or edit.
       */
      if (
        ownedDevice.autoApplyVendorHealthTemplate &&
        !ownedDevice.oidTemplateId &&
        systemInfo?.sysObjectId
      ) {
        /*
         * sysDescr rides along because some platforms share an enterprise
         * arc: Fabric Engine reports Extreme's 1916 exactly as EXOS does.
         */
        const vendorTemplate: SnmpVendorTemplate | undefined =
          SnmpVendorTemplateUtil.matchDevice({
            sysObjectId: systemInfo.sysObjectId,
            sysDescr: systemInfo.sysDescr,
          });

        if (vendorTemplate && (ownedDevice.snmpOids || []).length === 0) {
          deviceUpdate["snmpOids"] = SnmpVendorTemplateUtil.mergeOids(
            [],
            vendorTemplate.id,
          );
          logger.debug(
            `Auto-applied the "${vendorTemplate.label}" vendor health template to network device ${deviceId.toString()} (sysObjectID ${systemInfo.sysObjectId}).`,
          );
        }

        /*
         * The template's SNMP tables seed the device's own tables under the
         * same rule as its OIDs - only while the device has none, so a
         * table list someone has edited is never touched by a poll.
         */
        if (
          vendorTemplate?.tables &&
          vendorTemplate.tables.length > 0 &&
          (ownedDevice.snmpTables || []).length === 0
        ) {
          deviceUpdate["snmpTables"] = SnmpVendorTemplateUtil.mergeTables(
            [],
            vendorTemplate.id,
          );
          logger.debug(
            `Auto-applied the "${vendorTemplate.label}" vendor SNMP tables to network device ${deviceId.toString()}.`,
          );
        }
      }
      if (entityInfo?.model) {
        deviceUpdate["deviceModel"] = entityInfo.model.substring(0, 100);
      }
      if (entityInfo?.serialNumber) {
        deviceUpdate["serialNumber"] = entityInfo.serialNumber.substring(
          0,
          100,
        );
      }
      if (entityInfo?.firmwareVersion) {
        deviceUpdate["firmwareVersion"] = entityInfo.firmwareVersion.substring(
          0,
          100,
        );
      }
      if (entityInfo?.softwareVersion) {
        deviceUpdate["softwareVersion"] = entityInfo.softwareVersion.substring(
          0,
          100,
        );
      }

      /*
       * Store the LLDP snapshot (capped) whenever the walk ran, even if it
       * found nothing — clearing stale neighbors is as important as adding
       * new ones for keeping the topology accurate. Same for CDP.
       */
      if (lldpNeighbors !== undefined) {
        deviceUpdate["lldpNeighbors"] = lldpNeighbors.slice(0, 256);
      }
      if (cdpNeighbors !== undefined) {
        deviceUpdate["cdpNeighbors"] = cdpNeighbors.slice(0, 256);
      }

      /*
       * What the walk read about the device, through the hooked write: its
       * hooks re-run the site-assignment rules on sysName and seed the
       * vendor template's OIDs and tables. Empty on a ping-only poll and on
       * a failed walk, which then cost no write at all.
       *
       * Only what changed. A device's system group, model, serial,
       * firmware and neighbours are the same poll after poll, and this
       * wrote all of them back on every one - a full hooked update of the
       * product's most-written table (a read, the UPDATE, the hooks, a new
       * row version and the neighbour lists rewritten out of line), one
       * more writer queueing for the device's row lock beside the claim
       * and the poll verdict. A walk that read nothing new now writes
       * nothing here.
       *
       * Only from the newest poll. An older one - see isNewestPoll above -
       * read the device before the poll whose result it already holds, so
       * its system group and neighbours are older than what is stored, and
       * would put the topology back to what it was.
       *
       * The SNMP table and transceiver snapshots are not here: they change
       * on every poll, so they made this hooked write - a read of the row,
       * the UPDATE and the hooks - one of every poll of a device with tables
       * or optics. They ride in the verdict's statement instead (OneUptime
       * issue #7393), and what is left here changes when the device does.
       */
      const changedInventory: Record<string, unknown> =
        NetworkInventoryUtil.withoutUnchangedInventory({
          update: deviceUpdate,
          stored: ownedDevice,
        });

      if (isNewestPoll && Object.keys(changedInventory).length > 0) {
        await NetworkDeviceService.updateOneById({
          id: deviceId,
          data: changedInventory as any,
          props: {
            isRoot: true,
          },
        });
      }

      /*
       * The maker the lists file the device under (issue #9363). A walk
       * that read a different SNMP identity was written just above, and
       * that write works the maker out again by itself. One that read the
       * same can still change it: its verdict moved lastSnmpSeenAt on, and
       * after a discovery scan read the device, of the two readings the
       * newer - now the walk's - is the one the maker is read off. Worked
       * out here from what this poll read the device with, so only such a
       * walk costs a read; never fatal.
       */
      if (
        isNewestPoll &&
        !isMonitorBacked &&
        walkSucceeded &&
        !isNetworkDeviceManufacturerInputWrite(Object.keys(changedInventory)) &&
        isNetworkDeviceManufacturerChangedByWalk(ownedDevice, receivedAt)
      ) {
        try {
          await NetworkDeviceService.refreshManufacturer({
            deviceIds: [deviceId],
          });
        } catch (error) {
          logger.error(
            `Network device ${deviceId.toString()}: its maker was not worked out again after its walk: ${
              error instanceof Error ? error.message : String(error)
            }`,
          );
        }
      }

      /*
       * The first poll since someone asked to read the device again
       * (Refresh): its Inventory item is copied now rather than at the
       * mirror's next pass, so the item says what this poll read. Never
       * fatal: the pass copies it within fifteen minutes regardless. Not
       * an older poll: the newer one has answered the refresh already.
       */
      if (
        !isMonitorBacked &&
        isNewestPoll &&
        isFirstPollSinceRefresh({
          refreshRequestedAt: ownedDevice.refreshRequestedAt,
          previousLastPolledAt: ownedDevice.lastPolledAt,
        })
      ) {
        try {
          await mirrorInventoryRow({
            resourceType: "NetworkDevice",
            resourceId: deviceId,
          });
        } catch (error) {
          logger.error(
            `Network device ${deviceId.toString()}: its Inventory item could not be copied after a refresh: ${
              error instanceof Error ? error.message : String(error)
            }`,
          );
        }
      }

      if (walkedInterfaces.length > 0) {
        /*
         * --- Interface upsert ---
         * One SELECT plus one batched INSERT/UPDATE per 500 rows, inside the
         * service. This was a per-interface create()/updateOneById() loop —
         * 101 statements for a 50-port switch, because _updateBy SELECTs
         * before every UPDATE — which is a hard wall once an operator raises
         * DEVICE_POLL_FETCH_LIMIT and the fleet actually polls on its
         * configured interval. A known interface is written only when it
         * changed, a reading moved noticeably, or its fifteen-minute refresh
         * came due (InterfaceInventoryUtil.needsWrite). Interfaces that
         * exist in inventory but were NOT in this walk are still left
         * exactly as they were: nothing here deletes or ages them out.
         *
         * Written after the poll's verdict on purpose: the verdict moves the
         * device's lastSnmpSeenAt, which is how a walk processed later but
         * received earlier knows to leave the rows this one confirmed.
         */
        const upsertResult: InterfaceWalkUpsertResult =
          await NetworkInterfaceService.upsertWalkedInterfaces({
            projectId: data.projectId,
            deviceId: deviceId,
            walkedInterfaces: walkedInterfaces,
            now: receivedAt,
          });

        const unmonitoredIndexes: Set<number> = new Set(
          upsertResult.unmonitoredInterfaceIndexes,
        );

        /*
         * Prune the in-flight response to monitored interfaces only, so
         * criteria (interface down / utilization / errors) and per-interface
         * metrics ignore ports the user muted. The inventory above keeps the
         * full picture.
         */
        if (unmonitoredIndexes.size > 0 && data.snmpResponse) {
          data.snmpResponse.interfaces = walkedInterfaces.filter(
            (walked: SnmpInterface) => {
              return !unmonitoredIndexes.has(walked.interfaceIndex);
            },
          );

          // A muted port's optic is still stored, just never alerted on.
          if (data.snmpResponse.transceivers) {
            data.snmpResponse.transceivers =
              data.snmpResponse.transceivers.filter(
                (transceiver: NetworkDeviceTransceiver) => {
                  return !unmonitoredIndexes.has(transceiver.interfaceIndex);
                },
              );
          }
        }
      }

      /*
       * --- Endpoint discovery (ARP/FDB) ---
       * Only when the walk carries the endpoint arrays — walks with endpoint
       * collection off omit them and must flow through this function exactly
       * as before. The pure attachment logic strips uplink/self/transit
       * MACs; the service applies the FDB-over-ARP precedence rules per
       * (project, MAC). The uplinks are where this poll's neighbours sit, or
       * the stored ones for a protocol whose walk failed this poll
       * (neighborsForUplinks).
       */
      if (fdbEntries !== undefined || arpEntries !== undefined) {
        const endpointResult: EndpointAttachmentResult =
          EndpointAttachmentUtil.computeEndpointAttachments({
            deviceId: deviceId.toString(),
            fdbEntries: fdbEntries,
            arpEntries: arpEntries,
            lldpNeighbors: NetworkInventoryUtil.neighborsForUplinks({
              polled: lldpNeighbors,
              stored: ownedDevice.lldpNeighbors,
            }),
            cdpNeighbors: NetworkInventoryUtil.neighborsForUplinks({
              polled: cdpNeighbors,
              stored: ownedDevice.cdpNeighbors,
            }),
            interfaces: walkedInterfaces.map((walked: SnmpInterface) => {
              return {
                interfaceIndex: walked.interfaceIndex,
                name: walked.name,
                macAddress: walked.macAddress,
              };
            }),
          });

        /*
         * Its own try/catch, so that a failure here does not also stop the
         * ARP table's MAC learning below (OneUptime issue #7388). Another
         * writer's row lock is no failure: the service leaves those rows
         * for the next walk and writes the rest.
         */
        if (
          endpointResult.attachments.length > 0 ||
          endpointResult.ipBindings.length > 0
        ) {
          try {
            await NetworkEndpointService.upsertDiscoveredEndpoints({
              projectId: data.projectId,
              deviceId: deviceId,
              deviceSiteId: ownedDevice.siteId,
              attachments: endpointResult.attachments,
              ipBindings: endpointResult.ipBindings,
              now: receivedAt,
            });
          } catch (err) {
            logger.error(
              `Failed to update the endpoint inventory from the walk of network device ${deviceId.toString()}:`,
            );
            logger.error(err);
          }
        }

        /*
         * --- Device MAC learning (ARP) ---
         * The ARP table also names the MACs of managed devices registered
         * at the addresses it binds - the ping-only registers and handsets
         * that the switches' forwarding tables can put on a port, but only
         * once something has said which MAC is theirs. Stamped on the
         * device, once, while its MAC column is empty. Its own try/catch:
         * a failure here must not read as one of the endpoint inventory
         * above, which has its own.
         */
        if (endpointResult.ipBindings.length > 0) {
          try {
            await NetworkDeviceMacLearningUtil.learnFromArpBindings({
              projectId: data.projectId,
              observingDeviceId: deviceId,
              observingDeviceName: ownedDevice.name,
              observingSiteId: ownedDevice.siteId,
              ipBindings: endpointResult.ipBindings,
              // The table was read when the poll was received.
              now: receivedAt,
            });
          } catch (err) {
            logger.error(
              `Failed to learn device MAC addresses from the ARP table of network device ${deviceId.toString()}:`,
            );
            logger.error(err);
          }
        }
      }
    } catch (err) {
      // Inventory bookkeeping must never fail the walk pipeline.
      logger.error(
        `Failed to update network inventory for device ${deviceId.toString()}:`,
      );
      logger.error(err);
    }

    try {
      await NetworkInventoryUtil.recordResolvedAddress({
        projectId: data.projectId,
        device: ownedDevice,
        probeId: data.probeId,
        dnsResolution: data.dnsResolution,
        now: receivedAt,
      });
    } catch (err) {
      logger.error(
        `Failed to record the address network device ${deviceId.toString()} resolved to:`,
      );
      logger.error(err);
    }

    try {
      await NetworkInventoryUtil.recordOwnMacAddress({
        projectId: data.projectId,
        device: ownedDevice,
        probeId: data.probeId,
        interfaces: walkedInterfaces,
        now: receivedAt,
      });
    } catch (err) {
      logger.error(
        `Failed to record the MAC address of network device ${deviceId.toString()}:`,
      );
      logger.error(err);
    }
  }

  /*
   * The MAC of one of the device's own ports, out of the interface table its
   * walk read, recorded in its discovered details (OneUptime issue #5384).
   * The poll reads ifPhysAddress on every interface anyway; this is what a
   * router nothing walked sits in front of - a Meraki MX at a branch - has
   * for a MAC, and what ties it to its Meraki dashboard record.
   *
   * Never the device's MAC column: that one is typed, or an ARP table's, and
   * the topology map and the Meraki match read it as the MAC behind the
   * device's address.
   *
   * Written only when it changes, which on a stable fleet is never: unlike
   * the address above, nothing shows the time of this reading. The device's
   * facts say it was read by its poll, as of its last successful walk.
   *
   * Returns whether it wrote.
   */
  public static async recordOwnMacAddress(data: {
    projectId: ObjectID;
    device: NetworkDevice;
    probeId?: ObjectID | undefined;
    interfaces: Array<SnmpInterface>;
    now: Date;
  }): Promise<boolean> {
    const macAddress: string | undefined = pickDeviceOwnMac(data.interfaces);

    if (!data.device.id || !data.probeId || !macAddress) {
      return false;
    }

    const recorded: NetworkDeviceDiscoveredValue | undefined =
      readNetworkDeviceDiscoveredDetails(data.device.discoveredDetails).values[
        NetworkDeviceDiscoveredField.OwnMacAddress
      ];

    if (recorded?.value === macAddress) {
      return false;
    }

    /*
     * A reading taken after this poll's stands: an older poll processed
     * later (OneUptime issue #7389) does not put its MAC back over it.
     */
    const recordedAt: number | undefined = getDiscoveredTime(recorded);

    if (recordedAt !== undefined && recordedAt > data.now.getTime()) {
      return false;
    }

    const entry: NetworkDeviceDiscoveredValue | undefined =
      buildDiscoveredValue({
        field: NetworkDeviceDiscoveredField.OwnMacAddress,
        value: macAddress,
        readBy: {
          type: NetworkDeviceDiscoveryReaderType.Probe,
          id: data.probeId.toString(),
        },
        readAt: data.now,
      });

    if (!entry) {
      return false;
    }

    /*
     * Never waits for the device (skipLockedDevices): held by another
     * writer, it is left as it is, and the next poll - reading the same MAC
     * against the same old record - writes it then.
     */
    const written: number = await NetworkDeviceService.mergeDiscoveredDetails({
      projectId: data.projectId,
      patches: [
        {
          deviceId: data.device.id,
          set: { [NetworkDeviceDiscoveredField.OwnMacAddress]: entry },
        },
      ],
      skipLockedDevices: true,
    });

    return written > 0;
  }

  /*
   * The address a device polled at a DNS name resolved to, recorded as its
   * discovered IP address (OneUptime issue #5185). A device registered by its
   * name has no IP address of its own anywhere else, and its probe resolves
   * the name on every poll - the address it pings is as reliable an answer as
   * there is.
   *
   * Recorded only for the name the device is STILL polled at (a poll that was
   * in flight while someone changed the address answers for the old name),
   * only when it is an address, and only when it differs from what is
   * recorded or what is recorded is over RESOLVED_ADDRESS_REFRESH_INTERVAL_IN_MS
   * old - so the hottest write path in the product gains at most one small
   * write per DNS-named device per hour. A device polled at an address is
   * left alone: its address is its IP address already.
   *
   * Returns whether it wrote.
   */
  public static async recordResolvedAddress(data: {
    projectId: ObjectID;
    device: NetworkDevice;
    probeId?: ObjectID | undefined;
    dnsResolution?: NetworkDeviceDnsResolution | undefined;
    now: Date;
  }): Promise<boolean> {
    const polledAt: string = (data.device.hostname || "").trim();
    const resolvedHost: string = (data.dnsResolution?.hostname || "").trim();

    if (
      !data.device.id ||
      !data.probeId ||
      !polledAt ||
      IP.isIP(polledAt) ||
      resolvedHost.toLowerCase() !== polledAt.toLowerCase()
    ) {
      return false;
    }

    const address: string | undefined = normalizeDiscoveredValue(
      NetworkDeviceDiscoveredField.IpAddress,
      data.dnsResolution?.address,
    );

    if (!address) {
      return false;
    }

    const recorded: NetworkDeviceDiscoveredValue | undefined =
      readNetworkDeviceDiscoveredDetails(data.device.discoveredDetails).values[
        NetworkDeviceDiscoveredField.IpAddress
      ];
    const recordedAt: number | undefined = getDiscoveredTime(recorded);

    /*
     * A reading taken after this poll's stands: an older poll processed
     * later (OneUptime issue #7389) does not put its address back over it.
     */
    if (recordedAt !== undefined && recordedAt > data.now.getTime()) {
      return false;
    }

    if (
      recorded &&
      recorded.value === address &&
      recordedAt !== undefined &&
      data.now.getTime() - recordedAt < RESOLVED_ADDRESS_REFRESH_INTERVAL_IN_MS
    ) {
      return false;
    }

    /*
     * The probe's name, credited with the reading. Read only now, when there
     * is something to write - at most once an hour per device.
     */
    let probeName: string | undefined = undefined;

    try {
      const probe: Probe | null = await ProbeService.findOneById({
        id: data.probeId,
        select: { name: true },
        props: { isRoot: true },
      });

      probeName = probe?.name || undefined;
    } catch (err) {
      logger.debug(
        `Could not read the name of probe ${data.probeId.toString()}; recording the address it resolved without it: ${err}`,
      );
    }

    const entry: NetworkDeviceDiscoveredValue | undefined =
      buildDiscoveredValue({
        field: NetworkDeviceDiscoveredField.IpAddress,
        value: address,
        readBy: {
          type: NetworkDeviceDiscoveryReaderType.Probe,
          id: data.probeId.toString(),
          name: probeName,
        },
        readAt: data.now,
      });

    if (!entry) {
      return false;
    }

    /*
     * Never waits for the device (skipLockedDevices): held by another
     * writer, it is left as it is, and the next poll - finding the same
     * stale record - writes it then.
     */
    const written: number = await NetworkDeviceService.mergeDiscoveredDetails({
      projectId: data.projectId,
      patches: [
        {
          deviceId: data.device.id,
          set: { [NetworkDeviceDiscoveredField.IpAddress]: entry },
        },
      ],
      skipLockedDevices: true,
    });

    return written > 0;
  }
}
