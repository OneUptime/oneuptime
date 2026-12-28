import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Query from "Common/Types/BaseDatabase/Query";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE,
  SecurityTelemetrySignal,
  SecurityTelemetrySourceKind,
} from "Common/Types/SecurityEvent/SecurityTelemetrySource";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import {
  PluralTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * "Your OneUptime data" on the Connections page, as data: one row per kind
 * of telemetry beyond logs, what it watches in a plain line, and what its
 * last check said. React-free, so the rows and the status lines are pinned
 * in a plain test (SecurityTelemetrySourcesModel.test.ts); the card draws
 * them (SecurityTelemetrySourcesCard.tsx).
 */

export const SECURITY_TELEMETRY_SOURCES_CARD_ID: string =
  "security-telemetry-sources";

export const SECURITY_TELEMETRY_SOURCES_CARD_DESCRIPTION: string =
  translationKey(
    "Attacks show up in your traces, network traffic, audit log, session replays and cloud accounts too. Choose what OneUptime watches.",
  );

export const TURN_ALL_ON_BUTTON_TEXT: string = translationKey("Turn all on");

export const NO_CLOUD_ACCOUNT_BADGE_TEXT: string =
  translationKey("No cloud account");

export const ENTERPRISE_EDITION_BADGE_TEXT: string =
  translationKey("Enterprise Edition");

export interface SecurityTelemetrySourceBadge {
  // A translation key rendered inside Pill.
  text: string;
  tone: PillTone;
}

export interface SecurityTelemetrySourceRow {
  kind: SecurityTelemetrySourceKind;
  // A translation key: what the source reads.
  title: string;
  // A translation key: what it finds there, in one line.
  description: string;
  icon: IconProp;
  // Only OneUptime Enterprise writes it (the audit log).
  needsEnterprise: boolean;
  /*
   * Read with each cloud account's own read (cloud audit logs): says so
   * where no cloud account is connected under Cloud.
   */
  needsCloudAccount?: boolean | undefined;
  /*
   * A translation key: what it says while on and not read yet. Left out,
   * the minute's scan: "The first check runs within a minute."
   */
  waitingText?: string | undefined;
  /*
   * A translation key: how it tells OneUptime's own traffic from an
   * attack's, under the switch (network flows: its probes', #10429). Such
   * a row also counts what it set aside (countsOwnProbeTraffic).
   */
  ownTrafficNote?: string | undefined;
}

export const SECURITY_TELEMETRY_SOURCE_ROWS: ReadonlyArray<SecurityTelemetrySourceRow> =
  [
    {
      kind: SecurityTelemetrySourceKind.Traces,
      title: translationKey("Traces"),
      description: translationKey(
        "Attacks in the requests your apps answer, requests that reach for cloud credentials, and prompt injection on your LLM features.",
      ),
      icon: IconProp.Waterfall,
      needsEnterprise: false,
    },
    {
      kind: SecurityTelemetrySourceKind.NetworkFlows,
      title: translationKey("Network flows"),
      description: translationKey(
        "Port scans, network sweeps, traffic with known-bad addresses and large transfers out of your network.",
      ),
      icon: IconProp.Signal,
      needsEnterprise: false,
      ownTrafficNote: translationKey(
        "Traffic from OneUptime's own probes that is exactly their device polling, discovery and monitor checks is labelled as theirs and set aside, not reported as a scan.",
      ),
    },
    {
      kind: SecurityTelemetrySourceKind.AuditLog,
      title: translationKey("Audit log"),
      description: translationKey(
        "New API keys and MCP clients, changed roles and security controls, and mass deletes in OneUptime itself.",
      ),
      icon: IconProp.ClipboardDocumentList,
      needsEnterprise: true,
    },
    {
      kind: SecurityTelemetrySourceKind.RumSessions,
      title: translationKey("Session replays"),
      description: translationKey(
        "A signed-in user of your app seen in two countries within an hour.",
      ),
      icon: IconProp.Film,
      needsEnterprise: false,
    },
    {
      kind: SecurityTelemetrySourceKind.CloudAudit,
      title: translationKey("Cloud audit logs"),
      description: translationKey(
        "Changes, refused calls and AWS console sign-ins in the cloud accounts connected under Cloud, from their own audit logs.",
      ),
      icon: IconProp.Cloud,
      needsEnterprise: false,
      needsCloudAccount: true,
      waitingText: translationKey(
        "The first check runs with your cloud accounts' next read, within a few minutes.",
      ),
    },
  ];

export const NEEDS_ENTERPRISE_NOTE: string = translationKey(
  "Available in OneUptime Enterprise, which keeps the audit log.",
);

// Followed by the link to connect one (CONNECT_CLOUD_ACCOUNT_LINK_TEXT).
export const NO_CLOUD_ACCOUNT_NOTE: string = translationKey(
  "No cloud account is connected yet.",
);

export const CONNECT_CLOUD_ACCOUNT_LINK_TEXT: string = translationKey(
  "Connect a cloud account",
);

export const FIRST_CHECK_WITHIN_A_MINUTE: string = translationKey(
  "The first check runs within a minute.",
);

// What a row says while it is on and not read yet.
export function getSecurityTelemetrySourceWaitingText(
  row: SecurityTelemetrySourceRow,
): string {
  return row.waitingText || FIRST_CHECK_WITHIN_A_MINUTE;
}

/*
 * The line a row shows while it is on and not read yet, or null for none:
 * a source with nothing to read - cloud audit logs with no cloud account
 * connected - says that instead (needsCloudAccountNote), and never that a
 * first check is coming.
 */
export function getSecurityTelemetrySourceWaitingLine(data: {
  row: SecurityTelemetrySourceRow;
  isMissingCloudAccount: boolean;
}): string | null {
  return data.isMissingCloudAccount
    ? null
    : getSecurityTelemetrySourceWaitingText(data.row);
}

/*
 * Whether to say a row's source has nothing to read: cloud audit logs where
 * the project has no cloud account connected. Nothing is said while that is
 * not known (null): a reader who may not see Cloud is told nothing wrong.
 */
export function needsCloudAccountNote(data: {
  row: SecurityTelemetrySourceRow;
  cloudConnectionCount: number | null;
}): boolean {
  return Boolean(data.row.needsCloudAccount) && data.cloudConnectionCount === 0;
}

// How many security events the last check found, by signal.
export function readFoundBySignal(
  result: JSONObject | undefined,
): Record<string, number> {
  const bySignal: JSONValue | undefined = result?.["bySignal"];
  const found: Record<string, number> = {};

  if (!bySignal || typeof bySignal !== "object" || Array.isArray(bySignal)) {
    return found;
  }

  for (const [signal, count] of Object.entries(bySignal as JSONObject)) {
    if (typeof count === "number" && Number.isFinite(count) && count > 0) {
      found[signal] = count;
    }
  }

  return found;
}

// How many security events the last check found in all.
export function readFoundInLastCheck(result: JSONObject | undefined): number {
  return Object.values(readFoundBySignal(result)).reduce(
    (total: number, count: number): number => {
      return total + count;
    },
    0,
  );
}

// What the card draws for one source's state.
export interface SecurityTelemetrySourceState {
  isOn: boolean;
  lastScannedAt?: Date | undefined;
  lastEventFoundAt?: Date | undefined;
  lastScanResult?: JSONObject | undefined;
  lastError?: string | undefined;
}

export enum SecurityTelemetrySourceStatusKind {
  // Off: nothing is said under it.
  Off = "off",
  // On, and not read yet.
  Waiting = "waiting",
  // On and read; the last check worked.
  Checked = "checked",
  // On, and the last check failed.
  Failed = "failed",
}

export interface SecurityTelemetrySourceStatus {
  kind: SecurityTelemetrySourceStatusKind;
  // When the source was last read, for "Checked {{time}}".
  checkedAt: Date | null;
  // When it last found something, for "Last found {{time}}".
  lastFoundAt: Date | null;
  // How many the last check found.
  foundInLastCheck: number;
  error: string;
}

// What to say under one source.
export function getSecurityTelemetrySourceStatus(
  state: SecurityTelemetrySourceState,
): SecurityTelemetrySourceStatus {
  const status: SecurityTelemetrySourceStatus = {
    kind: SecurityTelemetrySourceStatusKind.Off,
    checkedAt: state.lastScannedAt ? new Date(state.lastScannedAt) : null,
    lastFoundAt: state.lastEventFoundAt
      ? new Date(state.lastEventFoundAt)
      : null,
    foundInLastCheck: readFoundInLastCheck(state.lastScanResult),
    error: (state.lastError || "").trim(),
  };

  if (!state.isOn) {
    return status;
  }

  if (status.error) {
    status.kind = SecurityTelemetrySourceStatusKind.Failed;
  } else if (status.checkedAt) {
    status.kind = SecurityTelemetrySourceStatusKind.Checked;
  } else {
    status.kind = SecurityTelemetrySourceStatusKind.Waiting;
  }

  return status;
}

// ---------- OneUptime's own probes (#10429) ----------

/*
 * What a probe does that would read as a sweep or a scan - its device
 * polling, discovery and monitor checks - is set aside as OneUptime's own:
 * stored as Informational events of their own signal, read by no rule. The
 * Network flows row says how many it set aside over the last day, and
 * links to them, so nothing is set aside out of the security team's sight.
 */

// How far back the count reads.
export const OWN_PROBE_TRAFFIC_LOOKBACK_IN_HOURS: number = 24;

export const OWN_PROBE_TRAFFIC_SET_ASIDE: PluralTemplate = {
  one: translationKey(
    "{{count}} sweep or scan by OneUptime's own probes was set aside in the last day.",
  ),
  other: translationKey(
    "{{count}} sweeps and scans by OneUptime's own probes were set aside in the last day.",
  ),
};

export const SEE_OWN_PROBE_TRAFFIC_LINK_TEXT: string =
  translationKey("See them");

export interface OwnProbeTrafficWindow {
  start: Date;
  end: Date;
}

// The day the count reads, ending now.
export function getOwnProbeTrafficWindow(now: Date): OwnProbeTrafficWindow {
  return {
    start: new Date(
      now.getTime() - OWN_PROBE_TRAFFIC_LOOKBACK_IN_HOURS * 60 * 60 * 1000,
    ),
    end: now,
  };
}

// Whether a row counts what it set aside: one with a note on it, while on.
export function countsOwnProbeTraffic(data: {
  row: SecurityTelemetrySourceRow;
  isOn: boolean;
}): boolean {
  return Boolean(data.row.ownTrafficNote) && data.isOn;
}

// The project's events set aside as OneUptime's own probes' over the window.
export function buildOwnProbeTrafficQuery(data: {
  projectId: ObjectID;
  window: OwnProbeTrafficWindow;
}): Query<SecurityEvent> {
  const query: Record<string, unknown> = {
    projectId: data.projectId,
    time: new InBetween<Date>(data.window.start, data.window.end),
    attributes: {
      [SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE]:
        SecurityTelemetrySignal.OneUptimeProbeTraffic,
    },
  };

  return query as Query<SecurityEvent>;
}

/*
 * Whether a row's switch can be used here: the audit log has nothing to
 * read where OneUptime is not Enterprise, so its switch stays off there and
 * says why - unless it was turned on before, so it can still be turned off.
 */
export function isSecurityTelemetrySourceAvailable(data: {
  row: SecurityTelemetrySourceRow;
  isEnterpriseEdition: boolean;
  isOn: boolean;
}): boolean {
  return !data.row.needsEnterprise || data.isEnterpriseEdition || data.isOn;
}

/*
 * The status pill beside a row's title: tells watching from paused, failed,
 * Enterprise-only and waiting-for-a-cloud-account at a glance, using the
 * shared Pill tones (never red for a switch turned off).
 */
export function getSecurityTelemetrySourceBadge(data: {
  isAvailable: boolean;
  statusKind: SecurityTelemetrySourceStatusKind;
  isMissingCloudAccount: boolean;
}): SecurityTelemetrySourceBadge {
  if (!data.isAvailable) {
    return {
      text: ENTERPRISE_EDITION_BADGE_TEXT,
      tone: PillTone.Neutral,
    };
  }

  if (data.statusKind === SecurityTelemetrySourceStatusKind.Failed) {
    return {
      text: translationKey("Failed"),
      tone: PillTone.Danger,
    };
  }

  if (data.statusKind === SecurityTelemetrySourceStatusKind.Off) {
    return {
      text: translationKey("Off"),
      tone: PillTone.Paused,
    };
  }

  if (data.isMissingCloudAccount) {
    return {
      text: NO_CLOUD_ACCOUNT_BADGE_TEXT,
      tone: PillTone.Neutral,
    };
  }

  return {
    text: translationKey("Watching"),
    tone: PillTone.Success,
  };
}
