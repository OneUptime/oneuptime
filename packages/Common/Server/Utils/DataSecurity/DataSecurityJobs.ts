import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../Infrastructure/Queue";
import logger from "../Logger";
import { isAccountId } from "./Cloud/Aws/AwsPolicyGrammar";
import { DataStoreProvider } from "../../../Types/DataSecurity/DataStoreKind";
import ObjectID from "../../../Types/ObjectID";
import { createHash } from "crypto";

/*
 * THE QUEUE JOBS DATA SECURITY'S WORK IS SPLIT INTO.
 *
 * The Workers run them (Jobs/DataSecurity/*): discovering one project's
 * stores, scanning one project's telemetry, evaluating a project's stores
 * again after something that decides their checks changed, scanning one
 * store's content, asking OneUptime AI about the fields a store's scan
 * could not place, having OneUptime AI work on an issue that opened, and
 * reading one cloud connection's configuration, having OneUptime AI give
 * its verdict on a store's findings that wait for a person, and having it
 * propose what the project's decisions say of its scans. The
 * schedules only queue them, one per project, store or connection, so a
 * large installation is spread over every worker instead of one loop.
 * Each is deduplicated by what it is about, keeping the latest asked for,
 * so a person saving five settings in a row queues one evaluation.
 * Queueing is best effort: the scheduled runs reach everything anyway.
 */

export const DATA_SECURITY_DISCOVER_PROJECT_JOB: string =
  "DataSecurity:DiscoverProject";
// Not the hourly cron's "DataSecurity:ScanTelemetry": a job's function is found by its name.
export const DATA_SECURITY_SCAN_TELEMETRY_JOB: string =
  "DataSecurity:ScanProjectTelemetry";
export const DATA_SECURITY_EVALUATE_PROJECT_JOB: string =
  "DataSecurity:EvaluateProject";
export const DATA_SECURITY_SCAN_STORE_JOB: string = "DataSecurity:ScanStore";
export const DATA_SECURITY_READ_CONNECTION_JOB: string =
  "DataSecurity:ReadConnection";
export const DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB: string =
  "DataSecurity:SuggestFieldTypes";
export const DATA_SECURITY_AI_EVALUATE_ISSUE_JOB: string =
  "DataSecurity:AiEvaluateIssue";
export const DATA_SECURITY_NOTIFY_OWNERS_JOB: string =
  "DataSecurity:NotifyOwners";
/*
 * Not the daily cron's "DataSecurity:ProposeStoreOwners": a job's function
 * is found by its name, and under one name the job's function replaced the
 * cron's, so the daily run read no project and proposed nothing.
 */
export const DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB: string =
  "DataSecurity:ProposeProjectStoreOwners";
export const DATA_SECURITY_PROPOSE_OWNER_RULES_JOB: string =
  "DataSecurity:ProposeOwnerRules";
export const DATA_SECURITY_GROUP_ISSUES_JOB: string =
  "DataSecurity:GroupIssues";
export const DATA_SECURITY_JUDGE_FINDINGS_JOB: string =
  "DataSecurity:JudgeFindings";
export const DATA_SECURITY_TUNE_SCANS_JOB: string = "DataSecurity:TuneScans";
export const DATA_SECURITY_DRAFT_RECORDS_JOB: string =
  "DataSecurity:DraftRecords";
export const DATA_SECURITY_DISCOVER_DATA_TYPES_JOB: string =
  "DataSecurity:DiscoverDataTypes";
export const DATA_SECURITY_PROPOSE_TELEMETRY_FIXES_JOB: string =
  "DataSecurity:ProposeTelemetryFixes";
export const DATA_SECURITY_ASSESS_EXPOSURE_JOB: string =
  "DataSecurity:AssessExposure";

/*
 * How long the grouping waits after an evaluation: a connection's read
 * evaluates the project, then its scans do again, and one look after them
 * groups what all of them opened.
 */
export const GROUP_ISSUES_DELAY_IN_MS: number = 30 * 1000;

/*
 * How long OneUptime AI's proposals of each service's telemetry fix wait
 * after an evaluation (#10367): the issues it opened are analyzed and
 * contained first, in their own jobs, and one look after them proposes
 * one pull request per service for all of them.
 */
export const TELEMETRY_FIXES_DELAY_IN_MS: number = 2 * 60 * 1000;

/*
 * How long the owner rules wait after a store's owners are proposed: a
 * connection's first read proposes many at once, and one look over all of
 * them finds the rules they share.
 */
export const OWNER_RULES_DELAY_IN_MS: number = 3 * 60 * 1000;

/*
 * How long OneUptime AI's verdicts on a store's findings wait after its
 * scan (#10372): the scan's field suggestions are written in a job of
 * their own, and one look after both judges what each of them left.
 */
export const JUDGE_FINDINGS_DELAY_IN_MS: number = 2 * 60 * 1000;

/*
 * How long the scans' tuning waits after a finding is marked not
 * sensitive (#10372): a person marks several in a row, and one look over
 * all of them proposes what they say of the scans.
 */
export const TUNE_SCANS_DELAY_IN_MS: number = 3 * 60 * 1000;

/*
 * How long the data type discovery waits after a scan that kept fields no
 * detector placed (#10371): a project's stores are scanned one after
 * another, and one look after them groups what all of them kept.
 */
export const DATA_TYPE_DISCOVERY_DELAY_IN_MS: number = 10 * 60 * 1000;

// One piece of Data Security's work, as the queue is asked for it.
interface DataSecurityWork {
  jobName: string;
  key: string;
  payload: Record<string, string>;
  description: string;
  // How long it waits before it runs.
  delayInMs?: number | undefined;
}

// Deduplicated by what it is about, keeping the latest asked for.
function optionsOf(
  work: DataSecurityWork,
): NonNullable<QueueBulkJobInput["options"]> {
  return {
    deduplication: {
      id: work.key,
      keepLastIfActive: true,
    },
    removeWhenDone: true,
    ...(work.delayInMs ? { delayInMs: work.delayInMs } : {}),
  };
}

// Whether it was queued: a caller with somewhere else to go can go there.
async function queue(data: DataSecurityWork): Promise<boolean> {
  try {
    await Queue.addJob(
      QueueName.Worker,
      `${data.key}-${ObjectID.generate().toString()}`,
      data.jobName,
      data.payload,
      optionsOf(data),
    );

    return true;
  } catch (error) {
    logger.error(`DataSecurity: could not queue ${data.description}:`);
    logger.error(error);
    return false;
  }
}

/*
 * The schedules' half (#12156): the work of every project, store or
 * connection a schedule found, queued together - one round trip to the
 * queue for each thousand jobs (Queue.addJobs), where one job at a time
 * took one each. Each job is the one queue() adds for its work. Returns
 * how many were queued: none when the queue could not take them, which is
 * logged, never thrown - the schedule's next run asks again.
 */
async function queueEach(
  works: Array<DataSecurityWork>,
  description: string,
): Promise<number> {
  if (works.length === 0) {
    return 0;
  }

  try {
    await Queue.addJobs(
      QueueName.Worker,
      works.map((work: DataSecurityWork): QueueBulkJobInput => {
        return {
          jobId: `${work.key}-${ObjectID.generate().toString()}`,
          jobName: work.jobName,
          data: work.payload,
          options: optionsOf(work),
        };
      }),
    );

    return works.length;
  } catch (error) {
    logger.error(`DataSecurity: could not queue ${description}:`);
    logger.error(error);
    return 0;
  }
}

function discoveryOf(projectId: ObjectID): DataSecurityWork {
  return {
    jobName: DATA_SECURITY_DISCOVER_PROJECT_JOB,
    key: `data-security-discover-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `the discovery of project ${projectId.toString()}`,
  };
}

// Finds a project's stores in inventory, the Database product and the service map.
export async function queueDataSecurityDiscovery(
  projectId: ObjectID,
): Promise<void> {
  await queue(discoveryOf(projectId));
}

export async function queueDataSecurityDiscoveryForEach(
  projectIds: Array<ObjectID>,
): Promise<number> {
  return await queueEach(
    projectIds.map(discoveryOf),
    `the discovery of ${projectIds.length} projects`,
  );
}

function telemetryScanOf(projectId: ObjectID): DataSecurityWork {
  return {
    jobName: DATA_SECURITY_SCAN_TELEMETRY_JOB,
    key: `data-security-telemetry-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `the telemetry scan of project ${projectId.toString()}`,
  };
}

// Samples a project's recent logs, traces and exceptions for sensitive data.
export async function queueDataSecurityTelemetryScan(
  projectId: ObjectID,
): Promise<void> {
  await queue(telemetryScanOf(projectId));
}

export async function queueDataSecurityTelemetryScanForEach(
  projectIds: Array<ObjectID>,
): Promise<number> {
  return await queueEach(
    projectIds.map(telemetryScanOf),
    `the telemetry scan of ${projectIds.length} projects`,
  );
}

function evaluationOf(projectId: ObjectID): DataSecurityWork {
  return {
    jobName: DATA_SECURITY_EVALUATE_PROJECT_JOB,
    key: `data-security-evaluate-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `the evaluation of project ${projectId.toString()}`,
  };
}

// Evaluates a project's stores again: sensitivity, checks, issues, risk.
export async function queueDataSecurityEvaluation(
  projectId: ObjectID,
): Promise<void> {
  await queue(evaluationOf(projectId));
}

export async function queueDataSecurityEvaluationForEach(
  projectIds: Array<ObjectID>,
): Promise<number> {
  return await queueEach(
    projectIds.map(evaluationOf),
    `the evaluation of ${projectIds.length} projects`,
  );
}

function storeScanOf(data: {
  projectId: ObjectID;
  dataStoreId: ObjectID;
}): DataSecurityWork {
  return {
    jobName: DATA_SECURITY_SCAN_STORE_JOB,
    key: `data-security-scan-${data.dataStoreId.toString()}`,
    payload: {
      projectId: data.projectId.toString(),
      dataStoreId: data.dataStoreId.toString(),
    },
    description: `the scan of store ${data.dataStoreId.toString()}`,
  };
}

// Samples one store's content now, instead of at its next scheduled scan.
export async function queueDataStoreScan(data: {
  projectId: ObjectID;
  dataStoreId: ObjectID;
}): Promise<void> {
  await queue(storeScanOf(data));
}

export async function queueDataStoreScanForEach(
  stores: Array<{ projectId: ObjectID; dataStoreId: ObjectID }>,
): Promise<number> {
  return await queueEach(
    stores.map(storeScanOf),
    `the scan of ${stores.length} stores`,
  );
}

/*
 * Asks OneUptime AI which data type each field a store's last content scan
 * could not place holds (Server/Utils/AI/DataSecurity/FieldSuggestion).
 */
export async function queueDataSecurityFieldSuggestions(data: {
  projectId: ObjectID;
  dataStoreId: ObjectID;
}): Promise<void> {
  await queue({
    jobName: DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB,
    key: `data-security-suggest-${data.dataStoreId.toString()}`,
    payload: {
      projectId: data.projectId.toString(),
      dataStoreId: data.dataStoreId.toString(),
    },
    description: `the field suggestions of store ${data.dataStoreId.toString()}`,
  });
}

/*
 * Has OneUptime AI work on a Data Security issue that opened, or opened
 * again (Server/Utils/AI/DataSecurity/DataSecurityAiEngine, #10364): one
 * job per issue, so an issue that flaps while its job waits is worked on
 * once.
 */
export async function queueDataSecurityAiEvaluation(data: {
  projectId: ObjectID;
  dataSecurityIssueId: ObjectID;
}): Promise<void> {
  await queue({
    jobName: DATA_SECURITY_AI_EVALUATE_ISSUE_JOB,
    key: `data-security-ai-${data.dataSecurityIssueId.toString()}`,
    payload: {
      projectId: data.projectId.toString(),
      dataSecurityIssueId: data.dataSecurityIssueId.toString(),
    },
    description: `OneUptime AI's work on issue ${data.dataSecurityIssueId.toString()}`,
  });
}

/*
 * How long a store's owners' email waits, at a time, for OneUptime AI's
 * work on the issues it is about (#10369), and how long at most since the
 * issues opened: then it goes, with whatever analysis there is.
 */
export const OWNER_NOTICE_WAIT_IN_MS: number = 60 * 1000;
export const OWNER_NOTICE_MAX_WAIT_IN_MS: number = 10 * 60 * 1000;

export interface HeldOwnerNotice {
  projectId: ObjectID;
  dataStoreId: ObjectID;
  issueIds: Array<ObjectID>;
  // When the issues opened: what the longest wait is counted from.
  openedAt: Date;
  // How many times it waited already.
  attempt: number;
}

/*
 * The email a store's owners get about issues that opened on it, held while
 * OneUptime AI works on them (#10369), so it carries each one's analysis:
 * one job per store and batch of issues, and one per wait. False when it
 * could not be queued - the caller sends the email now instead.
 */
export async function queueDataSecurityOwnerNotice(
  notice: HeldOwnerNotice,
): Promise<boolean> {
  const batch: string = `${notice.dataStoreId.toString()}-${notice.openedAt.getTime()}`;

  return await queue({
    jobName: DATA_SECURITY_NOTIFY_OWNERS_JOB,
    key: `data-security-owner-notice-${batch}-${notice.attempt}`,
    payload: {
      projectId: notice.projectId.toString(),
      dataStoreId: notice.dataStoreId.toString(),
      issueIds: notice.issueIds
        .map((issueId: ObjectID): string => {
          return issueId.toString();
        })
        .join(","),
      openedAt: notice.openedAt.toISOString(),
      attempt: String(notice.attempt),
    },
    description: `the owners' email of store ${notice.dataStoreId.toString()}`,
    delayInMs: OWNER_NOTICE_WAIT_IN_MS,
  });
}

// A held notice, as its job's payload carries it, or null for one that does not read.
export function readHeldOwnerNotice(
  payload: Record<string, unknown> | undefined,
): HeldOwnerNotice | null {
  const read: (key: string) => string = (key: string): string => {
    const value: unknown = payload?.[key];

    return typeof value === "string" ? value.trim() : "";
  };

  const projectId: string = read("projectId");
  const dataStoreId: string = read("dataStoreId");
  const issueIds: Array<string> = read("issueIds")
    .split(",")
    .map((id: string): string => {
      return id.trim();
    })
    .filter((id: string): boolean => {
      return ObjectID.isValidUUID(id);
    });
  const openedAt: Date = new Date(read("openedAt"));
  const attempt: number = Number(read("attempt"));

  if (
    !ObjectID.isValidUUID(projectId) ||
    !ObjectID.isValidUUID(dataStoreId) ||
    issueIds.length === 0 ||
    Number.isNaN(openedAt.getTime())
  ) {
    return null;
  }

  return {
    projectId: new ObjectID(projectId),
    dataStoreId: new ObjectID(dataStoreId),
    issueIds: issueIds.map((id: string): ObjectID => {
      return new ObjectID(id);
    }),
    openedAt,
    attempt: Number.isInteger(attempt) && attempt > 0 ? attempt : 1,
  };
}

function ownerProposalsOf(data: {
  projectId: ObjectID;
  cloudConnectionId?: ObjectID | undefined;
}): DataSecurityWork {
  return {
    jobName: DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB,
    key: data.cloudConnectionId
      ? `data-security-owners-${data.cloudConnectionId.toString()}`
      : `data-security-owners-${data.projectId.toString()}`,
    payload: {
      projectId: data.projectId.toString(),
      ...(data.cloudConnectionId
        ? { cloudConnectionId: data.cloudConnectionId.toString() }
        : {}),
    },
    description: `OneUptime AI's owners for the stores of project ${data.projectId.toString()}`,
  };
}

/*
 * Has OneUptime AI propose owners for a project's stores that have none
 * (Server/Utils/AI/DataSecurity/DataStoreOwnerProposalRun, #10374): the
 * stores new today, or those of a cloud connection read for the first
 * time. One job per project a day, and one per connection's first read.
 */
export async function queueDataStoreOwnerProposals(data: {
  projectId: ObjectID;
  cloudConnectionId?: ObjectID | undefined;
}): Promise<void> {
  await queue(ownerProposalsOf(data));
}

// The daily run's: one job for each project.
export async function queueDataStoreOwnerProposalsForEach(
  projectIds: Array<ObjectID>,
): Promise<number> {
  return await queueEach(
    projectIds.map((projectId: ObjectID): DataSecurityWork => {
      return ownerProposalsOf({ projectId });
    }),
    `OneUptime AI's owners for the stores of ${projectIds.length} projects`,
  );
}

function recordDraftsOf(projectId: ObjectID): DataSecurityWork {
  return {
    jobName: DATA_SECURITY_DRAFT_RECORDS_JOB,
    key: `data-security-record-drafts-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `OneUptime AI's record of processing drafts for project ${projectId.toString()}`,
  };
}

/*
 * Has OneUptime AI draft the record of processing of a project's stores
 * with personal data (Server/Utils/AI/DataSecurity/
 * RecordOfProcessingDraftRun, #10375): one job per project a day.
 */
export async function queueDataSecurityRecordDrafts(
  projectId: ObjectID,
): Promise<void> {
  await queue(recordDraftsOf(projectId));
}

export async function queueDataSecurityRecordDraftsForEach(
  projectIds: Array<ObjectID>,
): Promise<number> {
  return await queueEach(
    projectIds.map(recordDraftsOf),
    `OneUptime AI's record of processing drafts for ${projectIds.length} projects`,
  );
}

/*
 * Assesses the exposure a Critical issue opened a security case for
 * (Server/Utils/AI/DataSecurity/ExposureAssessmentRun, #10377): plain
 * code works the assessment out, and OneUptime AI writes it up as the
 * project's Data Security AI rules allow. One job per case: a second
 * exposure issue joining the case while it waits is assessed with it.
 */
export async function queueDataSecurityExposureAssessment(data: {
  projectId: ObjectID;
  securityCaseId: ObjectID;
  dataSecurityIssueId: ObjectID;
}): Promise<boolean> {
  return await queue({
    jobName: DATA_SECURITY_ASSESS_EXPOSURE_JOB,
    key: `data-security-exposure-${data.securityCaseId.toString()}`,
    payload: {
      projectId: data.projectId.toString(),
      securityCaseId: data.securityCaseId.toString(),
      dataSecurityIssueId: data.dataSecurityIssueId.toString(),
    },
    description: `the exposure assessment of security case ${data.securityCaseId.toString()}`,
  });
}

/*
 * Has OneUptime AI propose the owner rules the project's proposed owners
 * share (Server/Utils/AI/DataSecurity/DataStoreOwnerRuleProposals): a few
 * minutes after a store's owners are proposed, once for all of them.
 */
export async function queueDataStoreOwnerRuleProposals(
  projectId: ObjectID,
): Promise<void> {
  await queue({
    jobName: DATA_SECURITY_PROPOSE_OWNER_RULES_JOB,
    key: `data-security-owner-rules-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `OneUptime AI's owner rules for project ${projectId.toString()}`,
    delayInMs: OWNER_RULES_DELAY_IN_MS,
  });
}

/*
 * Groups a project's issues by what made them (#10370): queued by each
 * evaluation, a little after it, so the issues one mistake made are one
 * group, and the group counts them as they resolve
 * (Utils/DataSecurity/DataSecurityIssueGrouper).
 */
export async function queueDataSecurityIssueGrouping(
  projectId: ObjectID,
): Promise<void> {
  await queue({
    jobName: DATA_SECURITY_GROUP_ISSUES_JOB,
    key: `data-security-group-issues-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `the grouping of the issues of project ${projectId.toString()}`,
    delayInMs: GROUP_ISSUES_DELAY_IN_MS,
  });
}

/*
 * Has OneUptime AI propose each service's telemetry fix in its code
 * (Server/Utils/AI/DataSecurity/TelemetryLeakFixProposals, #10367):
 * queued by each evaluation, a little after it, once for all it opened.
 */
export async function queueTelemetryLeakFixProposals(
  projectId: ObjectID,
): Promise<void> {
  await queue({
    jobName: DATA_SECURITY_PROPOSE_TELEMETRY_FIXES_JOB,
    key: `data-security-telemetry-fixes-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `OneUptime AI's telemetry fixes for project ${projectId.toString()}`,
    delayInMs: TELEMETRY_FIXES_DELAY_IN_MS,
  });
}

/*
 * Has OneUptime AI give its verdict on the findings of one store that wait
 * for a person (Server/Utils/AI/DataSecurity/FindingVerdicts, #10372): a
 * little after the store's scan, once for the scan and its field
 * suggestions.
 */
export async function queueDataSecurityFindingVerdicts(data: {
  projectId: ObjectID;
  dataStoreId: ObjectID;
}): Promise<void> {
  await queue({
    jobName: DATA_SECURITY_JUDGE_FINDINGS_JOB,
    key: `data-security-judge-${data.dataStoreId.toString()}`,
    payload: {
      projectId: data.projectId.toString(),
      dataStoreId: data.dataStoreId.toString(),
    },
    description: `OneUptime AI's verdicts on the findings of store ${data.dataStoreId.toString()}`,
    delayInMs: JUDGE_FINDINGS_DELAY_IN_MS,
  });
}

/*
 * Has OneUptime AI propose what the project's decisions say of its scans
 * (Server/Utils/AI/DataSecurity/DataSecurityScanTuning, #10372): a data
 * type to turn off, a location to leave out - a few minutes after a
 * finding is marked not sensitive, once for several.
 */
export async function queueDataSecurityScanTuning(
  projectId: ObjectID,
): Promise<void> {
  await queue({
    jobName: DATA_SECURITY_TUNE_SCANS_JOB,
    key: `data-security-tune-scans-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `OneUptime AI's tuning of the scans of project ${projectId.toString()}`,
    delayInMs: TUNE_SCANS_DELAY_IN_MS,
  });
}

function dataTypeDiscoveryOf(projectId: ObjectID): DataSecurityWork {
  return {
    jobName: DATA_SECURITY_DISCOVER_DATA_TYPES_JOB,
    key: `data-security-data-types-${projectId.toString()}`,
    payload: { projectId: projectId.toString() },
    description: `OneUptime AI's data types for project ${projectId.toString()}`,
    delayInMs: DATA_TYPE_DISCOVERY_DELAY_IN_MS,
  };
}

/*
 * Has OneUptime AI find the project's own data types in the fields its
 * scans could not place, and decides the drafts being proven
 * (Server/Utils/AI/DataSecurity/DataTypeDiscovery, #10371): a little after
 * a scan that kept such fields, once for all of the project's stores.
 */
export async function queueDataTypeDiscovery(
  projectId: ObjectID,
): Promise<void> {
  await queue(dataTypeDiscoveryOf(projectId));
}

export async function queueDataTypeDiscoveryForEach(
  projectIds: Array<ObjectID>,
): Promise<number> {
  return await queueEach(
    projectIds.map(dataTypeDiscoveryOf),
    `OneUptime AI's data types for ${projectIds.length} projects`,
  );
}

/*
 * A read of a cloud connection's stores: of every account it reads, or of
 * only the accounts whose changes made it due (#12625), for an AWS
 * organization connection.
 */
export interface DataSecurityConnectionRead {
  projectId: ObjectID;
  cloudConnectionId: ObjectID;
  accountIds?: Array<string> | undefined;
}

// Where a read of only some accounts carries them: one text, the ids comma separated.
export const CONNECTION_READ_ACCOUNT_IDS_KEY: string = "accountIds";

/*
 * How many accounts a read's key names one by one; more are named by a
 * hash of them, so a fix watch's read of many accounts keeps a short key.
 */
export const ACCOUNT_IDS_NAMED_IN_READ_KEY_AT_MOST: number = 3;

// The accounts a read names, each once, in a fixed order.
function normalizeAccountIds(
  accountIds: ReadonlyArray<string> | undefined,
): Array<string> {
  return Array.from(
    new Set(
      (accountIds || [])
        .map((accountId: string): string => {
          return String(accountId || "").trim();
        })
        .filter(Boolean),
    ),
  ).sort();
}

// The accounts in a read's key: the ids for a few, a hash of them for more.
function accountsKeyOf(accountIds: Array<string>): string {
  if (accountIds.length <= ACCOUNT_IDS_NAMED_IN_READ_KEY_AT_MOST) {
    return accountIds.join("-");
  }

  return createHash("sha256")
    .update(accountIds.join(","))
    .digest("hex")
    .slice(0, 32);
}

/*
 * A read of only some accounts is queued apart from a read of every one:
 * one waiting in the queue keeps the next from being queued by its key, and
 * a read of every account asked for - by the schedule, or by someone - is
 * never kept out by a read of a few. Its key names its accounts (#12694):
 * Check Now on a store in one account is never dropped because a read of
 * another account of the connection waits, and the same accounts asked for
 * twice are one read.
 */
function connectionReadOf(data: DataSecurityConnectionRead): DataSecurityWork {
  const accountIds: Array<string> = normalizeAccountIds(data.accountIds);
  const payload: Record<string, string> = {
    projectId: data.projectId.toString(),
    cloudConnectionId: data.cloudConnectionId.toString(),
  };

  if (accountIds.length > 0) {
    payload[CONNECTION_READ_ACCOUNT_IDS_KEY] = accountIds.join(",");
  }

  return {
    jobName: DATA_SECURITY_READ_CONNECTION_JOB,
    key:
      accountIds.length > 0
        ? `data-security-read-accounts-${data.cloudConnectionId.toString()}-${accountsKeyOf(accountIds)}`
        : `data-security-read-${data.cloudConnectionId.toString()}`,
    payload,
    description:
      accountIds.length > 0
        ? `the read of connection ${data.cloudConnectionId.toString()}'s accounts ${accountIds.join(", ")}`
        : `the read of connection ${data.cloudConnectionId.toString()}`,
  };
}

// A store, as what it names of where it is decides which accounts read it.
export interface StoreToRead {
  provider?: string | undefined;
  cloudAccountNumber?: string | undefined;
}

/*
 * The accounts a read of these stores' connection needs (#12694): each
 * store's own AWS account, when every one of them is an AWS store that
 * names one - Check Now on a bucket in one member account of an AWS
 * organization reads that account, not every account of the organization.
 * None - a read of every account - when any of them is not: a store of
 * Azure or Google Cloud, or one whose account is not known, is read with
 * its whole connection, as it always was. A connection that is not an
 * organization reads every account whatever it is asked
 * (getAwsReadAccountScope).
 */
export function getStoreReadAccountIds(
  stores: ReadonlyArray<StoreToRead>,
): Array<string> | undefined {
  const accountIds: Set<string> = new Set<string>();

  for (const store of stores) {
    const accountId: string = String(store.cloudAccountNumber || "").trim();

    if (store.provider !== DataStoreProvider.Aws || !isAccountId(accountId)) {
      return undefined;
    }

    accountIds.add(accountId);
  }

  return accountIds.size > 0 ? Array.from(accountIds).sort() : undefined;
}

// The accounts a read's payload names (CONNECTION_READ_ACCOUNT_IDS_KEY): none for a read of every account.
export function readConnectionReadAccountIds(payload: unknown): Array<string> {
  const value: unknown =
    payload && typeof payload === "object"
      ? (payload as Record<string, unknown>)[CONNECTION_READ_ACCOUNT_IDS_KEY]
      : undefined;

  if (typeof value !== "string") {
    return [];
  }

  return value
    .split(",")
    .map((accountId: string): string => {
      return accountId.trim();
    })
    .filter(Boolean);
}

// Reads one cloud connection's stores' configuration and access now.
export async function queueDataSecurityConnectionRead(
  data: DataSecurityConnectionRead,
): Promise<void> {
  await queue(connectionReadOf(data));
}

export async function queueDataSecurityConnectionReadForEach(
  connections: Array<DataSecurityConnectionRead>,
): Promise<number> {
  return await queueEach(
    connections.map(connectionReadOf),
    `the read of ${connections.length} connections`,
  );
}
