import MonitorType, {
  MonitorTypeHelper,
} from "../../../Types/Monitor/MonitorType";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import { JSONObject, JSONValue } from "../../../Types/JSON";
import ProbeMonitorResponse from "../../../Types/Probe/ProbeMonitorResponse";
import IncomingMonitorRequest from "../../../Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import IncomingEmailMonitorRequest from "../../../Types/Monitor/IncomingEmailMonitor/IncomingEmailMonitorRequest";
import IncomingEmailMonitorRequestUtil from "../../../Utils/Monitor/IncomingEmailMonitorRequestUtil";
import OneUptimeDate from "../../../Types/Date";
import ServerMonitorResponse, {
  ServerProcess,
} from "../../../Types/Monitor/ServerMonitor/ServerMonitorResponse";
import BasicInfrastructureMetrics, {
  BasicDiskMetrics,
} from "../../../Types/Infrastructure/BasicMetrics";
import SslMonitorResponse from "../../../Types/Monitor/SSLMonitor/SslMonitorResponse";
import CustomCodeMonitorResponse from "../../../Types/Monitor/CustomCodeMonitor/CustomCodeMonitorResponse";
import SyntheticMonitorResponse from "../../../Types/Monitor/SyntheticMonitors/SyntheticMonitorResponse";
import SnmpMonitorResponse, {
  SnmpOidResponse,
} from "../../../Types/Monitor/SnmpMonitor/SnmpMonitorResponse";
import SnmpTableTemplateUtil from "./SnmpTableTemplateUtil";
import SnmpInterface from "../../../Types/Monitor/SnmpMonitor/SnmpInterface";
import RmonAlarmTrapUtil, {
  RmonAlarm,
} from "../../../Utils/NetworkEvent/RmonAlarmTrap";
import { getSnmpTrapInterfaceLabel } from "../../../Utils/NetworkEvent/SnmpTrapEvent";
import SnmpTrap, {
  SnmpTrapVarbind,
} from "../../../Types/Monitor/SnmpMonitor/SnmpTrap";
import DnsMonitorResponse, {
  DnsRecordResponse,
} from "../../../Types/Monitor/DnsMonitor/DnsMonitorResponse";
import DomainMonitorResponse from "../../../Types/Monitor/DomainMonitor/DomainMonitorResponse";
import DnssecMonitorResponse from "../../../Types/Monitor/DnssecMonitor/DnssecMonitorResponse";
import NtpMonitorResponse from "../../../Types/Monitor/NtpMonitor/NtpMonitorResponse";
import DatabaseMonitorResponse, {
  DatabaseMetricGroupStatus,
} from "../../../Types/Monitor/DatabaseMonitor/DatabaseMonitorResponse";
import ExternalStatusPageMonitorResponse, {
  ExternalStatusPageComponentStatus,
} from "../../../Types/Monitor/ExternalStatusPageMonitor/ExternalStatusPageMonitorResponse";
import MetricMonitorResponse from "../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import ExceptionMonitorResponse from "../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import { EXCEPTION_TEMPLATE_LINK_FIELDS } from "../../../Types/Monitor/ExceptionMonitor/ExceptionTemplateVariables";
import ProbeStatusMonitorResponse, {
  ProbeStatusMonitorProbe,
} from "../../../Types/Monitor/ProbeStatusMonitor/ProbeStatusMonitorResponse";
import ProbeStatusMonitorUtil from "../../../Utils/Monitor/ProbeStatusMonitorUtil";
import Typeof from "../../../Types/Typeof";
import SeriesDebugHints from "../../../Types/Monitor/SeriesContext/SeriesDebugHints";
import SeriesLabelDisplay from "../../../Types/Monitor/SeriesContext/SeriesLabelDisplay";
import VMUtil from "../VM/VMAPI";
import DataToProcess from "./DataToProcess";
import logger from "../Logger";

import FeedMarkdown from "../../../Utils/Markdown/FeedMarkdown";
/*
 * Path segments that resolve to the object prototype when a dotted series
 * label key is walked as a nested property path. See the fold in
 * `getStorageMap`, and the matching write-side guard in
 * `CapturedMetricAttributeUtil`.
 */
const PrototypeWalkingKeySegments: ReadonlySet<string> = new Set<string>([
  "__proto__",
  "constructor",
  "prototype",
]);

/*
 * Longest an email's subject, sender, recipients or body may run in a title.
 *
 * `Alert.title` and `Incident.title` are LongText - 500 characters - and an
 * over-long title is not shortened on the way in: create refuses it, and
 * the alert or incident is never opened. Those four values are as long as
 * whoever sent the email makes them, so a title quoting them whole would stop
 * paging on exactly the emails that say the most. Three of them still fit
 * with room for the template's own text. Descriptions and remediation notes
 * get them in full, and so does the monitor summary stored on the alert.
 */
export const MaxEmailValueLengthInTitle: number = 150;

const TitleEllipsis: string = "...";

/*
 * The variables a description or remediation notes template places as they
 * are: Markdown OneUptime builds itself (each escapes what it names), and the
 * monitor's own description, which the project's people write as they write
 * the template. Every other value is what the monitored system reported (see
 * buildMarkdownStorageMap).
 */
export const MarkdownTemplateStorageMapKeys: ReadonlySet<string> =
  new Set<string>([
    "seriesResourceBlock",
    "seriesDebugCommands",
    "monitorDescription",
  ]);

// The Incoming Email variables whose text the email's sender wrote.
const SenderWrittenEmailKeys: ReadonlyArray<string> = [
  "emailSubject",
  "emailFrom",
  "emailTo",
  "emailBody",
];

/**
 * Utility for building template variable storage map and processing dynamic placeholders
 * shared between Incident and Alert auto-creation.
 */
export default class MonitorTemplateUtil {
  /**
   * Build a storage map of variables available for templating based on monitor type.
   */
  public static buildTemplateStorageMap(data: {
    monitorType: MonitorType;
    dataToProcess: DataToProcess;
    /**
     * The monitor that fired this criterion. Used to expose identity
     * fields (`{{monitorName}}`, `{{monitorId}}`, etc.) to incident
     * and alert title/description templates. Optional for backwards
     * compatibility with existing callers.
     */
    monitor?: Monitor | undefined;
    /**
     * When set, the attribute values identifying the specific series
     * this template is being rendered for. Each label is exposed to
     * the template under its own key (so `{{host.name}}` works) and
     * also collected under a `seriesLabels` object for iteration.
     * Only populated when a metric monitor fires per-series.
     */
    seriesLabels?: JSONObject | undefined;
    /*
     * What else is known about the series, for the words only: a device's
     * name and model beside its install (#9925). Said first by the series
     * renderings ({{seriesResourceSuffix}} and the rest), and reachable
     * under `seriesContext`; never folded in beside the labels, which are
     * the series' identity.
     */
    seriesContext?: JSONObject | undefined;
    /*
     * An Exceptions monitor's record: the exceptions it is about, as
     * ExceptionMonitorTemplateExceptions read them - {{exceptions}}.
     */
    exceptions?: Array<JSONObject> | undefined;
  }): JSONObject {
    let storageMap: JSONObject = {};

    try {
      if (
        data.monitorType === MonitorType.API ||
        data.monitorType === MonitorType.Website
      ) {
        let responseBody: JSONObject | null = null;
        try {
          responseBody = JSON.parse(
            ((data.dataToProcess as ProbeMonitorResponse)
              .responseBody as string) || "{}",
          );
        } catch (err) {
          logger.error(err);
          responseBody = (data.dataToProcess as ProbeMonitorResponse)
            .responseBody as JSONObject;
        }

        if (
          typeof responseBody === Typeof.String &&
          responseBody?.toString() === ""
        ) {
          responseBody = {};
        }

        storageMap = {
          responseBody: responseBody,
          responseHeaders: (data.dataToProcess as ProbeMonitorResponse)
            .responseHeaders,
          responseStatusCode: (data.dataToProcess as ProbeMonitorResponse)
            .responseCode,
          responseTimeInMs: (data.dataToProcess as ProbeMonitorResponse)
            .responseTimeInMs,
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.IncomingRequest) {
        storageMap = {
          requestBody: (data.dataToProcess as IncomingMonitorRequest)
            .requestBody,
          requestHeaders: (data.dataToProcess as IncomingMonitorRequest)
            .requestHeaders,
          requestMethod: (data.dataToProcess as IncomingMonitorRequest)
            .requestMethod,
          incomingRequestReceivedAt: (
            data.dataToProcess as IncomingMonitorRequest
          ).incomingRequestReceivedAt,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.IncomingEmail) {
        const emailRequest: IncomingEmailMonitorRequest =
          data.dataToProcess as IncomingEmailMonitorRequest;

        /*
         * The email as the ingest boundary left it. processIncomingEmailFromQueue
         * masks this monitor's own address - its monitor-{secretKey}@ address
         * or its custom name - before the payload exists, so `{{emailTo}}`
         * reads `monitor-[REDACTED]@<inbound domain>` here just as the
         * monitor summary does. Nothing below reads the monitor's secret key
         * or custom address, so no template can put the credential back into
         * a title that is paged, posted to chat or shown on a status page.
         *
         * Exactly the documented variables: the headers, the HTML body and
         * the attachments stay in the monitor summary.
         *
         * Always strings: "" for a field the email did not have (mail with
         * no Subject: header exists), so a template never renders
         * `{{emailSubject}}` literally. A scheduled "not received" check that
         * ran before any email arrived stands the monitor's creation time in
         * for emailReceivedAt (see IncomingEmailMonitorRequestUtil.hasEmail);
         * no email arrived then, so it is not shown as one.
         */
        storageMap = {
          emailSubject: emailRequest.emailSubject || "",
          emailFrom: emailRequest.emailFrom || "",
          emailTo: emailRequest.emailTo || "",
          emailBody: emailRequest.emailBody || "",
          emailReceivedAt: IncomingEmailMonitorRequestUtil.hasEmail(
            emailRequest,
          )
            ? MonitorTemplateUtil.toTimestamp(emailRequest.emailReceivedAt)
            : "",
        } as JSONObject;
      }

      if (
        data.monitorType === MonitorType.Ping ||
        data.monitorType === MonitorType.IP ||
        data.monitorType === MonitorType.Port
      ) {
        storageMap = {
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
          responseTimeInMs: (data.dataToProcess as ProbeMonitorResponse)
            .responseTimeInMs,
          failureCause: (data.dataToProcess as ProbeMonitorResponse)
            .failureCause,
          isTimeout: (data.dataToProcess as ProbeMonitorResponse).isTimeout,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.SSLCertificate) {
        const sslResponse: SslMonitorResponse | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).sslResponse;
        storageMap = {
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
          isSelfSigned: sslResponse?.isSelfSigned,
          createdAt: sslResponse?.createdAt,
          expiresAt: sslResponse?.expiresAt,
          commonName: sslResponse?.commonName,
          organizationalUnit: sslResponse?.organizationalUnit,
          organization: sslResponse?.organization,
          locality: sslResponse?.locality,
          state: sslResponse?.state,
          country: sslResponse?.country,
          serialNumber: sslResponse?.serialNumber,
          fingerprint: sslResponse?.fingerprint,
          fingerprint256: sslResponse?.fingerprint256,
          failureCause: (data.dataToProcess as ProbeMonitorResponse)
            .failureCause,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.Server) {
        const serverResponse: ServerMonitorResponse =
          data.dataToProcess as ServerMonitorResponse;
        const infraMetrics: BasicInfrastructureMetrics | undefined =
          serverResponse.basicInfrastructureMetrics;

        storageMap = {
          hostname: serverResponse.hostname,
          requestReceivedAt: serverResponse.requestReceivedAt,
          failureCause: serverResponse.failureCause,
        } as JSONObject;

        // Add CPU metrics if available
        if (infraMetrics?.cpuMetrics) {
          storageMap["cpuUsagePercent"] = infraMetrics.cpuMetrics.percentUsed;
          storageMap["cpuCores"] = infraMetrics.cpuMetrics.cores;
        }

        // Add memory metrics if available
        if (infraMetrics?.memoryMetrics) {
          storageMap["memoryUsagePercent"] =
            infraMetrics.memoryMetrics.percentUsed;
          storageMap["memoryFreePercent"] =
            infraMetrics.memoryMetrics.percentFree;
          storageMap["memoryTotalBytes"] = infraMetrics.memoryMetrics.total;
        }

        // Add disk metrics if available
        if (infraMetrics?.diskMetrics) {
          storageMap["diskMetrics"] = infraMetrics.diskMetrics.map(
            (disk: BasicDiskMetrics) => {
              return {
                diskPath: disk.diskPath,
                usagePercent: disk.percentUsed,
                freePercent: disk.percentFree,
                totalBytes: disk.total,
              };
            },
          );
        }

        // Add processes if available
        if (serverResponse.processes) {
          storageMap["processes"] = serverResponse.processes.map(
            (process: ServerProcess) => {
              return {
                pid: process.pid,
                name: process.name,
                command: process.command,
              };
            },
          );
        }
      }

      if (data.monitorType === MonitorType.CustomJavaScriptCode) {
        const customCodeResponse: CustomCodeMonitorResponse | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).customCodeMonitorResponse;

        storageMap = {
          executionTimeInMs: customCodeResponse?.executionTimeInMS,
          result: customCodeResponse?.result,
          scriptError: customCodeResponse?.scriptError,
          logMessages: customCodeResponse?.logMessages || [],
          failureCause: (data.dataToProcess as ProbeMonitorResponse)
            .failureCause,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.SyntheticMonitor) {
        const syntheticResponse: SyntheticMonitorResponse[] | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).syntheticMonitorResponse;

        /*
         * Synthetic monitors run across multiple browser / screen-size combinations.
         * Each run is exposed through the syntheticResponses array — use
         * {{syntheticResponses[i].*}} or {{#each syntheticResponses}} in templates.
         */
        storageMap = {
          syntheticResponses: (syntheticResponse || []).map(
            (response: SyntheticMonitorResponse) => {
              return {
                executionTimeInMs: response.executionTimeInMS,
                result: response.result,
                scriptError: response.scriptError,
                logMessages: response.logMessages || [],
                screenshots: response.screenshots,
                browserType: response.browserType,
                screenSizeType: response.screenSizeType,
              };
            },
          ),
          failureCause: (data.dataToProcess as ProbeMonitorResponse)
            .failureCause,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.NetworkDevice) {
        const snmpResponse: SnmpMonitorResponse | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).snmpResponse;

        storageMap = {
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
          responseTimeInMs: snmpResponse?.responseTimeInMs,
          failureCause: snmpResponse?.failureCause,
          isTimeout: snmpResponse?.isTimeout,
        } as JSONObject;

        // Add OID responses as key-value pairs
        if (snmpResponse?.oidResponses) {
          storageMap["oidResponses"] = snmpResponse.oidResponses.map(
            (oidResponse: SnmpOidResponse) => {
              return {
                oid: oidResponse.oid,
                name: oidResponse.name,
                value: oidResponse.value,
                type: oidResponse.type,
              };
            },
          );

          // Also add OIDs by name for easier templating
          for (const oidResponse of snmpResponse.oidResponses) {
            if (oidResponse.name) {
              storageMap[oidResponse.name] = oidResponse.value;
            }
          }
        }

        /*
         * Interface walk results (populated when interface monitoring is
         * enabled on the monitor step). Counts follow the same semantics as
         * NetworkInventoryUtil: administratively disabled interfaces are
         * intentionally down and never count as failures, so
         * `interfacesDown` / `downInterfaces` only cover interfaces that are
         * admin-up but oper-down. Lets templates say
         * "{{downInterfaces.0.name}} on {{sysName}} is down".
         */
        if (snmpResponse?.interfaces && snmpResponse.interfaces.length > 0) {
          const interfaces: Array<SnmpInterface> = snmpResponse.interfaces;

          const downInterfaces: Array<SnmpInterface> = interfaces.filter(
            (snmpInterface: SnmpInterface) => {
              return (
                snmpInterface.isAdministrativelyUp &&
                !snmpInterface.isOperationallyUp
              );
            },
          );

          storageMap["interfacesTotal"] = interfaces.length;
          storageMap["interfacesUp"] = interfaces.filter(
            (snmpInterface: SnmpInterface) => {
              return (
                snmpInterface.isAdministrativelyUp &&
                snmpInterface.isOperationallyUp
              );
            },
          ).length;
          storageMap["interfacesDown"] = downInterfaces.length;
          storageMap["downInterfaces"] = downInterfaces.map(
            (snmpInterface: SnmpInterface) => {
              return {
                name: snmpInterface.name,
                alias: snmpInterface.alias || "",
                interfaceIndex: snmpInterface.interfaceIndex,
              };
            },
          );
        }

        if (snmpResponse?.interfaceWalkFailure) {
          storageMap["interfaceWalkFailure"] =
            snmpResponse.interfaceWalkFailure;
        }

        /*
         * Walked SNMP tables, by key, so a template can say
         * "{{tables.ipsec_tunnels.unhealthyRowCount}} tunnel(s) down:
         * {{tables.ipsec_tunnels.unhealthyRows.0.name}}". A per-row alert
         * also gets {{snmpTable}} and {{snmpTableRow}} from its series labels.
         */
        if (snmpResponse?.tables && snmpResponse.tables.length > 0) {
          storageMap["tables"] = SnmpTableTemplateUtil.toTemplateVariables(
            snmpResponse.tables,
          );
        }

        /*
         * Device system identity (SNMPv2 system group), when collected.
         * Missing fields default to "" so templates render blank instead of
         * a raw {{placeholder}} — but never clobber a value the user already
         * exposed via a custom OID named sysName/sysDescr/etc. above.
         */
        if (snmpResponse?.systemInfo) {
          const systemInfoFields: Array<[string, string | undefined]> = [
            ["sysName", snmpResponse.systemInfo.sysName],
            ["sysDescr", snmpResponse.systemInfo.sysDescr],
            ["sysObjectId", snmpResponse.systemInfo.sysObjectId],
            ["sysLocation", snmpResponse.systemInfo.sysLocation],
          ];

          for (const [fieldName, fieldValue] of systemInfoFields) {
            if (fieldValue || storageMap[fieldName] === undefined) {
              storageMap[fieldName] = fieldValue || "";
            }
          }
        }

        /*
         * Trap payload — only present when this check was triggered by an
         * SNMP trap received by a probe's trap receiver (rather than a
         * scheduled poll).
         */
        const snmpTrapResponse: SnmpTrap | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).snmpTrapResponse;

        if (snmpTrapResponse) {
          storageMap["trapOid"] = snmpTrapResponse.trapOid;
          storageMap["trapSourceIp"] = snmpTrapResponse.sourceIpAddress;
          storageMap["trapVarbinds"] = snmpTrapResponse.varbinds.map(
            (varbind: SnmpTrapVarbind) => {
              return {
                oid: varbind.oid,
                value: varbind.value,
              };
            },
          );

          /*
           * An RMON alarm (an MDS port-monitor policy's): which counter, on
           * which interface, at what value past which threshold - so a
           * title can say "{{trapAlarmCounter}} on {{trapInterface}}".
           * Empty for any other trap, so a template renders blank rather
           * than a raw placeholder. {{trapInterface}} also names the
           * interface of any other trap that carries IF-MIB varbinds - a
           * link down, Cisco's cieLinkDown - as the trap or the device's
           * walk names it.
           */
          const alarm: RmonAlarm | null =
            RmonAlarmTrapUtil.decode(snmpTrapResponse);

          storageMap["trapInterface"] =
            (alarm
              ? RmonAlarmTrapUtil.describeInterface(
                  alarm,
                  snmpTrapResponse.interfaceName,
                )
              : getSnmpTrapInterfaceLabel(
                  snmpTrapResponse,
                  snmpTrapResponse.interfaceName,
                )) || "";
          storageMap["trapAlarmCounter"] = alarm
            ? alarm.counterName || alarm.variableOid || ""
            : "";
          storageMap["trapAlarmValue"] = alarm?.value || "";
          storageMap["trapAlarmThreshold"] = alarm?.threshold || "";
          storageMap["trapAlarmDirection"] = alarm?.direction || "";
        }
      }

      if (data.monitorType === MonitorType.DNS) {
        const dnsResponse: DnsMonitorResponse | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).dnsResponse;

        storageMap = {
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
          responseTimeInMs: dnsResponse?.responseTimeInMs,
          failureCause: dnsResponse?.failureCause,
          isTimeout: dnsResponse?.isTimeout,
          isDnssecValid: dnsResponse?.isDnssecValid,
        } as JSONObject;

        // Add DNS records
        if (dnsResponse?.records) {
          storageMap["records"] = dnsResponse.records.map(
            (record: DnsRecordResponse) => {
              return {
                type: record.type,
                value: record.value,
                ttl: record.ttl,
              };
            },
          );

          // Add record values as a flat array for easier templating
          storageMap["recordValues"] = dnsResponse.records.map(
            (record: DnsRecordResponse) => {
              return record.value;
            },
          );
        }
      }

      if (data.monitorType === MonitorType.NTP) {
        const probeResponse: ProbeMonitorResponse =
          data.dataToProcess as ProbeMonitorResponse;
        const ntpResponse: NtpMonitorResponse | undefined =
          probeResponse.ntpResponse;

        /*
         * The time server's own facts, so a title can say what is wrong:
         * "{{monitorName}} is at stratum {{stratum}}" or "... is
         * {{clockOffsetInMs}} ms off". clockOffsetInMs keeps its sign:
         * positive is ahead of the probe, negative behind.
         */
        storageMap = {
          isOnline: probeResponse.isOnline,
          isSynchronized: ntpResponse?.isSynchronized,
          responseTimeInMs:
            ntpResponse?.responseTimeInMs ?? probeResponse.responseTimeInMs,
          failureCause: ntpResponse?.failureCause ?? probeResponse.failureCause,
          isTimeout: ntpResponse?.isTimeout ?? probeResponse.isTimeout,
          serverAddress: ntpResponse?.serverAddress,
          port: ntpResponse?.port,
          stratum: ntpResponse?.stratum,
          kissCode: ntpResponse?.kissCode,
          leapIndicator: ntpResponse?.leapIndicator,
          referenceId: ntpResponse?.referenceId,
          clockOffsetInMs: ntpResponse?.clockOffsetInMs,
          roundTripDelayInMs: ntpResponse?.roundTripDelayInMs,
          rootDelayInMs: ntpResponse?.rootDelayInMs,
          rootDispersionInMs: ntpResponse?.rootDispersionInMs,
          serverTime: ntpResponse?.serverTime,
          referenceTime: ntpResponse?.referenceTime,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.Domain) {
        const domainResponse: DomainMonitorResponse | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).domainResponse;

        storageMap = {
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
          responseTimeInMs: domainResponse?.responseTimeInMs,
          failureCause: domainResponse?.failureCause,
          domainName: domainResponse?.domainName,
          registrar: domainResponse?.registrar,
          createdDate: domainResponse?.createdDate,
          updatedDate: domainResponse?.updatedDate,
          expiresDate: domainResponse?.expiresDate,
          nameServers: domainResponse?.nameServers,
          domainStatus: domainResponse?.domainStatus,
          dnssec: domainResponse?.dnssec,
          lookupMethod: domainResponse?.lookupMethod,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.DNSSEC) {
        const dnssecResponse: DnssecMonitorResponse | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).dnssecResponse;

        storageMap = {
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
          responseTimeInMs: dnssecResponse?.responseTimeInMs,
          failureCause: dnssecResponse?.failureCause,
          domainName: dnssecResponse?.domainName,
          isZoneSigned: dnssecResponse?.isZoneSigned,
          isParentDsPresent: dnssecResponse?.isParentDsPresent,
          isChainValid: dnssecResponse?.isChainValid,
          resolverConsensusAd: dnssecResponse?.resolverConsensusAd,
          isNameserverConsistent: dnssecResponse?.isNameserverConsistent,
          earliestSignatureExpiration:
            dnssecResponse?.earliestSignatureExpiration,
          daysUntilSignatureExpiry: dnssecResponse?.daysUntilSignatureExpiry,
          dnskeyCount: dnssecResponse?.dnskeys?.length,
          dsRecordCount: dnssecResponse?.parentDsRecords?.length,
          rrsigCount: dnssecResponse?.rrsigs?.length,
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.Database) {
        const databaseResponse: DatabaseMonitorResponse | undefined = (
          data.dataToProcess as ProbeMonitorResponse
        ).databaseMonitorResponse;

        const unavailableGroups: Array<DatabaseMetricGroupStatus> =
          databaseResponse?.unavailableGroups || [];

        storageMap = {
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
          responseTimeInMs: databaseResponse?.responseTimeInMs,
          failureCause: databaseResponse?.failureCause,
          connectionError: databaseResponse?.connectionError,
          engineVersion: databaseResponse?.engineVersion,
          collectedGroups: databaseResponse?.collectedGroups || [],
          unavailableGroups: unavailableGroups.map(
            (status: DatabaseMetricGroupStatus) => {
              return {
                group: status.group,
                reason: status.reason,
                message: status.message,
                remediation: status.remediation,
              };
            },
          ),
          /*
           * Partial collection is the normal state of this monitor, so the
           * ready-made sentence matters more here than the array does - an
           * incident title has room for one line, not a loop.
           */
          collectionIssueSummary: unavailableGroups
            .map((status: DatabaseMetricGroupStatus) => {
              return `${status.group}: ${status.message}`;
            })
            .join("; "),
          // A metric absent from this map was not collected on this check.
          metrics: databaseResponse?.metrics || {},
        } as JSONObject;
      }

      /*
       * Every monitor type evaluated as metric series, IoT Device included:
       * the one list (MonitorTypeHelper), which TemplateVariablesCatalog
       * reads too, so the editor offers exactly what is set here.
       */
      if (MonitorTypeHelper.isMetricBackedMonitor(data.monitorType)) {
        const metricResponse: MetricMonitorResponse =
          data.dataToProcess as MetricMonitorResponse;

        const queryConfigs: Array<unknown> =
          metricResponse.metricViewConfig?.queryConfigs || [];

        const firstQuery: unknown = queryConfigs[0];
        const metricName: string | undefined = (
          firstQuery as
            | {
                metricQueryData?: { filterData?: { metricName?: string } };
              }
            | undefined
        )?.metricQueryData?.filterData?.metricName;

        storageMap = {
          metricName: metricName || "",
        } as JSONObject;
      }

      if (data.monitorType === MonitorType.ExternalStatusPage) {
        const externalStatusPageResponse:
          | ExternalStatusPageMonitorResponse
          | undefined = (data.dataToProcess as ProbeMonitorResponse)
          .externalStatusPageResponse;

        storageMap = {
          isOnline: (data.dataToProcess as ProbeMonitorResponse).isOnline,
          responseTimeInMs: externalStatusPageResponse?.responseTimeInMs,
          failureCause: externalStatusPageResponse?.failureCause,
          overallStatus: externalStatusPageResponse?.overallStatus,
          activeIncidentCount: externalStatusPageResponse?.activeIncidentCount,
          provider: externalStatusPageResponse?.provider,
          componentGroup: externalStatusPageResponse?.componentGroupName,
          /*
           * The components the monitor watches: the one name filter of a
           * monitor saved before it could watch several, as it was, else
           * the chosen names, separated by commas.
           */
          componentName:
            externalStatusPageResponse?.componentName ||
            (externalStatusPageResponse?.componentNames?.length
              ? externalStatusPageResponse.componentNames.join(", ")
              : undefined),
          /*
           * The same components as a list, for a template that repeats a
           * line for each of them ({{#each componentNames}}): the chosen
           * names and patterns as the monitor keeps them, else the one name
           * filter of a monitor saved before it could watch several. Unset
           * while the monitor watches the whole page, as componentName is.
           */
          componentNames: externalStatusPageResponse?.componentNames?.length
            ? [...externalStatusPageResponse.componentNames]
            : externalStatusPageResponse?.componentName
              ? [externalStatusPageResponse.componentName]
              : undefined,
        } as JSONObject;

        // Add component statuses
        if (externalStatusPageResponse?.componentStatuses) {
          storageMap["componentStatuses"] =
            externalStatusPageResponse.componentStatuses.map(
              (component: ExternalStatusPageComponentStatus) => {
                return {
                  name: component.name,
                  status: component.status,
                  description: component.description,
                  groupName: component.groupName,
                };
              },
            );
        }
      }
      /*
       * The probes a Probe Status monitor watches. Always strings and
       * numbers, never undefined: a template is shared by every evaluation,
       * and `{{disconnectedProbeNames}}` must read "" - not the placeholder
       * itself - on the one that finds every probe connected.
       */
      if (data.monitorType === MonitorType.ProbeStatus) {
        const probeStatusResponse: ProbeStatusMonitorResponse =
          data.dataToProcess as ProbeStatusMonitorResponse;

        const probes: Array<ProbeStatusMonitorProbe> = Array.isArray(
          probeStatusResponse?.probes,
        )
          ? probeStatusResponse.probes
          : [];

        const connectedProbes: Array<ProbeStatusMonitorProbe> =
          ProbeStatusMonitorUtil.getConnectedProbes({ probes: probes });
        const disconnectedProbes: Array<ProbeStatusMonitorProbe> =
          ProbeStatusMonitorUtil.getDisconnectedProbes({ probes: probes });
        // Connected, but behind (#9501): "Probe behind: EU Probe".
        const behindProbes: Array<ProbeStatusMonitorProbe> =
          ProbeStatusMonitorUtil.getBehindProbes({ probes: probes });

        storageMap = {
          probeStatusSummary: ProbeStatusMonitorUtil.describe({
            probes: probes,
            connectedProbeCount: connectedProbes.length,
            disconnectedProbeCount: disconnectedProbes.length,
          }),
          connectedProbeCount: connectedProbes.length,
          disconnectedProbeCount: disconnectedProbes.length,
          behindProbeCount: behindProbes.length,
          connectedProbeNames:
            ProbeStatusMonitorUtil.joinProbeNames(connectedProbes),
          disconnectedProbeNames:
            ProbeStatusMonitorUtil.joinProbeNames(disconnectedProbes),
          behindProbeNames: ProbeStatusMonitorUtil.joinProbeNames(behindProbes),
          probes: probes.map((probe: ProbeStatusMonitorProbe): JSONObject => {
            return {
              probeName: probe.probeName,
              isConnected: probe.isConnected,
              isBehind: probe.isBehind === true,
              isGlobalProbe: probe.isGlobalProbe,
              lastAliveAt: probe.lastAliveAt
                ? MonitorTemplateUtil.toTimestamp(probe.lastAliveAt)
                : "",
            };
          }),
        } as JSONObject;
      }

      /*
       * An Exceptions monitor's count, and the exceptions the record is
       * about (#12517): read only for a record whose templates name them,
       * and given here (ExceptionMonitorTemplateExceptions). Always a list,
       * empty when there are none, so a {{#each exceptions}} loop writes
       * nothing rather than leaving its tags in the text.
       */
      if (data.monitorType === MonitorType.Exceptions) {
        const exceptionCount: unknown = (
          data.dataToProcess as ExceptionMonitorResponse | undefined
        )?.exceptionCount;

        storageMap = {
          ...(typeof exceptionCount === "number" &&
          Number.isFinite(exceptionCount)
            ? { exceptionCount: exceptionCount }
            : {}),
          exceptions: data.exceptions || [],
        };
      }
    } catch (err) {
      logger.error(err);
    }

    /*
     * Fold series labels onto the storage map so templates like
     * `{{host.name}}` or `{{resource.k8s.container.name}}` resolve at
     * render time. The template engine walks dotted paths as nested
     * property access (`host` → `.name`), so for each dotted label
     * key we build up a nested object rather than storing the flat
     * key. Also expose the full label map under `seriesLabels` for
     * iteration-style templates.
     */
    if (data.seriesLabels && Object.keys(data.seriesLabels).length > 0) {
      for (const key of Object.keys(data.seriesLabels)) {
        const value: unknown = data.seriesLabels[key];
        if (value === undefined || value === null) {
          continue;
        }
        const parts: Array<string> = key.split(".");
        /*
         * Series label keys are attacker-adjacent: they are whatever
         * attribute names the emitting telemetry chose, and a monitor
         * script picks them outright via oneuptime.captureMetric(). Walking
         * `__proto__` here would hand the loop Object.prototype — it is
         * truthy, an object, and not an Array, so the reset below would be
         * skipped and the final assignment would land on the prototype
         * itself, polluting every object in the shared Workers process that
         * renders every project's alert templates. `constructor` and
         * `prototype` are refused with it so no spelling of the same walk
         * survives. The whole label is skipped rather than partially
         * folded, and it is still reachable in full under `seriesLabels`.
         */
        if (
          parts.some((part: string) => {
            return PrototypeWalkingKeySegments.has(part);
          })
        ) {
          continue;
        }
        let cursor: JSONObject = storageMap;
        for (let i: number = 0; i < parts.length - 1; i++) {
          const part: string = parts[i]!;
          const existing: unknown = cursor[part];
          if (
            !existing ||
            typeof existing !== "object" ||
            Array.isArray(existing)
          ) {
            cursor[part] = {};
          }
          cursor = cursor[part] as JSONObject;
        }
        cursor[parts[parts.length - 1]!] = value as JSONObject[string];
      }
      storageMap["seriesLabels"] = data.seriesLabels;
    }

    if (data.seriesContext && Object.keys(data.seriesContext).length > 0) {
      storageMap["seriesContext"] = data.seriesContext;
    }

    MonitorTemplateUtil.setSeriesRenderings({
      storageMap: storageMap,
      monitorType: data.monitorType,
      seriesLabels: data.seriesLabels,
      seriesContext: data.seriesContext,
      metricNames: MonitorTemplateUtil.getMetricNamesReadBy(data.dataToProcess),
    });

    if (data.monitor) {
      MonitorTemplateUtil.setMonitorIdentity({
        storageMap: storageMap,
        monitor: data.monitor,
      });
    }

    logger.debug(`Storage Map: ${JSON.stringify(storageMap, null, 2)}`);

    return storageMap;
  }

  /**
   * The storage map of a monitor before any check has run: what an incident
   * or alert title and description can say of the monitor itself
   * ({{monitorName}}, {{monitorId}}, {{monitorDescription}}, {{monitorSlug}},
   * {{monitorType}}), and the series renderings of a monitor that is not
   * grouped ({{seriesResourceSuffix}} and the rest, "" each) - every value
   * set exactly as buildTemplateStorageMap sets it. What a check reports is
   * not known yet, so a placeholder for it is left as written.
   *
   * "When this goes down" (WhoIsToldService) renders a criteria's title and
   * description with it, to match the project's rules on the words an
   * incident or alert would get.
   */
  public static buildStorageMapBeforeCheck(data: {
    monitor: Monitor;
  }): JSONObject {
    const storageMap: JSONObject = {};

    MonitorTemplateUtil.setSeriesRenderings({
      storageMap: storageMap,
      monitorType: data.monitor.monitorType,
      seriesLabels: undefined,
    });

    MonitorTemplateUtil.setMonitorIdentity({
      storageMap: storageMap,
      monitor: data.monitor,
    });

    return storageMap;
  }

  /*
   * Ready-made renderings of the series identity.
   *
   * These are set unconditionally - to "" when the monitor is not grouped,
   * or when its labels carry no usable value - and that is the whole point.
   * `VMUtil.replaceValueInPlace` leaves a placeholder it cannot resolve in
   * the output verbatim, so a title written as
   * `"Pod CPU high{{seriesResourceSuffix}}"` would otherwise render with the
   * braces still in it on any monitor without a group-by. Always defining
   * them makes the variables safe to use in a shipped template that has to
   * work for grouped and ungrouped monitors alike.
   */
  private static setSeriesRenderings(data: {
    storageMap: JSONObject;
    monitorType: MonitorType | undefined;
    seriesLabels: JSONObject | undefined;
    seriesContext?: JSONObject | undefined;
    // The metrics the check's step read: its commands are of those (#10209).
    metricNames?: ReadonlyArray<string> | undefined;
  }): void {
    data.storageMap["seriesResourceSuffix"] =
      SeriesLabelDisplay.buildTitleSuffix(data.seriesLabels, {
        context: data.seriesContext,
      });
    data.storageMap["seriesResourceSummary"] =
      SeriesLabelDisplay.buildInlineSummary(data.seriesLabels, {
        context: data.seriesContext,
      });
    data.storageMap["seriesResourceBlock"] =
      SeriesLabelDisplay.buildMarkdownBlock(data.seriesLabels, {
        context: data.seriesContext,
      });
    data.storageMap["seriesDebugCommands"] =
      SeriesDebugHints.buildMarkdownBlock({
        monitorType: data.monitorType,
        seriesLabels: data.seriesLabels,
        metricNames: data.metricNames,
      });
  }

  /*
   * The metrics a check's step read, as its answer names them: a Metrics
   * monitor's (MetricMonitorResponse.metricViewConfig). [] for any other
   * check, whose answer has no metric query.
   */
  public static getMetricNamesReadBy(
    dataToProcess: DataToProcess | undefined,
  ): Array<string> {
    return SeriesDebugHints.getMetricNamesOfView(
      (dataToProcess as MetricMonitorResponse | undefined)?.metricViewConfig,
    );
  }

  /*
   * Monitor identity fields. Always exposed (when a monitor is provided),
   * independent of monitorType, so templates like `{{monitorName}}` work
   * uniformly across Server/VM, Probe, Synthetic, Metric monitors, etc.
   */
  private static setMonitorIdentity(data: {
    storageMap: JSONObject;
    monitor: Monitor;
  }): void {
    if (data.monitor.name) {
      data.storageMap["monitorName"] = data.monitor.name;
    }
    if (data.monitor.id) {
      data.storageMap["monitorId"] = data.monitor.id.toString();
    }
    if (data.monitor.description) {
      data.storageMap["monitorDescription"] = data.monitor.description;
    }
    if (data.monitor.slug) {
      data.storageMap["monitorSlug"] = data.monitor.slug;
    }
    if (data.monitor.monitorType) {
      data.storageMap["monitorType"] = data.monitor.monitorType;
    }
  }

  /**
   * The storage map a title renders against.
   *
   * A title shares the variables of its description but not the room: it is
   * one line in a 500-character column (see MaxEmailValueLengthInTitle), and
   * it is what a phone call reads out and an SMS carries. For an Incoming
   * Email monitor, the values the email's sender wrote are therefore cut to
   * one line of at most MaxEmailValueLengthInTitle characters here, and so,
   * for an Exceptions monitor, is each text of {{exceptions}} - a message, a
   * stack trace - but the link to the exception's page, which a cut would
   * break. Every other monitor type's map is returned as it is.
   */
  public static buildTitleStorageMap(data: {
    monitorType: MonitorType;
    storageMap: JSONObject;
  }): JSONObject {
    if (data.monitorType === MonitorType.Exceptions) {
      return MonitorTemplateUtil.buildExceptionsTitleStorageMap(
        data.storageMap,
      );
    }

    if (data.monitorType !== MonitorType.IncomingEmail) {
      return data.storageMap;
    }

    const titleStorageMap: JSONObject = { ...data.storageMap };

    for (const key of SenderWrittenEmailKeys) {
      const value: unknown = titleStorageMap[key];

      if (typeof value === "string") {
        titleStorageMap[key] = MonitorTemplateUtil.toTitleLine(value);
      }
    }

    return titleStorageMap;
  }

  // An Exceptions monitor's title map: each exception's texts on one line.
  private static buildExceptionsTitleStorageMap(
    storageMap: JSONObject,
  ): JSONObject {
    const exceptions: unknown = storageMap["exceptions"];

    if (!Array.isArray(exceptions)) {
      return storageMap;
    }

    return {
      ...storageMap,
      exceptions: exceptions.map((item: unknown): JSONValue => {
        if (!item || typeof item !== "object" || Array.isArray(item)) {
          return item as JSONValue;
        }

        const titleItem: JSONObject = { ...(item as JSONObject) };

        for (const [key, value] of Object.entries(titleItem)) {
          if (
            typeof value === "string" &&
            !EXCEPTION_TEMPLATE_LINK_FIELDS.includes(key)
          ) {
            titleItem[key] = MonitorTemplateUtil.toTitleLine(value);
          }
        }

        return titleItem;
      }),
    };
  }

  /**
   * The storage map a description or remediation notes template renders
   * against.
   *
   * Those are Markdown, shown on the dashboard, in email and in the
   * record's Slack and Microsoft Teams channels, and almost every value in
   * the map is what the monitored system sent: a response body or header,
   * an incoming request or email, a certificate's fields, a device's SNMP
   * values, a series' labels. Each such text - every string anywhere in the
   * map, and every key, since {{responseBody}} places a whole object as
   * JSON - is neutralized (FeedMarkdown.reportedValue): wherever the template
   * places it, in a sentence or inside the author's own code span or block,
   * it reads exactly as sent, and no renderer finds a mention, a link, an
   * image, a diagram or an HTML tag in it. Numbers and booleans stay what
   * they are, and a date is its ISO text, as VMUtil.deepFind reads the map.
   *
   * A title renders against buildTitleStorageMap instead: a title is plain
   * text, which every place that shows it escapes as such.
   */
  public static buildMarkdownStorageMap(data: {
    storageMap: JSONObject;
  }): JSONObject {
    // As VMUtil.deepFind reads it: plain JSON, a Date as its ISO text.
    const plainStorageMap: JSONObject = JSON.parse(
      JSON.stringify(data.storageMap),
    ) as JSONObject;

    const markdownStorageMap: JSONObject = {};

    for (const [key, value] of Object.entries(plainStorageMap)) {
      markdownStorageMap[key] = MarkdownTemplateStorageMapKeys.has(key)
        ? value
        : MonitorTemplateUtil.neutralizeReportedValue(value);
    }

    return markdownStorageMap;
  }

  /*
   * The description map of each storage map, built once, and only when a
   * template places a value (processMarkdownTemplateString). Weak, so a
   * map goes with the storage map it was built from.
   */
  private static markdownStorageMaps: WeakMap<JSONObject, JSONObject> =
    new WeakMap<JSONObject, JSONObject>();

  /**
   * Replace {{var}} placeholders in a description or remediation notes
   * template - Markdown - with the values as buildMarkdownStorageMap places
   * them. A template that places no value is returned as it is, without
   * building the map; a storage map that several templates render against -
   * a description and remediation notes - has it built once.
   */
  public static processMarkdownTemplateString(data: {
    value: string | undefined;
    storageMap: JSONObject;
  }): string {
    if (!data.value) {
      return "";
    }

    // Nothing to place: VMUtil replaces only between "{{" and "}}".
    if (!data.value.includes("{{")) {
      return data.value;
    }

    let markdownStorageMap: JSONObject | undefined =
      MonitorTemplateUtil.markdownStorageMaps.get(data.storageMap);

    if (!markdownStorageMap) {
      markdownStorageMap = MonitorTemplateUtil.buildMarkdownStorageMap({
        storageMap: data.storageMap,
      });
      MonitorTemplateUtil.markdownStorageMaps.set(
        data.storageMap,
        markdownStorageMap,
      );
    }

    return MonitorTemplateUtil.processTemplateString({
      value: data.value,
      storageMap: markdownStorageMap,
    });
  }

  // Every string in `value` neutralized, object keys included.
  private static neutralizeReportedValue(value: JSONValue): JSONValue {
    if (typeof value === "string") {
      return FeedMarkdown.reportedValue(value);
    }

    if (Array.isArray(value)) {
      return value.map((item: JSONValue): JSONValue => {
        return MonitorTemplateUtil.neutralizeReportedValue(item);
      });
    }

    if (value !== null && typeof value === "object") {
      const neutralized: JSONObject = {};

      for (const [key, item] of Object.entries(value as JSONObject)) {
        const neutralizedKey: string = FeedMarkdown.reportedValue(key);

        // Two keys that read the same: the first one wins, as in JSON.
        if (Object.prototype.hasOwnProperty.call(neutralized, neutralizedKey)) {
          continue;
        }

        /*
         * Defined, not assigned: a reported "__proto__" key is a property
         * like any other, as JSON.parse made it - assigning it would swap
         * the copy's prototype and drop the key.
         */
        Object.defineProperty(neutralized, neutralizedKey, {
          value: MonitorTemplateUtil.neutralizeReportedValue(item),
          enumerable: true,
          writable: true,
          configurable: true,
        });
      }

      return neutralized;
    }

    return value;
  }

  /*
   * `text` as one line of at most MaxEmailValueLengthInTitle characters,
   * ending in "..." when it was cut. Line breaks and runs of whitespace - a
   * body's paragraphs, a folded header - become one space.
   */
  private static toTitleLine(text: string): string {
    const line: string = text.replace(/\s+/g, " ").trim();

    if (line.length <= MaxEmailValueLengthInTitle) {
      return line;
    }

    let end: number = MaxEmailValueLengthInTitle - TitleEllipsis.length;

    // Never end on the first half of a surrogate pair, such as an emoji.
    const lastCharCode: number = line.charCodeAt(end - 1);

    if (lastCharCode >= 0xd800 && lastCharCode <= 0xdbff) {
      end -= 1;
    }

    return `${line.slice(0, end)}${TitleEllipsis}`;
  }

  /*
   * `value` - a Date, or the text a stored email's Date became - as an ISO
   * 8601 timestamp in UTC. "" when there is none, and when it is not a date
   * at all, so one unreadable timestamp cannot cost a template the email's
   * other variables.
   */
  private static toTimestamp(value: Date | undefined): string {
    try {
      return OneUptimeDate.toString(value);
    } catch (err) {
      logger.error(err);
      return "";
    }
  }

  /**
   * Replace {{var}} placeholders in the given string with values from the storage map.
   */
  public static processTemplateString(data: {
    value: string | undefined;
    storageMap: JSONObject;
  }): string {
    try {
      const { value, storageMap } = data;

      if (!value) {
        return "";
      }

      let replaced: string = VMUtil.replaceValueInPlace(
        storageMap,
        value,
        false,
      );
      replaced =
        replaced !== undefined && replaced !== null ? `${replaced}` : "";

      logger.debug(`Original Value: ${data.value}`);
      logger.debug(`Replaced Value: ${replaced}`);

      return replaced;
    } catch (err) {
      logger.error(err);
      return data.value || "";
    }
  }
}
