import {
  CloudCostState,
  CloudSavingKind,
} from "../../../Types/Cloud/CloudCost";
import { CloudAddedMetric } from "../../../Types/Cloud/CloudAddedMetrics";
import {
  CloudCommitmentKind,
  CloudCommitmentSummary,
} from "../../../Types/Cloud/CloudCommitments";
import {
  CloudCommitmentFigures,
  CloudCommitmentPaymentOption,
  CloudCommitmentScope,
  CloudCommitmentState,
} from "../../../Types/Cloud/CloudCommitmentInventory";
import { CloudCommitmentRecommendationDetails } from "../../../Types/Cloud/CloudCommitmentPlans";
import { CloudCostBasis } from "../../../Types/Cloud/CloudCostBasis";
import { CloudResourceRelationship } from "../../../Types/Cloud/CloudInventory";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { CloudMonitoredResource } from "../../../Types/Cloud/CloudMonitoredResource";
import { CloudResourceMetricStatus } from "../../../Types/Cloud/CloudResourceMetricCollection";
import { CloudConnectionTestResult } from "../../../Types/CloudConnection/CloudConnectionTest";
import { AwsStreamCoverage } from "../../../Types/CloudConnection/CloudStreamStack";
import { JSONObject } from "../../../Types/JSON";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../DataSource/HttpFetch";

/*
 * THE CONTRACT EVERY CLOUD CONNECTION'S CONNECTOR KEEPS.
 *
 * A connector is stateless: every call receives the decrypted settings and
 * opens its own requests, so one instance serves every connection of every
 * project. The read loop, the "Test connection" route and the save-time
 * validation only ever talk to this interface; a cloud is a few clients, a
 * mapping into OneUptime's metrics and cloud resources, and one class.
 */

/*
 * Decrypted, server-only settings of one connection: `config` holds the
 * catalog's non-secret keys, `secrets` its secret keys. Never serialize
 * this into a response or a log line.
 */
export interface CloudConnectionSettings {
  provider: CloudProvider;
  /*
   * The project the connection belongs to: an AWS role is assumed with
   * this project's external id, never one a request names.
   */
  projectId: string;
  config: JSONObject;
  secrets: JSONObject;
}

/*
 * The HTTP transport every client sends through: the SSRF-guarded
 * DataSourceHttpFetch in production, a fake cloud API in tests.
 */
export type CloudConnectorTransport = (
  request: DataSourceHttpRequest,
) => Promise<DataSourceHttpResponse>;

export interface CloudConnectorCallOptions {
  transport: CloudConnectorTransport;
  /*
   * The clock: a read takes the time it starts from it once, and every
   * request is signed with the time it is sent at - AWS refuses a
   * signature more than five minutes old. A test passes a clock of its
   * own; the system clock when absent.
   */
  now?: (() => Date) | undefined;
  requestTimeoutInMs?: number | undefined;
  // Test seam for waiting before a retry; setTimeout when absent.
  sleep?: ((milliseconds: number) => Promise<void>) | undefined;
  // Test seam for the jitter of a retry's wait; Math.random when absent.
  random?: (() => number) | undefined;
}

/*
 * GOOGLE CLOUD: WHICH VALUES A SPLIT ADDITION'S RESOURCES ARE READ FOR
 * (#10076), as the last learning found them (GcpCloudConnector).
 */
export interface GcpSplitLearned {
  // When they were learned: a resource's busiest values are learned again an hour later.
  at: string;
  /*
   * How: PromQL's topk, which returns - and bills - each resource's busiest
   * values alone; or timeSeries.list, which returns every value, where
   * PromQL could not rank them.
   */
  via: "promql" | "list";
  /*
   * The resources that had the cap's values or more: each read for its
   * busiest values alone, by their labels (the split's resource labels).
   */
  capped: Array<{ resource: Record<string, string>; values: Array<string> }>;
  // The others it saw, with fewer values: read for every value.
  others: Array<Record<string, string>>;
  /*
   * A type's: the resources of the type that the read it was learned in
   * found by their key metrics, but it did not see - a VM without the Ops
   * Agent never reports the metric. Found again, they are no new ones.
   */
  checked?: Array<Record<string, string>> | undefined;
  /*
   * A type's: the resources of the type a read found since, which the next
   * read learns alone - their busiest values, not every resource's again.
   */
  pending?: Array<Record<string, string>> | undefined;
}

/*
 * GOOGLE CLOUD: A SPLIT METRIC PROMQL COULD NOT RANK (#10164). Its busiest
 * values are learned from a timeSeries.list of the hour instead, which
 * returns - and Google bills - every value of each resource once. Asking
 * PromQL again each hour would fail again before the list, so the read
 * remembers it, and asks PromQL again a day after.
 */
export interface GcpSplitUnranked {
  // When PromQL last could not rank it: asked again a day after.
  at: string;
  /*
   * What the hour's list returned of each resource that reported it, on
   * average, rounded up: the series one learning bills a resource. Absent
   * until a list has run.
   */
  valuesPerResource?: number | undefined;
  // Its metric, aligner and label, for what More Metrics says of it.
  metricType: string;
  aligner: string;
  label: string;
  projectId: string;
}

/*
 * AWS: AN ADDED METRIC'S UNIT AS ITS DATAPOINTS CARRY IT, AS THE READ LEARNED
 * IT (#10077, AwsAddedMetricUnits).
 */
export interface AwsAddedMetricUnitState {
  // CloudWatch's name for it ("Bytes"), "None" for none; absent until learned.
  unit?: string | undefined;
  // When the datapoints last confirmed it: checked again a day later.
  checkedAt?: string | undefined;
  // When the read last asked: an hour between two asks of one addition.
  probedAt?: string | undefined;
  // The last check found another unit: every unit is asked at the next read.
  isChanged?: boolean | undefined;
}

/*
 * An Azure subscription's read of costs that carries over between reads
 * (AzureCostSlices): every time an ISO time at a UTC midnight. The days
 * from amortizedFrom (actualFrom) to end are read on that cost type and
 * written; the days before it are read next, the newest first.
 */
export interface AzureCostReadProgress {
  // The days the read covers: from start to before end.
  start: string;
  end: string;
  amortizedFrom: string;
  // Absent when its actual cost is not read this time (read once a day).
  actualFrom?: string | undefined;
}

/*
 * Where the last read got to, kept on the connection between reads
 * (CloudConnection.pullState). Server only; holds no secret.
 */
export interface CloudConnectionPullState {
  /*
   * Per datapoint period, in seconds: where the last metric window ended
   * (exclusive), as an ISO time. The next read starts there, so no
   * datapoint is written twice. A period read less often than every read
   * has a key of its own, its seconds and how often it is read: "300/900",
   * Azure's five-minute metrics read every 15 minutes (AzureReadGroup).
   */
  cursors?: Record<string, string> | undefined;
  // When the resources were last listed (Azure) or swept for (AWS).
  inventoryAt?: string | undefined;
  // AWS: when every Region was last swept for resources.
  fullSweepAt?: string | undefined;
  // AWS: the "region|namespace" pairs that have resources.
  activePairs?: Array<string> | undefined;
  // AWS: Regions the credential cannot use (an opt-in Region not enabled).
  disabledRegions?: Array<string> | undefined;
  /*
   * AWS, an account's: the unit of each added metric it reads, by the
   * addition's key, as its datapoints carry it (#10077).
   */
  awsAddedMetricUnits?: Record<string, AwsAddedMetricUnitState> | undefined;
  /*
   * Azure: each resource type's metrics as its definitions name them, when
   * they were read, and for which of its key metrics (`of`, a fingerprint).
   */
  azureMetricDefinitions?: JSONObject | undefined;
  /*
   * Azure: the same, by lowercased ARM id, for the resources that publish
   * fewer metrics than their type's (a vCore database, a Basic load
   * balancer), read with their own definitions.
   */
  azureResourceMetricDefinitions?: JSONObject | undefined;
  /*
   * Azure: per resource (its lowercased ARM id), what the reads could not
   * read of its metrics (AzureMetricMemory): the resource as a whole when
   * no call for it was answered, and each metric Azure Monitor answered
   * with an error - one it does not serve is left out of the reads until
   * its `until`. A resource read in full has none. Its pages say so.
   */
  azureMetricStatus?: Record<string, CloudResourceMetricStatus> | undefined;
  /*
   * Azure: who Azure Monitor refused to read in batches ("*", a
   * subscription, or "<subscription>|<region>|<type>"), and until when:
   * their resources are read a resource at a time until then.
   */
  azureMetricBatchesOff?: Record<string, string> | undefined;
  /*
   * Azure: the resources Azure Monitor keeps no metrics of, by lowercased
   * ARM id, as the inventory last listed them: the network interfaces of
   * private endpoints (#12990). The reads leave them out.
   */
  azureResourcesWithoutMetrics?: Array<string> | undefined;
  /*
   * Google Cloud: per project, the monitored resource types it reported a
   * key metric of, and when it last did - so a read asks a project only
   * the metrics of the resource types it has (GcpCloudConnector).
   */
  gcpResourceTypesSeen?: Record<string, Record<string, string>> | undefined;
  /*
   * Google Cloud: per project, when one of its VMs last reported an Ops
   * Agent metric - its agent metrics are asked every read for a day after -
   * and when a read last asked whether one does, which a project none of
   * whose VMs runs the agent is asked once an hour (getGcpOpsAgentAsk).
   */
  gcpOpsAgentSeen?: Record<string, string> | undefined;
  gcpOpsAgentAskedAt?: Record<string, string> | undefined;
  /*
   * Google Cloud: per call a split addition is asked in (by
   * getGcpSplitLearnKey), the values its resources are read for (#10076).
   */
  gcpSplitValues?: Record<string, GcpSplitLearned> | undefined;
  /*
   * Google Cloud: per split metric of a project (by getGcpSplitRankKey), when
   * PromQL last could not rank its values (#10164): its learning goes
   * straight to the hour's list until a day has passed, and More Metrics
   * says what that list costs.
   */
  gcpSplitUnranked?: Record<string, GcpSplitUnranked> | undefined;
  // The accounts the last read reached.
  accounts?: Array<string> | undefined;
  // When the inventory last listed every resource (CloudInventory).
  inventoryListedAt?: string | undefined;
  /*
   * Per account and place ("123456789012|us-east-1"), the newest change
   * the last read of the cloud's activity log brought in, as an ISO time.
   */
  changeCursors?: Record<string, string> | undefined;
  /*
   * Per place, where the next read of a busy log listed oldest first
   * carries on: the newest change the last read got to (CloudChangeWindow).
   */
  changeResume?: Record<string, string> | undefined;
  // When the provider's health events were last read: they are due again 15 minutes later.
  healthReadAt?: string | undefined;
  // Per account, when its health events were last read: the next read starts there.
  accountHealthReadAt?: Record<string, string> | undefined;
  /*
   * Per account, until when its health events are not asked for again: its
   * support plan or its permissions do not allow them.
   */
  healthPausedAccounts?: Record<string, string> | undefined;
  /*
   * A connection that reads a whole organization: its accounts as last
   * listed (id and name, the first CLOUD_MAX_ORGANIZATION_ACCOUNTS), how
   * many it had in all, when they were listed, and each account's own read
   * state - its Regions, its cursors - by account id.
   */
  organizationAccounts?: Array<{ id: string; name: string }> | undefined;
  organizationAccountCount?: number | undefined;
  organizationListedAt?: string | undefined;
  accountStates?: Record<string, CloudConnectionPullState> | undefined;
  /*
   * In an account's own state (accountStates): when its metrics, its
   * inventory and its changes were last read. An organization's accounts
   * are read least recently read first, so a read that stops at its limit
   * reaches the others next time instead of starting over.
   */
  metricsReadAt?: string | undefined;
  inventoryReadAt?: string | undefined;
  changesReadAt?: string | undefined;
  /*
   * Per place, the changes the next read may bring in again, each id with
   * its time (epoch ms): the activity logs deliver late, so each read looks
   * back over what the last one saw, and these keep a change from being
   * written twice.
   */
  recentChanges?: Record<string, Record<string, number>> | undefined;
  /*
   * When the accounts' costs were last read (CloudConnectionLanes): they
   * are due again CLOUD_COSTS_INTERVAL_MS later. Absent until the first
   * read, which reads further back than the ones after it.
   */
  costsReadAt?: string | undefined;
  // When the ways to spend less were last read: due a day later.
  savingsReadAt?: string | undefined;
  /*
   * Which reading of the costs the stored ones are (CLOUD_COSTS_READ_VERSION):
   * a connection whose costs were read by an older one reads them as far
   * back as a first read does, once, so the days already kept get what the
   * newer one keeps besides (each cost's tags).
   */
  costsVersion?: number | undefined;
  /*
   * Per account (its id in lower case), when its costs were last read and
   * kept - set once they are written. An account with none has had no read
   * of its own yet, and is read as far back as a first read (Azure, whose
   * subscriptions are read one by one: one a read could not reach is read
   * in full when it is).
   */
  costAccountsReadAt?: Record<string, string> | undefined;
  /*
   * The accounts a read of costs put off - its cloud's rate limit, or the
   * read's own limit, stopped it before them (Azure Cost Management) - and
   * from when they may be read: the lane carries on with them at the first
   * read from then, rather than in twelve hours, and never starts over.
   */
  costsPending?: { accounts: Array<string>; at: string } | undefined;
  /*
   * Azure: per subscription (lower case), when its reservations and savings
   * plans were last read: they are read least recently read first, so a
   * read Cost Management's limits stop part way reaches the rest next.
   */
  azureCommitmentsReadAt?: Record<string, string> | undefined;
  /*
   * Azure: per subscription (lower case), when its actual cost was last
   * read. Its amortized cost is read at every read of costs, its actual
   * cost once a day (isAzureActualCostDue), so the bases do not double the
   * tenant's Cost Management query units.
   */
  azureActualCostsReadAt?: Record<string, string> | undefined;
  /*
   * Azure: per subscription (lower case), its read of costs that one read
   * of the connection could not finish (AzureCostSlices, #12584) - the days
   * it covers, how far back each cost type is read and kept, newest days
   * first - so the next read carries on where it stopped, never starting
   * over. Gone once the subscription's days are all read.
   */
  azureCostReads?: Record<string, AzureCostReadProgress> | undefined;
  /*
   * Azure: per subscription (lower case), the most days one query of its
   * costs asks for, once a query of all its days was more than one read
   * could take: halved when one is too large for a read, doubled when one
   * comes back in a single page. Absent while one query takes all its days.
   */
  azureCostQueryDays?: Record<string, number> | undefined;
  /*
   * AWS, with Costs per resource on: when Cost Explorer's resource-level
   * costs were last read in full - due again a day later, when the last
   * days it still finishes are read again. Absent until the first, which
   * reads the 14 days Cost Explorer keeps.
   */
  resourceCostsReadAt?: string | undefined;
}

/*
 * The most accounts of an organization - AWS accounts, Google Cloud
 * projects, Azure subscriptions - one connection reads. An organization
 * with more is read for its first ones, and its reads say so.
 */
export const CLOUD_MAX_ORGANIZATION_ACCOUNTS: number = 50;

/*
 * An organization's accounts in the order a read takes them: the one read
 * least recently first, and one never read before any other - so that a
 * read that stops at its limit reaches the rest the next time rather than
 * starting over at the first. Accounts read at the same time keep the
 * order they were listed in.
 */
export function orderLeastRecentlyRead<T>(data: {
  accounts: Array<T>;
  readAt: (account: T) => string | undefined;
}): Array<T> {
  const time: (account: T) => number = (account: T): number => {
    const parsed: number = Date.parse(data.readAt(account) || "");
    return Number.isFinite(parsed) ? parsed : Number.NEGATIVE_INFINITY;
  };

  return data.accounts
    .map(
      (
        account: T,
        index: number,
      ): { account: T; index: number; time: number } => {
        return { account, index, time: time(account) };
      },
    )
    .sort(
      (
        a: { account: T; index: number; time: number },
        b: { account: T; index: number; time: number },
      ): number => {
        if (a.time !== b.time) {
          return a.time < b.time ? -1 : 1;
        }

        return a.index - b.index;
      },
    )
    .map((entry: { account: T; index: number; time: number }): T => {
      return entry.account;
    });
}

/*
 * The warning an organization with more accounts than one connection
 * reads gets: how many it has, how many are read, and what to do.
 */
export function getOrganizationLimitWarning(data: {
  total: number;
  noun: string;
}): string | null {
  if (data.total <= CLOUD_MAX_ORGANIZATION_ACCOUNTS) {
    return null;
  }

  return `The organization has ${data.total} ${data.noun}: this connection reads the first ${CLOUD_MAX_ORGANIZATION_ACCOUNTS}. Connect the others with a connection of their own.`;
}

/*
 * A resource the connection already holds (a CloudResource row linked to
 * it): what a read between two listings reads the metrics of.
 */
export interface CloudKnownResource {
  providerResourceId: string;
  resourceType: string;
  name: string;
  region: string;
  accountId: string;
  resourceGroup: string;
}

export interface CloudReadOptions extends CloudConnectorCallOptions {
  state: CloudConnectionPullState;
  // The telemetry service the metrics are written under.
  serviceName: string;
  connectionId: string;
  // Bounds on one read; it stops (complete=false) when one is reached.
  maxRequests: number;
  maxDurationMs: number;
  // The resources the connection holds, for a read that lists none.
  knownResources?: Array<CloudKnownResource> | undefined;
  /*
   * AWS: what the connection's streams deliver lately, and what each
   * stack carries (CloudStreamStack). A key metric a stream writes is not
   * read from CloudWatch, but where a resource's health or headline is
   * judged from it and its account and Region's streamed readings are not
   * fresh (awsStreamedReadingSources). None for a connection that does not
   * stream.
   */
  awsStreamCoverage?: AwsStreamCoverage | undefined;
  /*
   * AWS: the accounts and Regions ("<account>|<region>", lower case) whose
   * streams noted their resources' readings lately (CloudStreamReadings):
   * a key metric their stack carries is left to the stream even where a
   * resource's health or headline is judged from it. None: every such
   * metric is read.
   */
  awsStreamedReadingSources?: ReadonlySet<string> | undefined;
  /*
   * The metrics people added to what the connection reads, beyond each
   * type's key metrics (CloudAddedMetrics): read with them, in the same
   * calls wherever a call can carry them. None when nobody added any.
   */
  addedMetrics?: Array<CloudAddedMetric> | undefined;
}

// One resource a read saw, with a friendlier name when the cloud has one.
export interface CloudDiscoveredResource {
  resource: CloudMonitoredResource;
  /*
   * What the cloud calls it when that is not its identity: an EC2
   * instance's Name tag, a VM's name in Cloud Monitoring's metadata.
   */
  displayName?: string | undefined;
}

export interface CloudReadResult {
  // What the read reached: an AWS account, subscriptions, projects.
  accounts: Array<string>;
  // Every resource the read saw, listed or reporting metrics.
  resources: Array<CloudDiscoveredResource>;
  /*
   * The accounts whose resources were listed in full by this read (an
   * Azure subscription read to its last page). A resource of one of these
   * accounts that the connection held and that is not in `resources` is
   * gone from the cloud. Empty for a cloud whose resources are found from
   * their metrics (AWS, Google Cloud).
   */
  completelyListedAccounts: Array<string>;
  /*
   * OTLP/JSON metrics exports, each one request's body
   * ({ resourceMetrics: [...] }) in the shape the cloud's OpenTelemetry
   * Collector receiver sends (CloudMetricPayload).
   */
  payloads: Array<JSONObject>;
  pointsWritten: number;
  requestCount: number;
  // Things the person should know that did not stop the read.
  warnings: Array<string>;
  // False when a bound stopped the read before it was done.
  complete: boolean;
  nextState: CloudConnectionPullState;
}

/*
 * One resource an inventory listed (CloudInventory): who it is - the same
 * identity its metrics give it, so both are one row - and what the cloud's
 * own index says of it.
 */
export interface CloudInventoryItem {
  resource: CloudMonitoredResource;
  // Its name in the cloud when that is not its identity: a Name tag.
  displayName?: string | undefined;
  tags: Record<string, string>;
  properties: JSONObject;
  relationships: Array<CloudResourceRelationship>;
  endpoints: Array<string>;
}

// An account an inventory reached, with the name its cloud gives it.
export interface CloudInventoryAccount {
  accountId: string;
  // An AWS account alias, an Azure subscription's or a project's name.
  name?: string | undefined;
}

// What one listing read to its last page (CloudInventoryResult.completelyListed).
export interface CloudCompleteListing {
  accountId: string;
  resourceTypes: Array<string>;
  // The Regions they were listed in; every Region when absent.
  regions?: Array<string> | undefined;
}

export interface CloudInventoryOptions extends CloudConnectorCallOptions {
  state: CloudConnectionPullState;
  connectionId: string;
  budget: CloudReadBudget;
}

export interface CloudInventoryResult {
  accounts: Array<CloudInventoryAccount>;
  items: Array<CloudInventoryItem>;
  /*
   * Per account, the types listed to their last page: in the Regions an
   * entry names, or - naming none - wherever the account has them (an
   * Azure subscription, a Google Cloud project, listed whole). A resource
   * of one of them the connection holds, in one of those Regions, that the
   * listing does not have is gone from the cloud. A Region the listing did
   * not read says nothing about what is missing from it.
   */
  completelyListed: Array<CloudCompleteListing>;
  warnings: Array<string>;
  // False when the budget stopped the listing part way.
  complete: boolean;
}

/*
 * WHO SIGNED AN AWS CALL, AS CLOUDTRAIL RECORDS IT: the fields of a
 * record's userIdentity that say which session made the call, and where
 * the session came from. Each is "" when the record leaves it out.
 */
export interface AwsCallerSession {
  // "AssumedRole" for a role's session, "IAMUser", "Root"...
  type: string;
  // A session's is arn:aws:sts::<account>:assumed-role/<role>/<session name>.
  arn: string;
  accountId: string;
  // A session's is <role id>:<session name>.
  principalId: string;
  // The key the call was signed with: AWS hands every sign-in a new one (ASIA...).
  accessKeyId: string;
  // The role the session was made from: arn:aws:iam::<account>:role/<path/><role>.
  issuerArn: string;
  // Set only when the sign-in that made the session set one.
  sourceIdentity: string;
  // An AWS service that made the call on the session's behalf.
  invokedBy: string;
  // A person of IAM Identity Center the call was made for.
  onBehalfOf: string;
  // The web identity provider a session made with AssumeRoleWithWebIdentity came from.
  webIdentityProvider: string;
}

/*
 * One change a cloud account's activity log recorded - AWS CloudTrail, the
 * Azure Activity Log, Google Cloud's Admin Activity audit log - or one
 * health event its provider published (CloudChangeRecorder).
 */
export interface CloudChange {
  kind: "change" | "health";
  provider: CloudProvider;
  accountId: string;
  // The Region it happened in; "" for a global service.
  region: string;
  time: Date;
  /*
   * The provider's id for the event: CloudTrail's EventId, Azure's
   * eventDataId, Google Cloud's insertId, a health event's id with its
   * status. A change event is written once per id.
   */
  eventId: string;
  /*
   * What was done, as the cloud names it: "ec2:AuthorizeSecurityGroupIngress",
   * "Microsoft.Network/networkSecurityGroups/write",
   * "v1.compute.instances.stop" - or a health event's type.
   */
  operation: string;
  // Who did it: an IAM user or role, an Azure caller, a Google principal.
  actor: string;
  /*
   * AWS only: who did it, exactly - the caller's ARN, which for an assumed
   * role's session is arn:aws:sts::<account>:assumed-role/<role>/<session>,
   * where the actor is only the session's name. (Azure's caller and Google
   * Cloud's principal already are exact.) Read to tell the changes the
   * account's Cloud AI agent made (CloudAiChangeAttribution); never shown,
   * never kept.
   */
  actorIdentity?: string | undefined;
  /*
   * AWS only: everything CloudTrail recorded of the session that made the
   * call - the key it signed with, its role and where it came from - read
   * to tell the changes OneUptime made in its own session
   * (OneUptimeAwsSessions, #10428); never shown, never kept.
   */
  actorSession?: AwsCallerSession | undefined;
  /*
   * AWS only, for a change of who may restore a snapshot
   * (ModifyDBSnapshotAttribute, ModifyDBClusterSnapshotAttribute): whether
   * it named accounts to add (requestParameters.valuesToAdd) - true - or
   * only accounts to remove - false. A yes or no, never which accounts;
   * undefined when the record does not say (#10428).
   */
  grantsAccess?: boolean | undefined;
  /*
   * AWS only, for a DynamoDB UpdateTable: whether it changed what Data
   * Security reads of the table - its key, deletion protection, replicas
   * or stream - (true), or only what auto scaling and pipelines change all
   * day, its throughput, billing mode or indexes (false). A yes or no,
   * never the settings; undefined when the record does not say (#12357).
   */
  changesPosture?: boolean | undefined;
  /*
   * What it changed, as the cloud names it: an ARN, an ARM id, a full
   * resource name, or a plain id with its type ("sg-0abc", AWS::EC2::SecurityGroup).
   */
  resources: Array<{ id: string; type?: string | undefined }>;
  failed: boolean;
  // A health event's own title and description, as the provider wrote them.
  title?: string | undefined;
  description?: string | undefined;
}

export interface CloudChangesOptions extends CloudConnectorCallOptions {
  /*
   * Moved on as the connector reads: changeCursors, recentChanges and
   * healthReadAt.
   */
  state: CloudConnectionPullState;
  connectionId: string;
  budget: CloudReadBudget;
  /*
   * Also hand back every audit record the read brought in, as the cloud
   * wrote it (CloudChangesResult.auditRecords): the project's Security
   * Events read them (Cloud audit logs). Never for a look back.
   */
  keepAuditRecords?: boolean | undefined;
  /*
   * Read from this time, not from the cursors, and move no cursor: an
   * investigation's look back over the accounts it names in `only`.
   */
  since?: Date | undefined;
  only?:
    | Array<{ accountId: string; regions?: Array<string> | undefined }>
    | undefined;
}

export interface CloudChangesResult {
  changes: Array<CloudChange>;
  warnings: Array<string>;
  complete: boolean;
  // Every audit record read, when keepAuditRecords asked for them.
  auditRecords?: Array<CloudAuditRecord> | undefined;
}

/*
 * One audit record as the cloud wrote it, beside the changes made of it: a
 * CloudTrail event (LookupEvents' CloudTrailEvent), a Google Cloud audit
 * log entry, an Azure Activity Log event. Security Events' Cloud audit logs
 * keep each as a security event, read by the same parsers as "Your logs"
 * (SecurityEvent/CloudAudit/CloudAuditSecurityEvents) - every record the
 * read brought in, the ones Cloud leaves out of its changes as machinery
 * (a sign-in, a read) too, for the parsers to judge.
 */
export interface CloudAuditRecord {
  // The AWS account, Google Cloud project or Azure subscription it is of.
  accountId: string;
  record: JSONObject;
}

// Whether a read hands back its audit records: asked to, and no look back.
export function keepsAuditRecords(options: CloudChangesOptions): boolean {
  return Boolean(options.keepAuditRecords) && !options.since;
}

/*
 * One day's cost of one series of a connection's account, as the cloud's
 * billing reports it, on each basis (CloudCostBasis).
 */
export interface CloudCostRecord {
  // The account billed for it: an AWS account, a subscription, a project.
  accountId: string;
  // The UTC day, "2026-11-02".
  day: string;
  // The service, as the cloud's billing names it.
  service: string;
  // The Region; "" for a cost with none.
  region: string;
  // The resource, as getCloudCostResourceKey keeps it; "" when not one resource.
  resourceId: string;
  currency: string;
  // Billed: before credits and refunds.
  amount: number;
  /*
   * Amortized - commitment fees spread over what they cover - and net -
   * amortized, less credits, refunds and discounts. Absent means the same
   * as billed: a cost a cloud draws no such line for.
   */
  amortizedAmount?: number | undefined;
  netAmount?: number | undefined;
  /*
   * The same figures in US dollars, as the cloud itself converted them
   * (#12585): Azure Cost Management's CostUSD, a Google Cloud billing
   * export's cost over its currency_conversion_rate. Absent when the cloud
   * gave none (Azure under an Enterprise Agreement or pay-as-you-go, AWS
   * in China) - OneUptime never converts a cost itself. A cost billed in
   * US dollars is its own figure in them, said here or not. A cost with
   * no amortized or net figure of its own (billed on every basis) is
   * billed on every basis in dollars too.
   */
  amountInUsd?: number | undefined;
  amortizedAmountInUsd?: number | undefined;
  netAmountInUsd?: number | undefined;
  /*
   * The cost's tags (labels, on Google Cloud): the ones its billing names
   * - a Google Cloud billing export's labels - else, for a cost billed to
   * a resource, the tags OneUptime holds for the resource. Kept with the
   * cost (CloudCost.tags), so Costs breaks the spend down by them.
   */
  tags?: Record<string, string> | undefined;
  /*
   * The whole of its account, day, service and Region, resources' costs
   * stored apart included: an AWS figure of a day Cost Explorer's
   * resource-level costs were not read for, while they are kept for others.
   * The writer keeps the resources' rows and brings the rest ("" resource)
   * in line with it (CloudCostWriter).
   */
  isServiceTotal?: boolean | undefined;
}

/*
 * What a read of costs or savings made of one account: read (and so in
 * full, for costs: what it did not bring is not there), or why it could
 * not be.
 */
export interface CloudCostAccountOutcome {
  accountId: string;
  state: CloudCostState;
  message?: string | undefined;
  /*
   * Queued: when it may be read, as an ISO time - its cloud's own word (a
   * rate limit's wait), or now when it was the read's own limit.
   */
  retryAt?: string | undefined;
  /*
   * Read over other days than the read was asked for: an account's first
   * read, which goes back as far as a connection's first read does. The
   * writer brings these days in line for it.
   */
  window?: { start: Date; end: Date } | undefined;
  /*
   * The bases this read brought for the account, when not all three: an
   * Azure subscription read between its daily reads of actual cost brings
   * amortized and net only. The writer keeps the others as they are.
   */
  bases?: Array<CloudCostBasis> | undefined;
  /*
   * What this read brought in full for the account when it was not one
   * window on one set of bases - an Azure subscription read a few days at
   * a time, over more than one read (#12584): each part's days and the
   * bases it brought, whatever the account's state. A queued or failed
   * account's parts are written too, each over its own days; the days and
   * bases outside them keep what is stored. Takes the place of window and
   * bases.
   */
  writes?: Array<CloudCostWrite> | undefined;
}

// Days a read brought in full on some bases (every basis when none are named).
export interface CloudCostWrite {
  window: { start: Date; end: Date };
  bases?: Array<CloudCostBasis> | undefined;
}

export interface CloudCostsOptions extends CloudConnectorCallOptions {
  state: CloudConnectionPullState;
  connectionId: string;
  budget: CloudReadBudget;
  // The first day read, and the day after the last, in UTC.
  start: Date;
  end: Date;
  /*
   * The days an account's first read covers (getCloudCostWindow's first
   * read), for a connector that reads accounts one by one: an account it
   * has never read in full (costAccountsReadAt) is read over these.
   */
  firstReadWindow?: { start: Date; end: Date } | undefined;
  /*
   * Only these accounts (lower case): a read that carries on with the
   * accounts the last one put off (costsPending). Every account when absent.
   */
  accounts?: Array<string> | undefined;
  /*
   * The resources the connection holds: the Region of a cost the cloud
   * gives by resource but not by Region (Azure Cost Management).
   */
  knownResources?: Array<CloudKnownResource> | undefined;
}

export interface CloudCostsResult {
  records: Array<CloudCostRecord>;
  accounts: Array<CloudCostAccountOutcome>;
  warnings: Array<string>;
  complete: boolean;
  /*
   * The days the records cover, when the connector read further back than
   * it was asked (AWS's first read of costs per resource takes the 14 days
   * Cost Explorer keeps): the writer brings these in line instead.
   */
  window?: { start: Date; end: Date } | undefined;
  /*
   * Per account, whether its costs per resource could be read - AWS, with
   * Costs per resource on - and why not. Kept on its summary.
   */
  resourceCosts?: Array<CloudCostAccountOutcome> | undefined;
  /*
   * When the costs per resource were read in full by this read: the lane
   * keeps it (CloudConnectionPullState.resourceCostsReadAt) once what was
   * read is written, so a read whose writing fails is read again.
   */
  resourceCostsReadAt?: string | undefined;
  /*
   * Where the read got to, kept on the connection by the lane once what it
   * read is written - so a read whose writing fails is read again from
   * where the last written one stopped, never skipped. Azure: each
   * subscription's read in progress, the days one of its queries asks for
   * and when its actual cost was read.
   */
  progress?:
    | Pick<
        CloudConnectionPullState,
        "azureCostReads" | "azureCostQueryDays" | "azureActualCostsReadAt"
      >
    | undefined;
}

// One way to spend less in a connection's account, as its cloud's recommender says it.
export interface CloudSavingRecord {
  // The recommender's own id: one row per recommendation, kept across reads.
  recommendationId: string;
  accountId: string;
  region: string;
  // The resource it is about, as its cloud names it; "" when none.
  resourceId: string;
  resourceType: string;
  resourceName: string;
  kind: CloudSavingKind;
  // What to do, in the recommender's words: "Rightsize", "Delete unattached disk".
  action: string;
  currentConfiguration: string;
  recommendedConfiguration: string;
  monthlySavings: number;
  // What the resource costs a month now, when the recommender says.
  monthlyCost: number | null;
  currency: string;
  // How much work it is, in the recommender's words ("Low"); "" when not said.
  effort: string;
  // Which recommender said it (CLOUD_SAVINGS_SOURCE_*).
  source: string;
  /*
   * For a "commit to use" recommendation, what it would buy - term,
   * payment option, amount and fees - where the recommender says
   * (CloudCostRecommendation.commitmentDetails).
   */
  commitmentDetails?: CloudCommitmentRecommendationDetails | undefined;
}

export interface CloudSavingsOptions extends CloudConnectorCallOptions {
  state: CloudConnectionPullState;
  connectionId: string;
  budget: CloudReadBudget;
  /*
   * The resources the connection holds: where a recommender that answers
   * per place (a Google Cloud zone) is asked.
   */
  knownResources?: Array<CloudKnownResource> | undefined;
}

export interface CloudSavingsResult {
  recommendations: Array<CloudSavingRecord>;
  // The accounts whose recommendations were read: theirs are kept in step.
  accounts: Array<CloudCostAccountOutcome>;
  warnings: Array<string>;
  complete: boolean;
  /*
   * How much of each account's spend its commitments cover, and how much
   * of them is used (CloudCommitments) - or why that could not be read. An
   * AWS organization's are one, on its management account. Kept on the
   * account's savings summary.
   */
  commitments?:
    | Array<{ accountId: string; summary: CloudCommitmentSummary }>
    | undefined;
  /*
   * Every commitment the connection could list (CloudCommitmentInventory),
   * kept as CloudCommitment rows by CloudCommitmentWriter - or why they
   * could not be listed. Absent from a connector that lists none.
   */
  commitmentInventory?: CloudCommitmentInventoryRead | undefined;
}

/*
 * One commitment of a connection's cloud, as its reader lists it: kept as
 * a CloudCommitment row.
 */
export interface CloudCommitmentRecord {
  // The account it is kept on: the one that bought it, else the one read.
  accountId: string;
  // The cloud's own id: kept from one read to the next.
  commitmentId: string;
  kind: CloudCommitmentKind;
  name: string;
  commitmentType: string;
  covers: string;
  region: string;
  scope: CloudCommitmentScope | null;
  appliesTo: string;
  termMonths: number | null;
  paymentOption: CloudCommitmentPaymentOption | null;
  startsAt: Date | null;
  endsAt: Date | null;
  state: CloudCommitmentState;
  isAutoRenew: boolean | null;
  hourlyCommitment: number | null;
  quantity: number | null;
  upfrontCost: number | null;
  recurringHourlyCost: number | null;
  currency: string;
  utilizationPercent: number | null;
  weekUtilizationPercent: number | null;
  figures: CloudCommitmentFigures | null;
  // The AWS service a reservation is for: where it is bought again.
  service?: string | undefined;
}

export interface CloudCommitmentInventoryRead {
  records: Array<CloudCommitmentRecord>;
  /*
   * Whether every commitment was listed: only then is one no longer listed
   * removed (a list cut short at its page limit keeps what it had).
   */
  complete: boolean;
  // Whether they could be listed, and why not - or what was left out.
  state: CloudCostState;
  message?: string | undefined;
}

export interface CloudConnector {
  provider: CloudProvider;
  /*
   * What the connection's accounts cost per day, service, Region and
   * resource from the cloud's own billing. Optional, like the inventory.
   */
  readCosts?(
    settings: CloudConnectionSettings,
    options: CloudCostsOptions,
  ): Promise<CloudCostsResult>;
  /*
   * The ways to spend less in the connection's accounts, from the cloud's
   * own recommender.
   */
  readSavings?(
    settings: CloudConnectionSettings,
    options: CloudSavingsOptions,
  ): Promise<CloudSavingsResult>;
  /*
   * What changed in the connection's accounts since the last read, and the
   * provider's health events about them. Optional, like the inventory.
   */
  readChanges?(
    settings: CloudConnectionSettings,
    options: CloudChangesOptions,
  ): Promise<CloudChangesResult>;
  /*
   * Lists every resource of the connection's accounts from the cloud's own
   * index, with tags, properties, relationships and endpoints. Optional: a
   * connector without it is read from its metrics alone.
   */
  readInventory?(
    settings: CloudConnectionSettings,
    options: CloudInventoryOptions,
  ): Promise<CloudInventoryResult>;
  /*
   * Shape checks the catalog's required flags cannot express (a GUID, a
   * Region, a role ARN, a service account key). Throws a
   * BadDataException the person filling the form can act on.
   */
  validateSettings(settings: CloudConnectionSettings): void;
  /*
   * A small real read: is the credential accepted, may it read what the
   * connection needs, and what would a read find. Never throws: failures
   * are a result with status "fail". connectionId is the saved connection
   * tested, when it is one (none for settings never saved): an AWS role's
   * check is then kept for its reads, on every server (#10424).
   */
  testConnection(
    settings: CloudConnectionSettings,
    options: CloudConnectorCallOptions & {
      connectionId?: string | undefined;
    },
  ): Promise<CloudConnectionTestResult>;
  // One read. Throws LlmProviderError when it cannot read at all.
  read(
    settings: CloudConnectionSettings,
    options: CloudReadOptions,
  ): Promise<CloudReadResult>;
}

// Every secret value of a connection, for redacting what a failure says.
export function getCloudSecretValues(
  settings: CloudConnectionSettings,
): Array<string> {
  const values: Array<string> = [];

  for (const key of Object.keys(settings.secrets || {})) {
    const value: unknown = settings.secrets[key];

    if (typeof value === "string" && value.length > 0) {
      values.push(value);
    }
  }

  return values;
}

// A trimmed string setting, "" when absent or not a string.
export function readCloudSetting(values: JSONObject, key: string): string {
  const value: unknown = values ? values[key] : undefined;

  if (typeof value === "string") {
    return value.trim();
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }

  return "";
}

/*
 * A read's budget: how many requests and how long it may still take. Each
 * client asks before a request; once spent, the read stops where it is and
 * says so (complete=false), and the next read carries on.
 */
export class CloudReadBudget {
  private requestsLeft: number;
  private deadlineMs: number;
  private spent: boolean = false;
  private used: number = 0;

  public constructor(data: { maxRequests: number; maxDurationMs: number }) {
    this.requestsLeft = Math.max(0, data.maxRequests);
    this.deadlineMs = Date.now() + Math.max(0, data.maxDurationMs);
  }

  // Takes one request from the budget; false when none is left.
  public take(): boolean {
    if (this.requestsLeft <= 0 || Date.now() >= this.deadlineMs) {
      this.spent = true;
      return false;
    }

    this.requestsLeft--;
    this.used++;
    return true;
  }

  public isSpent(): boolean {
    return this.spent;
  }

  /*
   * How long the read may still take, in milliseconds: 0 once its time is
   * up. A client that would wait (a rate limit's) waits no longer than this.
   */
  public getRemainingMs(): number {
    return Math.max(0, this.deadlineMs - Date.now());
  }

  // Requests made so far: the calls a read cost the customer's cloud.
  public getUsed(): number {
    return this.used;
  }
}

// A read's budget ran out: the read stops where it is.
export class CloudReadBudgetSpent extends Error {
  public constructor() {
    super("The read reached its limit for this run.");
    this.name = "CloudReadBudgetSpent";
  }
}

export const CLOUD_DEFAULT_SLEEP: (milliseconds: number) => Promise<void> = (
  milliseconds: number,
): Promise<void> => {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, milliseconds);
  });
};
