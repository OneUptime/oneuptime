import RunCron from "../../Utils/Cron";
import JobDictionary from "../../Utils/JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import DataSecurityDiscovery from "Common/Server/Utils/DataSecurity/DataSecurityDiscovery";
import DataSecurityEvaluator from "Common/Server/Utils/DataSecurity/DataSecurityEvaluator";
import DataSecurityRunner, {
  DATA_SECURITY_TURN_TIME_LIMIT_IN_MS,
} from "Common/Server/Utils/DataSecurity/DataSecurityRunner";
import DataSecurityFieldSuggestion from "Common/Server/Utils/AI/DataSecurity/FieldSuggestion";
import DataSecurityFindingVerdicts from "Common/Server/Utils/AI/DataSecurity/FindingVerdicts";
import DataSecurityScanTuning from "Common/Server/Utils/AI/DataSecurity/DataSecurityScanTuning";
import DataSecurityAiEngine from "Common/Server/Utils/AI/DataSecurity/DataSecurityAiEngine";
import DataSecurityOwnerNotice from "Common/Server/Utils/AI/DataSecurity/DataSecurityOwnerNotice";
import DataStoreOwnerProposalRun from "Common/Server/Utils/AI/DataSecurity/DataStoreOwnerProposalRun";
import DataStoreOwnerRuleProposals from "Common/Server/Utils/AI/DataSecurity/DataStoreOwnerRuleProposals";
import RecordOfProcessingDraftRun from "Common/Server/Utils/AI/DataSecurity/RecordOfProcessingDraftRun";
import ExposureAssessmentRun from "Common/Server/Utils/AI/DataSecurity/ExposureAssessmentRun";
import DataSecurityIssueGrouper from "Common/Server/Utils/DataSecurity/DataSecurityIssueGrouper";
import DataTypeProving from "Common/Server/Utils/DataSecurity/DataTypeProving";
import DataTypeDiscovery from "Common/Server/Utils/AI/DataSecurity/DataTypeDiscovery";
import TelemetryLeakFixProposals from "Common/Server/Utils/AI/DataSecurity/TelemetryLeakFixProposals";
import {
  DATA_SECURITY_AI_EVALUATE_ISSUE_JOB,
  DATA_SECURITY_ASSESS_EXPOSURE_JOB,
  DATA_SECURITY_NOTIFY_OWNERS_JOB,
  HeldOwnerNotice,
  readHeldOwnerNotice,
  DATA_SECURITY_DISCOVER_PROJECT_JOB,
  DATA_SECURITY_DISCOVER_DATA_TYPES_JOB,
  DATA_SECURITY_DRAFT_RECORDS_JOB,
  DATA_SECURITY_PROPOSE_OWNER_RULES_JOB,
  DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB,
  DATA_SECURITY_EVALUATE_PROJECT_JOB,
  DATA_SECURITY_GROUP_ISSUES_JOB,
  DATA_SECURITY_JUDGE_FINDINGS_JOB,
  DATA_SECURITY_PROPOSE_TELEMETRY_FIXES_JOB,
  DATA_SECURITY_READ_CONNECTION_JOB,
  DATA_SECURITY_SCAN_STORE_JOB,
  DATA_SECURITY_SCAN_TELEMETRY_JOB,
  DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB,
  DATA_SECURITY_TUNE_SCANS_JOB,
  queueDataSecurityConnectionReadForEach,
  queueDataSecurityDiscoveryForEach,
  queueDataSecurityEvaluationForEach,
  queueDataSecurityRecordDraftsForEach,
  queueDataSecurityTelemetryScanForEach,
  queueDataStoreOwnerProposalsForEach,
  queueDataStoreScanForEach,
  queueDataTypeDiscoveryForEach,
  readConnectionReadAccountIds,
} from "Common/Server/Utils/DataSecurity/DataSecurityJobs";
import {
  EVERY_DAY,
  EVERY_FIFTEEN_MINUTE,
  EVERY_HOUR,
  EVERY_FIVE_MINUTE,
} from "Common/Utils/CronTime";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ProductKey from "Common/Types/Product/ProductKey";
import ServerProducts from "Common/Server/Utils/ServerProducts/ServerProducts";

/*
 * DATA SECURITY'S SCHEDULE.
 *
 *  - Every 15 minutes, discover each project's stores from inventory, the
 *    Database product and the service map: each project with one of them,
 *    a store they found, or Security Events or network devices, whose
 *    stores OneUptime declares (listDiscoveryProjectIds, #12346).
 *  - Every hour, read the configuration of the cloud connections that are
 *    due (a day since the last read, or a cloud change since), and scan
 *    the telemetry of each project that sent some in the hour the scan
 *    reads and has not turned the scan off (listTelemetryScanProjectIds,
 *    #12149).
 *  - Every 5 minutes, claim the stores whose content is due and sample
 *    them.
 *  - Every day, evaluate every project with a store and checks on
 *    (listEvaluationProjectIds, #12149), so accepted risks expire and
 *    stale data ages into its check on time even when nothing was scanned.
 *  - After a store's content scan that left fields no detector placed, ask
 *    OneUptime AI what they hold (queued by the scan, not by a schedule).
 *  - A little after a store's scan, have OneUptime AI give its verdict on
 *    the findings that wait for a person, with the team's own decisions as
 *    precedent (#10372); and a few minutes after a finding is marked not
 *    sensitive, propose what the decisions say of the scans.
 *  - When an issue opens, or opens again, have OneUptime AI work on it as
 *    the project's Data Security AI rules say (queued by the evaluation,
 *    one job per issue), and - while it does - email the store's owners once
 *    its analysis is there (one job per store, waiting a minute at a time,
 *    #10369).
 *  - Every day, and when a cloud connection is first read (queued by the
 *    read), have OneUptime AI propose owners for the stores that have
 *    none (#10374), in each project with automatic Data Security AI on
 *    (listAutomaticAiProjectIds, #12149); a few minutes after a store's
 *    owners are proposed, the owner rules they share.
 *  - After each evaluation (queued by it, a little after), group the
 *    project's issues by what made them, so the issues one mistake made are
 *    one group, fixed once (#10370); and, while OneUptime AI works on its
 *    issues, propose each service's telemetry leaks fixed in its code, one
 *    pull request per service and repository (#10367).
 *  - A little after a scan that kept fields no detector placed (queued by
 *    the scan), have OneUptime AI find the project's own data types in
 *    them and prove each on its stores' next scans; every hour, decide
 *    the drafts whose proving time ran out (#10371).
 *
 * The crons only decide what is due; each piece of work - one project, one
 * store, one connection - is its own queue job, deduplicated by what it is
 * about (Utils/DataSecurity/DataSecurityJobs), so the work spreads over
 * every worker and a slow scan never holds the schedule. A cron queues all
 * of its jobs together, a thousand to a round trip to the queue (#12156).
 *
 * While Data Security is switched off on the server, its schedules queue
 * nothing (#12149). Discovery and the cloud reads go on until Data
 * Observability is off too: the stores they find are the databases Data
 * Observability suggests (DataSourceSuggestions) and the buckets and
 * datasets it watches.
 */

// Whether Data Security is switched off on the server: its own schedules then have nothing to do.
async function isDataSecurityOff(): Promise<boolean> {
  return Boolean(
    await ServerProducts.getOffReasonOfServerWork(ProductKey.DataSecurity),
  );
}

// Whether every product a data store serves is switched off on the server: discovery's and the cloud reads' work is then nobody's.
async function areDataStoresOff(): Promise<boolean> {
  return Boolean(
    await ServerProducts.getOffProductOfServerWorkTable("DataStore"),
  );
}

// The most stores claimed for content scans per run.
const STORES_CLAIMED_PER_RUN: number = 50;

function readId(job: QueueJob | undefined, key: string): ObjectID | null {
  const data: JSONObject = (job?.data || {}) as JSONObject;
  const value: unknown = data[key];

  return typeof value === "string" && ObjectID.isValidUUID(value)
    ? new ObjectID(value)
    : null;
}

RunCron(
  "DataSecurity:Discover",
  {
    schedule: EVERY_FIFTEEN_MINUTE,
    runOnStartup: false,
    timeoutInMS: 14 * 60 * 1000,
  },
  async () => {
    if (await areDataStoresOff()) {
      return;
    }

    await queueDataSecurityDiscoveryForEach(
      await DataSecurityRunner.listDiscoveryProjectIds(),
    );
  },
);

RunCron(
  "DataSecurity:ReadDueConnections",
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: 10 * 60 * 1000,
  },
  async () => {
    if (await areDataStoresOff()) {
      return;
    }

    await queueDataSecurityConnectionReadForEach(
      await DataSecurityRunner.dueConnections(),
    );
  },
);

RunCron(
  "DataSecurity:ScanDueStores",
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: 4 * 60 * 1000,
  },
  async () => {
    if (await isDataSecurityOff()) {
      return;
    }

    await queueDataStoreScanForEach(
      await DataSecurityRunner.claimDueStores(STORES_CLAIMED_PER_RUN),
    );
  },
);

RunCron(
  "DataSecurity:ScanTelemetry",
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: 10 * 60 * 1000,
  },
  async () => {
    if (await isDataSecurityOff()) {
      return;
    }

    await queueDataSecurityTelemetryScanForEach(
      await DataSecurityRunner.listTelemetryScanProjectIds(),
    );
  },
);

RunCron(
  "DataSecurity:EvaluateAll",
  {
    schedule: EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: 10 * 60 * 1000,
  },
  async () => {
    if (await isDataSecurityOff()) {
      return;
    }

    await queueDataSecurityEvaluationForEach(
      await DataSecurityRunner.listEvaluationProjectIds(),
    );
  },
);

RunCron(
  "DataSecurity:DecideDataTypes",
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: 10 * 60 * 1000,
  },
  async () => {
    if (await isDataSecurityOff()) {
      return;
    }

    await queueDataTypeDiscoveryForEach(
      await DataTypeProving.listProvingProjectIds(),
    );
  },
);

RunCron(
  "DataSecurity:ProposeStoreOwners",
  {
    schedule: EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: 10 * 60 * 1000,
  },
  async () => {
    if (await isDataSecurityOff()) {
      return;
    }

    await queueDataStoreOwnerProposalsForEach(
      await DataSecurityRunner.listAutomaticAiProjectIds(),
    );
  },
);

/*
 * OneUptime AI's drafts of each project's record of processing (#10375), in
 * each project with automatic Data Security AI on (listAutomaticAiProjectIds,
 * #12149).
 */
RunCron(
  "DataSecurity:DraftRecordsOfProcessing",
  {
    schedule: EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: 10 * 60 * 1000,
  },
  async () => {
    if (await isDataSecurityOff()) {
      return;
    }

    await queueDataSecurityRecordDraftsForEach(
      await DataSecurityRunner.listAutomaticAiProjectIds(),
    );
  },
);

JobDictionary.setJobFunction(
  DATA_SECURITY_DISCOVER_PROJECT_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await DataSecurityDiscovery.discoverProject(projectId);
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_DISCOVER_PROJECT_JOB,
  10 * 60 * 1000,
);

JobDictionary.setJobFunction(
  DATA_SECURITY_SCAN_TELEMETRY_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await DataSecurityRunner.scanTelemetry(projectId);
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_SCAN_TELEMETRY_JOB,
  DATA_SECURITY_TURN_TIME_LIMIT_IN_MS + 60 * 1000,
);

JobDictionary.setJobFunction(
  DATA_SECURITY_EVALUATE_PROJECT_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await DataSecurityEvaluator.evaluateProject(projectId);
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_EVALUATE_PROJECT_JOB,
  10 * 60 * 1000,
);

JobDictionary.setJobFunction(
  DATA_SECURITY_SCAN_STORE_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");
    const dataStoreId: ObjectID | null = readId(job, "dataStoreId");

    if (projectId && dataStoreId) {
      await DataSecurityRunner.scanStore(projectId, dataStoreId);
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_SCAN_STORE_JOB,
  DATA_SECURITY_TURN_TIME_LIMIT_IN_MS + 60 * 1000,
);

JobDictionary.setJobFunction(
  DATA_SECURITY_READ_CONNECTION_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");
    const cloudConnectionId: ObjectID | null = readId(job, "cloudConnectionId");
    // A read the accounts' changes made due names them (#12625); one of every account, none.
    const accountIds: Array<string> = readConnectionReadAccountIds(job?.data);

    if (!projectId || !cloudConnectionId) {
      return;
    }

    if (accountIds.length > 0) {
      await DataSecurityRunner.readConnection(projectId, cloudConnectionId, {
        accountIds,
      });
      return;
    }

    await DataSecurityRunner.readConnection(projectId, cloudConnectionId);
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_READ_CONNECTION_JOB,
  DATA_SECURITY_TURN_TIME_LIMIT_IN_MS + 60 * 1000,
);

// OneUptime AI's own data types for the project, and the drafts being proven (#10371).
JobDictionary.setJobFunction(
  DATA_SECURITY_DISCOVER_DATA_TYPES_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await DataTypeDiscovery.runForProject({ projectId });
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_DISCOVER_DATA_TYPES_JOB,
  10 * 60 * 1000,
);

JobDictionary.setJobFunction(
  DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");
    const dataStoreId: ObjectID | null = readId(job, "dataStoreId");

    if (projectId && dataStoreId) {
      await DataSecurityFieldSuggestion.suggestForStore({
        projectId,
        dataStoreId,
      });
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB,
  5 * 60 * 1000,
);

/*
 * OneUptime AI's verdicts on the findings of one store that wait for a
 * person (#10372): queued a little after its scan and its suggestions.
 */
JobDictionary.setJobFunction(
  DATA_SECURITY_JUDGE_FINDINGS_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");
    const dataStoreId: ObjectID | null = readId(job, "dataStoreId");

    if (projectId && dataStoreId) {
      await DataSecurityFindingVerdicts.judgeStore({
        projectId,
        dataStoreId,
      });
    }
  },
);
JobDictionary.setTimeoutInMs(DATA_SECURITY_JUDGE_FINDINGS_JOB, 5 * 60 * 1000);

/*
 * What the project's decisions say of its scans (#10372): a type to turn
 * off, a place to leave out - queued a few minutes after a finding is
 * marked not sensitive.
 */
JobDictionary.setJobFunction(
  DATA_SECURITY_TUNE_SCANS_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await DataSecurityScanTuning.proposeForProject({ projectId });
    }
  },
);
JobDictionary.setTimeoutInMs(DATA_SECURITY_TUNE_SCANS_JOB, 5 * 60 * 1000);

// OneUptime AI's work on one issue that opened, or opened again (#10364).
JobDictionary.setJobFunction(
  DATA_SECURITY_AI_EVALUATE_ISSUE_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");
    const dataSecurityIssueId: ObjectID | null = readId(
      job,
      "dataSecurityIssueId",
    );

    if (projectId && dataSecurityIssueId) {
      await DataSecurityAiEngine.evaluateIssue({
        projectId,
        dataSecurityIssueId,
      });
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_AI_EVALUATE_ISSUE_JOB,
  5 * 60 * 1000,
);

/*
 * The email a store's owners get about its new issues, held while OneUptime
 * AI analyzes them (#10369): sent once its work is done, or after ten
 * minutes, with each analyzed issue's verdict and shortest path.
 */
JobDictionary.setJobFunction(
  DATA_SECURITY_NOTIFY_OWNERS_JOB,
  async (job?: QueueJob): Promise<void> => {
    const notice: HeldOwnerNotice | null = readHeldOwnerNotice(
      (job?.data || {}) as JSONObject,
    );

    if (notice) {
      await DataSecurityOwnerNotice.send(notice);
    }
  },
);
JobDictionary.setTimeoutInMs(DATA_SECURITY_NOTIFY_OWNERS_JOB, 5 * 60 * 1000);

// OneUptime AI's owners for a project's stores that have none (#10374).
JobDictionary.setJobFunction(
  DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await DataStoreOwnerProposalRun.run({
        projectId,
        cloudConnectionId: readId(job, "cloudConnectionId") || undefined,
      });
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB,
  15 * 60 * 1000,
);

// OneUptime AI's drafts of a project's record of processing (#10375).
JobDictionary.setJobFunction(
  DATA_SECURITY_DRAFT_RECORDS_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await RecordOfProcessingDraftRun.run({ projectId });
    }
  },
);
JobDictionary.setTimeoutInMs(DATA_SECURITY_DRAFT_RECORDS_JOB, 30 * 60 * 1000);

// The exposure a Critical issue opened a security case for, assessed (#10377).
JobDictionary.setJobFunction(
  DATA_SECURITY_ASSESS_EXPOSURE_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");
    const securityCaseId: ObjectID | null = readId(job, "securityCaseId");
    const dataSecurityIssueId: ObjectID | null = readId(
      job,
      "dataSecurityIssueId",
    );

    if (projectId && securityCaseId && dataSecurityIssueId) {
      await ExposureAssessmentRun.run({
        projectId,
        securityCaseId,
        dataSecurityIssueId,
      });
    }
  },
);
JobDictionary.setTimeoutInMs(DATA_SECURITY_ASSESS_EXPOSURE_JOB, 5 * 60 * 1000);

// The owner rules the project's proposed owners share (#10374).
JobDictionary.setJobFunction(
  DATA_SECURITY_PROPOSE_OWNER_RULES_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await DataStoreOwnerRuleProposals.proposeForProject({ projectId });
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_PROPOSE_OWNER_RULES_JOB,
  5 * 60 * 1000,
);

// The issues one mistake made, grouped by what made them (#10370).
JobDictionary.setJobFunction(
  DATA_SECURITY_GROUP_ISSUES_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await DataSecurityIssueGrouper.groupProject({ projectId });
    }
  },
);
JobDictionary.setTimeoutInMs(DATA_SECURITY_GROUP_ISSUES_JOB, 10 * 60 * 1000);

// Each service's telemetry leaks, fixed in its code in one pull request (#10367).
JobDictionary.setJobFunction(
  DATA_SECURITY_PROPOSE_TELEMETRY_FIXES_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await TelemetryLeakFixProposals.proposeForProject({ projectId });
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_SECURITY_PROPOSE_TELEMETRY_FIXES_JOB,
  10 * 60 * 1000,
);
