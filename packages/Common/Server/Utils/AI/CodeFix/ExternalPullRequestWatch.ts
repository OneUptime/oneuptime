import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import Alert from "../../../../Models/DatabaseModels/Alert";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import Service from "../../../../Models/DatabaseModels/Service";
import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import CarriedRecords, {
  CarriedRecordIds,
} from "../../../../Types/AI/CarriedRecords";
import FixProductionBaseline, {
  ExternalPullRequestCheckType,
  ExternalPullRequestWatchMetadata,
  ExternalPullRequestWatchMode,
  LogPatternFixKind,
  MetricHealthFixKind,
  TelemetryFixSignal,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionCheck, {
  FixProductionCheckHelper,
} from "../../../../Types/AI/FixProductionCheck";
import FixProductionStatus, {
  FixProductionStatusHelper,
} from "../../../../Types/AI/FixProductionStatus";
import { IncidentAlertAiSubjectKind } from "../../../../Types/AI/IncidentAlertAiLogs";
import URL from "../../../../Types/API/URL";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { CodeHost } from "../../../../Types/CodeRepository/CodeHost";
import CodeRepositoryType from "../../../../Types/CodeRepository/CodeRepositoryType";
import {
  PULL_REQUEST_NUMBER_MAX,
  PullRequestLink,
  getPullRequestLinkName,
  parsePullRequestLink,
} from "../../../../Types/CodeRepository/PullRequestLink";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../Types/Exception/NotFoundException";
import ObjectID from "../../../../Types/ObjectID";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import AIInsightService from "../../../Services/AIInsightService";
import AlertService from "../../../Services/AlertService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import IncidentService from "../../../Services/IncidentService";
import MonitorService from "../../../Services/MonitorService";
import ServiceService from "../../../Services/ServiceService";
import TelemetryExceptionService from "../../../Services/TelemetryExceptionService";
import Query from "../../../Types/Database/Query";
import QueryHelper from "../../../Types/Database/QueryHelper";
import Select from "../../../Types/Database/Select";
import { CODE_HOST_REPOSITORY_SELECT } from "../../CodeRepository/CodeHost/CodeHostRepositorySelect";
import { CodeHostPullRequestState } from "../../CodeRepository/CodeHost/CodeHostTypes";
import GitHubCommits from "../../CodeRepository/GitHub/GitHubCommits";
import LinkedPullRequestReader, {
  LinkedPullRequestReadError,
  LinkedPullRequestReadProblem,
  getRepositoryPageAddress,
  isRepositoryOfLink,
} from "../../CodeRepository/LinkedPullRequests/LinkedPullRequestReader";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import AIRunOutputReadFilter from "../AIRunOutputReadFilter";
import CodeTaskAccess from "../CodeTask/CodeTaskAccess";
import { FixMergedFields, fieldsWhenMerged } from "./FixProductionVerdict";

/*
 * EXTERNAL / HUMAN PULL REQUEST PRODUCTION VERIFICATION (Issue #13203).
 *
 * Lets any developer, CI job, or external coding agent (Claude Code, Cursor,
 * Codex, Antigravity, etc.) register any pull/merge request on GitHub, GitLab,
 * Forgejo, or Gitea to enter OneUptime's merge -> deploy -> production
 * verification loop (FixProductionVerifier) and poll its live verdict.
 *
 * Reuses the existing AIAgentTaskPullRequest table with zero Postgres schema
 * changes: external watch metadata lives inside the server-only
 * `productionBaseline.externalWatch` JSONB field.
 */

export const MAX_EXTERNAL_WATCH_MONITOR_IDS: number = 20;
export const MAX_EXTERNAL_WATCH_TELEMETRY_CANDIDATES: number = 50;
export const MAX_EXTERNAL_WATCH_TEXT_LENGTH: number = 250;
export const MAX_EXTERNAL_WATCH_TITLE_LENGTH: number = 100;
export const MAX_EXTERNAL_WATCH_DESCRIPTION_LENGTH: number = 500;
export const MIN_GUARDRAIL_WATCH_HOURS: number = 1;
export const MAX_GUARDRAIL_WATCH_HOURS: number = 168;

export const EXTERNAL_PR_NOT_FOUND_MESSAGE: string =
  "Tracked pull request not found in this project, or you do not have access to it.";

export const EXTERNAL_REPO_NOT_FOUND_MESSAGE: string =
  "Connected code repository not found for this pull request in this project, or you do not have access to it.";

export const EXTERNAL_REPO_WRITE_REFUSED_MESSAGE: string =
  "You do not have permission to watch pull requests in this repository. Watching pull requests requires edit access to the repository.";

export type PullRequestProductionVerdictStatus =
  | "NotStarted"
  | "WaitingForDeploy"
  | "Watching"
  | "Verified"
  | "Regressed"
  | "Unverifiable";

export interface ExternalPullRequestReferenceInput {
  pullRequestUrl?: string | undefined;
  codeRepositoryId?: string | undefined;
  pullRequestNumber?: number | undefined;
}

export type ParsedExternalPullRequestReference =
  | {
      kind: "url";
      link: PullRequestLink;
      codeRepositoryId?: ObjectID | undefined;
      pullRequestNumber: number;
    }
  | {
      kind: "repository";
      codeRepositoryId: ObjectID;
      pullRequestNumber: number;
    };

export interface WatchPullRequestInput
  extends ExternalPullRequestReferenceInput {
  checkType?: ExternalPullRequestCheckType | undefined;
  exceptionId?: string | undefined;
  exceptionFingerprint?: string | undefined;
  serviceId?: string | undefined;
  spanName?: string | undefined;
  incidentId?: string | undefined;
  alertId?: string | undefined;
  monitorIds?: Array<string> | undefined;
  subjectKind?: IncidentAlertAiSubjectKind | undefined;
  insightId?: string | undefined;
  telemetrySignals?: Array<TelemetryFixSignal> | undefined;
  telemetryCandidates?: Array<string> | undefined;
  profileFunction?: string | undefined;
  profileFileName?: string | undefined;
  profileType?: string | undefined;
  logKind?: LogPatternFixKind | undefined;
  logPattern?: string | undefined;
  logSearchText?: string | undefined;
  metricKind?: MetricHealthFixKind | undefined;
  metricName?: string | undefined;
  attributeKey?: string | undefined;
  namePattern?: string | undefined;
  bucketProblem?: string | undefined;
  targetValue?: number | undefined;
  title?: string | undefined;
  description?: string | undefined;
  headRefName?: string | undefined;
  baseRefName?: string | undefined;
  mergeCommitSha?: string | undefined;
  mergedAt?: Date | undefined;
  postVerdictComment?: boolean | undefined;
  guardrailWatchHours?: number | undefined;
  source?: string | undefined;
}

export interface GetPullRequestVerdictInput
  extends ExternalPullRequestReferenceInput {
  pullRequestId?: string | undefined;
}

export interface WatchPlanInput {
  checkType?: ExternalPullRequestCheckType | undefined;
  exceptionId?: string | undefined;
  exceptionFingerprint?: string | undefined;
  serviceId?: string | undefined;
  spanName?: string | undefined;
  incidentId?: string | undefined;
  alertId?: string | undefined;
  monitorIds?: Array<string> | undefined;
  subjectKind?: IncidentAlertAiSubjectKind | undefined;
  insightId?: string | undefined;
  insightType?: string | undefined;
  telemetrySignals?: Array<TelemetryFixSignal> | undefined;
  telemetryCandidates?: Array<string> | undefined;
  profileFunction?: string | undefined;
  profileFileName?: string | undefined;
  profileType?: string | undefined;
  logKind?: LogPatternFixKind | undefined;
  logPattern?: string | undefined;
  logSearchText?: string | undefined;
  metricKind?: MetricHealthFixKind | undefined;
  metricName?: string | undefined;
  attributeKey?: string | undefined;
  namePattern?: string | undefined;
  bucketProblem?: string | undefined;
  targetValue?: number | undefined;
  postVerdictComment: boolean;
  guardrailWatchHours?: number | undefined;
  source?: string | undefined;
  userId?: string | undefined;
  now: Date;
}

export interface ResolvedExternalWatchPlan {
  productionCheck: FixProductionCheck;
  mode: ExternalPullRequestWatchMode;
  externalWatch: ExternalPullRequestWatchMetadata;
}

export interface WatchPullRequestResult {
  pullRequestId: string;
  codeRepositoryId: string;
  pullRequestNumber: number;
  pullRequestUrl?: string | undefined;
  pullRequestState: PullRequestState;
  status: PullRequestProductionVerdictStatus;
  productionStatus?: FixProductionStatus | undefined;
  productionCheck: FixProductionCheck;
  watchMode: ExternalPullRequestWatchMode;
  postVerdictComment: boolean;
  alreadyRegistered: boolean;
  productionSummary?: string | undefined;
  mergedAt?: string | undefined;
  mergeCommitSha?: string | undefined;
}

export interface PullRequestProductionVerdictResult {
  pullRequestId: string;
  codeRepositoryId?: string | undefined;
  pullRequestNumber?: number | undefined;
  pullRequestUrl?: string | undefined;
  pullRequestState: PullRequestState;
  status: PullRequestProductionVerdictStatus;
  productionStatus?: FixProductionStatus | undefined;
  productionCheck?: FixProductionCheck | undefined;
  watchMode?: ExternalPullRequestWatchMode | undefined;
  productionSummary?: string | undefined;
  mergedAt?: string | undefined;
  mergeCommitSha?: string | undefined;
  deployedAt?: string | undefined;
  deployedVersion?: string | undefined;
  deployedCommitSha?: string | undefined;
  productionCheckedAt?: string | undefined;
  verdictCommentUrl?: string | undefined;
  isFinal: boolean;
}

// Caller-readable columns of AIAgentTaskPullRequest (excludes server-only productionBaseline).
const VERDICT_READABLE_SELECT: Select<AIAgentTaskPullRequest> = {
  _id: true,
  projectId: true,
  codeRepositoryId: true,
  pullRequestNumber: true,
  pullRequestUrl: true,
  pullRequestState: true,
  mergedAt: true,
  mergeCommitSha: true,
  deployedAt: true,
  deployedVersion: true,
  deployedCommitSha: true,
  productionCheck: true,
  productionStatus: true,
  productionStatusAt: true,
  productionSummary: true,
  repoOrganizationName: true,
  repoName: true,
};

function readOptionalTrimmedString(
  raw: Record<string, unknown>,
  key: string,
  maxLength: number = MAX_EXTERNAL_WATCH_TEXT_LENGTH,
): string | undefined {
  const value: unknown = raw[key];

  if (value === undefined || value === null) {
    return undefined;
  }

  if (typeof value !== "string") {
    throw new BadDataException(`'${key}' must be a string.`);
  }

  const trimmed: string = value.trim();

  if (!trimmed) {
    return undefined;
  }

  if (trimmed.length > maxLength) {
    throw new BadDataException(
      `'${key}' exceeds maximum length of ${maxLength} characters.`,
    );
  }

  return trimmed;
}

function readOptionalUuidString(
  raw: Record<string, unknown>,
  key: string,
): string | undefined {
  const value: string | undefined = readOptionalTrimmedString(raw, key, 64);

  if (!value) {
    return undefined;
  }

  if (!ObjectID.isValidUUID(value)) {
    throw new BadDataException(`'${key}' must be a valid UUID.`);
  }

  return value;
}

const PR_NUMBER_PATTERN: RegExp = /^[0-9]{1,10}$/;

function readOptionalPullRequestNumber(
  raw: Record<string, unknown>,
  key: string = "pullRequestNumber",
): number | undefined {
  const value: unknown = raw[key];

  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  const parsed: number =
    typeof value === "number"
      ? value
      : typeof value === "string" && PR_NUMBER_PATTERN.test(value.trim())
        ? Number(value.trim())
        : NaN;

  if (
    !Number.isSafeInteger(parsed) ||
    parsed <= 0 ||
    parsed > PULL_REQUEST_NUMBER_MAX
  ) {
    throw new BadDataException(
      `'${key}' must be a positive integer pull request number.`,
    );
  }

  return parsed;
}

function readOptionalEnumValue<T extends string>(
  raw: Record<string, unknown>,
  key: string,
  allowed: ReadonlyArray<T>,
): T | undefined {
  const value: string | undefined = readOptionalTrimmedString(raw, key, 64);

  if (!value) {
    return undefined;
  }

  const match: T | undefined = allowed.find((candidate: T): boolean => {
    return candidate.toLowerCase() === value.toLowerCase();
  });

  if (!match) {
    throw new BadDataException(
      `Invalid '${key}': "${value}". Expected one of: ${allowed.join(", ")}.`,
    );
  }

  return match;
}

function readOptionalStringArray(
  raw: Record<string, unknown>,
  key: string,
  options: {
    maxItems: number;
    maxItemLength: number;
    requireUuid?: boolean | undefined;
  },
): Array<string> | undefined {
  const value: unknown = raw[key];

  if (value === undefined || value === null) {
    return undefined;
  }

  if (!Array.isArray(value)) {
    throw new BadDataException(`'${key}' must be an array of strings.`);
  }

  if (value.length > options.maxItems) {
    throw new BadDataException(
      `'${key}' accepts at most ${options.maxItems} item(s).`,
    );
  }

  const seen: Set<string> = new Set<string>();
  const result: Array<string> = [];

  for (const item of value) {
    if (typeof item !== "string") {
      throw new BadDataException(`Every entry in '${key}' must be a string.`);
    }

    const trimmed: string = item.trim();

    if (!trimmed) {
      continue;
    }

    if (trimmed.length > options.maxItemLength) {
      throw new BadDataException(
        `Entries in '${key}' must be at most ${options.maxItemLength} characters.`,
      );
    }

    if (options.requireUuid && !ObjectID.isValidUUID(trimmed)) {
      throw new BadDataException(
        `Every entry in '${key}' must be a valid UUID.`,
      );
    }

    const dedupeKey: string = options.requireUuid
      ? trimmed.toLowerCase()
      : trimmed;

    if (!seen.has(dedupeKey)) {
      seen.add(dedupeKey);
      result.push(trimmed);
    }
  }

  return result.length > 0 ? result : undefined;
}

function readOptionalFiniteNumber(
  raw: Record<string, unknown>,
  key: string,
): number | undefined {
  const value: unknown = raw[key];

  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new BadDataException(`'${key}' must be a finite number.`);
  }

  return value;
}

function readOptionalBoolean(
  raw: Record<string, unknown>,
  key: string,
): boolean | undefined {
  const value: unknown = raw[key];

  if (value === undefined || value === null) {
    return undefined;
  }

  if (typeof value !== "boolean") {
    throw new BadDataException(`'${key}' must be a boolean.`);
  }

  return value;
}

function readOptionalIsoDate(
  raw: Record<string, unknown>,
  key: string,
): Date | undefined {
  const value: unknown = raw[key];

  if (value === undefined || value === null || value === "") {
    return undefined;
  }

  if (value instanceof Date) {
    if (Number.isNaN(value.getTime())) {
      throw new BadDataException(`'${key}' must be a valid date.`);
    }
    return value;
  }

  if (typeof value !== "string") {
    throw new BadDataException(`'${key}' must be an ISO-8601 timestamp.`);
  }

  const parsed: Date = new Date(value.trim());

  if (Number.isNaN(parsed.getTime())) {
    throw new BadDataException(`'${key}' must be a valid ISO-8601 timestamp.`);
  }

  return parsed;
}

function toIso(date: Date | string | undefined | null): string | undefined {
  if (!date) {
    return undefined;
  }

  const parsed: Date = date instanceof Date ? date : new Date(date);

  return Number.isNaN(parsed.getTime()) ? undefined : parsed.toISOString();
}

/*
 * Pure parser for an external pull request reference: accepts a GitHub,
 * GitLab (including nested subgroups), or Forgejo/Gitea PR URL, OR an
 * explicit (codeRepositoryId, pullRequestNumber) pair (or both, verified to
 * agree).
 */
export function parseExternalPullRequestReference(
  input: ExternalPullRequestReferenceInput,
): ParsedExternalPullRequestReference {
  const rawUrl: string =
    typeof input.pullRequestUrl === "string" ? input.pullRequestUrl.trim() : "";
  const rawRepoId: string =
    typeof input.codeRepositoryId === "string"
      ? input.codeRepositoryId.trim()
      : "";
  const rawNumber: number | undefined = input.pullRequestNumber;

  let codeRepositoryId: ObjectID | undefined = undefined;

  if (rawRepoId) {
    if (!ObjectID.isValidUUID(rawRepoId)) {
      throw new BadDataException("Provide a valid UUID for codeRepositoryId.");
    }
    codeRepositoryId = new ObjectID(rawRepoId);
  }

  if (rawNumber !== undefined) {
    if (
      !Number.isSafeInteger(rawNumber) ||
      rawNumber <= 0 ||
      rawNumber > PULL_REQUEST_NUMBER_MAX
    ) {
      throw new BadDataException(
        "Provide a positive integer for pullRequestNumber.",
      );
    }
  }

  if (rawUrl) {
    const link: PullRequestLink | null = parsePullRequestLink(rawUrl);

    if (!link) {
      throw new BadDataException(
        "Invalid pullRequestUrl. Expected a GitHub (/pull/<number>), GitLab (/-/merge_requests/<number>), or Forgejo/Gitea (/pulls/<number>) URL.",
      );
    }

    if (rawNumber !== undefined && rawNumber !== link.number) {
      throw new BadDataException(
        `The pullRequestNumber (${rawNumber}) does not match pullRequestUrl (#${link.number}).`,
      );
    }

    return {
      kind: "url",
      link,
      ...(codeRepositoryId ? { codeRepositoryId } : {}),
      pullRequestNumber: link.number,
    };
  }

  if (!codeRepositoryId || rawNumber === undefined) {
    throw new BadDataException(
      "Provide either pullRequestUrl or both codeRepositoryId and pullRequestNumber.",
    );
  }

  return {
    kind: "repository",
    codeRepositoryId,
    pullRequestNumber: rawNumber,
  };
}

/*
 * Verifies that a connected CodeRepository matches the host, owner, repository
 * name, and provider type of a parsed PullRequestLink. Throws BadDataException
 * on any mismatch so a caller cannot attach a PR from another repo/host.
 */
export function verifyRepositoryMatchesPullRequestLink(
  repository: CodeRepository,
  link: PullRequestLink,
): void {
  if (!isRepositoryOfLink(repository, link)) {
    throw new BadDataException(
      `Pull request URL (${link.owner}/${link.repository}#${link.number}) does not match connected repository ${repository.organizationName || ""}/${repository.repositoryName || repository.name || repository.id?.toString() || ""}.`,
    );
  }

  const repoHostType: CodeRepositoryType = CodeHost.readType(
    repository.repositoryHostedAt,
  );

  const hostCompatible: boolean =
    (link.type === CodeRepositoryType.GitHub &&
      repoHostType === CodeRepositoryType.GitHub) ||
    (link.type === CodeRepositoryType.GitLab &&
      repoHostType === CodeRepositoryType.GitLab) ||
    (link.type === CodeRepositoryType.Forgejo &&
      repoHostType === CodeRepositoryType.Forgejo);

  if (!hostCompatible) {
    throw new BadDataException(
      `Pull request URL host type (${link.type}) does not match connected repository host type (${repoHostType}).`,
    );
  }
}

/*
 * Builds a canonical pull/merge request URL from a connected CodeRepository
 * and PR number when the caller registers by (codeRepositoryId, pullRequestNumber).
 */
export function buildPullRequestUrlForRepository(
  repository: CodeRepository,
  pullRequestNumber: number,
): string | undefined {
  const page: string = getRepositoryPageAddress(repository)
    .trim()
    .replace(/\/+$/, "")
    .replace(/\.git$/i, "");

  if (!page) {
    return undefined;
  }

  const hostType: CodeRepositoryType = CodeHost.readType(
    repository.repositoryHostedAt,
  );

  switch (hostType) {
    case CodeRepositoryType.GitHub:
      return `${page}/pull/${pullRequestNumber}`;
    case CodeRepositoryType.GitLab:
      return `${page}/-/merge_requests/${pullRequestNumber}`;
    case CodeRepositoryType.Forgejo:
      return `${page}/pulls/${pullRequestNumber}`;
    default:
      return undefined;
  }
}

// Maps FixProductionStatus -> user/agent-friendly polling verdict status.
export function mapProductionStatusToVerdictStatus(
  status: FixProductionStatus | undefined | null,
): PullRequestProductionVerdictStatus {
  switch (status) {
    case FixProductionStatus.AwaitingDeploy:
      return "WaitingForDeploy";
    case FixProductionStatus.Watching:
      return "Watching";
    case FixProductionStatus.Verified:
      return "Verified";
    case FixProductionStatus.Regressed:
      return "Regressed";
    case FixProductionStatus.Unverifiable:
      return "Unverifiable";
    default:
      return "NotStarted";
  }
}

// Pure parser for watch-pull-request payloads (shared by REST API & MCP).
export function parseWatchPullRequestInput(
  raw: Record<string, unknown>,
): WatchPullRequestInput {
  const pullRequestUrl: string | undefined = readOptionalTrimmedString(
    raw,
    "pullRequestUrl",
    2000,
  );
  const codeRepositoryId: string | undefined = readOptionalUuidString(
    raw,
    "codeRepositoryId",
  );
  const pullRequestNumber: number | undefined =
    readOptionalPullRequestNumber(raw);

  const checkType: ExternalPullRequestCheckType | undefined =
    readOptionalEnumValue(
      raw,
      "checkType",
      Object.values(ExternalPullRequestCheckType),
    );
  const exceptionId: string | undefined = readOptionalUuidString(
    raw,
    "exceptionId",
  );
  const exceptionFingerprint: string | undefined = readOptionalTrimmedString(
    raw,
    "exceptionFingerprint",
    500,
  );
  const serviceId: string | undefined = readOptionalUuidString(
    raw,
    "serviceId",
  );
  const spanName: string | undefined = readOptionalTrimmedString(
    raw,
    "spanName",
    MAX_EXTERNAL_WATCH_TEXT_LENGTH,
  );
  const incidentId: string | undefined = readOptionalUuidString(
    raw,
    "incidentId",
  );
  const alertId: string | undefined = readOptionalUuidString(raw, "alertId");
  const monitorIds: Array<string> | undefined = readOptionalStringArray(
    raw,
    "monitorIds",
    {
      maxItems: MAX_EXTERNAL_WATCH_MONITOR_IDS,
      maxItemLength: 64,
      requireUuid: true,
    },
  );
  const subjectKind: IncidentAlertAiSubjectKind | undefined =
    readOptionalEnumValue(raw, "subjectKind", ["incident", "alert"]);
  const insightId: string | undefined = readOptionalUuidString(
    raw,
    "insightId",
  );

  const rawSignals: Array<string> | undefined = readOptionalStringArray(
    raw,
    "telemetrySignals",
    { maxItems: 2, maxItemLength: 32 },
  );
  let telemetrySignals: Array<TelemetryFixSignal> | undefined = undefined;

  if (rawSignals) {
    telemetrySignals = rawSignals.map((signal: string): TelemetryFixSignal => {
      const match: TelemetryFixSignal | undefined = Object.values(
        TelemetryFixSignal,
      ).find((candidate: TelemetryFixSignal): boolean => {
        return candidate.toLowerCase() === signal.toLowerCase();
      });

      if (!match) {
        throw new BadDataException(
          `Invalid telemetry signal "${signal}". Expected Spans or Logs.`,
        );
      }

      return match;
    });
  }

  const telemetryCandidates: Array<string> | undefined =
    readOptionalStringArray(raw, "telemetryCandidates", {
      maxItems: MAX_EXTERNAL_WATCH_TELEMETRY_CANDIDATES,
      maxItemLength: 200,
    });

  const profileFunction: string | undefined = readOptionalTrimmedString(
    raw,
    "profileFunction",
    MAX_EXTERNAL_WATCH_TEXT_LENGTH,
  );
  const profileFileName: string | undefined = readOptionalTrimmedString(
    raw,
    "profileFileName",
    MAX_EXTERNAL_WATCH_TEXT_LENGTH,
  );
  const profileType: string | undefined = readOptionalTrimmedString(
    raw,
    "profileType",
    64,
  );

  const logKind: LogPatternFixKind | undefined = readOptionalEnumValue(
    raw,
    "logKind",
    Object.values(LogPatternFixKind),
  );
  const logPattern: string | undefined = readOptionalTrimmedString(
    raw,
    "logPattern",
    500,
  );
  const logSearchText: string | undefined = readOptionalTrimmedString(
    raw,
    "logSearchText",
    500,
  );

  const metricKind: MetricHealthFixKind | undefined = readOptionalEnumValue(
    raw,
    "metricKind",
    Object.values(MetricHealthFixKind),
  );
  const metricName: string | undefined = readOptionalTrimmedString(
    raw,
    "metricName",
    MAX_EXTERNAL_WATCH_TEXT_LENGTH,
  );
  const attributeKey: string | undefined = readOptionalTrimmedString(
    raw,
    "attributeKey",
    MAX_EXTERNAL_WATCH_TEXT_LENGTH,
  );
  const namePattern: string | undefined = readOptionalTrimmedString(
    raw,
    "namePattern",
    MAX_EXTERNAL_WATCH_TEXT_LENGTH,
  );
  const bucketProblem: string | undefined = readOptionalTrimmedString(
    raw,
    "bucketProblem",
    64,
  );
  const targetValue: number | undefined = readOptionalFiniteNumber(
    raw,
    "targetValue",
  );

  const title: string | undefined = readOptionalTrimmedString(
    raw,
    "title",
    MAX_EXTERNAL_WATCH_TITLE_LENGTH,
  );
  const description: string | undefined = readOptionalTrimmedString(
    raw,
    "description",
    MAX_EXTERNAL_WATCH_DESCRIPTION_LENGTH,
  );
  const headRefName: string | undefined = readOptionalTrimmedString(
    raw,
    "headRefName",
    255,
  );
  const baseRefName: string | undefined = readOptionalTrimmedString(
    raw,
    "baseRefName",
    255,
  );

  const mergeCommitSha: string | undefined = readOptionalTrimmedString(
    raw,
    "mergeCommitSha",
    64,
  );

  if (mergeCommitSha && !GitHubCommits.isCommitSha(mergeCommitSha)) {
    throw new BadDataException(
      "Provide a valid Git commit SHA (7 to 40 hex characters) for mergeCommitSha.",
    );
  }

  const mergedAt: Date | undefined = readOptionalIsoDate(raw, "mergedAt");
  const postVerdictComment: boolean | undefined = readOptionalBoolean(
    raw,
    "postVerdictComment",
  );
  const guardrailWatchHours: number | undefined = readOptionalFiniteNumber(
    raw,
    "guardrailWatchHours",
  );

  if (
    guardrailWatchHours !== undefined &&
    (guardrailWatchHours < MIN_GUARDRAIL_WATCH_HOURS ||
      guardrailWatchHours > MAX_GUARDRAIL_WATCH_HOURS)
  ) {
    throw new BadDataException(
      `Provide a guardrailWatchHours value between ${MIN_GUARDRAIL_WATCH_HOURS} and ${MAX_GUARDRAIL_WATCH_HOURS}.`,
    );
  }

  const source: string | undefined = readOptionalTrimmedString(
    raw,
    "source",
    100,
  );

  return {
    pullRequestUrl,
    codeRepositoryId,
    pullRequestNumber,
    checkType,
    exceptionId,
    exceptionFingerprint,
    serviceId,
    spanName,
    incidentId,
    alertId,
    monitorIds,
    subjectKind,
    insightId,
    telemetrySignals,
    telemetryCandidates,
    profileFunction,
    profileFileName,
    profileType,
    logKind,
    logPattern,
    logSearchText,
    metricKind,
    metricName,
    attributeKey,
    namePattern,
    bucketProblem,
    targetValue,
    title,
    description,
    headRefName,
    baseRefName,
    mergeCommitSha,
    mergedAt,
    postVerdictComment,
    guardrailWatchHours,
    source,
  };
}

// Pure parser for get-production-verdict payloads (shared by REST API & MCP).
export function parseGetPullRequestVerdictInput(
  raw: Record<string, unknown>,
): GetPullRequestVerdictInput {
  const pullRequestId: string | undefined = readOptionalUuidString(
    raw,
    "pullRequestId",
  );
  const pullRequestUrl: string | undefined = readOptionalTrimmedString(
    raw,
    "pullRequestUrl",
    2000,
  );
  const codeRepositoryId: string | undefined = readOptionalUuidString(
    raw,
    "codeRepositoryId",
  );
  const pullRequestNumber: number | undefined =
    readOptionalPullRequestNumber(raw);

  if (
    !pullRequestId &&
    !pullRequestUrl &&
    (!codeRepositoryId || pullRequestNumber === undefined)
  ) {
    throw new BadDataException(
      "Provide pullRequestId, pullRequestUrl, or both codeRepositoryId and pullRequestNumber.",
    );
  }

  return {
    pullRequestId,
    pullRequestUrl,
    codeRepositoryId,
    pullRequestNumber,
  };
}

function inferMetricKind(
  input: WatchPlanInput,
): MetricHealthFixKind | undefined {
  if (input.metricKind) {
    return input.metricKind;
  }

  if (input.metricName && input.attributeKey) {
    return MetricHealthFixKind.HighCardinalityAttribute;
  }

  if (input.namePattern) {
    return MetricHealthFixKind.HighCardinalityName;
  }

  if (input.metricName && input.bucketProblem) {
    return MetricHealthFixKind.HistogramBuckets;
  }

  if (input.metricName) {
    return MetricHealthFixKind.MetricDrift;
  }

  if (input.serviceId) {
    return MetricHealthFixKind.MissingMetrics;
  }

  return undefined;
}

function inferLogKind(input: WatchPlanInput): LogPatternFixKind {
  if (input.logKind) {
    return input.logKind;
  }

  if (input.logPattern || input.logSearchText) {
    return LogPatternFixKind.ErrorPattern;
  }

  if (input.spanName) {
    return LogPatternFixKind.SilentFailures;
  }

  return LogPatternFixKind.ErrorLogSpike;
}

/*
 * Pure mapping from requested verification targets into (productionCheck,
 * mode, externalWatch). Enforces required parameters per check type so
 * misconfigured watches fail fast with clear 400 errors at registration time.
 */
export function resolveExternalWatchPlan(
  input: WatchPlanInput,
): ResolvedExternalWatchPlan {
  const hasMonitors: boolean = Boolean(
    input.monitorIds && input.monitorIds.length > 0,
  );

  let chosenType: ExternalPullRequestCheckType | undefined = input.checkType;

  if (!chosenType) {
    if (input.exceptionId || input.exceptionFingerprint) {
      chosenType = ExternalPullRequestCheckType.Exception;
    } else if (input.profileFunction) {
      chosenType = ExternalPullRequestCheckType.Profile;
    } else if (input.incidentId || input.alertId) {
      chosenType = ExternalPullRequestCheckType.Recurrence;
    } else if (
      input.metricKind ||
      input.metricName ||
      input.namePattern ||
      input.attributeKey
    ) {
      chosenType = ExternalPullRequestCheckType.MetricHealth;
    } else if (input.logKind || input.logPattern || input.logSearchText) {
      chosenType = ExternalPullRequestCheckType.LogPattern;
    } else if (input.spanName) {
      chosenType = ExternalPullRequestCheckType.Performance;
    } else if (
      (input.telemetrySignals && input.telemetrySignals.length > 0) ||
      (input.telemetryCandidates && input.telemetryCandidates.length > 0)
    ) {
      chosenType = ExternalPullRequestCheckType.Telemetry;
    } else if (input.insightType) {
      const fromInsight: FixProductionCheck | null =
        FixProductionCheckHelper.forInsightType(input.insightType);

      if (fromInsight) {
        chosenType = fromInsight as unknown as ExternalPullRequestCheckType;
      }
    }

    if (!chosenType && (input.serviceId || hasMonitors)) {
      chosenType = ExternalPullRequestCheckType.DeployGuardrail;
    }
  }

  if (!chosenType) {
    throw new BadDataException(
      "Specify what to verify: exceptionId/exceptionFingerprint, serviceId (for deploy guardrails, performance, profile, log, metric, or telemetry), incidentId/alertId/monitorIds, or insightId.",
    );
  }

  const baseMeta: Omit<
    ExternalPullRequestWatchMetadata,
    "mode" | "productionCheck"
  > = {
    registeredByExternalAgent: true,
    postVerdictComment: input.postVerdictComment,
    registeredAt: input.now.toISOString(),
    ...(input.source ? { registeredBySource: input.source } : {}),
    ...(input.userId ? { registeredByUserId: input.userId } : {}),
    ...(input.serviceId ? { targetServiceId: input.serviceId } : {}),
    ...(input.insightId ? { targetInsightId: input.insightId } : {}),
  };

  switch (chosenType) {
    case ExternalPullRequestCheckType.Exception: {
      if (
        !input.exceptionId &&
        !input.exceptionFingerprint &&
        !input.insightId
      ) {
        throw new BadDataException(
          "Exception verification requires exceptionId, exceptionFingerprint, or an exception insightId.",
        );
      }

      return {
        productionCheck: FixProductionCheck.Exception,
        mode: ExternalPullRequestWatchMode.TargetCheck,
        externalWatch: {
          ...baseMeta,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Exception,
          ...(input.exceptionId
            ? { targetExceptionId: input.exceptionId }
            : {}),
          ...(input.exceptionFingerprint
            ? { targetExceptionFingerprint: input.exceptionFingerprint }
            : {}),
        },
      };
    }

    case ExternalPullRequestCheckType.Performance: {
      if (!input.serviceId && !input.insightId) {
        throw new BadDataException(
          "Performance verification requires serviceId (with optional spanName) or a performance insightId.",
        );
      }

      return {
        productionCheck: FixProductionCheck.Performance,
        mode: ExternalPullRequestWatchMode.TargetCheck,
        externalWatch: {
          ...baseMeta,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Performance,
          ...(input.spanName ? { targetSpanName: input.spanName } : {}),
        },
      };
    }

    case ExternalPullRequestCheckType.Recurrence: {
      if (!input.incidentId && !input.alertId && !hasMonitors) {
        throw new BadDataException(
          "Recurrence verification requires incidentId, alertId, or monitorIds.",
        );
      }

      const subjectKind: IncidentAlertAiSubjectKind =
        input.subjectKind || (input.alertId ? "alert" : "incident");

      return {
        productionCheck: FixProductionCheck.Recurrence,
        mode: ExternalPullRequestWatchMode.TargetCheck,
        externalWatch: {
          ...baseMeta,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Recurrence,
          ...(input.incidentId ? { targetIncidentId: input.incidentId } : {}),
          ...(input.alertId ? { targetAlertId: input.alertId } : {}),
          ...(hasMonitors ? { targetMonitorIds: input.monitorIds } : {}),
          targetSubjectKind: subjectKind,
        },
      };
    }

    case ExternalPullRequestCheckType.Telemetry: {
      const signals: Array<TelemetryFixSignal> =
        input.telemetrySignals && input.telemetrySignals.length > 0
          ? input.telemetrySignals
          : [TelemetryFixSignal.Spans, TelemetryFixSignal.Logs];

      return {
        productionCheck: FixProductionCheck.Telemetry,
        mode: ExternalPullRequestWatchMode.TargetCheck,
        externalWatch: {
          ...baseMeta,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Telemetry,
          targetTelemetrySignals: signals,
          ...(input.telemetryCandidates && input.telemetryCandidates.length > 0
            ? { targetTelemetryCandidates: input.telemetryCandidates }
            : {}),
        },
      };
    }

    case ExternalPullRequestCheckType.Profile: {
      if ((!input.serviceId || !input.profileFunction) && !input.insightId) {
        throw new BadDataException(
          "Profile verification requires serviceId and profileFunction (or a profile insightId).",
        );
      }

      return {
        productionCheck: FixProductionCheck.Profile,
        mode: ExternalPullRequestWatchMode.TargetCheck,
        externalWatch: {
          ...baseMeta,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.Profile,
          ...(input.profileFunction
            ? { targetFunctionName: input.profileFunction }
            : {}),
          ...(input.profileFileName
            ? { targetFileName: input.profileFileName }
            : {}),
          ...(input.profileType
            ? { targetProfileType: input.profileType }
            : {}),
        },
      };
    }

    case ExternalPullRequestCheckType.LogPattern: {
      const logKind: LogPatternFixKind = inferLogKind(input);

      if (!input.insightId) {
        if (
          (logKind === LogPatternFixKind.NoisyPattern ||
            logKind === LogPatternFixKind.NoTraceContext ||
            logKind === LogPatternFixKind.SilentFailures) &&
          !input.serviceId
        ) {
          throw new BadDataException(
            `LogPattern check '${logKind}' requires serviceId.`,
          );
        }

        if (
          (logKind === LogPatternFixKind.ErrorPattern ||
            logKind === LogPatternFixKind.NoisyPattern) &&
          !input.logPattern &&
          !input.logSearchText
        ) {
          throw new BadDataException(
            `LogPattern check '${logKind}' requires logPattern or logSearchText.`,
          );
        }

        if (logKind === LogPatternFixKind.SilentFailures && !input.spanName) {
          throw new BadDataException(
            "LogPattern check 'SilentFailures' requires spanName (operation name).",
          );
        }
      }

      return {
        productionCheck: FixProductionCheck.LogPattern,
        mode: ExternalPullRequestWatchMode.TargetCheck,
        externalWatch: {
          ...baseMeta,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.LogPattern,
          targetLogKind: logKind,
          ...(input.logPattern ? { targetLogPattern: input.logPattern } : {}),
          ...(input.logSearchText
            ? { targetLogSearchText: input.logSearchText }
            : {}),
          ...(input.spanName ? { targetSpanName: input.spanName } : {}),
        },
      };
    }

    case ExternalPullRequestCheckType.MetricHealth: {
      const metricKind: MetricHealthFixKind | undefined =
        inferMetricKind(input);

      if (!input.insightId) {
        if (!metricKind) {
          throw new BadDataException(
            "MetricHealth verification requires metricKind, metricName, namePattern, or serviceId.",
          );
        }

        if (
          metricKind !== MetricHealthFixKind.MetricDrift &&
          !input.serviceId
        ) {
          throw new BadDataException(
            `MetricHealth check '${metricKind}' requires serviceId.`,
          );
        }

        if (
          metricKind === MetricHealthFixKind.HighCardinalityAttribute &&
          (!input.metricName || !input.attributeKey)
        ) {
          throw new BadDataException(
            "MetricHealth check 'HighCardinalityAttribute' requires metricName and attributeKey.",
          );
        }

        if (
          metricKind === MetricHealthFixKind.HighCardinalityName &&
          !input.namePattern
        ) {
          throw new BadDataException(
            "MetricHealth check 'HighCardinalityName' requires namePattern.",
          );
        }

        if (
          (metricKind === MetricHealthFixKind.HistogramBuckets ||
            metricKind === MetricHealthFixKind.MetricDrift) &&
          !input.metricName
        ) {
          throw new BadDataException(
            `MetricHealth check '${metricKind}' requires metricName.`,
          );
        }
      }

      return {
        productionCheck: FixProductionCheck.MetricHealth,
        mode: ExternalPullRequestWatchMode.TargetCheck,
        externalWatch: {
          ...baseMeta,
          mode: ExternalPullRequestWatchMode.TargetCheck,
          productionCheck: FixProductionCheck.MetricHealth,
          ...(metricKind ? { targetMetricKind: metricKind } : {}),
          ...(input.metricName ? { targetMetricName: input.metricName } : {}),
          ...(input.attributeKey
            ? { targetMetricAttributeKey: input.attributeKey }
            : {}),
          ...(input.namePattern
            ? { targetMetricNamePattern: input.namePattern }
            : {}),
          ...(input.bucketProblem
            ? { targetMetricBucketProblem: input.bucketProblem }
            : {}),
          ...(input.targetValue !== undefined
            ? { targetMetricTargetValue: input.targetValue }
            : {}),
        },
      };
    }

    case ExternalPullRequestCheckType.DeployGuardrail: {
      if (!input.serviceId && !hasMonitors) {
        throw new BadDataException(
          "DeployGuardrail verification requires serviceId or monitorIds.",
        );
      }

      return {
        // Stored under Telemetry column value; mode=DeployGuardrail dispatches to FixProductionSideEffectGuard.
        productionCheck: FixProductionCheck.Telemetry,
        mode: ExternalPullRequestWatchMode.DeployGuardrail,
        externalWatch: {
          ...baseMeta,
          mode: ExternalPullRequestWatchMode.DeployGuardrail,
          productionCheck: FixProductionCheck.Telemetry,
          ...(hasMonitors ? { targetMonitorIds: input.monitorIds } : {}),
          ...(input.guardrailWatchHours !== undefined
            ? { guardrailWatchHours: Math.round(input.guardrailWatchHours) }
            : {}),
        },
      };
    }
  }
}

export default class ExternalPullRequestWatch {
  /*
   * Register (or idempotently update) any human-authored or external-agent
   * pull/merge request for automated merge -> deploy -> production
   * verification.
   */
  @CaptureSpan()
  public static async watchPullRequest(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    input: Record<string, unknown> | WatchPullRequestInput;
    now?: Date | undefined;
  }): Promise<WatchPullRequestResult> {
    ExternalPullRequestWatch.assertTenantBoundary(data.projectId, data.props);

    const parsedInput: WatchPullRequestInput = parseWatchPullRequestInput(
      data.input as Record<string, unknown>,
    );
    const ref: ParsedExternalPullRequestReference =
      parseExternalPullRequestReference(parsedInput);
    const now: Date = data.now || OneUptimeDate.getCurrentDate();

    // 1. Resolve connected CodeRepository strictly under caller's read RBAC.
    const repository: CodeRepository =
      await ExternalPullRequestWatch.resolveReadableRepository({
        projectId: data.projectId,
        props: data.props,
        ref,
      });

    // 2. Enforce write permission on the repository (Edit Code Repository / Member+).
    const canWrite: boolean = await CodeTaskAccess.canAskInRepository({
      props: data.props,
      projectId: data.projectId,
      repositoryId: repository.id!,
    });

    if (!canWrite) {
      throw new NotAuthorizedException(EXTERNAL_REPO_WRITE_REFUSED_MESSAGE);
    }

    // 3. Validate all target records under caller's own RBAC and single-project scope.
    let resolvedExceptionId: string | undefined = parsedInput.exceptionId;
    let resolvedExceptionFingerprint: string | undefined =
      parsedInput.exceptionFingerprint;
    let resolvedServiceId: string | undefined = parsedInput.serviceId;
    let resolvedInsightType: string | undefined = undefined;
    const carriedIncidentIds: Array<string> = [];
    const carriedAlertIds: Array<string> = [];

    if (parsedInput.exceptionId || parsedInput.exceptionFingerprint) {
      const exception: TelemetryException | null =
        await TelemetryExceptionService.findOneBy({
          query: {
            projectId: data.projectId,
            ...(parsedInput.exceptionId
              ? { _id: parsedInput.exceptionId }
              : { fingerprint: parsedInput.exceptionFingerprint! }),
          },
          select: {
            _id: true,
            projectId: true,
            fingerprint: true,
            primaryEntityId: true,
          },
          props: data.props,
        });

      if (!exception?.id) {
        throw new NotFoundException(
          "Telemetry exception not found in this project, or you do not have access to it.",
        );
      }

      resolvedExceptionId = exception.id.toString();
      resolvedExceptionFingerprint =
        exception.fingerprint || parsedInput.exceptionFingerprint;

      if (!resolvedServiceId && exception.primaryEntityId) {
        resolvedServiceId = exception.primaryEntityId.toString();
      }
    }

    if (parsedInput.serviceId) {
      const service: Service | null = await ServiceService.findOneBy({
        query: {
          _id: parsedInput.serviceId,
          projectId: data.projectId,
        },
        select: { _id: true, name: true },
        props: data.props,
      });

      if (!service?.id) {
        throw new NotFoundException(
          "Service not found in this project, or you do not have access to it.",
        );
      }
    }

    if (parsedInput.incidentId) {
      const incident: Incident | null = await IncidentService.findOneBy({
        query: {
          _id: parsedInput.incidentId,
          projectId: data.projectId,
        },
        select: { _id: true },
        props: data.props,
      });

      if (!incident?.id) {
        throw new NotFoundException(
          "Incident not found in this project, or you do not have access to it.",
        );
      }

      carriedIncidentIds.push(incident.id.toString());
    }

    if (parsedInput.alertId) {
      const alert: Alert | null = await AlertService.findOneBy({
        query: {
          _id: parsedInput.alertId,
          projectId: data.projectId,
        },
        select: { _id: true },
        props: data.props,
      });

      if (!alert?.id) {
        throw new NotFoundException(
          "Alert not found in this project, or you do not have access to it.",
        );
      }

      carriedAlertIds.push(alert.id.toString());
    }

    if (parsedInput.monitorIds && parsedInput.monitorIds.length > 0) {
      const monitorObjectIds: Array<ObjectID> = parsedInput.monitorIds.map(
        (id: string): ObjectID => {
          return new ObjectID(id);
        },
      );
      const monitors: Array<Monitor> = await MonitorService.findBy({
        query: {
          _id: QueryHelper.any(monitorObjectIds),
          projectId: data.projectId,
        },
        select: { _id: true },
        limit: monitorObjectIds.length,
        skip: 0,
        props: data.props,
      });

      if (monitors.length !== monitorObjectIds.length) {
        throw new NotFoundException(
          "One or more monitors were not found in this project, or you do not have access to them.",
        );
      }
    }

    if (parsedInput.insightId) {
      let insightQuery: Query<AIInsight> = {
        _id: parsedInput.insightId,
        projectId: data.projectId,
      };
      insightQuery = AIRunOutputReadFilter.applyToRunKey({
        query: insightQuery,
        props: data.props,
        modelType: AIInsight,
        column: "triageAiRunId",
      });
      insightQuery = AIRunOutputReadFilter.applyToRunKey({
        query: insightQuery,
        props: data.props,
        modelType: AIInsight,
        column: "fixAiRunId",
      });

      const insight: AIInsight | null = await AIInsightService.findOneBy({
        query: insightQuery,
        select: {
          _id: true,
          insightType: true,
          telemetryServiceId: true,
          telemetryExceptionId: true,
        },
        props: data.props,
      });

      if (!insight?.id) {
        throw new NotFoundException(
          "AI Insight not found in this project, or you do not have access to it.",
        );
      }

      resolvedInsightType = insight.insightType || undefined;

      if (!resolvedServiceId && insight.telemetryServiceId) {
        resolvedServiceId = insight.telemetryServiceId.toString();
      }

      if (!resolvedExceptionId && insight.telemetryExceptionId) {
        resolvedExceptionId = insight.telemetryExceptionId.toString();
      }
    }

    // 4. Resolve check type, mode, and baseline metadata.
    const plan: ResolvedExternalWatchPlan = resolveExternalWatchPlan({
      checkType: parsedInput.checkType,
      exceptionId: resolvedExceptionId,
      exceptionFingerprint: resolvedExceptionFingerprint,
      serviceId: resolvedServiceId,
      spanName: parsedInput.spanName,
      incidentId: parsedInput.incidentId,
      alertId: parsedInput.alertId,
      monitorIds: parsedInput.monitorIds,
      subjectKind: parsedInput.subjectKind,
      insightId: parsedInput.insightId,
      insightType: resolvedInsightType,
      telemetrySignals: parsedInput.telemetrySignals,
      telemetryCandidates: parsedInput.telemetryCandidates,
      profileFunction: parsedInput.profileFunction,
      profileFileName: parsedInput.profileFileName,
      profileType: parsedInput.profileType,
      logKind: parsedInput.logKind,
      logPattern: parsedInput.logPattern,
      logSearchText: parsedInput.logSearchText,
      metricKind: parsedInput.metricKind,
      metricName: parsedInput.metricName,
      attributeKey: parsedInput.attributeKey,
      namePattern: parsedInput.namePattern,
      bucketProblem: parsedInput.bucketProblem,
      targetValue: parsedInput.targetValue,
      postVerdictComment: parsedInput.postVerdictComment !== false,
      guardrailWatchHours: parsedInput.guardrailWatchHours,
      source: parsedInput.source,
      userId: data.props.userId?.toString(),
      now,
    });

    // 5. Read live PR state from the code host (best effort).
    const hostState: CodeHostPullRequestState | null =
      await ExternalPullRequestWatch.readHostPullRequestState({
        projectId: data.projectId,
        repositoryId: repository.id!,
        pullRequestNumber: ref.pullRequestNumber,
      });

    if (hostState?.state === PullRequestState.Closed) {
      throw new BadDataException(
        "This pull request is closed without merging and cannot be watched in production.",
      );
    }

    const effectiveState: PullRequestState =
      hostState?.state === PullRequestState.Merged || parsedInput.mergeCommitSha
        ? PullRequestState.Merged
        : PullRequestState.Open;
    const effectiveMergeCommitSha: string | undefined =
      hostState?.mergeCommitSha || parsedInput.mergeCommitSha;
    const effectiveMergedAt: Date | undefined =
      hostState?.mergedAt ||
      parsedInput.mergedAt ||
      (effectiveState === PullRequestState.Merged ? now : undefined);

    const canonicalUrl: string | undefined =
      ref.kind === "url"
        ? ref.link.url
        : buildPullRequestUrlForRepository(repository, ref.pullRequestNumber);

    const defaultTitle: string = getPullRequestLinkName({
      owner: repository.organizationName || "repo",
      repository: repository.repositoryName || repository.name || "pr",
      number: ref.pullRequestNumber,
    });
    const resolvedTitle: string = (parsedInput.title || defaultTitle).slice(
      0,
      MAX_EXTERNAL_WATCH_TITLE_LENGTH,
    );

    // 6. Idempotently update existing row for (projectId, codeRepositoryId, pullRequestNumber), or create one.
    const existing: AIAgentTaskPullRequest | null =
      await AIAgentTaskPullRequestService.findOneBy({
        query: {
          projectId: data.projectId,
          codeRepositoryId: repository.id!,
          pullRequestNumber: ref.pullRequestNumber,
        },
        select: {
          _id: true,
          projectId: true,
          aiRunId: true,
          codeRepositoryId: true,
          pullRequestNumber: true,
          pullRequestUrl: true,
          pullRequestState: true,
          title: true,
          mergeCommitSha: true,
          mergedAt: true,
          deployedAt: true,
          deployedVersion: true,
          deployedCommitSha: true,
          productionCheck: true,
          productionStatus: true,
          productionStatusAt: true,
          productionSummary: true,
          productionBaseline: true,
          carriedIncidentIds: true,
          carriedAlertIds: true,
        },
        props: { isRoot: true },
      });

    const carries: CarriedRecordIds = CarriedRecords.of({
      incidentIds: carriedIncidentIds,
      alertIds: carriedAlertIds,
    });

    if (existing?.id) {
      // Never leak or overwrite a PR row carrying a private incident/alert hidden from the caller.
      if (!data.props.isRoot && !data.props.isMasterAdmin) {
        const visibleExisting: AIAgentTaskPullRequest | null =
          await AIAgentTaskPullRequestService.findOneBy({
            query: {
              _id: existing.id.toString(),
              projectId: data.projectId,
            },
            select: { _id: true },
            props: data.props,
          });

        if (!visibleExisting) {
          throw new NotFoundException(EXTERNAL_PR_NOT_FOUND_MESSAGE);
        }
      }

      if (
        existing.pullRequestState === PullRequestState.Closed &&
        hostState?.state !== PullRequestState.Open &&
        effectiveState !== PullRequestState.Merged
      ) {
        throw new BadDataException(
          "This pull request is closed without merging and cannot be watched in production.",
        );
      }

      const mergedBaseline: FixProductionBaseline = {
        ...(existing.productionBaseline || {}),
        externalWatch: plan.externalWatch,
      };
      const mergedCarries: CarriedRecordIds = CarriedRecords.merge(
        CarriedRecords.ofRow(existing),
        carries,
      );

      const finalState: PullRequestState =
        existing.pullRequestState === PullRequestState.Merged ||
        effectiveState === PullRequestState.Merged
          ? PullRequestState.Merged
          : PullRequestState.Open;

      const updateData: Record<string, unknown> = {
        productionCheck: plan.productionCheck,
        productionBaseline: mergedBaseline,
        ...(canonicalUrl && !existing.pullRequestUrl
          ? { pullRequestUrl: URL.fromString(canonicalUrl) }
          : {}),
        ...(parsedInput.title ? { title: resolvedTitle } : {}),
        ...(parsedInput.description
          ? { description: parsedInput.description }
          : {}),
        ...(parsedInput.headRefName
          ? { headRefName: parsedInput.headRefName }
          : {}),
        ...(parsedInput.baseRefName
          ? { baseRefName: parsedInput.baseRefName }
          : {}),
        ...(mergedCarries.incidentIds.length > 0
          ? { carriedIncidentIds: mergedCarries.incidentIds }
          : {}),
        ...(mergedCarries.alertIds.length > 0
          ? { carriedAlertIds: mergedCarries.alertIds }
          : {}),
      };

      let resultStatus: FixProductionStatus | undefined =
        existing.productionStatus;
      let resultSummary: string | undefined = existing.productionSummary;
      let resultMergedAt: Date | undefined = existing.mergedAt;
      let resultMergeSha: string | undefined = existing.mergeCommitSha;

      if (finalState === PullRequestState.Merged) {
        updateData["pullRequestState"] = PullRequestState.Merged;
        resultMergeSha = existing.mergeCommitSha || effectiveMergeCommitSha;
        resultMergedAt = existing.mergedAt || effectiveMergedAt || now;

        if (!existing.productionStatus) {
          const mergedFields: FixMergedFields = fieldsWhenMerged({
            mergeCommitSha: resultMergeSha,
            mergedAt: resultMergedAt,
            productionCheck: plan.productionCheck,
            now,
          });

          Object.assign(updateData, mergedFields);
          resultStatus = mergedFields.productionStatus;
          resultSummary = mergedFields.productionSummary;
          resultMergedAt = mergedFields.mergedAt;
          resultMergeSha = mergedFields.mergeCommitSha || resultMergeSha;
        } else {
          if (resultMergeSha && !existing.mergeCommitSha) {
            updateData["mergeCommitSha"] = resultMergeSha;
          }
          if (resultMergedAt && !existing.mergedAt) {
            updateData["mergedAt"] = resultMergedAt;
          }
        }
      }

      await AIAgentTaskPullRequestService.updateOneById({
        id: existing.id,
        data: updateData as never,
        props: { isRoot: true },
      });

      return {
        pullRequestId: existing.id.toString(),
        codeRepositoryId: repository.id!.toString(),
        pullRequestNumber: ref.pullRequestNumber,
        ...(existing.pullRequestUrl?.toString() || canonicalUrl
          ? {
              pullRequestUrl:
                existing.pullRequestUrl?.toString() || canonicalUrl,
            }
          : {}),
        pullRequestState: finalState,
        status: mapProductionStatusToVerdictStatus(resultStatus),
        ...(resultStatus ? { productionStatus: resultStatus } : {}),
        productionCheck: plan.productionCheck,
        watchMode: plan.mode,
        postVerdictComment: plan.externalWatch.postVerdictComment,
        alreadyRegistered: true,
        ...(resultSummary ? { productionSummary: resultSummary } : {}),
        ...(resultMergedAt ? { mergedAt: toIso(resultMergedAt) } : {}),
        ...(resultMergeSha ? { mergeCommitSha: resultMergeSha } : {}),
      };
    }

    const row: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();
    row.projectId = data.projectId;
    row.codeRepositoryId = repository.id!;
    row.pullRequestNumber = ref.pullRequestNumber;
    row.title = resolvedTitle;
    row.pullRequestState = effectiveState;
    row.productionCheck = plan.productionCheck;
    row.productionBaseline = {
      externalWatch: plan.externalWatch,
    };

    if (canonicalUrl) {
      row.pullRequestUrl = URL.fromString(canonicalUrl);
    }

    if (parsedInput.description) {
      row.description = parsedInput.description;
    }

    if (parsedInput.headRefName) {
      row.headRefName = parsedInput.headRefName;
    }

    if (parsedInput.baseRefName) {
      row.baseRefName = parsedInput.baseRefName;
    }

    if (repository.organizationName) {
      row.repoOrganizationName = repository.organizationName;
    }

    if (repository.repositoryName) {
      row.repoName = repository.repositoryName;
    }

    CarriedRecords.writeTo(row, carries);

    if (data.props.userId) {
      row.createdByUserId = data.props.userId;
    }

    if (effectiveState === PullRequestState.Merged) {
      const mergedFields: FixMergedFields = fieldsWhenMerged({
        mergeCommitSha: effectiveMergeCommitSha,
        mergedAt: effectiveMergedAt,
        productionCheck: plan.productionCheck,
        now,
      });

      row.mergedAt = mergedFields.mergedAt;
      if (mergedFields.mergeCommitSha) {
        row.mergeCommitSha = mergedFields.mergeCommitSha;
      }
      if (mergedFields.productionStatus) {
        row.productionStatus = mergedFields.productionStatus;
      }
      if (mergedFields.productionStatusAt) {
        row.productionStatusAt = mergedFields.productionStatusAt;
      }
      if (mergedFields.productionSummary) {
        row.productionSummary = mergedFields.productionSummary;
      }
    } else {
      // Prompt next SyncPullRequestStates sweep to track this open PR immediately.
      row.nextSyncAt = now;
    }

    const created: AIAgentTaskPullRequest =
      await AIAgentTaskPullRequestService.create({
        data: row,
        props: { isRoot: true },
      });

    return {
      pullRequestId: (created.id || created._id)!.toString(),
      codeRepositoryId: repository.id!.toString(),
      pullRequestNumber: ref.pullRequestNumber,
      ...(canonicalUrl ? { pullRequestUrl: canonicalUrl } : {}),
      pullRequestState: effectiveState,
      status: mapProductionStatusToVerdictStatus(row.productionStatus),
      ...(row.productionStatus
        ? { productionStatus: row.productionStatus }
        : {}),
      productionCheck: plan.productionCheck,
      watchMode: plan.mode,
      postVerdictComment: plan.externalWatch.postVerdictComment,
      alreadyRegistered: false,
      ...(row.productionSummary
        ? { productionSummary: row.productionSummary }
        : {}),
      ...(row.mergedAt ? { mergedAt: toIso(row.mergedAt) } : {}),
      ...(row.mergeCommitSha ? { mergeCommitSha: row.mergeCommitSha } : {}),
    };
  }

  /*
   * Read the live production verification status and verdict for any tracked
   * pull request (internal Runner PR or externally registered PR), strictly
   * under caller RBAC, tenant isolation, repository access, and private
   * incident/alert boundaries.
   */
  @CaptureSpan()
  public static async getPullRequestVerdict(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    input: Record<string, unknown> | GetPullRequestVerdictInput;
  }): Promise<PullRequestProductionVerdictResult> {
    ExternalPullRequestWatch.assertTenantBoundary(data.projectId, data.props);

    const parsed: GetPullRequestVerdictInput = parseGetPullRequestVerdictInput(
      data.input as Record<string, unknown>,
    );

    let query: Query<AIAgentTaskPullRequest>;
    let checkedRepositoryId: string | undefined = undefined;

    if (parsed.pullRequestId) {
      query = {
        _id: parsed.pullRequestId,
        projectId: data.projectId,
      };
    } else {
      const ref: ParsedExternalPullRequestReference =
        parseExternalPullRequestReference(parsed);
      const repository: CodeRepository =
        await ExternalPullRequestWatch.resolveReadableRepository({
          projectId: data.projectId,
          props: data.props,
          ref,
        });

      checkedRepositoryId = repository.id!.toString();
      query = {
        projectId: data.projectId,
        codeRepositoryId: repository.id!,
        pullRequestNumber: ref.pullRequestNumber,
      };
    }

    // Strictly uses caller's props: enforces model RBAC, tenant scoping, and AIRunOutputReadFilter.
    const row: AIAgentTaskPullRequest | null =
      await AIAgentTaskPullRequestService.findOneBy({
        query,
        select: VERDICT_READABLE_SELECT,
        props: data.props,
      });

    if (!row?.id) {
      throw new NotFoundException(EXTERNAL_PR_NOT_FOUND_MESSAGE);
    }

    // Enforce label-scoped repository readability when looked up by pullRequestId.
    if (
      row.codeRepositoryId &&
      row.codeRepositoryId.toString() !== checkedRepositoryId
    ) {
      await CodeTaskAccess.getReadableRepository({
        props: data.props,
        projectId: data.projectId,
        repositoryId: row.codeRepositoryId,
      });
    }

    // Read only non-sensitive metadata (watchMode, verdictCommentUrl) after RBAC passed.
    let watchMode: ExternalPullRequestWatchMode | undefined = undefined;
    let verdictCommentUrl: string | undefined = undefined;

    try {
      const baselineRow: AIAgentTaskPullRequest | null =
        await AIAgentTaskPullRequestService.findOneBy({
          query: {
            _id: row.id.toString(),
            projectId: data.projectId,
          },
          select: {
            _id: true,
            productionBaseline: true,
          },
          props: { isRoot: true },
        });

      watchMode = baselineRow?.productionBaseline?.externalWatch?.mode;
      verdictCommentUrl =
        baselineRow?.productionBaseline?.verdictComment?.commentUrl;
    } catch (error) {
      logger.debug(
        `ExternalPullRequestWatch: could not read verdict metadata for PR ${row.id.toString()}: ${error}`,
      );
    }

    const productionStatus: FixProductionStatus | undefined =
      FixProductionStatusHelper.fromDatabaseValue(row.productionStatus);
    const productionCheck: FixProductionCheck | undefined = row.productionCheck
      ? FixProductionCheckHelper.fromDatabaseValue(row.productionCheck)
      : undefined;
    const status: PullRequestProductionVerdictStatus =
      mapProductionStatusToVerdictStatus(productionStatus);

    return {
      pullRequestId: row.id.toString(),
      ...(row.codeRepositoryId
        ? { codeRepositoryId: row.codeRepositoryId.toString() }
        : {}),
      ...(row.pullRequestNumber !== undefined
        ? { pullRequestNumber: row.pullRequestNumber }
        : {}),
      ...(row.pullRequestUrl
        ? { pullRequestUrl: row.pullRequestUrl.toString() }
        : {}),
      pullRequestState: row.pullRequestState || PullRequestState.Open,
      status,
      ...(productionStatus ? { productionStatus } : {}),
      ...(productionCheck ? { productionCheck } : {}),
      ...(watchMode ? { watchMode } : {}),
      ...(row.productionSummary
        ? { productionSummary: row.productionSummary }
        : {}),
      ...(row.mergedAt ? { mergedAt: toIso(row.mergedAt) } : {}),
      ...(row.mergeCommitSha ? { mergeCommitSha: row.mergeCommitSha } : {}),
      ...(row.deployedAt ? { deployedAt: toIso(row.deployedAt) } : {}),
      ...(row.deployedVersion ? { deployedVersion: row.deployedVersion } : {}),
      ...(row.deployedCommitSha
        ? { deployedCommitSha: row.deployedCommitSha }
        : {}),
      ...(row.productionStatusAt
        ? { productionCheckedAt: toIso(row.productionStatusAt) }
        : {}),
      ...(verdictCommentUrl ? { verdictCommentUrl } : {}),
      isFinal: FixProductionStatusHelper.isFinal(productionStatus),
    };
  }

  private static assertTenantBoundary(
    projectId: ObjectID,
    props: DatabaseCommonInteractionProps,
  ): void {
    if (props.isRoot || props.isMasterAdmin) {
      return;
    }

    if (!props.tenantId || props.tenantId.toString() !== projectId.toString()) {
      throw new NotAuthorizedException(
        "Request tenant scope does not match the target project.",
      );
    }
  }

  private static async resolveReadableRepository(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    ref: ParsedExternalPullRequestReference;
  }): Promise<CodeRepository> {
    if (data.ref.codeRepositoryId) {
      const repository: CodeRepository =
        await CodeTaskAccess.getReadableRepository({
          props: data.props,
          projectId: data.projectId,
          repositoryId: data.ref.codeRepositoryId,
        });

      if (data.ref.kind === "url") {
        verifyRepositoryMatchesPullRequestLink(repository, data.ref.link);
      }

      return repository;
    }

    // URL-only reference: search strictly within caller's readable repositories in this project.
    const readableRepos: Array<CodeRepository> =
      await CodeTaskAccess.listReadableRepositories({
        props: data.props,
        projectId: data.projectId,
      });

    if (data.ref.kind !== "url") {
      throw new NotFoundException(EXTERNAL_REPO_NOT_FOUND_MESSAGE);
    }

    const link: PullRequestLink = data.ref.link;
    const matched: CodeRepository | undefined = readableRepos.find(
      (repo: CodeRepository): boolean => {
        if (!isRepositoryOfLink(repo, link)) {
          return false;
        }

        const hostType: CodeRepositoryType = CodeHost.readType(
          repo.repositoryHostedAt,
        );

        return (
          (link.type === CodeRepositoryType.GitHub &&
            hostType === CodeRepositoryType.GitHub) ||
          (link.type === CodeRepositoryType.GitLab &&
            hostType === CodeRepositoryType.GitLab) ||
          (link.type === CodeRepositoryType.Forgejo &&
            hostType === CodeRepositoryType.Forgejo)
        );
      },
    );

    if (!matched?.id) {
      throw new NotFoundException(EXTERNAL_REPO_NOT_FOUND_MESSAGE);
    }

    return matched;
  }

  private static async readHostPullRequestState(data: {
    projectId: ObjectID;
    repositoryId: ObjectID;
    pullRequestNumber: number;
  }): Promise<CodeHostPullRequestState | null> {
    const hostRepo: CodeRepository | null =
      await CodeRepositoryService.findOneBy({
        query: {
          _id: data.repositoryId.toString(),
          projectId: data.projectId,
        },
        select: CODE_HOST_REPOSITORY_SELECT,
        props: { isRoot: true },
      });

    if (!hostRepo) {
      return null;
    }

    try {
      return await LinkedPullRequestReader.readState({
        repository: hostRepo,
        number: data.pullRequestNumber,
      });
    } catch (error) {
      if (
        error instanceof LinkedPullRequestReadError &&
        error.problem === LinkedPullRequestReadProblem.NotFound
      ) {
        throw new NotFoundException(
          `Pull request #${data.pullRequestNumber} was not found on the code host, or this repository's connection cannot access it.`,
        );
      }

      logger.debug(
        `ExternalPullRequestWatch: could not read live PR #${data.pullRequestNumber} state from host for repository ${data.repositoryId.toString()}; continuing with registration: ${error}`,
      );
      return null;
    }
  }
}
