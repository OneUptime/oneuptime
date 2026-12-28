import NormalizedSecurityEvent from "../../../Types/SecurityEvent/NormalizedSecurityEvent";
import { isDatabaseServerLogLine } from "./DatabaseServerLogLine";
import AzureActivityLogParser, {
  AZURE_PREFILTER_WORDS,
} from "./AzureActivityLogParser";
import AzureResourceLogParser, {
  AZURE_RESOURCE_LOG_PREFILTER_GROUPS,
  AzureResourceLogPrefilterGroup,
} from "./AzureResourceLogParser";
import CloudTrailLogParser from "./CloudTrailLogParser";
import GoogleCloudAuditLogParser, {
  AUDIT_LOG_TYPE_MARKER,
  GOOGLE_AUDIT_FILTERED_LOG_MARKERS,
  GOOGLE_AUDIT_REFUSAL_MARKERS,
} from "./GoogleCloudAuditLogParser";
import KubernetesAuditLogParser from "./KubernetesAuditLogParser";
import OpenStackAuditLogParser, {
  OPENSTACK_AUDIT_PREFILTER_REQUIRES,
  OPENSTACK_AUDIT_PREFILTER_WORDS,
} from "./OpenStackAuditLogParser";
import SecurityDeviceLogParser, {
  SECURITY_DEVICE_PREFILTER_WORDS,
} from "./SecurityDeviceLogParser";
import { SecurityLogLine } from "./SecurityLogLine";
import CiscoAsaLogParser, {
  CISCO_ASA_PREFILTER_GROUPS,
} from "./CiscoAsaLogParser";
import FortiGateLogParser, {
  FORTIGATE_PREFILTER_GROUPS,
} from "./FortiGateLogParser";
import {
  HAPROXY_NO_CONTENT_STATUS_WORDS,
  HAPROXY_REFUSED_STATUS_WORDS,
} from "./HaproxyLogFormat";
import PaloAltoLogParser, {
  PALO_ALTO_PREFILTER_GROUPS,
} from "./PaloAltoLogParser";
import SshLogParser, { SSH_AUTHENTICATION_METHODS } from "./SshLogParser";
import SudoLogParser from "./SudoLogParser";
import WebAttackLogParser, { WEB_ATTACK_MARKERS } from "./WebAttackLogParser";
import {
  REFUSED_STATUS_LOG_WORDS,
  SENSITIVE_FILE_PROBE_WORDS,
  SENSITIVE_FILE_SECRET_WORDS,
  SERVED_STATUS_LOG_WORDS,
} from "../SensitiveFileProbe";
import WindowsEventLogParser, {
  WINDOWS_PREFILTER_GROUPS,
  WindowsPrefilterGroup,
} from "./WindowsEventLogParser";

/*
 * Reads one log line for the security records OneUptime recognizes
 * (SecurityLogFormat) and returns the security events it holds: none for
 * almost every line, one for a sign-in or an audit record, and several for
 * a CloudTrail file of records.
 *
 * The parsers are tried from the most specific shape to the least: a JSON
 * audit, CloudTrail, Google Cloud audit, Azure or OpenStack record, then a
 * Windows event, then a security product's CEF or LEEF record, then a firewall's
 * own syslog (Palo Alto Networks, FortiGate, Cisco ASA), then SSH and sudo
 * lines, and last an attack string in a request. A line is one kind of
 * record, so the first parser that reads it wins - a WAF's CEF record of
 * an attack is one event, never a second one for the attack string in it.
 * A database server's own line is none of these: what it holds is the
 * queries clients sent it (DatabaseServerLogLine).
 */

type LogLineParser = (line: SecurityLogLine) => Array<NormalizedSecurityEvent>;

const PARSERS: ReadonlyArray<LogLineParser> = [
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return KubernetesAuditLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return CloudTrailLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return GoogleCloudAuditLogParser.parse(line);
  },
  /*
   * Azure's exports: the Activity Log's and Entra ID's records, and a
   * resource's own audit log - a key vault's, a storage account's, Azure
   * SQL's (#10110). One batch can hold records of each kind, so both read
   * every line, each its own categories, and one record is never both.
   */
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return [
      ...AzureActivityLogParser.parse(line),
      ...AzureResourceLogParser.parse(line),
    ];
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return OpenStackAuditLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return WindowsEventLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return SecurityDeviceLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return PaloAltoLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return FortiGateLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return CiscoAsaLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return SshLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return SudoLogParser.parse(line);
  },
  (line: SecurityLogLine): Array<NormalizedSecurityEvent> => {
    return WebAttackLogParser.parse(line);
  },
];

/*
 * A shape of line that is only worth reading when it holds more: an audit
 * record that is a change or a refusal, a CloudTrail record that is a
 * change, an error or a sign-in.
 */
export interface SecurityLogPrefilterGroup {
  // The line holds this...
  requires: string;
  // ...and, when it is given, one of these...
  requiresAnyOf?: ReadonlyArray<string> | undefined;
  // ...and one of these...
  anyOf: ReadonlyArray<string>;
  // ...and none of these - unless it holds one of `unlessAnyOf` too.
  noneOf?: ReadonlyArray<string> | undefined;
  unlessAnyOf?: ReadonlyArray<string> | undefined;
}

export interface SecurityLogPrefilter {
  // A line that holds any of these is read.
  anyOf: ReadonlyArray<string>;
  // So is one that matches a group.
  groups: ReadonlyArray<SecurityLogPrefilterGroup>;
}

/*
 * The words that decide which log lines the log scan asks the database for,
 * matched without case. Only those lines ever leave the database, and the
 * parsers above then decide; so every line a parser turns into an event
 * holds these words (a test holds them to that), and most lines that hold
 * them are worth reading. The control plane's own requests are held back
 * here as in KubernetesAuditLogParser: they are most of an audit log.
 */
export const SECURITY_LOG_PREFILTER: SecurityLogPrefilter = {
  anyOf: [
    // SSH: "Failed <method> for", "Accepted <method> for", "Invalid user".
    ...SSH_AUTHENTICATION_METHODS.map((method: string): string => {
      return `failed ${method}`;
    }),
    ...SSH_AUTHENTICATION_METHODS.map((method: string): string => {
      return `accepted ${method}`;
    }),
    "invalid user ",
    // sudo
    "; command=",
    // Attack strings in requests.
    ...WEB_ATTACK_MARKERS.flatMap(
      (group: { markers: ReadonlyArray<string> }): Array<string> => {
        return [...group.markers];
      },
    ),
  ],
  groups: [
    // Kubernetes audit: refusals and shells into pods, from anyone.
    {
      requires: "audit.k8s.io/",
      anyOf: [
        '"code":401',
        '"code":403',
        '"subresource":"exec"',
        '"subresource":"attach"',
        '"subresource":"portforward"',
      ],
    },
    // Kubernetes audit: what changes who may do what, by anyone but the control plane.
    {
      requires: "audit.k8s.io/",
      anyOf: [
        '"resource":"secrets"',
        '"resource":"pods"',
        '"resource":"roles"',
        '"resource":"rolebindings"',
        '"resource":"clusterroles"',
        '"resource":"clusterrolebindings"',
        '"resource":"serviceaccounts"',
        '"resource":"mutatingwebhookconfigurations"',
        '"resource":"validatingwebhookconfigurations"',
        '"resource":"customresourcedefinitions"',
        '"resource":"networkpolicies"',
        '"resource":"namespaces"',
        '"resource":"nodes"',
      ],
      noneOf: [
        '"username":"system:node:',
        '"username":"system:kube-',
        '"username":"system:apiserver"',
        '"username":"system:serviceaccount:kube-system:',
      ],
      unlessAnyOf: [
        '"privileged":true',
        '"hostpid":true',
        '"hostnetwork":true',
        '"hostipc":true',
      ],
    },
    // CloudTrail: errors, console sign-ins, the root user and changes.
    {
      requires: '"eventsource"',
      anyOf: [
        '"errorcode"',
        '"consolelogin"',
        '"type":"root"',
        '"type": "root"',
        '"readonly":false',
        '"readonly": false',
        '"readonly":"false"',
        '"readonly": "false"',
      ],
    },
    /*
     * Google Cloud's audit logs: Admin Activity and Policy Denied whole;
     * Data Access and System Event, the bulk of the volume, only for what
     * Google refused, Workspace's sign-ins and changes to where audit logs
     * go (GoogleCloudAuditLogParser).
     */
    {
      requires: AUDIT_LOG_TYPE_MARKER,
      anyOf: [AUDIT_LOG_TYPE_MARKER],
      noneOf: GOOGLE_AUDIT_FILTERED_LOG_MARKERS,
      unlessAnyOf: GOOGLE_AUDIT_REFUSAL_MARKERS,
    },
    /*
     * Azure's exports: the Activity Log's categories read, and Entra ID's
     * (AzureActivityLogParser). An export batches records, so no record's
     * words may keep its line out: the parser reads each.
     */
    {
      requires: '"category"',
      anyOf: AZURE_PREFILTER_WORDS,
    },
    /*
     * A resource's own audit log (AzureResourceLogParser): a key vault's
     * secret reads, changes and refusals; a storage request refused,
     * served anonymously or changing data with a SAS; an Azure SQL sign-in,
     * permission change or refusal - never a storage account's successful
     * reads, a SQL batch or a pooled connection's sign-in.
     */
    ...AZURE_RESOURCE_LOG_PREFILTER_GROUPS.map(
      (group: AzureResourceLogPrefilterGroup): SecurityLogPrefilterGroup => {
        return { ...group };
      },
    ),
    /*
     * OpenStack's audit trail, through oslo.messaging's log driver: who did what in
     * Keystone, what changed or was refused on the other APIs, a security group opened
     * and an image made public (OpenStackAuditLogParser).
     */
    {
      requires: OPENSTACK_AUDIT_PREFILTER_REQUIRES,
      anyOf: OPENSTACK_AUDIT_PREFILTER_WORDS,
    },
    // Windows: each provider read, by the ids read (WindowsEventLogParser).
    ...WINDOWS_PREFILTER_GROUPS.map(
      (group: WindowsPrefilterGroup): SecurityLogPrefilterGroup => {
        return { ...group };
      },
    ),
    /*
     * A security product's CEF or LEEF record: a threat, something blocked
     * or detected, a sign-in, or a High severity - never an allowed
     * connection (SecurityDeviceLogParser).
     */
    {
      requires: "cef:",
      anyOf: SECURITY_DEVICE_PREFILTER_WORDS,
    },
    {
      requires: "leef:",
      anyOf: SECURITY_DEVICE_PREFILTER_WORDS,
    },
    /*
     * A firewall's own syslog: a record of a type read, with the words
     * that make it an event (PaloAltoLogParser, FortiGateLogParser,
     * CiscoAsaLogParser).
     */
    ...PALO_ALTO_PREFILTER_GROUPS,
    ...FORTIGATE_PREFILTER_GROUPS,
    ...CISCO_ASA_PREFILTER_GROUPS,
    /*
     * A request for a sensitive file or admin page that the site refused
     * or does not have (#10745, SensitiveFileProbe): a path's words and a
     * 4xx status, so a WordPress site's own admin pages, which it serves,
     * never leave the database.
     */
    {
      requires: "/",
      requiresAnyOf: SENSITIVE_FILE_PROBE_WORDS,
      anyOf: REFUSED_STATUS_LOG_WORDS,
    },
    /*
     * A file that holds secrets the site answered (#10912): its words and a
     * 2xx status, read for what was sent - the file, a leak, or the site's
     * own page. An admin page's words are none of these, so a WordPress
     * site's own pages still never leave the database.
     */
    {
      requires: "/",
      requiresAnyOf: SENSITIVE_FILE_SECRET_WORDS,
      anyOf: SERVED_STATUS_LOG_WORDS,
    },
    /*
     * The same requests in HAProxy's own log line (#11387,
     * HaproxyLogFormat), which writes the status before the request, as a
     * word of its own: a sensitive path's words and a 4xx; a file that
     * holds secrets and the No Content an HAProxy line tells by itself.
     */
    {
      requires: "/",
      requiresAnyOf: SENSITIVE_FILE_PROBE_WORDS,
      anyOf: HAPROXY_REFUSED_STATUS_WORDS,
    },
    {
      requires: "/",
      requiresAnyOf: SENSITIVE_FILE_SECRET_WORDS,
      anyOf: HAPROXY_NO_CONTENT_STATUS_WORDS,
    },
  ],
};

function holdsAny(lowerText: string, words: ReadonlyArray<string>): boolean {
  return words.some((word: string): boolean => {
    return lowerText.indexOf(word) !== -1;
  });
}

/*
 * The prefilter, read in JavaScript the way the database reads it: what
 * the tests hold the parsers to, and what a scan of lines that did not
 * come from the database (a test, a preview) uses.
 */
export function matchesSecurityLogPrefilter(body: string): boolean {
  const lower: string = (body || "").toLowerCase();

  if (holdsAny(lower, SECURITY_LOG_PREFILTER.anyOf)) {
    return true;
  }

  return SECURITY_LOG_PREFILTER.groups.some(
    (group: SecurityLogPrefilterGroup): boolean => {
      if (lower.indexOf(group.requires) === -1) {
        return false;
      }

      if (group.requiresAnyOf && !holdsAny(lower, group.requiresAnyOf)) {
        return false;
      }

      if (!holdsAny(lower, group.anyOf)) {
        return false;
      }

      if (group.noneOf && holdsAny(lower, group.noneOf)) {
        return Boolean(group.unlessAnyOf && holdsAny(lower, group.unlessAnyOf));
      }

      return true;
    },
  );
}

export default class SecurityLogParser {
  public static parse(line: SecurityLogLine): Array<NormalizedSecurityEvent> {
    if (!line.body) {
      return [];
    }

    /*
     * A database server's own line holds the queries it ran - another
     * tool's search for an attack string, an application's UNION ALL
     * SELECT - never a security record (DatabaseServerLogLine).
     */
    if (isDatabaseServerLogLine(line.body)) {
      return [];
    }

    for (const parser of PARSERS) {
      const events: Array<NormalizedSecurityEvent> = parser(line);

      if (events.length > 0) {
        return events;
      }
    }

    return [];
  }
}
