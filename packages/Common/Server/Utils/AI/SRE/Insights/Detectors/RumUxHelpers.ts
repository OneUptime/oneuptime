import ChangeEvent from "../../../../../../Models/AnalyticsModels/ChangeEvent";
import RumApplication from "../../../../../../Models/DatabaseModels/RumApplication";
import { RumUxReleaseCorrelationEvidence } from "../../../../../../Types/AI/AIInsightEvidence";
import InBetween from "../../../../../../Types/BaseDatabase/InBetween";
import SortOrder from "../../../../../../Types/BaseDatabase/SortOrder";
import Dictionary from "../../../../../../Types/Dictionary";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import {
  ChangeEventFields,
  ChangeEventSource,
  readChangeEventFields,
  shortCommitSha,
} from "../../../../../../Utils/Telemetry/ChangeEventFields";
import ChangeEventService from "../../../../../Services/ChangeEventService";
import RumApplicationService from "../../../../../Services/RumApplicationService";
import logger from "../../../../Logger";
import { untrustedLine } from "../../UntrustedText";

/*
 * Shared pure + bounded IO helpers for the deterministic RUM UX regression
 * detectors (RumFrustrationSpikeDetector, RumWebVitalsRegressionDetector,
 * ProductFunnelDropDetector).
 *
 * Every database/ClickHouse read is tenant-scoped to projectId, bounded by
 * explicit caps, and fails closed to empty arrays so missing RUM tables or
 * projects without RUM never break the scan loop.
 */

export const RUM_UX_MAX_APPLICATIONS_PER_SCAN: number = 100;
export const RUM_UX_MAX_CHANGE_EVENTS_READ: number = 50;
export const RUM_UX_MAX_QUOTED_TEXT_LENGTH: number = 120;

const OWN_CHANGE_SOURCES: ReadonlyArray<string> = [
  ChangeEventSource.OneUptimeAi,
  ChangeEventSource.Runbook,
];

const HTTP_URL_REGEX: RegExp = /^https?:\/\//i;
const UUID_SEGMENT_REGEX: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const LONG_HEX_SEGMENT_REGEX: RegExp = /^[0-9a-f]{16,}$/i;
const NUMERIC_SEGMENT_REGEX: RegExp = /^\d+$/;

export interface ActiveRumApplication {
  id: string;
  objectId: ObjectID;
  name: string;
  appIdentifier: string;
}

/*
 * Clamp adaptive autonomy sensitivityMultiplier to >= 1.0 (1.0 = built-in
 * detector baseline). Non-finite or <= 1 values keep baseline sensitivity.
 */
export function normalizeSensitivityMultiplier(
  multiplier?: number | undefined,
): number {
  if (
    typeof multiplier === "number" &&
    Number.isFinite(multiplier) &&
    multiplier > 1
  ) {
    return multiplier;
  }

  return 1;
}

/*
 * Normalize a RUM route/path into a stable fingerprint key:
 *  - strips scheme/host, query string, and non-route fragments;
 *  - collapses trailing slashes (keeping "/" intact);
 *  - collapses concrete UUID, long-hex, and purely numeric path segments to
 *    ":id" so /orders/123 and /orders/456 dedupe to the same insight;
 *  - lowercases and bounds length for deterministic fingerprint stability.
 */
export function normalizeRumRouteForFingerprint(rawRoute: string): string {
  const trimmed: string = (rawRoute || "").trim();

  if (!trimmed) {
    return "/";
  }

  let pathPart: string = trimmed;

  if (HTTP_URL_REGEX.test(pathPart)) {
    try {
      const parsed: URL = new URL(pathPart);
      const hashRoute: string =
        parsed.hash.startsWith("#/") || parsed.hash.startsWith("#!/")
          ? parsed.hash.replace(/^#!?/, "").split("?")[0] || ""
          : "";
      const basePath: string = parsed.pathname || "/";
      pathPart = hashRoute
        ? `${basePath.replace(/\/+$/, "")}${hashRoute}`
        : basePath;
    } catch {
      // Keep raw text when URL parsing fails and normalize below.
    }
  }

  // Strip query string and non-route fragment.
  const queryIndex: number = pathPart.indexOf("?");
  if (queryIndex !== -1) {
    pathPart = pathPart.slice(0, queryIndex);
  }
  const hashIndex: number = pathPart.indexOf("#");
  if (hashIndex !== -1) {
    const afterHash: string = pathPart.slice(hashIndex + 1);
    if (afterHash.startsWith("/") || afterHash.startsWith("!/")) {
      const base: string = pathPart.slice(0, hashIndex).replace(/\/+$/, "");
      pathPart = `${base}${afterHash.replace(/^!/, "")}`;
    } else {
      pathPart = pathPart.slice(0, hashIndex);
    }
  }

  if (!pathPart.startsWith("/")) {
    pathPart = `/${pathPart}`;
  }

  // Collapse repeated slashes and strip trailing slash except root "/".
  pathPart = pathPart.replace(/\/{2,}/g, "/");
  if (pathPart.length > 1 && pathPart.endsWith("/")) {
    pathPart = pathPart.slice(0, -1);
  }

  const normalizedSegments: Array<string> = pathPart
    .split("/")
    .map((segment: string, index: number): string => {
      if (index === 0 || segment.length === 0) {
        return "";
      }

      if (
        UUID_SEGMENT_REGEX.test(segment) ||
        LONG_HEX_SEGMENT_REGEX.test(segment) ||
        NUMERIC_SEGMENT_REGEX.test(segment)
      ) {
        return ":id";
      }

      return segment.toLowerCase();
    });

  const normalized: string = normalizedSegments.join("/") || "/";

  return normalized.slice(0, 160);
}

/*
 * Sanitize untrusted telemetry text (route, app name, funnel name, change
 * title) for inline markdown code spans.
 */
export function formatCodeSpan(
  value: string,
  maxLength: number = RUM_UX_MAX_QUOTED_TEXT_LENGTH,
): string {
  return `\`${untrustedLine(value, maxLength).replace(/`/g, "'")}\``;
}

export function readFiniteNumber(
  row: JSONObject | undefined,
  key: string,
): number {
  if (!row) {
    return 0;
  }

  const raw: unknown = row[key];
  if (raw === null || raw === undefined || raw === "") {
    return 0;
  }

  const parsed: number = Number(raw);
  return Number.isFinite(parsed) ? parsed : 0;
}

export function readOptionalFiniteNumber(
  row: JSONObject | undefined,
  key: string,
): number | null {
  if (!row) {
    return null;
  }

  const raw: unknown = row[key];
  if (raw === null || raw === undefined || raw === "") {
    return null;
  }

  const parsed: number = Number(raw);
  return Number.isFinite(parsed) ? parsed : null;
}

export function readNonNegativeInt(
  row: JSONObject | undefined,
  key: string,
): number {
  const num: number = readFiniteNumber(row, key);
  return num > 0 ? Math.floor(num) : 0;
}

export function readTrimmedString(
  row: JSONObject | undefined,
  key: string,
): string {
  if (!row) {
    return "";
  }

  const raw: unknown = row[key];
  if (raw === null || raw === undefined) {
    return "";
  }

  return String(raw).trim();
}

export function readStringArray(
  row: JSONObject | undefined,
  key: string,
  maxItems: number = 5,
): Array<string> {
  if (!row) {
    return [];
  }

  const raw: unknown = row[key];
  if (!Array.isArray(raw)) {
    return [];
  }

  const out: Array<string> = [];
  for (const item of raw) {
    if (typeof item === "string") {
      const trimmed: string = item.trim();
      if (trimmed && !out.includes(trimmed)) {
        out.push(trimmed);
        if (out.length >= maxItems) {
          break;
        }
      }
    }
  }

  return out;
}

export function roundTo(value: number, decimals: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  const factor: number = Math.pow(10, decimals);
  return Math.round(value * factor) / factor;
}

/*
 * Load active (non-archived) RUM applications for one project. Returns []
 * quietly on failure so projects without RUM or transient DB errors never
 * fail the scan.
 */
export async function loadActiveRumApplications(
  projectId: ObjectID,
): Promise<Array<ActiveRumApplication>> {
  try {
    const apps: Array<RumApplication> = await RumApplicationService.findBy({
      query: {
        projectId,
        isArchived: false,
      },
      select: {
        _id: true,
        name: true,
        appIdentifier: true,
      },
      limit: RUM_UX_MAX_APPLICATIONS_PER_SCAN,
      skip: 0,
      props: { isRoot: true },
    });

    const result: Array<ActiveRumApplication> = [];

    for (const app of apps) {
      const idObj: ObjectID | string | undefined = app.id || app._id;
      if (!idObj) {
        continue;
      }

      const id: string = idObj.toString().trim();
      if (!id) {
        continue;
      }

      const name: string = (app.name || app.appIdentifier || id).trim();
      const appIdentifier: string = (app.appIdentifier || name).trim();

      result.push({
        id,
        objectId: idObj instanceof ObjectID ? idObj : new ObjectID(id),
        name,
        appIdentifier,
      });
    }

    return result;
  } catch (error) {
    logger.debug(
      `RUM UX detectors: could not load RUM applications for project ${projectId.toString()}: ${error}`,
    );
    return [];
  }
}

/*
 * Load recent deployment / change events for release correlation. Bounded and
 * fail-safe: returns [] when ChangeEvent table is missing or unreachable.
 */
export async function loadRecentChangeEvents(data: {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
}): Promise<Array<ChangeEvent>> {
  try {
    return await ChangeEventService.findBy({
      query: {
        projectId: data.projectId,
        time: new InBetween<Date>(data.startTime, data.endTime),
      } as never,
      select: {
        _id: true,
        primaryEntityId: true,
        primaryEntityType: true,
        time: true,
        eventType: true,
        title: true,
        attributes: true,
      } as never,
      sort: {
        time: SortOrder.Descending,
      } as never,
      limit: RUM_UX_MAX_CHANGE_EVENTS_READ,
      skip: 0,
      props: { isRoot: true },
    });
  } catch (error) {
    logger.debug(
      `RUM UX detectors: could not load recent change events for project ${data.projectId.toString()}: ${error}`,
    );
    return [];
  }
}

/*
 * Pure release correlation: pairs an observed appVersion transition and/or
 * matching ChangeEvent (exact primaryEntityId/resourceId match, version match,
 * title mentioning the app, or project-wide deploy) with a RUM finding.
 */
export function matchReleaseCorrelation(data: {
  rumApplicationId: string;
  rumApplicationName?: string | undefined;
  appIdentifier?: string | undefined;
  recentAppVersion?: string | undefined;
  baselineAppVersion?: string | undefined;
  changeEvents: ReadonlyArray<ChangeEvent>;
}): RumUxReleaseCorrelationEvidence | undefined {
  const recentVersion: string = (data.recentAppVersion || "").trim();
  const baselineVersion: string = (data.baselineAppVersion || "").trim();
  const hasVersionShift: boolean = Boolean(
    recentVersion && baselineVersion && recentVersion !== baselineVersion,
  );

  const normalizedAppId: string = data.rumApplicationId.trim().toLowerCase();
  const appTokens: Array<string> = [
    (data.rumApplicationName || "").trim().toLowerCase(),
    (data.appIdentifier || "").trim().toLowerCase(),
  ].filter((token: string): boolean => {
    return token.length >= 3;
  });

  // Score candidate change events: direct entity match > version/name match > project-wide deploy.
  let bestChange: {
    event: ChangeEvent;
    fields: ChangeEventFields;
    score: number;
  } | null = null;

  for (const event of data.changeEvents) {
    const attrs: Dictionary<string> =
      (event.attributes as Dictionary<string> | undefined) || {};
    const fields: ChangeEventFields = readChangeEventFields(attrs);

    if (OWN_CHANGE_SOURCES.includes(fields.source || "")) {
      continue;
    }

    const entityId: string = (
      event.primaryEntityId?.toString() ||
      fields.resourceId ||
      ""
    )
      .trim()
      .toLowerCase();
    const changeVersion: string = (fields.version || "").trim();
    const changeTitleLower: string = (event.title || "").trim().toLowerCase();
    const eventType: string = (event.eventType || "deployment")
      .trim()
      .toLowerCase();

    let score: number = 0;

    if (entityId && entityId === normalizedAppId) {
      score = 4;
    } else if (
      recentVersion &&
      changeVersion &&
      changeVersion.toLowerCase() === recentVersion.toLowerCase()
    ) {
      score = 3;
    } else if (
      appTokens.some((token: string): boolean => {
        return changeTitleLower.includes(token);
      })
    ) {
      score = 2;
    } else if (!entityId && eventType === "deployment") {
      score = 1;
    }

    if (score === 0) {
      continue;
    }

    if (
      !bestChange ||
      score > bestChange.score ||
      (score === bestChange.score &&
        (event.time?.getTime() || 0) > (bestChange.event.time?.getTime() || 0))
    ) {
      bestChange = { event, fields, score };
    }
  }

  if (!bestChange && !hasVersionShift) {
    return undefined;
  }

  const correlation: RumUxReleaseCorrelationEvidence = {};

  if (bestChange) {
    const changeId: string | undefined = (
      bestChange.event.id || bestChange.event._id
    )?.toString();
    if (changeId) {
      correlation.changeId = changeId;
    }
    if (bestChange.event.time) {
      correlation.changeTime = new Date(bestChange.event.time).toISOString();
    }
    if (bestChange.event.title) {
      correlation.changeTitle = untrustedLine(
        bestChange.event.title,
        RUM_UX_MAX_QUOTED_TEXT_LENGTH,
      );
    }
    if (bestChange.event.eventType) {
      correlation.changeType = bestChange.event.eventType;
    }
    if (bestChange.fields.commitSha) {
      correlation.commitSha = shortCommitSha(bestChange.fields.commitSha);
    }
    if (bestChange.fields.version) {
      correlation.appVersion = untrustedLine(bestChange.fields.version, 60);
    }
    if (bestChange.fields.previousVersion) {
      correlation.previousAppVersion = untrustedLine(
        bestChange.fields.previousVersion,
        60,
      );
    }
  }

  if (recentVersion && !correlation.appVersion) {
    correlation.appVersion = untrustedLine(recentVersion, 60);
  }
  if (hasVersionShift && baselineVersion && !correlation.previousAppVersion) {
    correlation.previousAppVersion = untrustedLine(baselineVersion, 60);
  }

  return correlation;
}

// Render a concise markdown bullet describing release correlation, if present.
export function formatReleaseCorrelationBullet(
  correlation: RumUxReleaseCorrelationEvidence | undefined,
): string | null {
  if (!correlation) {
    return null;
  }

  const parts: Array<string> = [];

  if (correlation.changeTitle) {
    parts.push(
      `${correlation.changeType || "release"} ${formatCodeSpan(correlation.changeTitle)}`,
    );
  }

  if (correlation.appVersion) {
    parts.push(
      correlation.previousAppVersion
        ? `version ${formatCodeSpan(correlation.previousAppVersion, 60)} -> ${formatCodeSpan(correlation.appVersion, 60)}`
        : `version ${formatCodeSpan(correlation.appVersion, 60)}`,
    );
  }

  if (correlation.commitSha) {
    parts.push(`commit ${formatCodeSpan(correlation.commitSha, 20)}`);
  }

  if (correlation.changeTime) {
    parts.push(`at ${correlation.changeTime}`);
  }

  if (parts.length === 0) {
    return null;
  }

  return `- Correlated release: ${parts.join(", ")}`;
}
