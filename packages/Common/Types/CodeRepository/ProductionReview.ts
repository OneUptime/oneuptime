/*
 * PRODUCTION REVIEW OF A PULL REQUEST.
 *
 * OneUptime holds what a repository's code does in production: the
 * exceptions it throws, how busy and how slow its operations are, where its
 * CPU time goes, the incidents and deploys around it. A production review
 * reads that for the code a pull request changes and says it where the
 * author looks - one comment on the pull request, edited in place on every
 * push - and on the pull request's page in Code.
 *
 * These are the shapes the server, the Dashboard and the comment share: the
 * repository's setting for what a pull request shows, the review itself
 * (ProductionReviewReport, kept on the review's run as part of its outcome)
 * and the few rules both ends apply to it (ProductionReviewUtil).
 *
 * Everything in a report is AGGREGATE: counts, rates, durations, shares, and
 * the names of code - an exception's type, a function, a file, an operation.
 * It holds no exception message, no log line, no attribute value, no
 * incident's title or text: it is posted where everyone who can read the
 * repository reads it, and links into OneUptime for the rest, where
 * OneUptime's own permissions apply.
 *
 * Pure, with no server or React imports.
 */

import { LlmProviderActivity } from "../AI/LlmProviderChoice";
import {
  ProductionReviewSensitiveDataJSON,
  ProductionReviewSensitiveDataUtil,
  SensitiveDataPosting,
} from "./ProductionReviewSensitiveData";

/*
 * What a pull request's comment shows, a repository's choice
 * (CodeRepository.productionReviewPullRequestContent). Unset is Review.
 */
export enum ProductionReviewPullRequestContent {
  /*
   * The review, in the pull request - on a public repository, only a link
   * to it in OneUptime: anyone on the internet reads a public pull request.
   */
  Review = "Review",
  // Only a link to the review in OneUptime, whatever the repository.
  Link = "Link",
  /*
   * The review in the pull request, even on a public repository - an
   * explicit choice, for a project that is happy to show its error counts
   * and slow paths to everyone.
   */
  ReviewEvenIfPublic = "ReviewEvenIfPublic",
}

export const DEFAULT_PRODUCTION_REVIEW_PULL_REQUEST_CONTENT: ProductionReviewPullRequestContent =
  ProductionReviewPullRequestContent.Review;

// What one review's comment on the pull request shows.
export enum ProductionReviewPosting {
  // The review itself.
  Review = "Review",
  // A link to the review in OneUptime, and nothing of production.
  Link = "Link",
  /*
   * Nothing: a review OneUptime started on its own found nothing in
   * production that runs through the change, and had posted nothing before.
   */
  None = "None",
}

// What started a review.
export enum ProductionReviewTrigger {
  /*
   * The pull request was opened, reopened, pushed to or marked ready for
   * review, in a repository with Production Review on, by someone who can
   * write to it.
   */
  PullRequestChanged = "PullRequestChanged",
  // "@oneuptime production review", from someone who can write to it.
  GitHubCommand = "GitHubCommand",
  // Review again, on the pull request's page in Code.
  OneUptime = "OneUptime",
}

// How close to the change a finding is.
export enum ProductionReviewWhere {
  // At a line this pull request changes or deletes.
  ChangedLine = "ChangedLine",
  // Inside a function this pull request changes.
  ChangedFunction = "ChangedFunction",
  // In a file this pull request changes.
  ChangedFile = "ChangedFile",
}

// How an operation (a span name) was found to run the changed code.
export enum ProductionReviewOperationMatch {
  // Its spans' code.* attributes name the changed file.
  CodeAttribute = "CodeAttribute",
  // The change edits the route it serves ("/api/orders/:id").
  Route = "Route",
  // It is named after a function the change edits.
  FunctionName = "FunctionName",
}

// The parts of a review read from production, each on its own.
export enum ProductionReviewSection {
  Services = "Services",
  Exceptions = "Exceptions",
  Operations = "Operations",
  Profiles = "Profiles",
  Incidents = "Incidents",
  Deploys = "Deploys",
  // The watched tables a migration or a dbt model changes (Data Observability).
  Data = "Data",
  /*
   * What the change writes of sensitive data to telemetry, does to a store
   * of it, or adds a column for (#10376): read from the diff itself.
   */
  SensitiveData = "SensitiveData",
}

/*
 * What a pull request does to a table Data Observability watches, read from
 * its migrations and its dbt models (ProductionReviewDataImpact).
 */
export enum ProductionReviewDataChange {
  DropTable = "DropTable",
  RenameTable = "RenameTable",
  DropColumn = "DropColumn",
  RenameColumn = "RenameColumn",
  AlterColumn = "AlterColumn",
  // A dbt model's SQL changed: what it builds is rebuilt differently.
  ChangeModel = "ChangeModel",
}

// Why a review has no AI read.
export enum ProductionReviewAiNoteCode {
  // Project Settings > AI > Enable AI is off.
  AiOff = "AiOff",
  // This pull request, or this repository, had its AI reads for the day.
  DailyLimit = "DailyLimit",
  // OneUptime AI could not run, or its answer could not be read.
  Failed = "Failed",
}

export interface ProductionReviewAiNote {
  code: ProductionReviewAiNoteCode;
  // A sentence of OneUptime's own saying why, for the review's page.
  message?: string | undefined;
}

// A service the change's code runs in.
export interface ProductionReviewServiceJSON {
  id: string;
  name: string;
  // Spans in the traces window, when the service sends traces.
  requestCount?: number | undefined;
  p99Ms?: number | undefined;
}

export interface ProductionReviewExceptionSuspectCommitJSON {
  sha: string;
  shortSha: string;
  author: string;
  subject: string;
  pullRequestNumber?: number | undefined;
  precision: string;
}

// A recent commit attributed to exceptions or hot functions in the changed code.
export interface ProductionReviewSuspectCommitJSON {
  sha: string;
  shortSha: string;
  subject: string;
  author: string;
  authorLogin?: string | undefined;
  committedAt?: string | undefined;
  pullRequestNumbers: Array<number>;
  bestPrecision: string;
  matchedFiles: Array<string>;
  reasons: Array<string>;
}

// An exception group thrown in the changed code.
export interface ProductionReviewExceptionJSON {
  exceptionId: string;
  // Its type ("TypeError"): the name of code, on one line.
  type: string;
  serviceId: string;
  serviceName: string;
  // The changed file, as the repository names it.
  path: string;
  // The line the stack frame names, as the deployed code numbers it.
  line?: number | undefined;
  // The changed function the frame runs in.
  functionName?: string | undefined;
  where: ProductionReviewWhere;
  // In the exceptions window, or in all (isWindowCount false).
  occurrences: number;
  isWindowCount: boolean;
  firstSeenAt?: string | undefined;
  lastSeenAt?: string | undefined;
  isUnhandled: boolean;
  // First seen inside the exceptions window.
  isNew: boolean;
  // Most recent commit attributed to this exception's file/line, when resolved.
  suspectCommit?: ProductionReviewExceptionSuspectCommitJSON | undefined;
}

// An operation (span name) that runs the changed code.
export interface ProductionReviewOperationJSON {
  name: string;
  serviceId: string;
  serviceName: string;
  path?: string | undefined;
  functionName?: string | undefined;
  matchedBy: ProductionReviewOperationMatch;
  // Spans in the traces window.
  requestCount: number;
  errorCount: number;
  p95Ms: number;
}

// A function of the changed code that takes a share of a profile.
export interface ProductionReviewHotFunctionJSON {
  functionName: string;
  path: string;
  serviceId: string;
  serviceName: string;
  // Of the whole profile window, in percent: with what it calls, and alone.
  totalPercent: number;
  selfPercent: number;
  isChangedFunction: boolean;
  // What the profile measures ("CPU time").
  profileKind: string;
}

export interface ProductionReviewIncidentJSON {
  incidentId: string;
  // "INC-45", "#45": never its title.
  label: string;
  severity?: string | undefined;
  state?: string | undefined;
  isOpen: boolean;
  declaredAt: string;
  // The changed file or function its root cause, remediation or postmortem names.
  mentions?: string | undefined;
}

export interface ProductionReviewIncidentsJSON {
  // Incidents declared in the window on the services the change runs in.
  total: number;
  open: number;
  items: Array<ProductionReviewIncidentJSON>;
}

// A recent deploy of a service the change runs in that OneUptime suspects.
export interface ProductionReviewDeployJSON {
  serviceId: string;
  serviceName: string;
  at: string;
  // Its version or commit, as the deploy was recorded.
  version?: string | undefined;
  // What got worse after it, in OneUptime's words.
  impact: string;
}

/*
 * One thing OneUptime AI says to watch, read from the facts above.
 * A service seen using a table the change touches, from its database spans.
 */
export interface ProductionReviewDataServiceJSON {
  serviceId?: string | undefined;
  name: string;
  reads: boolean;
  writes: boolean;
  /*
   * Its queries of the last day that name the changed column: set only for
   * a column change, and only when its spans carry their statements.
   */
  columnQueryCount?: number | undefined;
  lastSeenAt?: string | undefined;
}

export interface ProductionReviewDataTableJSON {
  dataAssetId: string;
  // schema.table, as the database names it.
  table: string;
}

export interface ProductionReviewDataProductJSON {
  dataProductId: string;
  name: string;
  owner?: string | undefined;
}

// A BI dashboard built on a table the change touches, or on one built from it.
export interface ProductionReviewDataDashboardJSON {
  dataDashboardId: string;
  name: string;
  tool: string;
  url?: string | undefined;
}

// One of a table's checks, read on its staging copy, beside what it last read in production.
export interface ProductionReviewDataStagingCheckJSON {
  name: string;
  production: number | null;
  staging: number | null;
  // Why it could not be read there.
  error?: string | undefined;
}

// How a changed table's copy on staging differs from production.
export interface ProductionReviewDataStagingJSON {
  storeName: string;
  productionRows: number | null;
  stagingRows: number | null;
  columnDifferences: Array<string>;
  // False when only a probe can reach the store: its checks could not be run from here.
  areChecksRun: boolean;
  checks: Array<ProductionReviewDataStagingCheckJSON>;
}

// One watched table a migration or a dbt model changes, and what depends on it.
export interface ProductionReviewDataImpactJSON {
  dataAssetId: string;
  table: string;
  storeName: string;
  change: ProductionReviewDataChange;
  // The column dropped, renamed or retyped.
  column?: string | undefined;
  // The name a rename gives the table or the column.
  newName?: string | undefined;
  // The migration or model file that does it.
  path: string;
  services: Array<ProductionReviewDataServiceJSON>;
  // The tables built from it (its lineage), the nearest first.
  downstreamTables: Array<ProductionReviewDataTableJSON>;
  downstreamCount: number;
  dataProducts: Array<ProductionReviewDataProductJSON>;
  // Unset on a review made before BI tools were read.
  dashboards?: Array<ProductionReviewDataDashboardJSON> | undefined;
  // How its copy on staging differs, when it has one.
  staging?: ProductionReviewDataStagingJSON | null | undefined;
}

/*
 * Active SLO error-budget status for the services a pull request changes
 * (P4.6). Everything here is aggregate: SLO id/name, active policy tier name,
 * deploy-gate status (deploymentsAllowed), error budget remaining percentage,
 * burn rate, and whether the pull request is classified as a reliability,
 * fix, security, or revert change exempted from the deploy freeze.
 *
 * Public-repo privacy rule: on a public repository (where `posting === Link`),
 * none of these internal SLO names, service names, tier names, burn rates, or
 * budget percentages appear in the pull request comment or check summary —
 * only a safe aggregate/link notice pointing project members into OneUptime.
 */
export interface ProductionReviewFrozenSloJSON {
  sloId: string;
  sloName: string;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  deploymentsAllowed: boolean;
  policyTierName?: string | undefined;
  errorBudgetRemainingPercentage?: number | undefined;
  currentBurnRate?: number | undefined;
  frozenAt?: string | undefined;
}

export type ProductionReviewSloFreezeCheckEnforcement =
  | "none"
  | "action_required"
  | "failure";

export type ProductionReviewPullRequestClassification =
  | "reliability_fix"
  | "revert"
  | "security_fix"
  | "feature_or_standard";

export interface ProductionReviewSloBudgetJSON {
  evaluatedSloCount: number;
  deploymentsAllowed: boolean;
  isFrozen: boolean;
  isBurnRateElevated: boolean;
  isBurnRateCritical: boolean;
  activePolicyTierName?: string | undefined;
  highestBurnRate?: number | undefined;
  frozenSlos: Array<ProductionReviewFrozenSloJSON>;
  burningSlos?: Array<ProductionReviewFrozenSloJSON> | undefined;
  isExemptPullRequest: boolean;
  exemptionClassification?:
    | ProductionReviewPullRequestClassification
    | undefined;
  exemptionReason?: string | undefined;
  flaggedAsFeatureDuringFreeze: boolean;
  checkEnforcement?: ProductionReviewSloFreezeCheckEnforcement | undefined;
  escalatesCheck?: boolean | undefined;
}

export interface ProductionReviewPointJSON {
  text: string;
  /*
   * The incidents the point rests on, by id: the facts it names that are
   * incidents (I1, I2). A point is read only by those who may read every
   * one of them (ProductionReviewUtil.keepReadableIncidents, #9241). Empty
   * for a point resting on none; unset on a point written before they were
   * recorded, which is read by whether its text names a hidden incident.
   */
  incidentIds?: Array<string> | undefined;
}

export interface ProductionReviewPullRequestJSON {
  number: number;
  title: string;
  url: string;
  authorLogin: string;
  headSha: string;
  baseRefName?: string | undefined;
  isFromFork: boolean;
  /*
   * Whether its author can write to the repository, as the review was
   * asked: only then are its pushes reviewed on their own. Unset in a
   * review kept before it was recorded.
   */
  isAuthorTrusted?: boolean | undefined;
}

/*
 * One production review: AIRun.taskOutcome.productionReview of the pull
 * request's review task, replaced by every new review of it.
 */
export interface ProductionReviewReport {
  pullRequest: ProductionReviewPullRequestJSON;
  reviewedAt: string;
  trigger: ProductionReviewTrigger;
  // Every file of the pull request, and the files of code among them.
  changedFileCount: number;
  codeFileCount: number;
  // The services the changed code runs in.
  services: Array<ProductionReviewServiceJSON>;
  /*
   * Why no service is known for the repository, when none is: production
   * then says nothing about it.
   */
  noServicesReason?: string | undefined;
  exceptions: Array<ProductionReviewExceptionJSON>;
  operations: Array<ProductionReviewOperationJSON>;
  hotFunctions: Array<ProductionReviewHotFunctionJSON>;
  incidents: ProductionReviewIncidentsJSON;
  suspectDeploys: Array<ProductionReviewDeployJSON>;
  /*
   * Recent commits deterministically attributed to exceptions or hot functions
   * in the changed code. Unset when no commit attribution was available.
   */
  suspectCommits?: Array<ProductionReviewSuspectCommitJSON> | undefined;
  /*
   * The watched tables its migrations and dbt models change, with the
   * services, tables and data products that depend on them. Unset on a
   * review made before Data Observability read pull requests.
   */
  dataImpact?: Array<ProductionReviewDataImpactJSON> | undefined;
  /*
   * The sensitive data its changes write to telemetry, expose in a store or
   * add a column for (#10376). Unset on a review made before the section
   * existed.
   */
  sensitiveData?: ProductionReviewSensitiveDataJSON | undefined;
  /*
   * Active SLO error-budget deploy-freeze / burn-rate status for the services
   * this pull request changes (P4.6). Unset when no SLOs are configured for
   * the repository's services or when all linked SLOs are healthy.
   */
  sloErrorBudget?: ProductionReviewSloBudgetJSON | undefined;
  // What OneUptime AI says to watch; empty without an AI read.
  points: Array<ProductionReviewPointJSON>;
  aiNote?: ProductionReviewAiNote | undefined;
  /*
   * The LLM provider OneUptime AI read the review with, when the
   * repository picks one for its production reviews
   * (CodeRepository.productionReviewLlmProviderId): the pick, or the
   * provider it fell back to and why the pick could not be used - for the
   * review's page in Code; the pull request's comment never names it.
   * Unset when the repository picks none (the project's default provider,
   * else the global one, read it, as every review's did before a
   * repository could pick) and when no read was made.
   */
  llmProvider?: LlmProviderActivity | undefined;
  // The parts that could not be read this time.
  unreadSections: Array<ProductionReviewSection>;
  // What the pull request's comment shows.
  posting: ProductionReviewPosting;
  isPublicRepository?: boolean | undefined;
  commentUrl?: string | undefined;
  /*
   * The pull request's host would not let the access token comment on it
   * (GitLab, Forgejo, Gitea: a Forgejo or Gitea token without write access
   * to issues, a merge request whose discussion is locked): nothing was
   * posted, and the review is only on its page in Code. Unset otherwise.
   */
  isCommentRefused?: boolean | undefined;
}

// What a list row says of a review.
export interface ProductionReviewSummaryJSON {
  hasSignal: boolean;
  exceptionCount: number;
  operationCount: number;
  hotFunctionCount: number;
  incidentCount: number;
  suspectDeployCount: number;
  dataImpactCount?: number | undefined;
  // The Sensitive data section's points, and whether the check failed on one.
  sensitiveDataCount?: number | undefined;
  failsCheck?: boolean | undefined;
  sloDeploymentsFrozen?: boolean | undefined;
  headSha: string;
  reviewedAt: string;
  posting: ProductionReviewPosting;
}

/*
 * The windows a review reads production over, and how much of it a review
 * holds. A review is unattended work started by every push: each read is
 * small, and the trace and profile reads are shared by every pull request
 * of a repository for a while (ProductionReviewRepositoryProfile).
 */
export const PRODUCTION_REVIEW_WINDOWS: {
  exceptionsDays: number;
  tracesHours: number;
  profilesHours: number;
  incidentsDays: number;
  deploysDays: number;
} = {
  exceptionsDays: 7,
  tracesHours: 1,
  profilesHours: 1,
  incidentsDays: 30,
  deploysDays: 7,
};

export const PRODUCTION_REVIEW_LIMITS: {
  // The files of a pull request read for the review.
  maxFilesRead: number;
  // The files of code a review looks up in production.
  maxCodeFiles: number;
  // The functions of one file, and of the whole change, looked up.
  maxFunctionsPerFile: number;
  maxFunctions: number;
  // What a report holds of each part.
  maxExceptions: number;
  maxOperations: number;
  maxHotFunctions: number;
  maxIncidents: number;
  maxSuspectDeploys: number;
  maxDataImpacts: number;
  maxServices: number;
  maxPoints: number;
  // The longest text of each kind a report holds.
  maxNameLength: number;
  maxPointLength: number;
  maxTitleLength: number;
  /*
   * A function takes at least this share of its profile to be called hot:
   * less is noise a reviewer should not be shown.
   */
  minHotFunctionPercent: number;
  // AI reads of one pull request, and of one repository, in a UTC day.
  maxAiReadsPerPullRequestPerDay: number;
  maxAiReadsPerRepositoryPerDay: number;
  // The digits of a pull request's number a person may give: 1 to 999,999,999.
  maxPullRequestNumberDigits: number;
} = {
  maxFilesRead: 300,
  maxCodeFiles: 60,
  maxFunctionsPerFile: 20,
  maxFunctions: 80,
  maxExceptions: 8,
  maxOperations: 8,
  maxHotFunctions: 8,
  maxIncidents: 5,
  maxSuspectDeploys: 3,
  maxDataImpacts: 10,
  maxServices: 8,
  maxPoints: 4,
  maxNameLength: 120,
  maxPointLength: 400,
  maxTitleLength: 200,
  minHotFunctionPercent: 1,
  maxAiReadsPerPullRequestPerDay: 10,
  maxAiReadsPerRepositoryPerDay: 100,
  maxPullRequestNumberDigits: 9,
};

/*
 * The marks a pull request's number may be written after: "#12", GitLab's
 * "!12", and the full-width "＃" and "！" a Japanese or Chinese input
 * method may type.
 */
export const PULL_REQUEST_NUMBER_MARKS: ReadonlyArray<string> = [
  "#",
  "!",
  "\uFF03",
  "\uFF01",
];

// The hidden line every production review comment starts with.
export const PRODUCTION_REVIEW_COMMENT_MARKER: string =
  "<!-- oneuptime-production-review -->";

// One character of a word or a number, in any script: a letter, a digit, "_".
const WORD_CHARACTER: RegExp = new RegExp("[\\p{L}\\p{N}_]", "u");

export class ProductionReviewUtil {
  // A stored choice, read: unset or unknown is the default.
  public static readContent(
    value: string | null | undefined,
  ): ProductionReviewPullRequestContent {
    if (
      value &&
      (
        Object.values(ProductionReviewPullRequestContent) as Array<string>
      ).includes(value)
    ) {
      return value as ProductionReviewPullRequestContent;
    }

    return DEFAULT_PRODUCTION_REVIEW_PULL_REQUEST_CONTENT;
  }

  /*
   * What the pull request shows of a review, by the repository's choice and
   * whether the repository is public. A repository whose visibility is not
   * known is treated as public: the safe reading.
   */
  public static getPosting(data: {
    content: ProductionReviewPullRequestContent | string | null | undefined;
    isPublic: boolean | null | undefined;
  }): ProductionReviewPosting.Review | ProductionReviewPosting.Link {
    const content: ProductionReviewPullRequestContent =
      ProductionReviewUtil.readContent(data.content);

    if (content === ProductionReviewPullRequestContent.Link) {
      return ProductionReviewPosting.Link;
    }

    if (content === ProductionReviewPullRequestContent.ReviewEvenIfPublic) {
      return ProductionReviewPosting.Review;
    }

    return data.isPublic === false
      ? ProductionReviewPosting.Review
      : ProductionReviewPosting.Link;
  }

  /*
   * What the pull request shows of a review's Sensitive data section
   * (#10376). Its points are about the diff, which everyone who reads the
   * pull request already sees, so they are posted even where the rest of
   * the review is only a link - but on a public repository, or one whose
   * visibility is not known, only what the diff shows: never a store, a
   * production location or what production holds, whatever the repository
   * chose for the rest. A repository that posts only a link posts none of
   * them.
   */
  public static getSensitiveDataPosting(data: {
    content: ProductionReviewPullRequestContent | string | null | undefined;
    isPublic: boolean | null | undefined;
  }): SensitiveDataPosting {
    if (
      ProductionReviewUtil.readContent(data.content) ===
      ProductionReviewPullRequestContent.Link
    ) {
      return SensitiveDataPosting.None;
    }

    return data.isPublic === false
      ? SensitiveDataPosting.Full
      : SensitiveDataPosting.DiffOnly;
  }

  /*
   * Whether linked SLO error budgets have an active deploy freeze or elevated
   * burn rate worth surfacing on this pull request (P4.6).
   */
  public static hasSloBudgetSignal(
    report: Pick<ProductionReviewReport, "sloErrorBudget">,
  ): boolean {
    return Boolean(
      report.sloErrorBudget &&
        (report.sloErrorBudget.isFrozen ||
          report.sloErrorBudget.isBurnRateElevated),
    );
  }

  /*
   * Whether the review says something about this change: what production
   * says of it (hasProductionSignal), sensitive data the change itself
   * writes to telemetry, exposes in a store or adds a column for, or an
   * active SLO error-budget freeze/burn spike on its services. How busy
   * a service is, on its own, is not: every change to a service would be
   * commented on.
   */
  public static hasSignal(
    report: Pick<
      ProductionReviewReport,
      | "exceptions"
      | "operations"
      | "hotFunctions"
      | "incidents"
      | "suspectDeploys"
      | "dataImpact"
      | "sensitiveData"
      | "sloErrorBudget"
    >,
  ): boolean {
    return (
      ProductionReviewUtil.hasProductionSignal(report) ||
      ProductionReviewSensitiveDataUtil.getPoints(report.sensitiveData).length >
        0 ||
      ProductionReviewUtil.hasSloBudgetSignal(report)
    );
  }

  /*
   * Whether production says something about this change: what it throws,
   * runs or spends in the changed code, an incident that names it or is
   * open on its services, a recent deploy of them OneUptime suspects, or
   * a watched table its migrations or dbt models change - what OneUptime
   * AI's read of what to watch is about. The Sensitive data section is
   * read from the diff, not from production.
   */
  public static hasProductionSignal(
    report: Pick<
      ProductionReviewReport,
      | "exceptions"
      | "operations"
      | "hotFunctions"
      | "incidents"
      | "suspectDeploys"
      | "dataImpact"
    >,
  ): boolean {
    return (
      report.exceptions.length > 0 ||
      report.operations.length > 0 ||
      report.hotFunctions.length > 0 ||
      report.incidents.open > 0 ||
      report.incidents.items.some(
        (incident: ProductionReviewIncidentJSON): boolean => {
          return Boolean(incident.mentions);
        },
      ) ||
      report.suspectDeploys.length > 0 ||
      (report.dataImpact || []).length > 0
    );
  }

  // The incidents worth naming: open ones, and those that name the change.
  public static getNotableIncidents(
    incidents: ProductionReviewIncidentsJSON,
  ): Array<ProductionReviewIncidentJSON> {
    return incidents.items.filter(
      (incident: ProductionReviewIncidentJSON): boolean => {
        return incident.isOpen || Boolean(incident.mentions);
      },
    );
  }

  /*
   * A REVIEW AS ITS READER MAY READ IT (#9241).
   *
   * A review is worked out once, and kept on its task's outcome: an
   * incident on it was no private one then (ProductionReviewFindings reads
   * none), but it can be made private - or deleted - afterwards, and the
   * review is read from what was kept. So whoever reads a review reads only
   * the incidents they may read now (`isReadable`, by id; the server asks
   * the incidents themselves as the reader, ProductionReviewReadFilter):
   *
   *   - every other incident leaves the list, with its label, severity,
   *     state, the changed code its root cause names and its link;
   *   - the counts drop by the ones that left: in all, and open;
   *   - a point of OneUptime AI's read that rests on one of them goes too:
   *     it names the incident, and what its root cause says. A point kept
   *     before the incidents it rests on were recorded goes when its text
   *     names a hidden incident's label.
   *
   * The comment on the pull request is left as it was posted: it was the
   * code host's, written while the incident was not private. The same
   * report when nothing is hidden; a copy otherwise.
   */
  public static keepReadableIncidents(
    report: ProductionReviewReport,
    isReadable: (incidentId: string) => boolean,
  ): ProductionReviewReport {
    const items: Array<ProductionReviewIncidentJSON> = Array.isArray(
      report.incidents?.items,
    )
      ? report.incidents.items
      : [];

    const hidden: Array<ProductionReviewIncidentJSON> = items.filter(
      (incident: ProductionReviewIncidentJSON): boolean => {
        return !isReadable(
          (incident.incidentId || "").toString().toLowerCase(),
        );
      },
    );

    if (hidden.length === 0) {
      return report;
    }

    const hiddenIds: Set<string> = new Set<string>(
      hidden.map((incident: ProductionReviewIncidentJSON): string => {
        return (incident.incidentId || "").toString().toLowerCase();
      }),
    );

    const hiddenOpen: number = hidden.filter(
      (incident: ProductionReviewIncidentJSON): boolean => {
        return incident.isOpen;
      },
    ).length;

    const points: Array<ProductionReviewPointJSON> = (
      report.points || []
    ).filter((point: ProductionReviewPointJSON): boolean => {
      return !ProductionReviewUtil.restsOnAny(point, hidden, hiddenIds);
    });

    return {
      ...report,
      incidents: {
        total: Math.max(0, (report.incidents.total || 0) - hidden.length),
        open: Math.max(0, (report.incidents.open || 0) - hiddenOpen),
        items: items.filter((incident: ProductionReviewIncidentJSON) => {
          return !hiddenIds.has(
            (incident.incidentId || "").toString().toLowerCase(),
          );
        }),
      },
      points,
    };
  }

  /*
   * A REVIEW'S SENSITIVE DATA AS ITS READER MAY READ IT (#10376).
   *
   * A point of the Sensitive data section says what the diff shows - a
   * type of data, a file and a line - which everyone who reads the
   * repository's reviews may read. What production knows of it - where
   * production's telemetry held the data, the scrub rule that masks it,
   * the store a resource is and what it holds - is Data Security's, read
   * only by those who may read Data Security's findings: for anyone else
   * it leaves every point (`canReadDataSecurity` false). The same report
   * when nothing is hidden; a copy otherwise.
   */
  public static keepReadableSensitiveData(
    report: ProductionReviewReport,
    canReadDataSecurity: boolean,
  ): ProductionReviewReport {
    if (canReadDataSecurity || !report.sensitiveData) {
      return report;
    }

    const kept: ProductionReviewSensitiveDataJSON =
      ProductionReviewSensitiveDataUtil.withoutProduction(report.sensitiveData);

    return kept === report.sensitiveData
      ? report
      : { ...report, sensitiveData: kept };
  }

  // The ids of the incidents a review lists, lower-cased, each once.
  public static getIncidentIds(
    report: ProductionReviewReport | null | undefined,
  ): Array<string> {
    const ids: Array<string> = [];

    for (const incident of Array.isArray(report?.incidents?.items)
      ? report!.incidents.items
      : []) {
      const id: string = (incident?.incidentId || "").toString().toLowerCase();

      if (id && !ids.includes(id)) {
        ids.push(id);
      }
    }

    return ids;
  }

  /*
   * Whether a point rests on one of `hidden`: by the incidents it records,
   * or - a point kept before they were recorded - by its text naming one's
   * label as a whole word ("INC-45", "#45", never "#450"). A label without
   * a digit ("Incident") names no one incident.
   */
  private static restsOnAny(
    point: ProductionReviewPointJSON,
    hidden: Array<ProductionReviewIncidentJSON>,
    hiddenIds: Set<string>,
  ): boolean {
    if (Array.isArray(point.incidentIds)) {
      return point.incidentIds.some((id: string): boolean => {
        return hiddenIds.has((id || "").toString().toLowerCase());
      });
    }

    const text: string = (point.text || "").toLowerCase();

    return hidden.some((incident: ProductionReviewIncidentJSON): boolean => {
      const label: string = (incident.label || "").trim().toLowerCase();

      if (
        !label ||
        !Array.from(label).some((character: string): boolean => {
          return character >= "0" && character <= "9";
        })
      ) {
        return false;
      }

      let from: number = text.indexOf(label);

      while (from !== -1) {
        const before: string = from > 0 ? text.charAt(from - 1) : "";
        const after: string = text.charAt(from + label.length);

        if (
          !ProductionReviewUtil.isWordCharacter(before) &&
          !ProductionReviewUtil.isWordCharacter(after)
        ) {
          return true;
        }

        from = text.indexOf(label, from + 1);
      }

      return false;
    });
  }

  // A letter or a digit of any script, or "_": part of a word, or a number.
  private static isWordCharacter(character: string): boolean {
    return character !== "" && WORD_CHARACTER.test(character);
  }

  public static summarize(
    report: ProductionReviewReport,
  ): ProductionReviewSummaryJSON {
    return {
      hasSignal: ProductionReviewUtil.hasSignal(report),
      exceptionCount: report.exceptions.length,
      operationCount: report.operations.length,
      hotFunctionCount: report.hotFunctions.length,
      incidentCount: ProductionReviewUtil.getNotableIncidents(report.incidents)
        .length,
      suspectDeployCount: report.suspectDeploys.length,
      dataImpactCount: (report.dataImpact || []).length,
      sensitiveDataCount: ProductionReviewSensitiveDataUtil.getPoints(
        report.sensitiveData,
      ).length,
      failsCheck:
        ProductionReviewSensitiveDataUtil.failsCheck(report.sensitiveData) ||
        Boolean(
          report.sloErrorBudget?.escalatesCheck &&
            report.sloErrorBudget.checkEnforcement === "failure",
        ),
      ...(report.sloErrorBudget?.isFrozen
        ? { sloDeploymentsFrozen: true }
        : {}),
      headSha: report.pullRequest.headSha,
      reviewedAt: report.reviewedAt,
      posting: report.posting,
    };
  }

  // A commit as GitHub shortens it.
  public static shortSha(sha: string | null | undefined): string {
    return (sha || "").substring(0, 7);
  }

  /*
   * A pull request's number as a person gives it - 12, "12", "#12", or
   * GitLab's "!12" - or null for anything else: a whole number from 1 up,
   * of at most PRODUCTION_REVIEW_LIMITS.maxPullRequestNumberDigits digits.
   * Its digits may be Persian or Arabic-Indic ones too ("۱۲"), as a
   * Persian keyboard types them, or full-width ones ("＃１２"), as a
   * Japanese or Chinese input method may. Read character by character,
   * never with a pattern.
   */
  public static readPullRequestNumber(raw: unknown): number | null {
    if (typeof raw === "number") {
      return Number.isSafeInteger(raw) && raw > 0 ? raw : null;
    }

    if (typeof raw !== "string") {
      return null;
    }

    let text: string = raw.trim();

    if (
      PULL_REQUEST_NUMBER_MARKS.some((mark: string): boolean => {
        return text.startsWith(mark);
      })
    ) {
      text = text.substring(1).trim();
    }

    if (
      text.length === 0 ||
      text.length > PRODUCTION_REVIEW_LIMITS.maxPullRequestNumberDigits
    ) {
      return null;
    }

    let digits: string = "";

    for (const character of text) {
      const digit: number | null = ProductionReviewUtil.readDigit(character);

      if (digit === null) {
        return null;
      }

      digits += digit.toString();
    }

    const number: number = Number(digits);

    return Number.isSafeInteger(number) && number > 0 ? number : null;
  }

  /*
   * One character's digit, 0 to 9: a Latin one, a Persian one (U+06F0 to
   * U+06F9), an Arabic-Indic one (U+0660 to U+0669) or a full-width one
   * (U+FF10 to U+FF19) - or null.
   */
  private static readDigit(character: string): number | null {
    if (character >= "0" && character <= "9") {
      return character.charCodeAt(0) - "0".charCodeAt(0);
    }

    const code: number = character.charCodeAt(0);

    for (const zero of [0x06f0, 0x0660, 0xff10]) {
      if (character.length === 1 && code >= zero && code <= zero + 9) {
        return code - zero;
      }
    }

    return null;
  }
}
