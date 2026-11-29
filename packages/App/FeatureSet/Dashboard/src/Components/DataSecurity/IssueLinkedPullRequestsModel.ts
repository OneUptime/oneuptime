import {
  PULL_REQUEST_CLOSED,
  PULL_REQUEST_MERGED,
  PULL_REQUEST_OPEN,
} from "./IssueLinkedPullRequestsCopy";
import DataSecurityIssuePullRequest from "Common/Models/DatabaseModels/DataSecurityIssuePullRequest";
import FixProductionReport, {
  parseFixProductionReport,
} from "Common/Types/AI/FixProductionReport";
import PullRequestState from "Common/Types/CodeRepository/PullRequestState";
import { getPullRequestLinkName } from "Common/Types/CodeRepository/PullRequestLink";
import { canIssueTakePullRequest } from "Common/Types/DataSecurity/DataSecurityIssuePullRequestLink";
import DataSecurityIssueStatus from "Common/Types/DataSecurity/DataSecurityIssueStatus";
import { JSONObject } from "Common/Types/JSON";
import ModelEventType from "Common/Types/Realtime/ModelEventType";
import { PillTone } from "Common/UI/Components/Pill/PillTone";

/*
 * THE PULL REQUESTS PEOPLE LINKED TO AN ISSUE AS ITS FIX (#10831), as its
 * How to Fix card draws them, React-free so a plain test pins each rule:
 * what a link reads, where it stands on its host - not merged yet, merged,
 * or closed - and, once merged, what production showed (the verdict an AI
 * fix of the issue shows, FixProductionVerdict), and whether the issue
 * offers Link Pull Request.
 */

export const LINKED_PULL_REQUEST_SELECT: {
  _id: true;
  pullRequestUrl: true;
  pullRequestNumber: true;
  pullRequestState: true;
  repoOrganizationName: true;
  repoName: true;
  mergedAt: true;
  productionCheck: true;
  productionStatus: true;
  productionStatusAt: true;
  productionSummary: true;
  deployedAt: true;
  deployedVersion: true;
  deployedCommitSha: true;
  createdAt: true;
  createdByUser: { _id: true; name: true; email: true };
} = {
  _id: true,
  pullRequestUrl: true,
  pullRequestNumber: true,
  pullRequestState: true,
  repoOrganizationName: true,
  repoName: true,
  mergedAt: true,
  productionCheck: true,
  productionStatus: true,
  productionStatusAt: true,
  productionSummary: true,
  deployedAt: true,
  deployedVersion: true,
  deployedCommitSha: true,
  createdAt: true,
  createdByUser: { _id: true, name: true, email: true },
};

// A linked pull request as a person names it: "acme/checkout#482", or its address.
export function getLinkedPullRequestName(
  row: DataSecurityIssuePullRequest,
): string {
  if (row.repoOrganizationName && row.repoName && row.pullRequestNumber) {
    return getPullRequestLinkName({
      owner: row.repoOrganizationName,
      repository: row.repoName,
      number: row.pullRequestNumber,
    });
  }

  return row.pullRequestUrl?.toString() || "";
}

// Where a linked pull request stands on its host, as its chip says it.
export interface LinkedPullRequestState {
  label: string;
  tone: PillTone;
}

export function getLinkedPullRequestState(
  row: DataSecurityIssuePullRequest,
): LinkedPullRequestState {
  if (row.pullRequestState === PullRequestState.Closed) {
    return { label: PULL_REQUEST_CLOSED, tone: PillTone.Paused };
  }

  if (row.pullRequestState === PullRequestState.Merged) {
    return { label: PULL_REQUEST_MERGED, tone: PillTone.Info };
  }

  return { label: PULL_REQUEST_OPEN, tone: PillTone.Neutral };
}

function toIso(value: Date | string | undefined): string | undefined {
  if (!value) {
    return undefined;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? undefined : date.toISOString();
}

/*
 * What production showed of a linked pull request, as an AI fix's report
 * says it - or undefined before it has a production status (not merged
 * yet), or one this reader does not know. A leak no read can tell about
 * has one from the moment it is linked.
 */
export function getLinkedPullRequestProduction(
  row: DataSecurityIssuePullRequest,
): FixProductionReport | undefined {
  const report: JSONObject = {
    status: row.productionStatus || null,
    check: row.productionCheck || null,
  };

  if (row.productionSummary) {
    report["summary"] = row.productionSummary;
  }

  const statusAt: string | undefined = toIso(row.productionStatusAt);
  const deployedAt: string | undefined = toIso(row.deployedAt);

  if (statusAt) {
    report["statusAt"] = statusAt;
  }

  if (deployedAt) {
    report["deployedAt"] = deployedAt;
  }

  if (row.deployedVersion) {
    report["deployedVersion"] = row.deployedVersion;
  }

  if (row.deployedCommitSha) {
    report["deployedCommitSha"] = row.deployedCommitSha;
  }

  return parseFixProductionReport(report);
}

// Who linked it, as a person names them: their name, else their email.
export function getLinkedPullRequestAuthor(
  row: DataSecurityIssuePullRequest,
): string {
  return (
    row.createdByUser?.name?.toString() ||
    row.createdByUser?.email?.toString() ||
    ""
  );
}

/*
 * THE CARD KEEPS ITSELF CURRENT (#11290): it hears a link made, changed or
 * taken off in the project - a colleague's link, OneUptime seeing it merge
 * or close, its deploy and production's verdict - and reads the issue's
 * links again, as its reader. A live update names only the record, and
 * reaches only those whose read finds it (the server's RealtimeAudience),
 * so the card draws nothing from it: what it draws is always its own read.
 */
export const LINKED_PULL_REQUEST_LIVE_EVENTS: ReadonlyArray<ModelEventType> = [
  ModelEventType.Create,
  ModelEventType.Update,
  ModelEventType.Delete,
];

// A link's id, as the card compares them.
export function getLinkedPullRequestId(
  row: DataSecurityIssuePullRequest,
): string {
  return (row._id?.toString() || row.id?.toString() || "").toLowerCase();
}

/*
 * Whether a change the card heard is one to read the links again for. A
 * link made anywhere in the project may be this issue's - its live update
 * names only its id - so a new one is always read; a change or a removal
 * only of a link the card shows, since a link never moves to another issue.
 */
export function isHeardLinkChangeForCard(data: {
  eventType: ModelEventType;
  linkId: string;
  shown: ReadonlyArray<DataSecurityIssuePullRequest>;
}): boolean {
  if (data.eventType === ModelEventType.Create) {
    return true;
  }

  const heardId: string = data.linkId.toLowerCase();

  return data.shown.some((row: DataSecurityIssuePullRequest): boolean => {
    return getLinkedPullRequestId(row) === heardId;
  });
}

// Where a link stands, as the issue it is a fix of may follow it.
function getStandingKey(row: DataSecurityIssuePullRequest): string {
  return `${row.pullRequestState || ""}|${row.productionStatus || ""}`;
}

/*
 * Whether a read after a change heard finds a link the card showed
 * standing elsewhere: merged or closed, or with a new production status.
 * Production's verdict resolves the issue, or brings it back, and a close
 * is on its timeline, so the page reads the issue again. A link made or
 * taken off moves nothing of the issue but its timeline's own entry.
 */
export function hasLinkedPullRequestMoved(data: {
  before: ReadonlyArray<DataSecurityIssuePullRequest>;
  after: ReadonlyArray<DataSecurityIssuePullRequest>;
}): boolean {
  const standingBefore: Map<string, string> = new Map<string, string>(
    data.before.map((row: DataSecurityIssuePullRequest): [string, string] => {
      return [getLinkedPullRequestId(row), getStandingKey(row)];
    }),
  );

  return data.after.some((row: DataSecurityIssuePullRequest): boolean => {
    const before: string | undefined = standingBefore.get(
      getLinkedPullRequestId(row),
    );

    return before !== undefined && before !== getStandingKey(row);
  });
}

/*
 * Whether the issue offers Link Pull Request: an open or a resolved issue
 * (one set aside watches nothing), to a reader who may link one.
 */
export function canLinkIssuePullRequest(data: {
  status: DataSecurityIssueStatus | string | undefined;
  isAllowed: boolean;
}): boolean {
  return data.isAllowed && canIssueTakePullRequest(data.status);
}
