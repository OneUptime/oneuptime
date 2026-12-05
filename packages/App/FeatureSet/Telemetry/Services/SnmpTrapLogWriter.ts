import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import LogSeverity from "Common/Types/Log/LogSeverity";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import SnmpTrap from "Common/Types/Monitor/SnmpMonitor/SnmpTrap";
import SnmpSecurityLevel, {
  SnmpSecurityLevelUtil,
} from "Common/Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import SnmpTrapReceiverUtil from "Common/Types/Probe/SnmpTrapReceiver";
import {
  getSnmpTrapEventAttributes,
  getSnmpTrapInterfaceIndex,
} from "Common/Utils/NetworkEvent/SnmpTrapEvent";
import { markNetworkEvent } from "Common/Utils/NetworkEvent/NetworkEventLog";
import { resolveTelemetryRetentionInDays } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkInterface from "Common/Models/DatabaseModels/NetworkInterface";
import LogService from "Common/Server/Services/LogService";
import TelemetryMilestones from "Common/Server/Utils/Activation/TelemetryMilestones";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import NetworkInterfaceService from "Common/Server/Services/NetworkInterfaceService";
import OTelIngestService, {
  TelemetryServiceMetadata,
  getScalarEntityKeyColumns,
} from "Common/Server/Services/OpenTelemetryIngestService";
import TelemetryUtil, {
  AttributeType,
} from "Common/Server/Utils/Telemetry/Telemetry";
import logger from "Common/Server/Utils/Logger";
import lookupTable from "Common/Utils/LookupTable";

/*
 * Persists SNMP traps as device-attributed rows in the telemetry Log table
 * — the same treatment probe-forwarded syslog gets. Before this, a trap
 * survived only inside MonitorLog JSON (default 1-day retention) and only
 * when a monitor matched it; there was no queryable trap history at all.
 *
 * One row per matched device, in that device's project, under a telemetry
 * service named after the device — so traps and syslog for a device land
 * on the same service and the device's Logs page shows both.
 *
 * With telemetry ingestion switched off the trap ingest does not call it:
 * no trap history is kept then, though the trap's monitors still evaluate
 * it (processSnmpTrapFromQueue, issue #12637).
 */

const DEFAULT_SERVICE_NAME: string = "network-devices";

/*
 * Standard trap OIDs → readable names for the log body. Read by the OID a
 * probe reports, so a Map (lookupTable): a plain object answered an OID
 * written as "constructor" or "toString" with a function, which went into
 * the row's snmpTrap.name and its body as the function's source.
 */
const WELL_KNOWN_TRAPS: ReadonlyMap<string, string> = lookupTable<string>({
  "1.3.6.1.6.3.1.1.5.1": "coldStart",
  "1.3.6.1.6.3.1.1.5.2": "warmStart",
  "1.3.6.1.6.3.1.1.5.3": "linkDown",
  "1.3.6.1.6.3.1.1.5.4": "linkUp",
  "1.3.6.1.6.3.1.1.5.5": "authenticationFailure",
  "1.3.6.1.6.3.1.1.5.6": "egpNeighborLoss",
});

export default class SnmpTrapLogWriter {
  /*
   * Writes one log row per (device, project) for a trap. Failures are
   * logged and swallowed — trap persistence must never break the
   * monitor-criteria evaluation path that runs alongside it.
   */
  public static async writeTrapLogRows(data: {
    snmpTrap: SnmpTrap;
    probeId: ObjectID;
    devices: Array<NetworkDevice>;
  }): Promise<void> {
    try {
      const dbLogs: Array<JSONObject> = [];
      const serviceCache: Dictionary<TelemetryServiceMetadata> = {};

      for (const device of data.devices) {
        if (!device.id || !device.projectId) {
          continue;
        }

        const row: JSONObject | null = await SnmpTrapLogWriter.buildTrapLogRow({
          snmpTrap: data.snmpTrap,
          probeId: data.probeId,
          projectId: device.projectId,
          device: device,
          serviceCache: serviceCache,
        });

        if (row) {
          dbLogs.push(row);
        }
      }

      if (dbLogs.length > 0) {
        await LogService.insertJsonRows(dbLogs);
        // The project's first logs (#6897), as for a probe's syslog.
        TelemetryMilestones.markInserted(AnalyticsTableName.Log, dbLogs);
      }
    } catch (err) {
      logger.error("SNMP trap log writer: error persisting trap:");
      logger.error(err);
    }
  }

  /*
   * A trap whose source matched no device still gets recorded, in the
   * project it can be told is theirs (SnmpTrapUnmatchedHome): the receiving
   * probe's own project, or on a global probe the one project whose SNMPv3
   * credential signed it (#11174). Attributed to the shared
   * "network-devices" service with snmpTrap.unmatched=true, so operators
   * can see traps arriving from gear they have not registered yet, and add
   * it - into the site whose default credential signed it, when one did
   * (networkSite.id).
   */
  public static async writeUnmatchedTrapLogRow(data: {
    snmpTrap: SnmpTrap;
    probeId: ObjectID;
    projectId: ObjectID;
    siteId?: ObjectID | undefined;
  }): Promise<void> {
    try {
      const row: JSONObject | null = await SnmpTrapLogWriter.buildTrapLogRow({
        snmpTrap: data.snmpTrap,
        probeId: data.probeId,
        projectId: data.projectId,
        device: null,
        serviceCache: {},
        siteId: data.siteId,
      });

      if (row) {
        await LogService.insertJsonRows([row]);
        TelemetryMilestones.markInserted(AnalyticsTableName.Log, [row]);
      }
    } catch (err) {
      logger.error("SNMP trap log writer: error persisting unmatched trap:");
      logger.error(err);
    }
  }

  /*
   * The name of the interface a link trap is about, when the trap gives
   * only its index (all RFC 2863 asks of it): the name the device's last
   * walk recorded for that index. Undefined when the trap names its
   * interface itself, when it is not a link trap, and when the device has
   * no such interface on record - the event then says "ifIndex N".
   *
   * A lookup that fails leaves the name out; it never loses the trap.
   */
  private static async findInterfaceName(
    snmpTrap: SnmpTrap,
    device: NetworkDevice | null,
  ): Promise<string | undefined> {
    if (!device?.id) {
      return undefined;
    }

    const interfaceIndex: number | null = getSnmpTrapInterfaceIndex(snmpTrap);

    if (interfaceIndex === null) {
      return undefined;
    }

    try {
      const networkInterface: NetworkInterface | null =
        await NetworkInterfaceService.findOneBy({
          query: {
            networkDeviceId: device.id,
            interfaceIndex: interfaceIndex,
          },
          select: {
            name: true,
          },
          props: {
            isRoot: true,
          },
        });

      return networkInterface?.name?.trim() || undefined;
    } catch (err) {
      logger.error("SNMP trap log writer: error reading the interface:");
      logger.error(err);

      return undefined;
    }
  }

  private static async buildTrapLogRow(data: {
    snmpTrap: SnmpTrap;
    probeId: ObjectID;
    projectId: ObjectID;
    device: NetworkDevice | null;
    serviceCache: Dictionary<TelemetryServiceMetadata>;
    // An unknown source's site: the site whose default credential signed it.
    siteId?: ObjectID | undefined;
  }): Promise<JSONObject | null> {
    const snmpTrap: SnmpTrap = data.snmpTrap;

    const serviceName: string =
      data.device?.name?.trim() || DEFAULT_SERVICE_NAME;
    const serviceCacheKey: string = `${data.projectId.toString()}:${serviceName}`;

    if (!data.serviceCache[serviceCacheKey]) {
      data.serviceCache[serviceCacheKey] =
        await OTelIngestService.telemetryServiceFromName({
          serviceName: serviceName,
          projectId: data.projectId,
        });
    }

    const serviceMetadata: TelemetryServiceMetadata =
      data.serviceCache[serviceCacheKey]!;

    const attributes: Dictionary<AttributeType | Array<AttributeType>> = {
      /*
       * linkDown, linkUp, coldStart and warmStart are the same events a
       * device also reports over syslog: stored under the same name, so
       * what is built on the event finds them either way.
       */
      ...getSnmpTrapEventAttributes(snmpTrap, {
        interfaceName: await SnmpTrapLogWriter.findInterfaceName(
          snmpTrap,
          data.device,
        ),
      }),
      ...TelemetryUtil.getAttributesForServiceIdAndServiceName({
        serviceId: serviceMetadata.primaryEntityId,
        serviceName: serviceName,
      }),
      "snmpTrap.oid": snmpTrap.trapOid,
      "snmpTrap.sourceIp": snmpTrap.sourceIpAddress,
      "snmpTrap.version": snmpTrap.snmpVersion,
      "snmpTrap.varbindCount": snmpTrap.varbinds?.length || 0,
      "probe.id": data.probeId.toString(),
    };

    const trapName: string | undefined = WELL_KNOWN_TRAPS.get(snmpTrap.trapOid);
    if (trapName) {
      attributes["snmpTrap.name"] = trapName;
    }

    /*
     * What says who sent it, beside the OID and the varbinds (#11005): an
     * inform says so, and an SNMPv3 one the user it was authenticated as,
     * how (authNoPriv, authPriv), the sending engine and its context. Each
     * only when the probe said it, each only as itself.
     */
    Object.assign(attributes, SnmpTrapLogWriter.getSenderAttributes(snmpTrap));

    if (!data.device) {
      attributes["snmpTrap.unmatched"] = true;

      if (data.siteId) {
        attributes["networkSite.id"] = data.siteId.toString();
      }
    }

    if (data.device?.id) {
      attributes["networkDevice.id"] = data.device.id.toString();
    }

    if (data.device?.name) {
      attributes["networkDevice.name"] = data.device.name;
    }

    // Which device a trap that is an event is about: its name, else its address.
    markNetworkEvent(attributes as JSONObject, {
      device: data.device?.name?.trim() || snmpTrap.sourceIpAddress,
    });

    /*
     * Varbinds land as a JSON attribute (queryable, bounded) and the body
     * stays a human-readable one-liner. Cap serialized varbinds so a
     * hostile datagram cannot bloat rows.
     */
    if (snmpTrap.varbinds && snmpTrap.varbinds.length > 0) {
      attributes["snmpTrap.varbinds"] = JSON.stringify(
        snmpTrap.varbinds,
      ).substring(0, 8192);
    }

    // linkDown/linkUp traps carry ifIndex as the first varbind by RFC.
    const ingestionDate: Date = OneUptimeDate.getCurrentDate();

    const receivedAt: Date = snmpTrap.receivedAt
      ? OneUptimeDate.fromString(snmpTrap.receivedAt)
      : ingestionDate;

    const retentionDays: number = resolveTelemetryRetentionInDays({
      pillar: "logs",
      bucketKey: LogSeverity.Information,
      serviceConfig: serviceMetadata.serviceRetentionConfig,
      serviceRetentionInDays: serviceMetadata.serviceRetentionInDays,
      projectConfig: serviceMetadata.projectRetentionConfig,
      projectRetentionInDays: serviceMetadata.projectRetentionInDays,
    });

    const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
      ingestionDate,
      retentionDays,
    );

    const bodyName: string = trapName ? ` (${trapName})` : "";
    const bodyKind: string = `SNMP${snmpTrap.snmpVersion === "3" ? "v3" : ""} ${
      snmpTrap.isInform === true ? "inform" : "trap"
    }`;

    return {
      _id: ObjectID.generateTimeOrdered().toString(),
      createdAt: OneUptimeDate.toClickhouseDateTime(ingestionDate),
      projectId: data.projectId.toString(),
      primaryEntityId: serviceMetadata.primaryEntityId.toString(),
      primaryEntityType: serviceMetadata.primaryEntityType,
      entityKeys: serviceMetadata.entityKeys || [],
      ...getScalarEntityKeyColumns(serviceMetadata),
      time: OneUptimeDate.toClickhouseDateTime64(receivedAt),
      timeUnixNano: Math.trunc(OneUptimeDate.toUnixNano(receivedAt)).toString(),
      severityNumber: 9,
      severityText: LogSeverity.Information,
      attributes: attributes,
      attributeKeys: TelemetryUtil.getAttributeKeys(attributes),
      traceId: "",
      spanId: "",
      body: `${bodyKind} ${snmpTrap.trapOid}${bodyName} received from ${snmpTrap.sourceIpAddress}`,
      retentionDate: OneUptimeDate.toClickhouseDateTime(retentionDate),
    } satisfies JSONObject;
  }

  /*
   * The attributes that say who sent a trap and how, each only when the
   * probe said it and only as what it can be: a user name and a context of
   * SNMPv3's 32 octets at most, a level SNMPv3 has, an engine ID of hex.
   */
  public static getSenderAttributes(
    snmpTrap: SnmpTrap,
  ): Dictionary<AttributeType> {
    const attributes: Dictionary<AttributeType> = {};

    if (snmpTrap.isInform === true) {
      attributes["snmpTrap.isInform"] = true;
    }

    if (typeof snmpTrap.securityName === "string" && snmpTrap.securityName) {
      attributes["snmpTrap.securityName"] =
        SnmpTrapReceiverUtil.toDisplayableUserName(snmpTrap.securityName);
    }

    const securityLevel: SnmpSecurityLevel | undefined =
      SnmpSecurityLevelUtil.parse(
        typeof snmpTrap.securityLevel === "string"
          ? snmpTrap.securityLevel
          : undefined,
      );

    if (securityLevel) {
      attributes["snmpTrap.securityLevel"] = securityLevel;
    }

    const engineId: string | null = SnmpTrapReceiverUtil.normalizeEngineId(
      snmpTrap.engineId,
    );

    if (engineId) {
      attributes["snmpTrap.engineId"] = engineId;
    }

    if (typeof snmpTrap.contextName === "string" && snmpTrap.contextName) {
      attributes["snmpTrap.contextName"] =
        SnmpTrapReceiverUtil.toDisplayableUserName(snmpTrap.contextName);
    }

    return attributes;
  }
}
