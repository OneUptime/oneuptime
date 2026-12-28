import MonitorType, {
  MonitorTypeHelper,
} from "../../../Types/Monitor/MonitorType";
import { translateTemplate } from "../../Utils/TranslateTemplate";
import {
  TemplateVariable as EditorTemplateVariable,
  TemplateVariableGroup as EditorTemplateVariableGroup,
  TemplateVariableGroups,
} from "../../../Types/Template/TemplateVariable";

export interface TemplateVariable {
  /** The placeholder users type, e.g. "monitorName" → renders as {{monitorName}}. */
  key: string;
  /** One-line explanation of what the variable resolves to at render time. */
  description: string;
  /** Example rendered value, shown in the "Example" column so users can picture the output. */
  example?: string | undefined;
}

export interface TemplateVariableGroup {
  title: string;
  description?: string | undefined;
  variables: Array<TemplateVariable>;
}

/**
 * Single source of truth for the variables available to incident/alert
 * template strings (`{{…}}`), mirroring what
 * `MonitorTemplateUtil.buildTemplateStorageMap` exposes on the server.
 *
 * Grouped by monitor type so the template-variables modal can render a
 * categorized, skimmable list that matches the actual monitor the user
 * is editing — users don't see SSL fields while configuring a Metric
 * monitor, and vice versa.
 *
 * Keep in sync with `Common/Server/Utils/Monitor/MonitorTemplateUtil.ts`.
 */
export default class TemplateVariablesCatalog {
  public static getVariables(input: {
    monitorType: MonitorType;
    /**
     * Attribute keys the user has configured on the metric query
     * (e.g. ["host.name", "region"]). For a monitor evaluated as metric
     * series (MonitorTypeHelper.isMetricBackedMonitor), these become
     * per-series template variables — one incident fires per unique value
     * combination, and each incident can reference the label values via
     * `{{host.name}}` etc.
     */
    seriesAttributeKeys?: Array<string> | undefined;
  }): Array<TemplateVariableGroup> {
    const groups: Array<TemplateVariableGroup> = [];

    groups.push(TemplateVariablesCatalog.monitorIdentityGroup());
    groups.push(TemplateVariablesCatalog.seriesContextGroup());

    const perTypeGroup: TemplateVariableGroup | null =
      TemplateVariablesCatalog.perTypeGroup(input.monitorType);
    if (perTypeGroup) {
      groups.push(perTypeGroup);
    }

    // The same list MonitorTemplateUtil sets {{metricName}} and the labels for.
    if (MonitorTypeHelper.isMetricBackedMonitor(input.monitorType)) {
      groups.push(
        TemplateVariablesCatalog.seriesLabelsGroup(input.seriesAttributeKeys),
      );
    }

    /*
     * A Logs monitor's Group By. Listed only when the monitor is grouped:
     * an ungrouped log monitor has no group values to place.
     */
    if (
      input.monitorType === MonitorType.Logs &&
      (input.seriesAttributeKeys || []).length > 0
    ) {
      groups.push(
        TemplateVariablesCatalog.logGroupValuesGroup(
          input.seriesAttributeKeys || [],
        ),
      );
    }

    return groups;
  }

  /**
   * The same variables as a template editor offers them (Markdown editor,
   * text field): the monitor criteria's incident and alert descriptions and
   * remediation notes list them under the editor and behind its Insert
   * variable button. Same groups, same order, same examples.
   */
  public static getTemplateVariableGroups(input: {
    monitorType: MonitorType;
    seriesAttributeKeys?: Array<string> | undefined;
  }): TemplateVariableGroups {
    return TemplateVariablesCatalog.getVariables(input).map(
      (group: TemplateVariableGroup): EditorTemplateVariableGroup => {
        return {
          title: group.title,
          description: group.description,
          variables: group.variables.map(
            (variable: TemplateVariable): EditorTemplateVariable => {
              return {
                name: variable.key,
                description: variable.description,
                example: variable.example,
              };
            },
          ),
        };
      },
    );
  }

  private static monitorIdentityGroup(): TemplateVariableGroup {
    return {
      title: "Monitor",
      description:
        "Identity of the monitor that triggered the incident or alert.",
      variables: [
        {
          key: "monitorName",
          description: "Human-readable name of the monitor.",
          example: "Production API",
        },
        {
          key: "monitorId",
          description: "UUID of the monitor.",
          example: "a0f78958-da0a-4775-9fd9-c9fc63d3456f",
        },
      ],
    };
  }

  /**
   * Ready-made renderings of the breaching series' identity.
   *
   * Listed for EVERY monitor type, not just the grouped ones, because
   * `MonitorTemplateUtil` defines them unconditionally - they resolve to
   * an empty string on a monitor with no group-by rather than leaving a
   * `{{...}}` placeholder in the rendered title. That is the whole reason
   * they exist: `{{resource.k8s.pod.name}}` is only safe in a template
   * that is certain to be grouped by that attribute, whereas
   * `{{seriesResourceSuffix}}` is safe anywhere.
   */
  private static seriesContextGroup(): TemplateVariableGroup {
    return {
      title: "Affected Resource",
      description:
        "The specific pod / container / host / mount that breached. Resolves to an empty string on a monitor with no Group By, so these are safe to use in any title or description.",
      variables: [
        {
          key: "seriesResourceSuffix",
          description:
            "The identity, prefixed with a separator, for appending to a title. Empty when the monitor is not grouped.",
          example: " - Pod: checkout-7d9f-2xk | Namespace: prod",
        },
        {
          key: "seriesResourceSummary",
          description:
            "The same identity with no leading separator, for use mid-sentence.",
          example: "Pod: checkout-7d9f-2xk | Namespace: prod",
        },
        {
          key: "seriesResourceBlock",
          description:
            "Every label the series carries, as a markdown list. Best in a description rather than a title.",
        },
        {
          key: "seriesDebugCommands",
          description:
            "Read-only commands for this exact resource (kubectl / docker / df ...), already filled in, as a markdown list.",
        },
      ],
    };
  }

  private static seriesLabelsGroup(
    attributeKeys: Array<string> | undefined,
  ): TemplateVariableGroup {
    const keys: Array<string> = attributeKeys || [];

    if (keys.length === 0) {
      return {
        title: "Series Labels (per-host / per-container)",
        description:
          "When you configure 'Group By' attributes on the metric query, this monitor fires one incident per unique group (e.g. one per host). Each group's label values become template variables here. Add attributes under 'Group By' to see variables.",
        variables: [],
      };
    }

    return {
      title: "Series Labels (per-host / per-container)",
      description:
        "One incident fires per unique combination of these values. Reference the triggering series' values in titles, descriptions, and remediation notes.",
      variables: keys.map((key: string): TemplateVariable => {
        return {
          key,
          description: translateTemplate(
            "Value of `{{key}}` for the series that breached the threshold.",
            { key: key },
          ),
          example:
            key === "host.name"
              ? "prod-db-01"
              : key === "resource.k8s.container.name"
                ? "mariadb"
                : undefined,
        };
      }),
    };
  }

  /*
   * The values a grouped Logs monitor's alert or incident was raised for,
   * under their attribute keys - the same series labels a grouped metric
   * monitor exposes, so `{{con_name}}` resolves exactly like `{{host.name}}`.
   */
  private static logGroupValuesGroup(
    attributeKeys: Array<string>,
  ): TemplateVariableGroup {
    return {
      title: "Group Values (one alert per group)",
      description:
        "This monitor raises one incident or alert per distinct combination of these attribute values. Reference the group's values in titles, descriptions, and remediation notes.",
      variables: attributeKeys.map((key: string): TemplateVariable => {
        return {
          key,
          description: translateTemplate(
            "Value of `{{key}}` for the group of logs that met the criteria. Empty when those logs did not carry it.",
            { key: key },
          ),
        };
      }),
    };
  }

  /*
   * A metric a monitor of this type reads, for {{metricName}}'s Example
   * column. An IoT Device monitor reads what the IoT agent sends, such as the
   * Device Offline template's iot_device_up, never a container's metrics.
   */
  private static exampleMetricName(monitorType: MonitorType): string {
    return monitorType === MonitorType.IoTDevice
      ? "iot_device_up"
      : "container.cpu.time";
  }

  private static perTypeGroup(
    monitorType: MonitorType,
  ): TemplateVariableGroup | null {
    if (MonitorTypeHelper.isMetricBackedMonitor(monitorType)) {
      return {
        title: "Metric",
        variables: [
          {
            key: "metricName",
            description:
              "The name of the metric the monitor's first query reads.",
            example: TemplateVariablesCatalog.exampleMetricName(monitorType),
          },
        ],
      };
    }

    switch (monitorType) {
      case MonitorType.API:
      case MonitorType.Website:
        return {
          title: "Response",
          description:
            "Details of the HTTP response from the monitored endpoint.",
          variables: [
            {
              key: "isOnline",
              description: "True if the endpoint responded successfully.",
              example: "true",
            },
            {
              key: "responseStatusCode",
              description: "HTTP status code returned.",
              example: "503",
            },
            {
              key: "responseTimeInMs",
              description: "Round-trip response time in milliseconds.",
              example: "812",
            },
            {
              key: "responseBody",
              description:
                "Parsed response body. Use dot paths like `{{responseBody.data.status}}` for JSON responses.",
              example: '{"status":"degraded"}',
            },
            {
              key: "responseHeaders",
              description:
                "Response headers. Use `{{responseHeaders.content-type}}` for a specific header.",
            },
          ],
        };

      case MonitorType.IncomingRequest:
        return {
          title: "Incoming Request",
          variables: [
            {
              key: "requestMethod",
              description: "HTTP method of the incoming request.",
              example: "POST",
            },
            {
              key: "requestBody",
              description:
                "Parsed request body. Use dot paths like `{{requestBody.event.type}}`.",
            },
            {
              key: "requestHeaders",
              description: "Request headers.",
            },
            {
              key: "incomingRequestReceivedAt",
              description: "Timestamp the request was received.",
            },
          ],
        };

      /*
       * The cap in the description is MaxEmailValueLengthInTitle
       * (Common/Server/Utils/Monitor/MonitorTemplateUtil.ts).
       */
      case MonitorType.IncomingEmail:
        return {
          title: "Incoming Email",
          description:
            "The email that triggered the incident or alert. A scheduled check for missing email uses the last email received. In a title, each value is cut to one line of at most 150 characters.",
          variables: [
            {
              key: "emailSubject",
              description: "Subject of the email.",
              example: "[FAILED] Nightly backup",
            },
            {
              key: "emailFrom",
              description: "Sender's email address.",
              example: "alerts@example.com",
            },
            {
              key: "emailTo",
              description:
                "Who the email was sent to. This monitor's own address is masked.",
              example: "monitor-[REDACTED]@inbound.example.com",
            },
            {
              key: "emailBody",
              description: "Plain text body of the email.",
            },
            {
              key: "emailReceivedAt",
              description:
                "When the email was received. Empty until the first email arrives.",
              example: "2026-07-14T09:55:00.000Z",
            },
          ],
        };

      case MonitorType.Ping:
      case MonitorType.IP:
      case MonitorType.Port:
        return {
          title: "Connectivity",
          variables: [
            {
              key: "isOnline",
              description: "True if the target responded.",
              example: "false",
            },
            {
              key: "responseTimeInMs",
              description: "Response time in milliseconds.",
              example: "42",
            },
            {
              key: "isTimeout",
              description: "True if the check timed out.",
            },
            {
              key: "failureCause",
              description: "Reason the check failed, if any.",
              example: "Connection refused",
            },
          ],
        };

      case MonitorType.SSLCertificate:
        return {
          title: "SSL Certificate",
          variables: [
            {
              key: "commonName",
              description: "Common name (CN) of the certificate.",
              example: "*.example.com",
            },
            { key: "organization", description: "Issuing organization." },
            { key: "organizationalUnit", description: "Organizational unit." },
            { key: "locality", description: "Locality (city)." },
            { key: "state", description: "State / region." },
            { key: "country", description: "Country code." },
            {
              key: "expiresAt",
              description: "Certificate expiration date.",
              example: "2026-07-14T00:00:00.000Z",
            },
            { key: "createdAt", description: "Issue date." },
            {
              key: "isSelfSigned",
              description: "True if the certificate is self-signed.",
            },
            { key: "serialNumber", description: "Serial number." },
            { key: "fingerprint", description: "SHA-1 fingerprint." },
            { key: "fingerprint256", description: "SHA-256 fingerprint." },
            {
              key: "isOnline",
              description: "True if the SSL endpoint responded.",
            },
            {
              key: "failureCause",
              description: "Reason the SSL check failed, if any.",
            },
          ],
        };

      case MonitorType.Server:
        return {
          title: "Server Metrics",
          description: "Basic host metrics reported by the OneUptime agent.",
          variables: [
            {
              key: "hostname",
              description: "Host name reported by the agent.",
              example: "web-03.prod",
            },
            {
              key: "cpuUsagePercent",
              description: "Current CPU usage, 0-100.",
              example: "87",
            },
            { key: "cpuCores", description: "Number of CPU cores." },
            {
              key: "memoryUsagePercent",
              description: "Current memory usage, 0-100.",
              example: "74",
            },
            {
              key: "memoryFreePercent",
              description: "Free memory percentage.",
            },
            {
              key: "memoryTotalBytes",
              description: "Total memory on the host.",
            },
            {
              key: "diskMetrics",
              description:
                "Array of disks with {diskPath, usagePercent, freePercent, totalBytes}. Iterate with Handlebars or index: `{{diskMetrics.0.usagePercent}}`.",
            },
            {
              key: "processes",
              description:
                "Array of {pid, name, command} for tracked processes.",
            },
            { key: "requestReceivedAt", description: "Heartbeat timestamp." },
            {
              key: "failureCause",
              description: "Failure reason if the heartbeat failed.",
            },
          ],
        };

      case MonitorType.CustomJavaScriptCode:
        return {
          title: "Custom Code",
          variables: [
            {
              key: "result",
              description:
                "Return value of your script. Dot-accessible if it's an object: `{{result.status}}`.",
            },
            {
              key: "executionTimeInMs",
              description: "Script runtime in milliseconds.",
            },
            {
              key: "scriptError",
              description: "Runtime error message, if any.",
            },
            {
              key: "logMessages",
              description: "Array of `console.log` output from the script.",
            },
            {
              key: "failureCause",
              description: "High-level failure reason.",
            },
          ],
        };

      case MonitorType.SyntheticMonitor:
        return {
          title: "Synthetic Monitor",
          description:
            "One entry per browser × screen-size run. Use `{{syntheticResponses.0.scriptError}}` or a `{{#each syntheticResponses}}` loop.",
          variables: [
            {
              key: "syntheticResponses",
              description:
                "Array of {result, scriptError, executionTimeInMs, logMessages, screenshots, browserType, screenSizeType} — one per run.",
            },
            {
              key: "failureCause",
              description: "Overall failure reason if all runs failed.",
            },
          ],
        };

      case MonitorType.NetworkDevice:
        return {
          title: "Network Device (SNMP)",
          variables: [
            {
              key: "isOnline",
              description: "True if the SNMP agent responded.",
            },
            {
              key: "responseTimeInMs",
              description: "Response time in milliseconds.",
            },
            {
              key: "isTimeout",
              description: "True if the SNMP request timed out.",
            },
            {
              key: "failureCause",
              description: "Failure reason.",
            },
            {
              key: "oidResponses",
              description:
                "Array of {oid, name, value, type}. Each named OID is also exposed directly — e.g. a `.sysUpTime` OID resolves as `{{sysUpTime}}`.",
            },
            {
              key: "sysName",
              description: "Device name from the SNMP system group.",
              example: "core-switch-01",
            },
            {
              key: "sysDescr",
              description: "Device description from the SNMP system group.",
              example: "Cisco IOS Software, C2960X ...",
            },
            {
              key: "sysObjectId",
              description:
                "Vendor's registered enterprise OID — the device fingerprint.",
              example: "1.3.6.1.4.1.9.1.716",
            },
            {
              key: "sysLocation",
              description: "Device location from the SNMP system group.",
              example: "DC1 Rack 42",
            },
            {
              key: "downInterfaces",
              description:
                "Array of {name, alias, interfaceIndex} for interfaces that are administratively up but operationally down. Requires interface monitoring. Use `{{downInterfaces.0.name}}` or a `{{#each downInterfaces}}` loop.",
              example: '[{"name":"Gi0/1","alias":"uplink","interfaceIndex":1}]',
            },
            {
              key: "interfacesTotal",
              description:
                "Total number of interfaces walked. Requires interface monitoring.",
              example: "48",
            },
            {
              key: "interfacesUp",
              description:
                "Number of interfaces that are administratively and operationally up.",
              example: "46",
            },
            {
              key: "interfacesDown",
              description:
                "Number of interfaces that are administratively up but operationally down.",
              example: "2",
            },
            {
              key: "interfaceWalkFailure",
              description:
                "Error message when the interface walk failed, empty otherwise.",
            },
            {
              key: "trapOid",
              description:
                "Trap OID — only set when this check was triggered by an SNMP trap.",
              example: "1.3.6.1.6.3.1.1.5.3",
            },
            {
              key: "trapSourceIp",
              description:
                "Source IP address the trap was received from — only set on trap-triggered checks.",
              example: "10.0.0.1",
            },
            {
              key: "trapVarbinds",
              description:
                "Array of {oid, value} varbinds carried by the trap — only set on trap-triggered checks.",
            },
            {
              key: "trapInterface",
              description:
                "The interface a trap is about - a link trap's, or an RMON alarm's (an MDS port-monitor alarm): the name the trap carries, else the name the device's last walk recorded for its index.",
              example: "fc1/5",
            },
            {
              key: "trapAlarmCounter",
              description:
                "For an RMON alarm trap (risingAlarm, hcRisingAlarm and their falling twins): the counter that crossed its threshold.",
              example: "Credit loss",
            },
            {
              key: "trapAlarmValue",
              description:
                "For an RMON alarm trap: the counter's value when it crossed the threshold.",
              example: "3",
            },
            {
              key: "trapAlarmThreshold",
              description: "For an RMON alarm trap: the threshold it crossed.",
              example: "1",
            },
            {
              key: "trapAlarmDirection",
              description:
                "For an RMON alarm trap: rising, or falling back below the threshold.",
              example: "rising",
            },
            {
              key: "tables.<key>.rowCount",
              description:
                "Rows walked in one of the device's SNMP tables, by the table's key.",
              example: "{{tables.ipsec_tunnels.rowCount}}",
            },
            {
              key: "tables.<key>.unhealthyRows",
              description:
                "Rows whose status is outside the table's healthy values, each with name, index and values.<column>. Use `{{tables.ipsec_tunnels.unhealthyRows.0.name}}`, or unhealthyRowCount for how many.",
            },
            {
              key: "tables.<key>.rows",
              description:
                "Every walked row (up to 50), each with name, index and values.<column> - column names lower-cased with spaces as underscores.",
            },
            {
              key: "snmpTable",
              description:
                "The SNMP table a per-row alert is about - only set when the criteria's Row is *.",
              example: "IPsec Tunnels",
            },
            {
              key: "snmpTableRow",
              description:
                "The row a per-row alert is about - a tunnel, a radio, a neighbour.",
              example: "HQ-Branch1",
            },
          ],
        };

      case MonitorType.DNS:
        return {
          title: "DNS",
          variables: [
            { key: "isOnline", description: "True if the DNS query resolved." },
            { key: "responseTimeInMs", description: "Query time." },
            { key: "isTimeout", description: "True if the query timed out." },
            { key: "isDnssecValid", description: "DNSSEC validation result." },
            { key: "failureCause", description: "Failure reason." },
            {
              key: "records",
              description: "Array of {type, value, ttl}.",
            },
            {
              key: "recordValues",
              description: "Flat array of record values for quick display.",
            },
          ],
        };

      case MonitorType.Domain:
        return {
          title: "Domain",
          variables: [
            {
              key: "isOnline",
              description: "True if the registration lookup succeeded.",
            },
            { key: "domainName", description: "Domain queried." },
            {
              key: "lookupMethod",
              description: "Protocol that answered - RDAP or WHOIS.",
            },
            { key: "registrar", description: "Registrar name." },
            { key: "createdDate", description: "Domain registration date." },
            {
              key: "updatedDate",
              description: "Last change to the registration.",
            },
            { key: "expiresDate", description: "Expiration date." },
            { key: "nameServers", description: "Array of nameservers." },
            { key: "domainStatus", description: "EPP status codes." },
            { key: "dnssec", description: "DNSSEC status." },
            { key: "responseTimeInMs", description: "Lookup time." },
            { key: "failureCause", description: "Failure reason." },
          ],
        };

      case MonitorType.DNSSEC:
        return {
          title: "DNSSEC",
          variables: [
            {
              key: "isOnline",
              description: "True if the DNSSEC check completed.",
            },
            { key: "domainName", description: "Zone queried." },
            {
              key: "isZoneSigned",
              description: "True if any DNSKEY records exist for the zone.",
            },
            {
              key: "isParentDsPresent",
              description: "True if DS records exist at the parent zone.",
            },
            {
              key: "isChainValid",
              description:
                "True if DNSKEY, DS, RRSIG, and resolver AD-flag all check out.",
            },
            {
              key: "resolverConsensusAd",
              description:
                "True if every configured resolver returned the AD flag.",
            },
            {
              key: "isNameserverConsistent",
              description:
                "True if every authoritative nameserver returned the same SOA serial.",
            },
            {
              key: "earliestSignatureExpiration",
              description: "Earliest RRSIG expiration timestamp (ISO).",
            },
            {
              key: "daysUntilSignatureExpiry",
              description: "Days until the earliest RRSIG expires.",
            },
            { key: "dnskeyCount", description: "Number of DNSKEY records." },
            {
              key: "dsRecordCount",
              description: "Number of DS records at the parent.",
            },
            { key: "rrsigCount", description: "Number of RRSIG records seen." },
            { key: "responseTimeInMs", description: "Total check duration." },
            { key: "failureCause", description: "Failure reason." },
          ],
        };

      case MonitorType.NTP:
        return {
          title: "NTP",
          variables: [
            {
              key: "isOnline",
              description: "True if the time server answered.",
              example: "true",
            },
            {
              key: "isSynchronized",
              description:
                "True if it answered at stratum 1 to 15 without the leap alarm.",
              example: "false",
            },
            {
              key: "stratum",
              description:
                "Stratum the server reported: 1 is a primary server, 16 is not synchronized, 0 is a kiss-o'-death.",
              example: "2",
            },
            {
              key: "clockOffsetInMs",
              description:
                "How far the server's clock is from the probe's, in milliseconds. Positive is ahead, negative behind.",
              example: "-12.4",
            },
            {
              key: "referenceId",
              description:
                "What the server synchronizes to: a source such as GPS at stratum 1, or its upstream server's address.",
              example: "GPS",
            },
            {
              key: "leapIndicator",
              description:
                "0 to 2 is fine; 3 means the server says its clock is not synchronized.",
              example: "0",
            },
            {
              key: "kissCode",
              description:
                "With stratum 0, the kiss code the server sent instead of the time.",
              example: "RATE",
            },
            {
              key: "responseTimeInMs",
              description: "Time from the request to the reply.",
              example: "18",
            },
            {
              key: "roundTripDelayInMs",
              description:
                "Network round trip of the exchange, without the server's own time.",
            },
            {
              key: "rootDelayInMs",
              description: "Round trip from the server to its reference clock.",
            },
            {
              key: "rootDispersionInMs",
              description: "The server's own estimate of its maximum error.",
            },
            {
              key: "serverTime",
              description: "The server's time when it sent the reply.",
              example: "2026-07-14T09:55:00.000Z",
            },
            {
              key: "referenceTime",
              description: "When the server's clock was last set or corrected.",
            },
            {
              key: "serverAddress",
              description: "The address the request went to.",
              example: "192.0.2.10",
            },
            { key: "port", description: "The UDP port the request went to." },
            {
              key: "isTimeout",
              description: "True if no reply came before the timeout.",
            },
            {
              key: "failureCause",
              description:
                "Why the server did not answer, or is not synchronized.",
            },
          ],
        };

      case MonitorType.Database:
        return {
          title: "Database Health",
          variables: [
            {
              key: "isOnline",
              description: "True if the database accepted the connection.",
            },
            {
              key: "responseTimeInMs",
              description: "Time to connect and run the baseline query.",
            },
            { key: "failureCause", description: "Failure reason." },
            {
              key: "connectionError",
              description:
                "Connection error, when the database was unreachable.",
            },
            {
              key: "engineVersion",
              description: "Version string the database server reported.",
            },
            {
              key: "collectedGroups",
              description: "Metric groups that produced values on this check.",
            },
            {
              key: "unavailableGroups",
              description:
                "Array of {group, reason, message, remediation} for groups that produced nothing.",
            },
            {
              key: "collectionIssueSummary",
              description:
                "One-line summary of the unavailable groups - empty when everything was collected.",
            },
            {
              key: "metrics",
              description:
                "Collected values keyed by metric name. A metric that was not collected is absent.",
            },
          ],
        };

      case MonitorType.ExternalStatusPage:
        return {
          title: "External Status Page",
          variables: [
            {
              key: "overallStatus",
              description: "Overall status reported by the status page.",
              example: "major_outage",
            },
            {
              key: "activeIncidentCount",
              description:
                "Number of active incidents on the status page that affect what this monitor watches.",
              example: "1",
            },
            {
              key: "componentStatuses",
              description: "Array of {name, status, description, groupName}.",
            },
            {
              key: "provider",
              description:
                "Detected provider (Atlassian Statuspage, incident.io, OneUptime Status Page, RSS, Atom).",
            },
            {
              key: "componentGroup",
              description: "Component group this monitor is scoped to, if any.",
            },
            {
              key: "componentName",
              description:
                "Components this monitor watches, separated by commas, if any.",
              example: "Git Operations, Pull Requests",
            },
            {
              key: "componentNames",
              description:
                "The same components as a list, for a template that repeats a line for each of them.",
              example: '["Git Operations", "Pull Requests"]',
            },
            {
              key: "isOnline",
              description: "True if the status page responded.",
            },
            { key: "responseTimeInMs", description: "Fetch time." },
            { key: "failureCause", description: "Failure reason." },
          ],
        };

      /*
       * What ExceptionMonitorTemplateExceptions reads for a record whose
       * templates name {{exceptions}} (#12517): the first exception's fields
       * ready to copy, and the list itself for a loop.
       */
      case MonitorType.Exceptions:
        return {
          title: "Exceptions",
          description:
            "The exceptions the incident or alert is about, at most 5, the most occurrences first: the new or regressed ones when its criteria checks for those, otherwise the ones the monitor counted. Use `{{exceptions[0].message}}` for the first, or a `{{#each exceptions}}` loop for every one.",
          variables: [
            {
              key: "exceptionCount",
              description:
                "How many exceptions the monitor counted in its window.",
              example: "42",
            },
            {
              key: "exceptions",
              description:
                "Array of {type, message, stackTrace, serviceName, environment, occurrenceCount, url}, one per exception.",
            },
            {
              key: "exceptions[0].type",
              description: "The exception's type.",
              example: "TypeError",
            },
            {
              key: "exceptions[0].message",
              description: "The exception's message, up to 1,000 characters.",
              example: "Cannot read properties of undefined (reading 'id')",
            },
            {
              key: "exceptions[0].serviceName",
              description: "The service that reported the exception.",
              example: "checkout-api",
            },
            {
              key: "exceptions[0].environment",
              description:
                "The environment of the exception's latest occurrence, when it reported one.",
              example: "production",
            },
            {
              key: "exceptions[0].occurrenceCount",
              description:
                "How many times the exception happened in the window.",
              example: "17",
            },
            {
              key: "exceptions[0].url",
              description: "The link to the exception's page in OneUptime.",
            },
            {
              key: "exceptions[0].stackTrace",
              description:
                "The exception's stack trace, its first and last lines when it is long. Best in a description.",
            },
          ],
        };

      case MonitorType.ProbeStatus:
        return {
          title: "Probe Status",
          description:
            "The probes this monitor watches, as the check that opened the incident or alert found them. A probe is disconnected when nothing has been heard from it for three minutes.",
          variables: [
            {
              key: "disconnectedProbeNames",
              description:
                "The names of the disconnected probes, separated by commas.",
              example: "EU Probe",
            },
            {
              key: "disconnectedProbeCount",
              description: "How many of the probes are disconnected.",
              example: "1",
            },
            {
              key: "connectedProbeNames",
              description:
                "The names of the connected probes, separated by commas.",
              example: "US Probe, Asia Probe",
            },
            {
              key: "connectedProbeCount",
              description: "How many of the probes are connected.",
              example: "2",
            },
            {
              key: "behindProbeNames",
              description:
                "The names of the connected probes that are behind, separated by commas.",
              example: "US Probe",
            },
            {
              key: "behindProbeCount",
              description: "How many of the probes are behind.",
              example: "1",
            },
            {
              key: "probeStatusSummary",
              description:
                "One sentence naming the disconnected probes, or the ones behind, or saying that every probe is connected.",
              example: "1 of 3 probes is disconnected: EU Probe.",
            },
            {
              key: "probes",
              description:
                "Array of {probeName, isConnected, isBehind, isGlobalProbe, lastAliveAt}.",
            },
          ],
        };

      default:
        return null;
    }
  }
}
