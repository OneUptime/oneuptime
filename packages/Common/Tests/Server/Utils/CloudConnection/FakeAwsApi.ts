import { createHash } from "crypto";
import {
  DataSourceHttpRequest,
  DataSourceHttpResponse,
} from "../../../../Server/Utils/DataSource/HttpFetch";
import { LlmConnectorTransport } from "../../../../Server/Utils/LlmObservability/LlmConnectorTypes";
import { getAwsExternalIdForProject } from "../../../../Types/CloudConnection/CloudConnectionSetupCommands";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import {
  FakeProviderApi,
  FakeResponse,
  FakeRoute,
  bodyOf,
  createFakeProviderApi,
  json,
} from "../LlmObservability/FakeProviderApi";

/*
 * AWS in a test: CloudWatch (per Region), STS, the Resource Groups
 * Tagging API, Cloud Control (per Region), Organizations, IAM's account
 * alias, CloudTrail (per Region) and AWS Health, answering the way they do - the JSON protocols with the action in
 * X-Amz-Target, STS and IAM in XML - and every error the way the
 * production transport throws it. Each Region's CloudWatch holds metrics
 * (what ListMetrics lists) and values (what GetMetricData returns for a
 * metric and its dimensions); each Region's Cloud Control holds resources
 * by type.
 *
 * A role assumed in another account signs its calls with a key that names
 * that account, and GetCallerIdentity answers with it: an organization's
 * accounts are told apart the way AWS tells them apart.
 *
 * Each role holds a sign-in to its trust policy, as AWS does: made by the
 * setup command, it requires the external id of the project it was made
 * for, and refuses any other with AccessDenied - OneUptime's check of a
 * role (AwsSts.probeRoleExternalId) among them. A role made without the
 * condition (rolesTakingAnyExternalId) lets any id in.
 *
 * For data security, the data stores' APIs too: S3 (GET, path style, each
 * bucket answering only at its own Region - anywhere else with a
 * PermanentRedirect - and its settings not set answered as S3 answers
 * them), S3 Control's public access block, RDS, Redshift and ElastiCache
 * (the Query protocol), DynamoDB and KMS's aliases (JSON), and OpenSearch
 * and EFS (REST-JSON).
 *
 * And IAM's identities, as GetAccountAuthorizationDetails lists them:
 * users, groups, roles and managed policies in pages of the MaxItems asked
 * for, every policy document URL-encoded as IAM writes it, each role with
 * an instance profile that repeats the role inside it (as IAM's answer
 * does), and the credential report, made after GenerateCredentialReport
 * answers COMPLETE. An account given no identities lists none.
 */

export const FAKE_ACCOUNT_ID: string = "123456789012";

// The project the fake's roles were made for, unless a test says otherwise (trustedProjectId).
export const FAKE_PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";

/*
 * OneUptime's own identity, as AWS names it in its answers to it: an
 * AccessDenied of sts:AssumeRole says "User: <this> is not authorized". A
 * project must never read it.
 */
export const FAKE_ONEUPTIME_IDENTITY_ARN: string =
  "arn:aws:iam::999988887777:user/oneuptime-cloud-connect";

export interface FakeMetric {
  namespace: string;
  metricName: string;
  dimensions: Array<[string, string]>;
  // [epoch seconds, value]
  values?: Array<[number, number]> | undefined;
  /*
   * No point in the last three hours (a certificate's days, published twice
   * a day): ListMetrics leaves it out when asked for RecentlyActive, as
   * CloudWatch does, and lists it when not.
   */
  quiet?: boolean | undefined;
  /*
   * The unit its datapoints are published with ("None" when not set): a
   * GetMetricData query that names another unit (MetricStat.Unit) is
   * answered with no data, as CloudWatch answers it (#10077).
   */
  unit?: string | undefined;
}

export interface FakeRegion {
  metrics: Array<FakeMetric>;
  // Answer every call with this error instead.
  error?: FakeResponse | undefined;
  // Answer GetMetricData with these in turn first (throttling, failure).
  getMetricDataAnswers?: Array<FakeResponse> | undefined;
  // ARN (any case) -> Name tag.
  names?: Record<string, string> | undefined;
  tagsError?: FakeResponse | undefined;
  // Cloud Control: type -> its resources, as ListResources describes them.
  resources?:
    | Record<string, Array<{ Identifier: string; Properties: JSONObject }>>
    | undefined;
  // Cloud Control: type -> the error ListResources answers with instead.
  resourceErrors?: Record<string, FakeResponse> | undefined;
  /*
   * Elastic Beanstalk: the environments DescribeEnvironments lists (as XML
   * fields), in pages of MaxRecords, or the error it answers with instead.
   */
  beanstalkEnvironments?: Array<JSONObject> | undefined;
  beanstalkError?: FakeResponse | undefined;
  /*
   * Classic load balancers: what Elastic Load Balancing's 2012-06-01
   * DescribeLoadBalancers lists (as XML fields), in pages of PageSize, or
   * the error it answers with instead. None when absent.
   */
  classicLoadBalancers?: Array<JSONObject> | undefined;
  classicLoadBalancerError?: FakeResponse | undefined;
  /*
   * Elastic Load Balancing's 2015-12-01 DescribeTargetGroupAttributes
   * (#11389): a target group's ARN (any case) -> its attributes, or the
   * error it is answered with. One not given is answered as AWS answers a
   * target group it does not have: TargetGroupNotFound.
   */
  targetGroupAttributes?:
    | Record<string, Array<{ Key: string; Value: string }> | FakeResponse>
    | undefined;
  /*
   * EC2's 2016-11-15 DescribeNetworkInterfaces (#11492, #11495): the
   * Region's network interfaces, filtered as EC2 filters them (a
   * description, where * stands for any run of characters, and
   * requester-managed) and answered in pages of MaxResults, or the error
   * it answers with instead. None when absent: a Region with no
   * interfaces answers an empty set.
   */
  networkInterfaces?: Array<FakeNetworkInterface> | undefined;
  networkInterfaceError?: FakeResponse | undefined;
  /*
   * EC2's 2016-11-15 DescribeNatGateways (#10627): the Region's NAT gateways
   * with their public addresses, answered in pages of MaxResults (or
   * natGatewayPageSize when given), or the error it answers with instead.
   */
  natGateways?: Array<FakeNatGateway> | undefined;
  natGatewayPageSize?: number | undefined;
  natGatewayError?: FakeResponse | undefined;
  /*
   * EKS: each cluster as DescribeCluster answers it (`cluster`), listed by
   * ListClusters in pages of maxResults, or the error both answer with
   * instead. None when absent.
   */
  eksClusters?: Array<JSONObject> | undefined;
  eksError?: FakeResponse | undefined;
  // CloudTrail: the Region's write events, as LookupEvents describes them.
  trailEvents?: Array<JSONObject> | undefined;
  // Events per LookupEvents page (50 when not set).
  trailPageSize?: number | undefined;
  trailError?: FakeResponse | undefined;
  /*
   * Data stores, for data security, as their APIs describe them: RDS's,
   * Redshift's and ElastiCache's as XML fields (xmlOf: an array is the
   * element repeated, { TagList: { Tag: [...] } }), the others as JSON.
   */
  dbInstances?: Array<JSONObject> | undefined;
  dbClusters?: Array<JSONObject> | undefined;
  dbSnapshots?: Array<FakeSnapshot> | undefined;
  dbClusterSnapshots?: Array<FakeSnapshot> | undefined;
  dynamoTables?: Array<FakeTable> | undefined;
  redshiftClusters?: Array<JSONObject> | undefined;
  // Cluster id -> whether its audit logging is on.
  redshiftLogging?: Record<string, boolean> | undefined;
  // DescribeDomains' DomainStatusList entries.
  openSearchDomains?: Array<JSONObject> | undefined;
  replicationGroups?: Array<JSONObject> | undefined;
  // DescribeFileSystems' FileSystems entries.
  fileSystems?: Array<JSONObject> | undefined;
  kmsAliases?: Array<{ AliasName: string; TargetKeyId: string }> | undefined;
  // "service:Action" (rds:DescribeDBSnapshots, es:ListDomainNames) -> the error it answers with instead.
  dataErrors?: Record<string, FakeResponse> | undefined;
  /*
   * The services' own lists the inventory reads (AwsServiceListings,
   * #9692), each item as its API answers it: WAF's web ACLs - with the
   * Scope they are listed under (REGIONAL when absent) and the MetricName
   * GetWebACL answers - Network Firewall's firewalls, Cognito's user
   * pools, AppSync's GraphQL APIs and SageMaker's endpoints. None when
   * absent. listingErrors: the error an action answers with instead, by
   * its IAM name ("wafv2:ListWebACLs").
   */
  wafWebAcls?:
    | Array<{
        Name: string;
        Id: string;
        ARN: string;
        Scope?: "REGIONAL" | "CLOUDFRONT" | undefined;
        MetricName?: string | undefined;
      }>
    | undefined;
  networkFirewalls?: Array<JSONObject> | undefined;
  userPools?: Array<JSONObject> | undefined;
  appSyncApis?: Array<JSONObject> | undefined;
  sageMakerEndpoints?: Array<JSONObject> | undefined;
  listingErrors?: Record<string, FakeResponse> | undefined;
}

/*
 * A network interface as DescribeNetworkInterfaces answers it (#11492):
 * one Elastic Load Balancing made is requester-managed, by amazon-elb, and
 * described "ELB app/<name>/<id>", "ELB net/<name>/<id>" or "ELB <name>".
 */
export interface FakeNetworkInterface {
  networkInterfaceId: string;
  subnetId: string;
  vpcId?: string | undefined;
  availabilityZone?: string | undefined;
  description: string;
  requesterId?: string | undefined;
  requesterManaged: boolean;
  // "interface", "load_balancer", "network_load_balancer", ...
  interfaceType?: string | undefined;
  privateIpAddress: string;
  // The primary one first, as the answer lists them.
  privateIpAddresses?: Array<string> | undefined;
  ipv6Addresses?: Array<string> | undefined;
}

export interface FakeNatGateway {
  natGatewayId: string;
  connectivityType?: string | undefined;
  addresses?:
    | Array<{
        publicIp?: string | undefined;
        privateIp?: string | undefined;
        allocationId?: string | undefined;
        status?: string | undefined;
      }>
    | undefined;
}

// A manual RDS snapshot, and the accounts its "restore" attribute names ("all": everyone).
export interface FakeSnapshot {
  id: string;
  // The instance or cluster it is a snapshot of.
  source: string;
  restore?: Array<string> | undefined;
  encrypted?: boolean | undefined;
}

export interface FakeTable {
  // DescribeTable's Table.
  table: JSONObject;
  pointInTimeRecovery?: boolean | undefined;
}

export interface FakePublicAccessBlock {
  BlockPublicAcls: boolean;
  IgnorePublicAcls: boolean;
  BlockPublicPolicy: boolean;
  RestrictPublicBuckets: boolean;
}

export interface FakeObject {
  key: string;
  // Text content, stored as its UTF-8.
  body?: string | undefined;
  // Content that is not text (a gzip, a zip): stored as these bytes, body unread.
  bytes?: Uint8Array | undefined;
  storageClass?: string | undefined;
  lastModified?: string | undefined;
}

// An object's content as S3 stores it.
function contentOf(object: FakeObject): Buffer {
  return object.bytes
    ? Buffer.from(object.bytes)
    : Buffer.from(object.body || "", "utf8");
}

/*
 * An answer with the body's own bytes - an object's content - which the
 * transport hands over as bodyBytes to a request that keeps them
 * (keepBodyBytes), as the production transport does; its text is their
 * UTF-8 decoding, as the production transport's is.
 */
interface FakeBytesResponse extends FakeResponse {
  bytes?: Buffer | undefined;
}

/*
 * An S3 bucket, answering at its own Region only (any other answers with
 * PermanentRedirect, as S3 does). A setting left out answers as not set:
 * NoSuchBucketPolicy, NoSuchPublicAccessBlockConfiguration, and so on.
 */
export interface FakeBucket {
  name: string;
  region: string;
  // ListBuckets leaves its BucketRegion out: GetBucketLocation says it.
  hideRegion?: boolean | undefined;
  policy?: JSONObject | undefined;
  // GetBucketPolicyStatus: AWS's verdict on the policy; FALSE when left out.
  isPublic?: boolean | undefined;
  publicAccessBlock?: FakePublicAccessBlock | undefined;
  // Grants besides the owner's FULL_CONTROL: a group's URI or a canonical user's id.
  grants?:
    | Array<{
        uri?: string | undefined;
        id?: string | undefined;
        permission: string;
      }>
    | undefined;
  encryption?: { algorithm: string; kmsKeyId?: string | undefined } | undefined;
  versioning?: "Enabled" | "Suspended" | undefined;
  loggingTarget?: string | undefined;
  // Where its server access logs go under the target, and how they are keyed (#10951).
  loggingPrefix?: string | undefined;
  loggingPartitioned?: boolean | undefined;
  ownership?: string | undefined;
  // The names of the buckets its replication rules copy to.
  replicateTo?: Array<string> | undefined;
  tags?: Record<string, string> | undefined;
  objects?: Array<FakeObject> | undefined;
  // Subresource ("policy", "acl", "location", "list", "object") -> the error it answers with instead.
  errors?: Record<string, FakeResponse> | undefined;
}

// An IAM user, role or group's policies: inline by name, managed by ARN.
export interface FakeIamPolicies {
  inline?: Record<string, JSONObject> | undefined;
  attached?: Array<string> | undefined;
  boundary?: string | undefined;
}

export interface FakeIamUser extends FakeIamPolicies {
  name: string;
  path?: string | undefined;
  groups?: Array<string> | undefined;
  createDate?: string | undefined;
}

export interface FakeIamGroup extends FakeIamPolicies {
  name: string;
}

export interface FakeIamRole extends FakeIamPolicies {
  name: string;
  path?: string | undefined;
  trust: JSONObject;
  createDate?: string | undefined;
  lastUsed?: string | undefined;
}

export interface FakeIamPolicy {
  arn: string;
  document: JSONObject;
  // An older version that is not the default: never the one read.
  olderDocument?: JSONObject | undefined;
}

export interface FakeIam {
  users?: Array<FakeIamUser> | undefined;
  groups?: Array<FakeIamGroup> | undefined;
  roles?: Array<FakeIamRole> | undefined;
  policies?: Array<FakeIamPolicy> | undefined;
  // Answer GetAccountAuthorizationDetails with this instead.
  error?: FakeResponse | undefined;
  // The credential report's CSV; GenerateCredentialReport's states in turn (COMPLETE when none left).
  credentialReport?: string | undefined;
  credentialReportStates?: Array<string> | undefined;
  credentialReportError?: FakeResponse | undefined;
}

export interface FakeOrganizationAccount {
  Id: string;
  Name: string;
  // Retired by AWS on 9 September 2026: State is what answers carry now.
  Status?: string | undefined;
  State?: string | undefined;
}

export interface FakeAwsOptions {
  regions: Record<string, FakeRegion>;
  // Regions not listed answer as a Region the account has not opted in to.
  account?: string | undefined;
  callerIdentityError?: FakeResponse | undefined;
  assumeRoleError?: FakeResponse | undefined;
  // AssumeRole answered with these in turn first (a check throttled, then answered).
  assumeRoleAnswers?: Array<FakeResponse> | undefined;
  // Role ARNs (any case) whose AssumeRole is refused: a member without the role.
  refusedRoles?: Array<string> | undefined;
  /*
   * The project whose external id every role requires
   * (getAwsExternalIdForProject): FAKE_PROJECT_ID unless said.
   */
  trustedProjectId?: string | undefined;
  /*
   * Role ARNs (any case) made without the sts:ExternalId condition, whose
   * trust policy lets OneUptime in with any external id; true for every
   * role.
   */
  rolesTakingAnyExternalId?: Array<string> | true | undefined;
  // How long a session AWS hands out lasts, from the clock's now (Date.now); 2099 when not said.
  sessionSeconds?: number | undefined;
  organizationAccounts?: Array<FakeOrganizationAccount> | undefined;
  organizationsError?: FakeResponse | undefined;
  accountAlias?: string | undefined;
  // AWS Health: events as DescribeEvents lists them, and each one's words.
  healthEvents?: Array<JSONObject> | undefined;
  healthDescriptions?: Record<string, string> | undefined;
  healthError?: FakeResponse | undefined;
  // Per account (as a role's key names it): the error AWS Health answers it with.
  healthErrorsByAccount?: Record<string, FakeResponse> | undefined;
  /*
   * AWS's own clock: a request signed (X-Amz-Date) more than five minutes
   * before it is refused as AWS refuses it - "Signature expired", as an
   * unknown signature. Off when not given.
   */
  awsClock?: (() => Date) | undefined;
  // S3: the account's buckets, listed by ListBuckets in pages of bucketPageSize (1000).
  buckets?: Array<FakeBucket> | undefined;
  bucketPageSize?: number | undefined;
  bucketListError?: FakeResponse | undefined;
  // S3 Control: the account's public access block; not set when left out.
  accountPublicAccessBlock?: FakePublicAccessBlock | undefined;
  accountPublicAccessBlockError?: FakeResponse | undefined;
  // IAM: every account's identities, or each account's own (by its id).
  iam?: FakeIam | undefined;
  iamByAccount?: Record<string, FakeIam> | undefined;
  /*
   * Cost Explorer (GetCostAndUsage, in us-east-1): each request of the
   * billed and amortized read - the one that leaves credits and refunds
   * out - answered by the next of these pages, the last repeating - or by
   * the error.
   */
  costPages?: Array<JSONObject> | undefined;
  costError?: FakeResponse | undefined;
  /*
   * The net read's pages (GetCostAndUsage of NetAmortizedCost, with no
   * filter), the same way. None: nothing, as an account that has had no
   * credit or discount.
   */
  netCostPages?: Array<JSONObject> | undefined;
  /*
   * The Savings Plans API (DescribeSavingsPlans): the plans as bought, or
   * the error. None: no plan.
   */
  savingsPlansDescribed?: Array<JSONObject> | undefined;
  savingsPlansDescribeError?: FakeResponse | undefined;
  /*
   * Cost Explorer's resource-level costs (GetCostAndUsageWithResources):
   * each request answered by the next of these pages, the last repeating -
   * or by the error. No pages: nothing for any resource.
   */
  resourceCostPages?: Array<JSONObject> | undefined;
  resourceCostError?: FakeResponse | undefined;
  /*
   * Cost Explorer's Savings Plans and reservations reads, by action
   * (GetSavingsPlansCoverage, GetSavingsPlansUtilization,
   * GetReservationCoverage, GetReservationUtilization): the answer each
   * gives. One not given answers DataUnavailableException, as an account
   * with none of the kind does.
   */
  commitmentAnswers?: Record<string, JSONObject | FakeResponse> | undefined;
  // Cost Optimization Hub (ListRecommendations): its items, or the error.
  savingsItems?: Array<JSONObject> | undefined;
  savingsError?: FakeResponse | undefined;
  /*
   * Global Accelerator's accelerators, as ListAccelerators lists them - in
   * US West (Oregon) alone, whatever Regions the account uses - or the
   * error it answers with instead.
   */
  accelerators?: Array<JSONObject> | undefined;
  acceleratorsError?: FakeResponse | undefined;
}

export interface FakeAws extends FakeProviderApi {
  // CloudWatch calls by action and Region, in order.
  cloudWatchCalls: Array<{ action: string; region: string; body: JSONObject }>;
  /*
   * The services' own list calls (AwsServiceListings), by IAM action
   * ("cognito-idp:ListUserPools"), Region and body (a REST call's query).
   */
  listingCalls: Array<{ action: string; region: string; body: JSONObject }>;
  stsCalls: Array<{
    action: string;
    body: URLSearchParams;
    request: DataSourceHttpRequest;
  }>;
  taggingCalls: Array<{ region: string; body: JSONObject }>;
  cloudControlCalls: Array<{
    region: string;
    typeName: string;
    resourceModel: string;
    account: string;
  }>;
  /*
   * Elastic Beanstalk calls (the Query protocol): the Region, the account, the form.
   * Classic load balancer and EKS calls, by Region: their form fields or path.
   */
  classicLoadBalancerCalls: Array<{
    region: string;
    params: Record<string, string>;
  }>;
  // DescribeTargetGroupAttributes calls (#11389), by Region and target group ARN.
  targetGroupAttributeCalls: Array<{ region: string; targetGroupArn: string }>;
  // DescribeNetworkInterfaces calls (#11492), by Region and form fields.
  networkInterfaceCalls: Array<{
    region: string;
    params: Record<string, string>;
  }>;
  // DescribeNatGateways calls (#10627), by Region and form fields.
  natGatewayCalls: Array<{
    region: string;
    params: Record<string, string>;
  }>;
  eksCalls: Array<{ region: string; path: string }>;
  beanstalkCalls: Array<{
    region: string;
    account: string;
    params: Record<string, string>;
  }>;
  // The Regions Organizations was asked in, one entry a call.
  organizationsCalls: Array<string>;
  assumedRoles: Array<string>;
  // LookupEvents calls by Region and the account they were signed for.
  cloudTrailCalls: Array<{ region: string; body: JSONObject; account: string }>;
  // Cost Explorer and Cost Optimization Hub calls, with the Region and body.
  costCalls: Array<{
    service: string;
    action: string;
    region: string;
    body: JSONObject;
  }>;
  // AWS Health calls by action, with the Region and the account they were signed for.
  healthCalls: Array<{
    action: string;
    body: JSONObject;
    region: string;
    account: string;
  }>;
  /*
   * Requests refused because their signature was too old - a counter
   * object: a getter would be read once, when the fake is spread.
   */
  expiredSignatures: { count: number };
  /*
   * S3 and S3 Control calls: the bucket ("" for ListBuckets and the
   * account's block), the subresource ("buckets", "policy", "list",
   * "object", "accountPublicAccessBlock", "putPublicAccessBlock"...), the
   * Region of the host and the one the request was signed for, a
   * GetObject's key and Range, and the method, body and headers
   * (lowercased names) a write was sent with.
   */
  s3Calls: Array<{
    bucket: string;
    subresource: string;
    hostRegion: string;
    signedRegion: string;
    account: string;
    key: string;
    range: string;
    query: Record<string, string>;
    method: string;
    body: string;
    headers: Record<string, string>;
  }>;
  /*
   * The data stores' APIs' calls (rds, dynamodb, redshift, es, elasticache,
   * elasticfilesystem, kms), with a Query call's form fields.
   */
  dataCalls: Array<{
    service: string;
    action: string;
    region: string;
    account: string;
    params?: Record<string, string> | undefined;
  }>;
  // IAM calls by action, with the account they were signed for and their form fields.
  iamCalls: Array<{
    action: string;
    account: string;
    params: Record<string, string>;
  }>;
}

// A request's headers by lowercased name.
function headersOf(request: DataSourceHttpRequest): Record<string, string> {
  const headers: Record<string, string> = {};

  for (const [name, value] of Object.entries(request.headers || {})) {
    headers[name.toLowerCase()] = String(value);
  }

  return headers;
}

// A form body's fields.
function formFieldsOf(form: URLSearchParams): Record<string, string> {
  const fields: Record<string, string> = {};

  form.forEach((value: string, name: string) => {
    fields[name] = value;
  });

  return fields;
}

// Twelve digits: an AWS account id.
function isAccountId(text: string): boolean {
  return (
    text.length === 12 &&
    Array.from(text).every((char: string): boolean => {
      return char >= "0" && char <= "9";
    })
  );
}

// The account a role session's key names: ASIA + the 12-digit account + ROLE.
function accountOfKey(request: DataSourceHttpRequest): string {
  const authorization: string = headerOf(request, "Authorization");
  const marker: string = "Credential=ASIA";
  const index: number = authorization.indexOf(marker);

  if (index < 0) {
    return "";
  }

  const digits: string = authorization.slice(
    index + marker.length,
    index + marker.length + 12,
  );

  return isAccountId(digits) ? digits : "";
}

// The 12-digit account of a role ARN, or "".
function accountOfRoleArn(roleArn: string): string {
  const parts: Array<string> = roleArn.split(":");
  return parts.length >= 5 && isAccountId(parts[4] || "") ? parts[4]! : "";
}

export function awsError(
  status: number,
  code: string,
  message: string = "denied",
): FakeResponse {
  return {
    status,
    body: JSON.stringify({ __type: `com.amazonaws.coral#${code}`, message }),
  };
}

// An error as EC2's Query protocol answers it: UnauthorizedOperation, AuthFailure.
export function ec2Error(
  status: number,
  code: string,
  message: string = "You are not authorized to perform this operation.",
): FakeResponse {
  return {
    status,
    body: `<?xml version="1.0" encoding="UTF-8"?>\n<Response><Errors><Error><Code>${code}</Code><Message>${message}</Message></Error></Errors><RequestID>7a62c49f-347e-4fc4-9331-6e8eEXAMPLE</RequestID></Response>`,
  };
}

// EC2's filters, from Filter.N.Name and Filter.N.Value.M.
function ec2FiltersOf(
  params: Record<string, string>,
): Array<{ name: string; values: Array<string> }> {
  const filters: Array<{ name: string; values: Array<string> }> = [];

  for (let index: number = 1; params[`Filter.${index}.Name`]; index++) {
    const values: Array<string> = [];

    for (
      let value: number = 1;
      params[`Filter.${index}.Value.${value}`] !== undefined;
      value++
    ) {
      values.push(params[`Filter.${index}.Value.${value}`]!);
    }

    filters.push({ name: params[`Filter.${index}.Name`]!, values });
  }

  return filters;
}

/*
 * Whether a value meets a filter's value as EC2 reads it: case kept, "*"
 * any run of characters, "?" one character or none.
 */
function matchesEc2FilterValue(value: string, wanted: string): boolean {
  const pattern: string = Array.from(wanted)
    .map((char: string): string => {
      if (char === "*") {
        return ".*";
      }

      if (char === "?") {
        return ".?";
      }

      return char.replace(/[.+^${}()|[\]\\]/g, "\\$&");
    })
    .join("");

  return new RegExp(`^${pattern}$`).test(value);
}

// One <item> of DescribeNetworkInterfaces' answer, with what EC2 writes beside the asked.
function networkInterfaceXml(
  networkInterface: FakeNetworkInterface,
  ownerId: string,
): string {
  const privateIps: Array<string> = networkInterface.privateIpAddresses || [
    networkInterface.privateIpAddress,
  ];

  return `<item><networkInterfaceId>${networkInterface.networkInterfaceId}</networkInterfaceId><subnetId>${networkInterface.subnetId}</subnetId><vpcId>${networkInterface.vpcId || "vpc-0abc"}</vpcId><availabilityZone>${networkInterface.availabilityZone || "eu-west-1a"}</availabilityZone><description>${networkInterface.description}</description><ownerId>${ownerId}</ownerId><requesterId>${networkInterface.requesterId || "amazon-elb"}</requesterId><requesterManaged>${networkInterface.requesterManaged}</requesterManaged><status>in-use</status><macAddress>06:a1:b2:c3:d4:e5</macAddress><privateIpAddress>${networkInterface.privateIpAddress}</privateIpAddress><privateDnsName>ip-${networkInterface.privateIpAddress.split(".").join("-")}.eu-west-1.compute.internal</privateDnsName><sourceDestCheck>true</sourceDestCheck><groupSet><item><groupId>sg-0elb</groupId><groupName>elb</groupName></item></groupSet><attachment><attachmentId>ela-attach-0f1e2d3c</attachmentId><instanceOwnerId>amazon-elb</instanceOwnerId><deviceIndex>1</deviceIndex><status>attached</status><attachTime>2026-10-02T09:14:07.000Z</attachTime><deleteOnTermination>false</deleteOnTermination></attachment><tagSet/><privateIpAddressesSet>${privateIps
    .map((address: string, index: number): string => {
      return `<item><privateIpAddress>${address}</privateIpAddress><privateDnsName>ip-${address.split(".").join("-")}.eu-west-1.compute.internal</privateDnsName><primary>${index === 0}</primary></item>`;
    })
    .join("")}</privateIpAddressesSet><ipv6AddressesSet>${(
    networkInterface.ipv6Addresses || []
  )
    .map((address: string): string => {
      return `<item><ipv6Address>${address}</ipv6Address><isPrimaryIpv6>false</isPrimaryIpv6></item>`;
    })
    .join(
      "",
    )}</ipv6AddressesSet><interfaceType>${networkInterface.interfaceType || "interface"}</interfaceType><denyAllIgwTraffic>false</denyAllIgwTraffic></item>`;
}

export function stsError(
  status: number,
  code: string,
  message: string = "denied",
): FakeResponse {
  return {
    status,
    body: `<ErrorResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/"><Error><Type>Sender</Type><Code>${code}</Code><Message>${message}</Message></Error><RequestId>1</RequestId></ErrorResponse>`,
  };
}

// An S3 (and S3 Control) error, as S3 writes it: XML with its <Code>.
export function s3Error(
  status: number,
  code: string,
  message: string = "denied",
  extra: string = "",
): FakeResponse {
  return {
    status,
    body: `<?xml version="1.0" encoding="UTF-8"?>\n<Error><Code>${code}</Code><Message>${message}</Message>${extra}<RequestId>1</RequestId><HostId>x</HostId></Error>`,
  };
}

// A Query-protocol error (RDS, Redshift, ElastiCache), as they write it.
export function queryError(
  status: number,
  code: string,
  message: string = "denied",
): FakeResponse {
  return {
    status,
    body: `<ErrorResponse><Error><Type>Sender</Type><Code>${code}</Code><Message>${message}</Message></Error><RequestId>1</RequestId></ErrorResponse>`,
  };
}

// A policy document as IAM writes it in an XML answer: URL-encoded JSON.
function encodedDocument(document: JSONObject): string {
  return encodeURIComponent(JSON.stringify(document));
}

function iamPoliciesXml(policies: FakeIamPolicies, inlineList: string): string {
  const inline: string = Object.entries(policies.inline || {})
    .map(([name, document]: [string, JSONObject]): string => {
      return `<member><PolicyName>${name}</PolicyName><PolicyDocument>${encodedDocument(document)}</PolicyDocument></member>`;
    })
    .join("");
  const attached: string = (policies.attached || [])
    .map((arn: string): string => {
      return `<member><PolicyName>${arn.split("/").pop()}</PolicyName><PolicyArn>${arn}</PolicyArn></member>`;
    })
    .join("");
  const boundary: string = policies.boundary
    ? `<PermissionsBoundary><PermissionsBoundaryType>Policy</PermissionsBoundaryType><PermissionsBoundaryArn>${policies.boundary}</PermissionsBoundaryArn></PermissionsBoundary>`
    : "";

  return `<${inlineList}>${inline}</${inlineList}><AttachedManagedPolicies>${attached}</AttachedManagedPolicies>${boundary}`;
}

// One page of an account's identities, as GetAccountAuthorizationDetails answers it.
export function iamAuthorizationDetailsXml(data: {
  iam: FakeIam;
  account: string;
  marker: number;
  maxItems: number;
}): string {
  const entities: Array<{ list: string; xml: string }> = [];

  for (const user of data.iam.users || []) {
    const path: string = user.path || "/";

    entities.push({
      list: "UserDetailList",
      xml: `<member><Path>${path}</Path><UserName>${user.name}</UserName><UserId>AIDA${user.name.toUpperCase()}</UserId><Arn>arn:aws:iam::${data.account}:user${path}${user.name}</Arn><CreateDate>${user.createDate || "2024-01-01T00:00:00Z"}</CreateDate>${iamPoliciesXml(user, "UserPolicyList")}<GroupList>${(
        user.groups || []
      )
        .map((group: string): string => {
          return `<member>${group}</member>`;
        })
        .join("")}</GroupList><Tags/></member>`,
    });
  }

  for (const group of data.iam.groups || []) {
    entities.push({
      list: "GroupDetailList",
      xml: `<member><Path>/</Path><GroupName>${group.name}</GroupName><GroupId>AGPA${group.name.toUpperCase()}</GroupId><Arn>arn:aws:iam::${data.account}:group/${group.name}</Arn><CreateDate>2024-01-01T00:00:00Z</CreateDate>${iamPoliciesXml(group, "GroupPolicyList")}</member>`,
    });
  }

  for (const role of data.iam.roles || []) {
    const path: string = role.path || "/";
    const arn: string = `arn:aws:iam::${data.account}:role${path}${role.name}`;
    const trust: string = encodedDocument(role.trust);
    // IAM repeats the role inside its instance profile, with fields of the same names.
    const profile: string = `<InstanceProfileList><member><Path>/</Path><InstanceProfileName>${role.name}-profile</InstanceProfileName><Arn>arn:aws:iam::${data.account}:instance-profile/${role.name}-profile</Arn><Roles><member><Path>/nested/</Path><RoleName>nested-${role.name}</RoleName><Arn>arn:aws:iam::${data.account}:role/nested/nested-${role.name}</Arn><AssumeRolePolicyDocument>${trust}</AssumeRolePolicyDocument><CreateDate>2020-01-01T00:00:00Z</CreateDate></member></Roles></member></InstanceProfileList>`;

    entities.push({
      list: "RoleDetailList",
      xml: `<member><Path>${path}</Path><RoleName>${role.name}</RoleName><RoleId>AROA${role.name.toUpperCase()}</RoleId><Arn>${arn}</Arn><CreateDate>${role.createDate || "2024-01-01T00:00:00Z"}</CreateDate><AssumeRolePolicyDocument>${trust}</AssumeRolePolicyDocument>${profile}${iamPoliciesXml(role, "RolePolicyList")}<RoleLastUsed>${
        role.lastUsed
          ? `<LastUsedDate>${role.lastUsed}</LastUsedDate><Region>us-east-1</Region>`
          : ""
      }</RoleLastUsed><Tags/></member>`,
    });
  }

  for (const policy of data.iam.policies || []) {
    const older: string = policy.olderDocument
      ? `<member><Document>${encodedDocument(policy.olderDocument)}</Document><VersionId>v1</VersionId><IsDefaultVersion>false</IsDefaultVersion><CreateDate>2023-01-01T00:00:00Z</CreateDate></member>`
      : "";
    const version: string = policy.olderDocument ? "v2" : "v1";

    entities.push({
      list: "Policies",
      xml: `<member><PolicyName>${policy.arn.split("/").pop()}</PolicyName><PolicyId>ANPA1</PolicyId><Arn>${policy.arn}</Arn><Path>/</Path><DefaultVersionId>${version}</DefaultVersionId><AttachmentCount>1</AttachmentCount><IsAttachable>true</IsAttachable><PolicyVersionList>${older}<member><Document>${encodedDocument(policy.document)}</Document><VersionId>${version}</VersionId><IsDefaultVersion>true</IsDefaultVersion><CreateDate>2024-01-01T00:00:00Z</CreateDate></member></PolicyVersionList></member>`,
    });
  }

  const page: Array<{ list: string; xml: string }> = entities.slice(
    data.marker,
    data.marker + data.maxItems,
  );
  const next: number = data.marker + data.maxItems;
  const lists: Array<string> = [
    "UserDetailList",
    "GroupDetailList",
    "RoleDetailList",
    "Policies",
  ];
  const body: string = lists
    .map((list: string): string => {
      return `<${list}>${page
        .filter((entity: { list: string }): boolean => {
          return entity.list === list;
        })
        .map((entity: { xml: string }): string => {
          return entity.xml;
        })
        .join("")}</${list}>`;
    })
    .join("");
  const truncated: boolean = next < entities.length;

  return `<GetAccountAuthorizationDetailsResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/"><GetAccountAuthorizationDetailsResult><IsTruncated>${truncated}</IsTruncated>${
    truncated ? `<Marker>${next}</Marker>` : ""
  }${body}</GetAccountAuthorizationDetailsResult><ResponseMetadata><RequestId>1</RequestId></ResponseMetadata></GetAccountAuthorizationDetailsResponse>`;
}

function escapeXml(text: string): string {
  return text
    .split("&")
    .join("&amp;")
    .split("<")
    .join("&lt;")
    .split(">")
    .join("&gt;")
    .split('"')
    .join("&quot;");
}

/*
 * A JSON value as XML fields: { A: "x", B: { C: 1 } } is
 * <A>x</A><B><C>1</C></B>, and an array is its element repeated -
 * { TagList: { Tag: [{ Key: "k" }] } } is <TagList><Tag><Key>k</Key></Tag></TagList>.
 */
export function xmlOf(value: JSONValue | undefined): string {
  if (value === null || value === undefined) {
    return "";
  }

  if (typeof value !== "object") {
    return escapeXml(String(value));
  }

  if (Array.isArray(value)) {
    return value
      .map((item: JSONValue): string => {
        return xmlOf(item);
      })
      .join("");
  }

  return Object.keys(value)
    .map((key: string): string => {
      const child: JSONValue | undefined = (value as JSONObject)[key];

      if (Array.isArray(child)) {
        return child
          .map((item: JSONValue): string => {
            return `<${key}>${xmlOf(item)}</${key}>`;
          })
          .join("");
      }

      return `<${key}>${xmlOf(child)}</${key}>`;
    })
    .join("");
}

// The Region and service of a request's signature: Credential=KEY/DATE/REGION/SERVICE/aws4_request.
function signedScopeOf(request: DataSourceHttpRequest): {
  region: string;
  service: string;
} {
  const authorization: string = headerOf(request, "Authorization");
  const marker: string = "Credential=";
  const index: number = authorization.indexOf(marker);
  const credential: string =
    index >= 0
      ? authorization.slice(index + marker.length).split(",")[0] || ""
      : "";
  const parts: Array<string> = credential.split("/");

  return { region: parts[2] || "", service: parts[3] || "" };
}

// A Query listing's page: the items after the Marker (an offset), MaxRecords of them.
function queryPage(data: {
  action: string;
  container: string;
  itemTag: string;
  items: Array<JSONObject>;
  form: URLSearchParams;
}): FakeResponse {
  const offset: number = Number(data.form.get("Marker") || "0") || 0;
  const size: number = Number(data.form.get("MaxRecords") || "100") || 100;
  const page: Array<JSONObject> = data.items.slice(offset, offset + size);
  const next: string =
    offset + size < data.items.length ? String(offset + size) : "";

  return {
    status: 200,
    body: `<${data.action}Response xmlns="http://example.com/doc/"><${data.action}Result><${data.container}>${page
      .map((item: JSONObject): string => {
        return `<${data.itemTag}>${xmlOf(item)}</${data.itemTag}>`;
      })
      .join(
        "",
      )}</${data.container}>${next ? `<Marker>${next}</Marker>` : ""}</${data.action}Result></${data.action}Response>`,
  };
}

function snapshotItems(
  snapshots: Array<FakeSnapshot>,
  cluster: boolean,
  region: string,
  account: string,
): Array<JSONObject> {
  return snapshots.map((snapshot: FakeSnapshot): JSONObject => {
    return cluster
      ? {
          DBClusterSnapshotIdentifier: snapshot.id,
          DBClusterIdentifier: snapshot.source,
          DBClusterSnapshotArn: `arn:aws:rds:${region}:${account}:cluster-snapshot:${snapshot.id}`,
          SnapshotType: "manual",
          StorageEncrypted: snapshot.encrypted !== false,
        }
      : {
          DBSnapshotIdentifier: snapshot.id,
          DBInstanceIdentifier: snapshot.source,
          DBSnapshotArn: `arn:aws:rds:${region}:${account}:snapshot:${snapshot.id}`,
          SnapshotType: "manual",
          Encrypted: snapshot.encrypted !== false,
        };
  });
}

function snapshotAttributes(
  snapshots: Array<FakeSnapshot>,
  cluster: boolean,
  form: URLSearchParams,
): FakeResponse {
  const prefix: string = cluster ? "DBClusterSnapshot" : "DBSnapshot";
  const id: string = form.get(`${prefix}Identifier`) || "";
  const snapshot: FakeSnapshot | undefined = snapshots.find(
    (candidate: FakeSnapshot): boolean => {
      return candidate.id === id;
    },
  );

  if (!snapshot) {
    return queryError(404, `${prefix}NotFoundFault`, "not found");
  }

  const action: string = `Describe${prefix}Attributes`;

  return {
    status: 200,
    body: `<${action}Response><${action}Result><${prefix}AttributesResult><${prefix}Identifier>${id}</${prefix}Identifier><${prefix}Attributes><${prefix}Attribute><AttributeName>restore</AttributeName><AttributeValues>${(
      snapshot.restore || []
    )
      .map((value: string): string => {
        return `<AttributeValue>${value}</AttributeValue>`;
      })
      .join(
        "",
      )}</AttributeValues></${prefix}Attribute></${prefix}Attributes></${prefix}AttributesResult></${action}Result></${action}Response>`,
  };
}

/*
 * ModifyDB[Cluster]SnapshotAttribute: the "restore" values named in
 * ValuesToRemove.AttributeValue.N (and ValuesToAdd) leave (and join) the
 * snapshot, as RDS keeps them; it answers with the attributes after.
 */
function modifySnapshotAttribute(
  snapshots: Array<FakeSnapshot>,
  cluster: boolean,
  form: URLSearchParams,
): FakeResponse {
  const prefix: string = cluster ? "DBClusterSnapshot" : "DBSnapshot";
  const id: string = form.get(`${prefix}Identifier`) || "";
  const snapshot: FakeSnapshot | undefined = snapshots.find(
    (candidate: FakeSnapshot): boolean => {
      return candidate.id === id;
    },
  );

  if (!snapshot) {
    return queryError(404, `${prefix}NotFoundFault`, "not found");
  }

  if (form.get("AttributeName") !== "restore") {
    return queryError(400, "InvalidParameterValue", "AttributeName");
  }

  const listed: (name: string) => Array<string> = (
    name: string,
  ): Array<string> => {
    const values: Array<string> = [];

    for (
      let index: number = 1;
      form.has(`${name}.AttributeValue.${index}`);
      index++
    ) {
      values.push(form.get(`${name}.AttributeValue.${index}`) || "");
    }

    return values;
  };
  const removed: Array<string> = listed("ValuesToRemove");

  snapshot.restore = [
    ...(snapshot.restore || []).filter((value: string): boolean => {
      return !removed.includes(value);
    }),
    ...listed("ValuesToAdd"),
  ];

  const answered: FakeResponse = snapshotAttributes(snapshots, cluster, form);
  const action: string = `Modify${prefix}Attribute`;

  return {
    status: 200,
    body: String(answered.body)
      .split(`Describe${prefix}Attributes`)
      .join(action),
  };
}

// RDS, Redshift and ElastiCache: the Query protocol's data store calls.
function queryDataStoreAnswer(data: {
  service: string;
  region: string;
  account: string;
  form: URLSearchParams;
  fakeRegion: FakeRegion;
}): FakeResponse {
  const action: string = data.form.get("Action") || "";
  const fake: FakeRegion = data.fakeRegion;
  const error: FakeResponse | undefined =
    fake.dataErrors?.[`${data.service}:${action}`];

  if (error) {
    return error;
  }

  const page: (
    container: string,
    itemTag: string,
    items: Array<JSONObject>,
  ) => FakeResponse = (
    container: string,
    itemTag: string,
    items: Array<JSONObject>,
  ): FakeResponse => {
    return queryPage({ action, container, itemTag, items, form: data.form });
  };

  switch (`${data.service}:${action}`) {
    case "rds:DescribeDBInstances":
      return page("DBInstances", "DBInstance", fake.dbInstances || []);
    case "rds:DescribeDBClusters":
      return page("DBClusters", "DBCluster", fake.dbClusters || []);
    case "rds:DescribeDBSnapshots":
      return page(
        "DBSnapshots",
        "DBSnapshot",
        snapshotItems(fake.dbSnapshots || [], false, data.region, data.account),
      );
    case "rds:DescribeDBClusterSnapshots":
      return page(
        "DBClusterSnapshots",
        "DBClusterSnapshot",
        snapshotItems(
          fake.dbClusterSnapshots || [],
          true,
          data.region,
          data.account,
        ),
      );
    case "rds:DescribeDBSnapshotAttributes":
      return snapshotAttributes(fake.dbSnapshots || [], false, data.form);
    case "rds:DescribeDBClusterSnapshotAttributes":
      return snapshotAttributes(fake.dbClusterSnapshots || [], true, data.form);
    case "rds:ModifyDBSnapshotAttribute":
      return modifySnapshotAttribute(fake.dbSnapshots || [], false, data.form);
    case "rds:ModifyDBClusterSnapshotAttribute":
      return modifySnapshotAttribute(
        fake.dbClusterSnapshots || [],
        true,
        data.form,
      );
    case "redshift:DescribeClusters":
      return page("Clusters", "Cluster", fake.redshiftClusters || []);
    case "redshift:DescribeLoggingStatus":
      return {
        status: 200,
        body: `<DescribeLoggingStatusResponse><DescribeLoggingStatusResult><LoggingEnabled>${
          fake.redshiftLogging?.[data.form.get("ClusterIdentifier") || ""]
            ? "true"
            : "false"
        }</LoggingEnabled></DescribeLoggingStatusResult></DescribeLoggingStatusResponse>`,
      };
    case "elasticache:DescribeReplicationGroups":
      return page(
        "ReplicationGroups",
        "ReplicationGroup",
        fake.replicationGroups || [],
      );
    default:
      return queryError(400, "InvalidAction");
  }
}

// DynamoDB and KMS: the JSON protocol's data store calls.
function jsonDataStoreAnswer(data: {
  service: string;
  action: string;
  body: JSONObject;
  fakeRegion: FakeRegion;
}): FakeResponse {
  const fake: FakeRegion = data.fakeRegion;
  const error: FakeResponse | undefined =
    fake.dataErrors?.[`${data.service}:${data.action}`];

  if (error) {
    return error;
  }

  if (data.service === "kms") {
    return json({
      Aliases: (fake.kmsAliases || []) as unknown as JSONValue,
      Truncated: false,
    });
  }

  const tables: Array<FakeTable> = fake.dynamoTables || [];
  const named: FakeTable | undefined = tables.find(
    (candidate: FakeTable): boolean => {
      return candidate.table["TableName"] === data.body["TableName"];
    },
  );

  if (data.action === "ListTables") {
    return json({
      TableNames: tables.map((candidate: FakeTable): JSONValue => {
        return candidate.table["TableName"] as JSONValue;
      }),
    });
  }

  if (!named) {
    return awsError(400, "ResourceNotFoundException", "not found");
  }

  if (data.action === "DescribeTable") {
    return json({ Table: named.table });
  }

  // Point-in-time recovery turned on or off, as the table keeps it.
  if (data.action === "UpdateContinuousBackups") {
    const specification: JSONObject = (data.body[
      "PointInTimeRecoverySpecification"
    ] || {}) as JSONObject;

    named.pointInTimeRecovery =
      specification["PointInTimeRecoveryEnabled"] === true;
  }

  if (
    data.action === "DescribeContinuousBackups" ||
    data.action === "UpdateContinuousBackups"
  ) {
    return json({
      ContinuousBackupsDescription: {
        ContinuousBackupsStatus: "ENABLED",
        PointInTimeRecoveryDescription: {
          PointInTimeRecoveryStatus: named.pointInTimeRecovery
            ? "ENABLED"
            : "DISABLED",
          ...(named.pointInTimeRecovery ? { RecoveryPeriodInDays: 35 } : {}),
        },
      },
    });
  }

  return awsError(400, "UnknownOperationException");
}

function publicAccessBlockXml(block: FakePublicAccessBlock): string {
  return `<?xml version="1.0" encoding="UTF-8"?>\n<PublicAccessBlockConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><BlockPublicAcls>${block.BlockPublicAcls}</BlockPublicAcls><IgnorePublicAcls>${block.IgnorePublicAcls}</IgnorePublicAcls><BlockPublicPolicy>${block.BlockPublicPolicy}</BlockPublicPolicy><RestrictPublicBuckets>${block.RestrictPublicBuckets}</RestrictPublicBuckets></PublicAccessBlockConfiguration>`;
}

const S3_XMLNS: string = 'xmlns="http://s3.amazonaws.com/doc/2006-03-01/"';
const OWNER_CANONICAL_ID: string =
  "79a59df900b949e55d96a1e698fbacedfd6e09d98eacf8f8d5218e7cd47ef2be";

// One subresource of a bucket, at its own Region.
function bucketAnswer(data: {
  bucket: FakeBucket;
  subresource: string;
  key: string;
  url: URL;
  request: DataSourceHttpRequest;
  buckets: Array<FakeBucket>;
}): FakeBytesResponse {
  const bucket: FakeBucket = data.bucket;
  const xml: (body: string) => FakeResponse = (body: string): FakeResponse => {
    return {
      status: 200,
      body: `<?xml version="1.0" encoding="UTF-8"?>\n${body}`,
    };
  };

  switch (data.subresource) {
    case "location":
      return xml(
        bucket.region === "us-east-1"
          ? `<LocationConstraint ${S3_XMLNS}/>`
          : `<LocationConstraint ${S3_XMLNS}>${bucket.region}</LocationConstraint>`,
      );
    case "policyStatus":
      return bucket.policy
        ? xml(
            `<PolicyStatus ${S3_XMLNS}><IsPublic>${bucket.isPublic ? "TRUE" : "FALSE"}</IsPublic></PolicyStatus>`,
          )
        : s3Error(
            404,
            "NoSuchBucketPolicy",
            "The bucket policy does not exist",
          );
    case "policy":
      return bucket.policy
        ? { status: 200, body: JSON.stringify(bucket.policy) }
        : s3Error(
            404,
            "NoSuchBucketPolicy",
            "The bucket policy does not exist",
          );
    case "publicAccessBlock":
      return bucket.publicAccessBlock
        ? { status: 200, body: publicAccessBlockXml(bucket.publicAccessBlock) }
        : s3Error(
            404,
            "NoSuchPublicAccessBlockConfiguration",
            "The public access block configuration was not found",
          );
    case "acl":
      return xml(
        `<AccessControlPolicy ${S3_XMLNS}><Owner><ID>${OWNER_CANONICAL_ID}</ID></Owner><AccessControlList><Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="CanonicalUser"><ID>${OWNER_CANONICAL_ID}</ID></Grantee><Permission>FULL_CONTROL</Permission></Grant>${(
          bucket.grants || []
        )
          .map(
            (grant: {
              uri?: string | undefined;
              id?: string | undefined;
              permission: string;
            }): string => {
              return grant.uri
                ? `<Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Group"><URI>${grant.uri}</URI></Grantee><Permission>${grant.permission}</Permission></Grant>`
                : `<Grant><Grantee xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="CanonicalUser"><ID>${grant.id || ""}</ID></Grantee><Permission>${grant.permission}</Permission></Grant>`;
            },
          )
          .join("")}</AccessControlList></AccessControlPolicy>`,
      );
    case "encryption":
      return bucket.encryption
        ? xml(
            `<ServerSideEncryptionConfiguration ${S3_XMLNS}><Rule><ApplyServerSideEncryptionByDefault><SSEAlgorithm>${bucket.encryption.algorithm}</SSEAlgorithm>${
              bucket.encryption.kmsKeyId
                ? `<KMSMasterKeyID>${bucket.encryption.kmsKeyId}</KMSMasterKeyID>`
                : ""
            }</ApplyServerSideEncryptionByDefault><BucketKeyEnabled>true</BucketKeyEnabled></Rule></ServerSideEncryptionConfiguration>`,
          )
        : s3Error(
            404,
            "ServerSideEncryptionConfigurationNotFoundError",
            "The server side encryption configuration was not found",
          );
    case "versioning":
      return xml(
        bucket.versioning
          ? `<VersioningConfiguration ${S3_XMLNS}><Status>${bucket.versioning}</Status></VersioningConfiguration>`
          : `<VersioningConfiguration ${S3_XMLNS}/>`,
      );
    case "logging":
      return xml(
        `<BucketLoggingStatus ${S3_XMLNS}>${
          bucket.loggingTarget
            ? `<LoggingEnabled><TargetBucket>${bucket.loggingTarget}</TargetBucket><TargetPrefix>${
                bucket.loggingPrefix === undefined
                  ? "logs/"
                  : bucket.loggingPrefix
              }</TargetPrefix>${
                bucket.loggingPartitioned
                  ? "<TargetObjectKeyFormat><PartitionedPrefix><PartitionDateSource>EventTime</PartitionDateSource></PartitionedPrefix></TargetObjectKeyFormat>"
                  : ""
              }</LoggingEnabled>`
            : ""
        }</BucketLoggingStatus>`,
      );
    case "ownershipControls":
      return bucket.ownership
        ? xml(
            `<OwnershipControls ${S3_XMLNS}><Rule><ObjectOwnership>${bucket.ownership}</ObjectOwnership></Rule></OwnershipControls>`,
          )
        : s3Error(
            404,
            "OwnershipControlsNotFoundError",
            "The bucket ownership controls were not found",
          );
    case "replication":
      return bucket.replicateTo && bucket.replicateTo.length > 0
        ? xml(
            `<ReplicationConfiguration ${S3_XMLNS}><Role>arn:aws:iam::${FAKE_ACCOUNT_ID}:role/replication</Role>${bucket.replicateTo
              .map((destination: string, index: number): string => {
                return `<Rule><ID>rule-${index}</ID><Priority>${index}</Priority><Status>Enabled</Status><DeleteMarkerReplication><Status>Disabled</Status></DeleteMarkerReplication><Destination><Bucket>arn:aws:s3:::${destination}</Bucket></Destination></Rule>`;
              })
              .join("")}</ReplicationConfiguration>`,
          )
        : s3Error(
            404,
            "ReplicationConfigurationNotFoundError",
            "The replication configuration was not found",
          );
    case "tagging":
      return bucket.tags
        ? xml(
            `<Tagging ${S3_XMLNS}><TagSet>${Object.entries(bucket.tags)
              .map(([key, value]: [string, string]): string => {
                return `<Tag><Key>${escapeXml(key)}</Key><Value>${escapeXml(value)}</Value></Tag>`;
              })
              .join("")}</TagSet></Tagging>`,
          )
        : s3Error(404, "NoSuchTagSet", "The TagSet does not exist");
    case "list": {
      // ListObjectsV2: by key, after the token (an offset), keys URL-encoded as S3 does (a space as "+").
      const prefix: string = data.url.searchParams.get("prefix") || "";
      const size: number =
        Number(data.url.searchParams.get("max-keys") || "1000") || 1000;
      const offset: number =
        Number(data.url.searchParams.get("continuation-token") || "0") || 0;
      const encode: boolean =
        data.url.searchParams.get("encoding-type") === "url";
      // start-after: the keys after it, by key (#10951).
      const startAfter: string = data.url.searchParams.get("start-after") || "";
      const matching: Array<FakeObject> = (bucket.objects || [])
        .filter((object: FakeObject): boolean => {
          return (
            object.key.startsWith(prefix) &&
            (!startAfter || object.key > startAfter)
          );
        })
        .sort((a: FakeObject, b: FakeObject): number => {
          return a.key < b.key ? -1 : a.key > b.key ? 1 : 0;
        });
      const page: Array<FakeObject> = matching.slice(offset, offset + size);
      const truncated: boolean = offset + size < matching.length;

      return xml(
        `<ListBucketResult ${S3_XMLNS}><Name>${bucket.name}</Name><Prefix>${escapeXml(prefix)}</Prefix><KeyCount>${page.length}</KeyCount><MaxKeys>${size}</MaxKeys>${
          encode ? "<EncodingType>url</EncodingType>" : ""
        }<IsTruncated>${truncated}</IsTruncated>${page
          .map((object: FakeObject): string => {
            const key: string = encode
              ? encodeURIComponent(object.key).split("%20").join("+")
              : escapeXml(object.key);

            return `<Contents><Key>${key}</Key><LastModified>${object.lastModified || "2026-10-01T00:00:00.000Z"}</LastModified><ETag>&quot;etag-${escapeXml(object.key)}&quot;</ETag><Size>${contentOf(object).length}</Size><StorageClass>${object.storageClass || "STANDARD"}</StorageClass></Contents>`;
          })
          .join("")}${
          truncated
            ? `<NextContinuationToken>${offset + size}</NextContinuationToken>`
            : ""
        }</ListBucketResult>`,
      );
    }
    case "object": {
      const object: FakeObject | undefined = (bucket.objects || []).find(
        (candidate: FakeObject): boolean => {
          return candidate.key === data.key;
        },
      );

      if (!object) {
        return s3Error(404, "NoSuchKey", "The specified key does not exist.");
      }

      const bytes: Buffer = contentOf(object);

      if (bytes.length === 0) {
        return s3Error(
          416,
          "InvalidRange",
          "The requested range is not satisfiable",
        );
      }

      // Range: bytes=0-N, as the reader asks.
      const range: string = headerOf(data.request, "Range");
      const end: number = range.startsWith("bytes=0-")
        ? Number(range.slice("bytes=0-".length))
        : bytes.length - 1;
      const sent: Buffer = bytes.subarray(0, Math.min(bytes.length, end + 1));

      return {
        status: range ? 206 : 200,
        body: sent.toString("utf8"),
        bytes: sent,
      };
    }
    default:
      return s3Error(400, "InvalidRequest", `no fake for ${data.subresource}`);
  }
}

// A bucket setting's PUT is taken only with its body's Content-MD5, as S3 takes it.
function checksumError(request: DataSourceHttpRequest): FakeResponse | null {
  const body: string = typeof request.body === "string" ? request.body : "";
  const sent: string = headerOf(request, "Content-MD5");

  if (!sent) {
    return s3Error(
      400,
      "InvalidRequest",
      "Missing required header for this request: Content-MD5",
    );
  }

  if (sent !== createHash("md5").update(body, "utf8").digest("base64")) {
    return s3Error(
      400,
      "InvalidDigest",
      "The Content-MD5 you specified did not match what we received.",
    );
  }

  return null;
}

// The text of a body's first element of this name.
function firstElement(body: string, name: string): string {
  const open: string = `<${name}>`;
  const start: number = body.indexOf(open);

  if (start < 0) {
    return "";
  }

  const end: number = body.indexOf(`</${name}>`, start);

  return end < 0 ? "" : body.slice(start + open.length, end);
}

/*
 * PutBucketVersioning: Enabled or Suspended, kept on the bucket - the next
 * read sees it.
 */
function putVersioning(
  bucket: FakeBucket,
  request: DataSourceHttpRequest,
): FakeResponse {
  const refused: FakeResponse | null = checksumError(request);

  if (refused) {
    return refused;
  }

  const status: string = firstElement(
    typeof request.body === "string" ? request.body : "",
    "Status",
  );

  if (status !== "Enabled" && status !== "Suspended") {
    return s3Error(
      400,
      "MalformedXML",
      "The XML you provided was not well-formed",
    );
  }

  bucket.versioning = status;
  return { status: 200, body: "" };
}

/*
 * PutBucketOwnershipControls: kept on the bucket. Bucket owner enforced
 * is refused, as S3 refuses it, while the bucket's own ACL grants anyone
 * but its owner.
 */
function putOwnershipControls(
  bucket: FakeBucket,
  request: DataSourceHttpRequest,
): FakeResponse {
  const refused: FakeResponse | null = checksumError(request);

  if (refused) {
    return refused;
  }

  const ownership: string = firstElement(
    typeof request.body === "string" ? request.body : "",
    "ObjectOwnership",
  );

  if (ownership === "BucketOwnerEnforced" && (bucket.grants || []).length > 0) {
    return s3Error(
      400,
      "InvalidBucketAclWithObjectOwnership",
      "Bucket cannot have ACLs set with ObjectOwnership's BucketOwnerEnforced setting",
    );
  }

  bucket.ownership = ownership;
  return { status: 200, body: "" };
}

/*
 * PutPublicAccessBlock: taken only with the body's Content-MD5, as S3
 * takes it, and kept on the bucket - the next read sees it.
 */
function putPublicAccessBlock(
  bucket: FakeBucket,
  request: DataSourceHttpRequest,
): FakeResponse {
  const body: string = typeof request.body === "string" ? request.body : "";
  const refused: FakeResponse | null = checksumError(request);

  if (refused) {
    return refused;
  }

  const setting: (name: string) => boolean = (name: string): boolean => {
    const open: string = `<${name}>`;
    const start: number = body.indexOf(open);

    return (
      start >= 0 &&
      body.slice(start + open.length, start + open.length + 4) === "true"
    );
  };

  bucket.publicAccessBlock = {
    BlockPublicAcls: setting("BlockPublicAcls"),
    IgnorePublicAcls: setting("IgnorePublicAcls"),
    BlockPublicPolicy: setting("BlockPublicPolicy"),
    RestrictPublicBuckets: setting("RestrictPublicBuckets"),
  };

  return { status: 200, body: "" };
}

const BUCKET_SUBRESOURCES: Array<string> = [
  "location",
  "policyStatus",
  "policy",
  "publicAccessBlock",
  "acl",
  "encryption",
  "versioning",
  "logging",
  "ownershipControls",
  "replication",
  "tagging",
];

// Every path but POST /: S3 and S3 Control (GET), OpenSearch and EFS (REST-JSON).
const REST_PATH: RegExp = /^\//;

// X-Amz-Date (20261021T120700Z) as epoch ms, or NaN.
function signedAtMs(request: DataSourceHttpRequest): number {
  const value: string = headerOf(request, "X-Amz-Date");

  if (value.length !== 16) {
    return NaN;
  }

  return Date.parse(
    `${value.slice(0, 4)}-${value.slice(4, 6)}-${value.slice(6, 8)}T${value.slice(9, 11)}:${value.slice(11, 13)}:${value.slice(13, 15)}Z`,
  );
}

function headerOf(request: DataSourceHttpRequest, name: string): string {
  const headers: Record<string, string> = (request.headers || {}) as Record<
    string,
    string
  >;

  for (const key of Object.keys(headers)) {
    if (key.toLowerCase() === name.toLowerCase()) {
      return headers[key] || "";
    }
  }

  return "";
}

// The Region a host names: monitoring.us-east-1.amazonaws.com -> us-east-1.
function regionOf(host: string): string {
  return host.split(".")[1] || "";
}

function dimensionsMatch(
  metric: FakeMetric,
  dimensions: Array<JSONObject>,
): boolean {
  if (metric.dimensions.length !== dimensions.length) {
    return false;
  }

  return metric.dimensions.every(([name, value]: [string, string]) => {
    return dimensions.some((dimension: JSONObject): boolean => {
      return dimension["Name"] === name && dimension["Value"] === value;
    });
  });
}

export function createFakeAws(options: FakeAwsOptions): FakeAws {
  const cloudWatchCalls: FakeAws["cloudWatchCalls"] = [];
  const listingCalls: FakeAws["listingCalls"] = [];
  const stsCalls: FakeAws["stsCalls"] = [];
  const taggingCalls: FakeAws["taggingCalls"] = [];
  const cloudControlCalls: FakeAws["cloudControlCalls"] = [];
  const beanstalkCalls: FakeAws["beanstalkCalls"] = [];
  const classicLoadBalancerCalls: FakeAws["classicLoadBalancerCalls"] = [];
  const targetGroupAttributeCalls: FakeAws["targetGroupAttributeCalls"] = [];
  const networkInterfaceCalls: FakeAws["networkInterfaceCalls"] = [];
  const natGatewayCalls: FakeAws["natGatewayCalls"] = [];
  const eksCalls: FakeAws["eksCalls"] = [];
  const assumedRoles: Array<string> = [];
  const assumeRoleAnswers: Array<FakeResponse> = [
    ...(options.assumeRoleAnswers || []),
  ];
  const trustedExternalId: string = getAwsExternalIdForProject(
    options.trustedProjectId || FAKE_PROJECT_ID,
  );
  const organizationsCalls: Array<string> = [];
  const cloudTrailCalls: FakeAws["cloudTrailCalls"] = [];
  const healthCalls: FakeAws["healthCalls"] = [];
  const costCalls: FakeAws["costCalls"] = [];
  const getMetricDataTurns: Map<string, number> = new Map();
  const account: string = options.account || FAKE_ACCOUNT_ID;
  const expiredSignatures: { count: number } = { count: 0 };
  const s3Calls: FakeAws["s3Calls"] = [];
  const dataCalls: FakeAws["dataCalls"] = [];
  const iamCalls: FakeAws["iamCalls"] = [];
  // GenerateCredentialReport's answers so far, per account.
  const reportTurns: Map<string, number> = new Map();
  // An object answer's bytes, by the request it answered.
  const bytesOfAnswer: WeakMap<DataSourceHttpRequest, Buffer> = new WeakMap();

  const route: FakeRoute = {
    path: "/",
    method: "POST",
    respond: (request: DataSourceHttpRequest, url: URL): FakeResponse => {
      const host: string = url.host;
      const service: string = host.split(".")[0] || "";
      const region: string = regionOf(host);

      if (options.awsClock) {
        const signedAt: number = signedAtMs(request);

        if (
          !Number.isFinite(signedAt) ||
          options.awsClock().getTime() - signedAt > 5 * 60 * 1000
        ) {
          expiredSignatures.count++;

          return service === "sts"
            ? stsError(
                403,
                "SignatureDoesNotMatch",
                "Signature expired: the request is more than five minutes old.",
              )
            : awsError(
                400,
                "InvalidSignatureException",
                "Signature expired: the request is more than five minutes old.",
              );
        }
      }

      if (service === "sts") {
        const form: URLSearchParams = new URLSearchParams(
          String(request.body || ""),
        );
        const action: string = form.get("Action") || "";
        stsCalls.push({ action, body: form, request });

        if (action === "GetCallerIdentity") {
          if (options.callerIdentityError) {
            return options.callerIdentityError;
          }

          const caller: string = accountOfKey(request) || account;

          return {
            status: 200,
            body: `<GetCallerIdentityResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/"><GetCallerIdentityResult><Arn>arn:aws:iam::${caller}:user/reader</Arn><UserId>AIDAEXAMPLE</UserId><Account>${caller}</Account></GetCallerIdentityResult><ResponseMetadata><RequestId>1</RequestId></ResponseMetadata></GetCallerIdentityResponse>`,
          };
        }

        if (action === "AssumeRole") {
          if (options.assumeRoleError) {
            return options.assumeRoleError;
          }

          const roleArn: string = form.get("RoleArn") || "";
          assumedRoles.push(roleArn);

          const scripted: FakeResponse | undefined = assumeRoleAnswers.shift();

          if (scripted) {
            return scripted;
          }

          // What AWS says to a sign-in it refuses: it names the caller.
          const refusal: FakeResponse = stsError(
            403,
            "AccessDenied",
            `User: ${FAKE_ONEUPTIME_IDENTITY_ARN} is not authorized to perform: sts:AssumeRole on resource: ${roleArn}`,
          );

          if (
            (options.refusedRoles || []).some((refused: string): boolean => {
              return refused.toLowerCase() === roleArn.toLowerCase();
            })
          ) {
            return refusal;
          }

          const takesAnyExternalId: boolean =
            options.rolesTakingAnyExternalId === true ||
            (options.rolesTakingAnyExternalId || []).some(
              (taking: string): boolean => {
                return taking.toLowerCase() === roleArn.toLowerCase();
              },
            );

          if (
            !takesAnyExternalId &&
            form.get("ExternalId") !== trustedExternalId
          ) {
            return refusal;
          }

          // A key that names the role's account, for GetCallerIdentity.
          const roleAccount: string = accountOfRoleArn(roleArn);
          const keyId: string =
            roleAccount && roleAccount !== account
              ? `ASIA${roleAccount}ROLE`
              : "ASIAASSUMEDROLE00001";

          return {
            status: 200,
            body: `<AssumeRoleResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/"><AssumeRoleResult><AssumedRoleUser><Arn>arn:aws:sts::${roleAccount || account}:assumed-role/OneUptimeReadOnly/x</Arn><AssumedRoleId>AROA:x</AssumedRoleId></AssumedRoleUser><Credentials><AccessKeyId>${keyId}</AccessKeyId><SecretAccessKey>assumed/secret&amp;key</SecretAccessKey><SessionToken>session-token-abc</SessionToken><Expiration>${
              options.sessionSeconds === undefined
                ? "2099-01-01T00:00:00Z"
                : new Date(
                    Date.now() + options.sessionSeconds * 1000,
                  ).toISOString()
            }</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>`,
          };
        }

        return stsError(400, "InvalidAction");
      }

      // IAM's one global endpoint: the account's alias and its identities.
      if (service === "iam") {
        const form: URLSearchParams = new URLSearchParams(
          String(request.body || ""),
        );
        const action: string = form.get("Action") || "";
        const signedFor: string = accountOfKey(request) || account;
        const iam: FakeIam =
          options.iamByAccount?.[signedFor] || options.iam || {};

        iamCalls.push({
          action,
          account: signedFor,
          params: formFieldsOf(form),
        });

        if (action === "GetAccountAuthorizationDetails") {
          if (iam.error) {
            return iam.error;
          }

          return {
            status: 200,
            body: iamAuthorizationDetailsXml({
              iam,
              account: signedFor,
              marker: Number(form.get("Marker") || "0") || 0,
              maxItems: Number(form.get("MaxItems") || "100") || 100,
            }),
          };
        }

        if (action === "GenerateCredentialReport") {
          if (iam.credentialReportError) {
            return iam.credentialReportError;
          }

          const turn: number = reportTurns.get(signedFor) || 0;
          const states: Array<string> = iam.credentialReportStates || [];

          reportTurns.set(signedFor, turn + 1);

          return {
            status: 200,
            body: `<GenerateCredentialReportResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/"><GenerateCredentialReportResult><Description>No report exists. Starting a new report generation task</Description><State>${
              states[turn] || "COMPLETE"
            }</State></GenerateCredentialReportResult></GenerateCredentialReportResponse>`,
          };
        }

        if (action === "GetCredentialReport") {
          if (iam.credentialReportError) {
            return iam.credentialReportError;
          }

          return {
            status: 200,
            body: `<GetCredentialReportResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/"><GetCredentialReportResult><Content>${Buffer.from(
              iam.credentialReport || "",
              "utf8",
            ).toString(
              "base64",
            )}</Content><ReportFormat>text/csv</ReportFormat><GeneratedTime>2026-10-27T11:00:00Z</GeneratedTime></GetCredentialReportResult></GetCredentialReportResponse>`,
          };
        }

        if (action !== "ListAccountAliases") {
          return stsError(400, "InvalidAction");
        }

        return {
          status: 200,
          body: `<ListAccountAliasesResponse xmlns="https://iam.amazonaws.com/doc/2010-05-08/"><ListAccountAliasesResult><IsTruncated>false</IsTruncated><AccountAliases>${
            options.accountAlias
              ? `<member>${options.accountAlias}</member>`
              : ""
          }</AccountAliases></ListAccountAliasesResult></ListAccountAliasesResponse>`,
        };
      }

      if (service === "organizations") {
        organizationsCalls.push(region);

        if (options.organizationsError) {
          return options.organizationsError;
        }

        return json({
          Accounts: (options.organizationAccounts ||
            []) as unknown as JSONValue,
        });
      }

      // Cost Explorer and Cost Optimization Hub, in us-east-1.
      if (service === "ce" || service === "cost-optimization-hub") {
        const action: string =
          headerOf(request, "X-Amz-Target").split(".")[1] || "";
        const body: JSONObject = bodyOf(request);

        costCalls.push({ service, action, region, body });

        if (service === "ce" && action === "GetCostAndUsageWithResources") {
          if (options.resourceCostError) {
            return options.resourceCostError;
          }

          const pages: Array<JSONObject> = options.resourceCostPages || [
            { ResultsByTime: [] },
          ];
          const resourceTurn: number = costCalls.filter(
            (call: { action: string }): boolean => {
              return call.action === action;
            },
          ).length;

          return json(pages[Math.min(resourceTurn - 1, pages.length - 1)]!);
        }

        if (
          service === "ce" &&
          (action.startsWith("GetSavingsPlans") ||
            action.startsWith("GetReservation"))
        ) {
          const answer: JSONObject | FakeResponse | undefined =
            options.commitmentAnswers?.[action];

          if (!answer) {
            return {
              status: 400,
              body: '{"__type":"DataUnavailableException","message":"Data is not available."}',
            };
          }

          return "status" in answer && typeof answer["status"] === "number"
            ? (answer as FakeResponse)
            : json(answer as JSONObject);
        }

        if (service === "ce") {
          if (options.costError) {
            return options.costError;
          }

          // The billed and amortized read leaves credits out; the net read counts them.
          const isNet: boolean = !body["Filter"];
          const pages: Array<JSONObject> = (isNet
            ? options.netCostPages
            : options.costPages) || [{ ResultsByTime: [] }];
          const costTurn: number =
            costCalls.filter(
              (call: { action: string; body: JSONObject }): boolean => {
                const callIsNet: boolean = !call.body["Filter"];

                return call.action === "GetCostAndUsage" && callIsNet === isNet;
              },
            ).length - 1;

          return json(pages[Math.min(costTurn, pages.length - 1)]!);
        }

        if (options.savingsError) {
          return options.savingsError;
        }

        return json({
          items: (options.savingsItems || []) as unknown as JSONValue,
        });
      }

      // AWS Health, in the partition's home Region.
      if (service === "health") {
        const action: string =
          headerOf(request, "X-Amz-Target").split(".")[1] || "";
        const body: JSONObject = bodyOf(request);
        const caller: string = accountOfKey(request) || account;
        healthCalls.push({ action, body, region, account: caller });

        if (options.healthError) {
          return options.healthError;
        }

        if (options.healthErrorsByAccount?.[caller]) {
          return options.healthErrorsByAccount[caller]!;
        }

        if (action === "DescribeEventDetails") {
          const arns: Array<string> = (body["eventArns"] ||
            []) as Array<string>;

          return json({
            successfulSet: arns
              .filter((arn: string): boolean => {
                return Boolean(options.healthDescriptions?.[arn]);
              })
              .map((arn: string) => {
                return {
                  event: { arn },
                  eventDescription: {
                    latestDescription: options.healthDescriptions![arn],
                  },
                };
              }),
            failedSet: [],
          });
        }

        return json({ events: options.healthEvents || [] });
      }

      // Global Accelerator: the account's accelerators, from US West (Oregon) alone.
      if (service === "globalaccelerator") {
        const body: JSONObject = bodyOf(request);

        listingCalls.push({
          action: "globalaccelerator:ListAccelerators",
          region,
          body,
        });

        if (options.acceleratorsError) {
          return options.acceleratorsError;
        }

        return json({
          Accelerators:
            region === "us-west-2" ? options.accelerators || [] : [],
        });
      }

      // SageMaker's API answers at api.sagemaker.<region>.
      const isSageMaker: boolean =
        service === "api" && host.split(".")[1] === "sagemaker";
      const listingRegion: string = isSageMaker
        ? host.split(".")[2] || ""
        : region;
      const fakeRegion: FakeRegion | undefined = options.regions[listingRegion];

      if (!fakeRegion) {
        // An opt-in Region the account has not enabled.
        return awsError(
          403,
          "UnrecognizedClientException",
          "The security token included in the request is invalid.",
        );
      }

      if (fakeRegion.error) {
        return fakeRegion.error;
      }

      // The services' own lists (AwsServiceListings): WAF, Network Firewall, Cognito, SageMaker.
      if (
        service === "wafv2" ||
        service === "network-firewall" ||
        service === "cognito-idp" ||
        isSageMaker
      ) {
        const body: JSONObject = bodyOf(request);
        const operation: string =
          headerOf(request, "X-Amz-Target").split(".").pop() || "";
        const action: string = `${isSageMaker ? "sagemaker" : service}:${operation}`;

        listingCalls.push({ action, region: listingRegion, body });

        const failure: FakeResponse | undefined =
          fakeRegion.listingErrors?.[action];

        if (failure) {
          return failure;
        }

        if (action === "wafv2:ListWebACLs") {
          return json({
            WebACLs: (fakeRegion.wafWebAcls || [])
              .filter((acl: { Scope?: string | undefined }): boolean => {
                return (acl.Scope || "REGIONAL") === body["Scope"];
              })
              .map((acl: { Name: string; Id: string; ARN: string }) => {
                return { Name: acl.Name, Id: acl.Id, ARN: acl.ARN };
              }),
          });
        }

        if (action === "wafv2:GetWebACL") {
          const acl:
            | { Name: string; Id: string; MetricName?: string | undefined }
            | undefined = (fakeRegion.wafWebAcls || []).find(
            (candidate: { Name: string; Id: string }): boolean => {
              return (
                candidate.Name === body["Name"] && candidate.Id === body["Id"]
              );
            },
          );

          return acl
            ? json({
                WebACL: {
                  Name: acl.Name,
                  Id: acl.Id,
                  Capacity: 3,
                  VisibilityConfig: {
                    MetricName: acl.MetricName || acl.Name,
                  },
                },
                LockToken: "token",
              })
            : awsError(400, "WAFNonexistentItemException", "not found");
        }

        if (action === "network-firewall:ListFirewalls") {
          return json({ Firewalls: fakeRegion.networkFirewalls || [] });
        }

        if (action === "cognito-idp:ListUserPools") {
          return json({ UserPools: fakeRegion.userPools || [] });
        }

        return json({ Endpoints: fakeRegion.sageMakerEndpoints || [] });
      }

      // The Region's network interfaces and NAT gateways, over EC2's Query protocol (version 2016-11-15).
      if (service === "ec2") {
        const params: Record<string, string> = formFieldsOf(
          new URLSearchParams(String(request.body || "")),
        );

        if (params["Action"] === "DescribeNatGateways") {
          natGatewayCalls.push({ region, params });

          if (fakeRegion.natGatewayError) {
            return fakeRegion.natGatewayError;
          }

          const gateways: Array<FakeNatGateway> = fakeRegion.natGateways || [];
          const offset: number = Number(params["NextToken"] || "0") || 0;
          const maxResults: number = Math.min(
            1000,
            Math.max(5, Number(params["MaxResults"] || "1000") || 1000),
          );
          const size: number = fakeRegion.natGatewayPageSize || maxResults;
          const next: string =
            offset + size < gateways.length ? String(offset + size) : "";
          const itemsXml: string = gateways
            .slice(offset, offset + size)
            .map((gateway: FakeNatGateway): string => {
              const addressesXml: string = (gateway.addresses || [])
                .map(
                  (address: {
                    publicIp?: string | undefined;
                    privateIp?: string | undefined;
                    allocationId?: string | undefined;
                    status?: string | undefined;
                  }): string => {
                    return `<item>${address.allocationId ? `<allocationId>${address.allocationId}</allocationId>` : ""}${address.privateIp ? `<privateIp>${address.privateIp}</privateIp>` : ""}${address.publicIp ? `<publicIp>${address.publicIp}</publicIp>` : ""}${address.status ? `<status>${address.status}</status>` : "<status>succeeded</status>"}</item>`;
                  },
                )
                .join("");

              return `<item><natGatewayId>${gateway.natGatewayId}</natGatewayId><connectivityType>${gateway.connectivityType || "public"}</connectivityType><state>available</state><natGatewayAddressSet>${addressesXml}</natGatewayAddressSet></item>`;
            })
            .join("");

          return {
            status: 200,
            body: `<DescribeNatGatewaysResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>59dbff89-35bd-4eac-99ed-be587EXAMPLE</requestId><natGatewaySet>${itemsXml}</natGatewaySet>${next ? `<nextToken>${next}</nextToken>` : ""}</DescribeNatGatewaysResponse>`,
          };
        }

        if (params["Action"] !== "DescribeNetworkInterfaces") {
          return ec2Error(
            400,
            "InvalidAction",
            `The action ${params["Action"] || ""} is not valid for this web service.`,
          );
        }

        networkInterfaceCalls.push({ region, params });

        if (fakeRegion.networkInterfaceError) {
          return fakeRegion.networkInterfaceError;
        }

        const filters: Array<{ name: string; values: Array<string> }> =
          ec2FiltersOf(params);
        const unknown: { name: string } | undefined = filters.find(
          (filter: { name: string }): boolean => {
            return !["description", "requester-managed"].includes(filter.name);
          },
        );

        if (unknown) {
          return ec2Error(
            400,
            "InvalidParameterValue",
            `The filter '${unknown.name}' is invalid`,
          );
        }

        const matching: Array<FakeNetworkInterface> = (
          fakeRegion.networkInterfaces || []
        ).filter((networkInterface: FakeNetworkInterface): boolean => {
          return filters.every(
            (filter: { name: string; values: Array<string> }): boolean => {
              const value: string =
                filter.name === "description"
                  ? networkInterface.description
                  : String(networkInterface.requesterManaged);

              return filter.values.some((wanted: string): boolean => {
                return matchesEc2FilterValue(value, wanted);
              });
            },
          );
        });
        const offset: number = Number(params["NextToken"] || "0") || 0;
        const size: number = Math.min(
          1000,
          Math.max(5, Number(params["MaxResults"] || "1000") || 1000),
        );
        const next: string =
          offset + size < matching.length ? String(offset + size) : "";

        return {
          status: 200,
          body: `<DescribeNetworkInterfacesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>59dbff89-35bd-4eac-99ed-be587EXAMPLE</requestId><networkInterfaceSet>${matching
            .slice(offset, offset + size)
            .map((networkInterface: FakeNetworkInterface): string => {
              return networkInterfaceXml(networkInterface, account);
            })
            .join(
              "",
            )}</networkInterfaceSet>${next ? `<nextToken>${next}</nextToken>` : ""}</DescribeNetworkInterfacesResponse>`,
        };
      }

      // A target group's attributes, over the Query protocol (version 2015-12-01, #11389).
      if (
        service === "elasticloadbalancing" &&
        new URLSearchParams(String(request.body || "")).get("Action") ===
          "DescribeTargetGroupAttributes"
      ) {
        const form: URLSearchParams = new URLSearchParams(
          String(request.body || ""),
        );
        const arn: string = form.get("TargetGroupArn") || "";

        targetGroupAttributeCalls.push({ region, targetGroupArn: arn });

        const answers: Record<
          string,
          Array<{ Key: string; Value: string }> | FakeResponse
        > = fakeRegion.targetGroupAttributes || {};
        const key: string | undefined = Object.keys(answers).find(
          (candidate: string): boolean => {
            return candidate.toLowerCase() === arn.toLowerCase();
          },
        );
        const answer:
          | Array<{ Key: string; Value: string }>
          | FakeResponse
          | undefined = key === undefined ? undefined : answers[key];

        if (answer === undefined) {
          return {
            status: 400,
            body: `<ErrorResponse xmlns="http://elasticloadbalancing.amazonaws.com/doc/2015-12-01/"><Error><Type>Sender</Type><Code>TargetGroupNotFound</Code><Message>Target groups '${arn}' not found</Message></Error></ErrorResponse>`,
          };
        }

        if (!Array.isArray(answer)) {
          return answer;
        }

        return {
          status: 200,
          body: `<DescribeTargetGroupAttributesResponse xmlns="http://elasticloadbalancing.amazonaws.com/doc/2015-12-01/"><DescribeTargetGroupAttributesResult><Attributes>${answer
            .map((attribute: { Key: string; Value: string }): string => {
              return `<member><Value>${attribute.Value}</Value><Key>${attribute.Key}</Key></member>`;
            })
            .join(
              "",
            )}</Attributes></DescribeTargetGroupAttributesResult><ResponseMetadata><RequestId>a1b2c3d4</RequestId></ResponseMetadata></DescribeTargetGroupAttributesResponse>`,
        };
      }

      // Classic load balancers, over the Query protocol (version 2012-06-01).
      if (service === "elasticloadbalancing") {
        const form: URLSearchParams = new URLSearchParams(
          String(request.body || ""),
        );

        classicLoadBalancerCalls.push({ region, params: formFieldsOf(form) });

        if (fakeRegion.classicLoadBalancerError) {
          return fakeRegion.classicLoadBalancerError;
        }

        const offset: number = Number(form.get("Marker") || "0") || 0;
        const size: number = Number(form.get("PageSize") || "400") || 400;
        const balancers: Array<JSONObject> =
          fakeRegion.classicLoadBalancers || [];
        const next: string =
          offset + size < balancers.length ? String(offset + size) : "";

        return {
          status: 200,
          body: `<DescribeLoadBalancersResponse xmlns="http://elasticloadbalancing.amazonaws.com/doc/2012-06-01/"><DescribeLoadBalancersResult><LoadBalancerDescriptions>${balancers
            .slice(offset, offset + size)
            .map((balancer: JSONObject): string => {
              return `<member>${xmlOf(balancer)}</member>`;
            })
            .join(
              "",
            )}</LoadBalancerDescriptions>${next ? `<NextMarker>${next}</NextMarker>` : ""}</DescribeLoadBalancersResult></DescribeLoadBalancersResponse>`,
        };
      }

      // Elastic Beanstalk's environments, over the Query protocol.
      if (service === "elasticbeanstalk") {
        const form: URLSearchParams = new URLSearchParams(
          String(request.body || ""),
        );

        beanstalkCalls.push({
          region,
          account: accountOfKey(request) || account,
          params: formFieldsOf(form),
        });

        if (fakeRegion.beanstalkError) {
          return fakeRegion.beanstalkError;
        }

        const offset: number = Number(form.get("NextToken") || "0") || 0;
        const size: number = Number(form.get("MaxRecords") || "100") || 100;
        const environments: Array<JSONObject> =
          fakeRegion.beanstalkEnvironments || [];
        const next: string =
          offset + size < environments.length ? String(offset + size) : "";

        return {
          status: 200,
          body: `<DescribeEnvironmentsResponse xmlns="http://elasticbeanstalk.amazonaws.com/docs/2010-12-01/"><DescribeEnvironmentsResult><Environments>${environments
            .slice(offset, offset + size)
            .map((environment: JSONObject): string => {
              return `<member>${xmlOf(environment)}</member>`;
            })
            .join(
              "",
            )}</Environments>${next ? `<NextToken>${next}</NextToken>` : ""}</DescribeEnvironmentsResult></DescribeEnvironmentsResponse>`,
        };
      }

      // Data stores over the Query protocol: a form body, read before any JSON is.
      if (
        service === "rds" ||
        service === "redshift" ||
        service === "elasticache"
      ) {
        const form: URLSearchParams = new URLSearchParams(
          String(request.body || ""),
        );
        const caller: string = accountOfKey(request) || account;

        dataCalls.push({
          service,
          action: form.get("Action") || "",
          region,
          account: caller,
          params: formFieldsOf(form),
        });

        return queryDataStoreAnswer({
          service,
          region,
          account: caller,
          form,
          fakeRegion,
        });
      }

      const target: string = headerOf(request, "X-Amz-Target");
      const body: JSONObject = bodyOf(request);

      // Data stores over the JSON protocol, before CloudWatch's.
      if (service === "dynamodb" || service === "kms") {
        const dataAction: string = target.split(".")[1] || "";

        dataCalls.push({
          service,
          action: dataAction,
          region,
          account: accountOfKey(request) || account,
        });

        return jsonDataStoreAnswer({
          service,
          action: dataAction,
          body,
          fakeRegion,
        });
      }

      if (service === "cloudcontrolapi") {
        const typeName: string = String(body["TypeName"] || "");
        const resourceModel: string = String(body["ResourceModel"] || "");
        cloudControlCalls.push({
          region,
          typeName,
          resourceModel,
          account: accountOfKey(request) || account,
        });

        const error: FakeResponse | undefined =
          fakeRegion.resourceErrors?.[typeName];

        if (error) {
          return error;
        }

        const listed: Array<{ Identifier: string; Properties: JSONObject }> = (
          fakeRegion.resources?.[typeName] || []
        ).filter((resource: { Properties: JSONObject }): boolean => {
          // A child type lists the resources of the parent the model names.
          if (!resourceModel) {
            return true;
          }

          const model: JSONObject = JSON.parse(resourceModel) as JSONObject;
          return Object.keys(model).every((key: string): boolean => {
            return resource.Properties[key] === model[key];
          });
        });

        return json({
          TypeName: typeName,
          ResourceDescriptions: listed.map(
            (resource: { Identifier: string; Properties: JSONObject }) => {
              return {
                Identifier: resource.Identifier,
                Properties: JSON.stringify(resource.Properties),
              };
            },
          ),
        });
      }

      if (service === "cloudtrail") {
        cloudTrailCalls.push({
          region,
          body,
          account: accountOfKey(request) || account,
        });

        if (fakeRegion.trailError) {
          return fakeRegion.trailError;
        }

        const start: number = Number(body["StartTime"]);
        const end: number = Number(body["EndTime"]);
        // Newest first, as LookupEvents lists them.
        const events: Array<JSONObject> = (fakeRegion.trailEvents || [])
          .filter((event: JSONObject): boolean => {
            const time: number = Number(event["EventTime"]);
            return time >= start && time <= end;
          })
          .sort((a: JSONObject, b: JSONObject): number => {
            return Number(b["EventTime"]) - Number(a["EventTime"]);
          });
        const pageSize: number = fakeRegion.trailPageSize || 50;
        const offset: number = body["NextToken"]
          ? Number(body["NextToken"])
          : 0;

        return json({
          Events: events.slice(offset, offset + pageSize),
          ...(offset + pageSize < events.length
            ? { NextToken: String(offset + pageSize) }
            : {}),
        });
      }

      if (service === "tagging") {
        taggingCalls.push({ region, body });

        if (fakeRegion.tagsError) {
          return fakeRegion.tagsError;
        }

        return json({
          ResourceTagMappingList: Object.entries(fakeRegion.names || {}).map(
            ([arn, name]: [string, string]) => {
              return { ResourceARN: arn, Tags: [{ Key: "Name", Value: name }] };
            },
          ),
          PaginationToken: "",
        });
      }

      const action: string = target.split(".")[1] || "";
      cloudWatchCalls.push({ action, region, body });

      if (action === "ListMetrics") {
        const matched: Array<FakeMetric> = fakeRegion.metrics.filter(
          (metric: FakeMetric): boolean => {
            return (
              metric.namespace === body["Namespace"] &&
              (!body["MetricName"] ||
                metric.metricName === body["MetricName"]) &&
              (!metric.quiet || !body["RecentlyActive"]) &&
              // As CloudWatch does: every series that carries each dimension asked for.
              (
                (body["Dimensions"] as Array<JSONObject> | undefined) || []
              ).every((wanted: JSONObject): boolean => {
                return metric.dimensions.some(
                  ([name, value]: [string, string]): boolean => {
                    return name === wanted["Name"] && value === wanted["Value"];
                  },
                );
              })
            );
          },
        );

        return json({
          Metrics: matched.map((metric: FakeMetric) => {
            return {
              Namespace: metric.namespace,
              MetricName: metric.metricName,
              Dimensions: metric.dimensions.map(
                ([Name, Value]: [string, string]) => {
                  return { Name, Value };
                },
              ),
            };
          }),
        });
      }

      if (action === "GetMetricData") {
        const turn: number = getMetricDataTurns.get(region) || 0;
        getMetricDataTurns.set(region, turn + 1);
        const scripted: FakeResponse | undefined =
          fakeRegion.getMetricDataAnswers?.[turn];

        if (scripted) {
          return scripted;
        }

        const queries: Array<JSONObject> = (body["MetricDataQueries"] ||
          []) as Array<JSONObject>;

        return json({
          MetricDataResults: queries.map((query: JSONObject) => {
            const stat: JSONObject = query["MetricStat"] as JSONObject;
            const metric: JSONObject = stat["Metric"] as JSONObject;
            const found: FakeMetric | undefined = fakeRegion.metrics.find(
              (candidate: FakeMetric): boolean => {
                return (
                  candidate.namespace === metric["Namespace"] &&
                  candidate.metricName === metric["MetricName"] &&
                  dimensionsMatch(
                    candidate,
                    (metric["Dimensions"] || []) as Array<JSONObject>,
                  )
                );
              },
            );
            // A query of another unit than its datapoints': no data.
            const isOtherUnit: boolean =
              typeof stat["Unit"] === "string" &&
              stat["Unit"] !== (found?.unit || "None");
            const values: Array<[number, number]> = (
              isOtherUnit ? [] : found?.values || []
            ).filter(([time]: [number, number]): boolean => {
              return (
                time >= Number(body["StartTime"]) &&
                time < Number(body["EndTime"])
              );
            });

            return {
              Id: query["Id"],
              Timestamps: values.map(([time]: [number, number]) => {
                return time;
              }),
              Values: values.map(([, value]: [number, number]) => {
                return value;
              }),
              StatusCode: "Complete",
            };
          }),
        });
      }

      return awsError(400, "InvalidAction");
    },
  };

  /*
   * The APIs addressed by their path: S3 (GET, path style, at
   * s3.<region>.amazonaws.com), S3 Control (<account>.s3-control.<region>),
   * and OpenSearch's and EFS's REST-JSON.
   */
  const restRoute: FakeRoute = {
    path: REST_PATH,
    respond: (request: DataSourceHttpRequest, url: URL): FakeResponse => {
      const host: string = url.host;
      const labels: Array<string> = host.split(".");
      const signed: { region: string; service: string } =
        signedScopeOf(request);
      const caller: string = accountOfKey(request) || account;
      const query: Record<string, string> = {};

      url.searchParams.forEach((value: string, name: string) => {
        query[name] = value;
      });

      if (labels[1] === "s3-control") {
        s3Calls.push({
          bucket: "",
          subresource: "accountPublicAccessBlock",
          hostRegion: labels[2] || "",
          signedRegion: signed.region,
          account: caller,
          key: "",
          range: "",
          query,
          method: request.method,
          body: typeof request.body === "string" ? request.body : "",
          headers: headersOf(request),
        });

        if (options.accountPublicAccessBlockError) {
          return options.accountPublicAccessBlockError;
        }

        return options.accountPublicAccessBlock
          ? {
              status: 200,
              body: publicAccessBlockXml(options.accountPublicAccessBlock),
            }
          : s3Error(
              404,
              "NoSuchPublicAccessBlockConfiguration",
              "The public access block configuration was not found",
            );
      }

      if (labels[0] === "s3") {
        const hostRegion: string = labels[1] || "";
        const segments: Array<string> = url.pathname.split("/").slice(1);
        const bucketName: string = decodeURIComponent(segments[0] || "");
        const key: string = segments
          .slice(1)
          .map((segment: string): string => {
            return decodeURIComponent(segment);
          })
          .join("/");
        const read: string = !bucketName
          ? "buckets"
          : segments.length > 1
            ? "object"
            : url.searchParams.get("list-type") === "2"
              ? "list"
              : BUCKET_SUBRESOURCES.find((name: string): boolean => {
                  return url.searchParams.has(name);
                }) || "unknown";
        // A PUT of a subresource writes it: "putPublicAccessBlock".
        const subresource: string =
          request.method === "PUT"
            ? `put${read.charAt(0).toUpperCase()}${read.slice(1)}`
            : read;

        s3Calls.push({
          bucket: bucketName,
          subresource,
          hostRegion,
          signedRegion: signed.region,
          account: caller,
          key,
          range: headerOf(request, "Range"),
          query,
          method: request.method,
          body: typeof request.body === "string" ? request.body : "",
          headers: headersOf(request),
        });

        // Signed for one Region and sent to another: S3 names the right one.
        if (signed.region !== hostRegion) {
          return s3Error(
            400,
            "AuthorizationHeaderMalformed",
            `The authorization header is malformed; the region '${signed.region}' is wrong; expecting '${hostRegion}'`,
            `<Region>${hostRegion}</Region>`,
          );
        }

        if (subresource === "buckets") {
          if (options.bucketListError) {
            return options.bucketListError;
          }

          const all: Array<FakeBucket> = options.buckets || [];
          const size: number = options.bucketPageSize || 1000;
          const offset: number =
            Number(url.searchParams.get("continuation-token") || "0") || 0;
          const page: Array<FakeBucket> = all.slice(offset, offset + size);
          const next: string =
            offset + size < all.length ? String(offset + size) : "";

          return {
            status: 200,
            body: `<?xml version="1.0" encoding="UTF-8"?>\n<ListAllMyBucketsResult ${S3_XMLNS}><Buckets>${page
              .map((bucket: FakeBucket): string => {
                return `<Bucket><Name>${bucket.name}</Name><CreationDate>2026-01-01T00:00:00.000Z</CreationDate>${
                  bucket.hideRegion
                    ? ""
                    : `<BucketRegion>${bucket.region}</BucketRegion>`
                }</Bucket>`;
              })
              .join(
                "",
              )}</Buckets><Owner><ID>${OWNER_CANONICAL_ID}</ID></Owner>${
              next ? `<ContinuationToken>${next}</ContinuationToken>` : ""
            }</ListAllMyBucketsResult>`,
          };
        }

        const bucket: FakeBucket | undefined = (options.buckets || []).find(
          (candidate: FakeBucket): boolean => {
            return candidate.name === bucketName;
          },
        );

        if (!bucket) {
          return s3Error(
            404,
            "NoSuchBucket",
            "The specified bucket does not exist",
          );
        }

        // GetBucketLocation answers anywhere; everything else at the bucket's own Region.
        if (subresource !== "location" && hostRegion !== bucket.region) {
          return s3Error(
            301,
            "PermanentRedirect",
            "The bucket you are attempting to access must be addressed using the specified endpoint. Please send all future requests to this endpoint.",
            `<Endpoint>s3.${bucket.region}.amazonaws.com</Endpoint><Bucket>${bucket.name}</Bucket>`,
          );
        }

        // A request that names the bucket's owner is refused for another account's bucket.
        const expectedOwner: string = headerOf(
          request,
          "x-amz-expected-bucket-owner",
        );

        if (expectedOwner && expectedOwner !== account) {
          return s3Error(403, "AccessDenied", "Access Denied");
        }

        const error: FakeResponse | undefined = bucket.errors?.[subresource];

        if (error) {
          return error;
        }

        if (subresource === "putPublicAccessBlock") {
          return putPublicAccessBlock(bucket, request);
        }

        if (subresource === "putVersioning") {
          return putVersioning(bucket, request);
        }

        if (subresource === "putOwnershipControls") {
          return putOwnershipControls(bucket, request);
        }

        const answer: FakeBytesResponse = bucketAnswer({
          bucket,
          subresource,
          key,
          url,
          request,
          buckets: options.buckets || [],
        });

        if (answer.bytes) {
          bytesOfAnswer.set(request, answer.bytes);
        }

        return answer;
      }

      /*
       * The Savings Plans API (REST-JSON): one global endpoint, signed for
       * us-east-1, the action in the path.
       */
      if (labels[0] === "savingsplans") {
        costCalls.push({
          service: "savingsplans",
          action: url.pathname.replace(/^\//, ""),
          region: signed.region,
          body: bodyOf(request),
        });

        if (options.savingsPlansDescribeError) {
          return options.savingsPlansDescribeError;
        }

        return json({
          savingsPlans: (options.savingsPlansDescribed ||
            []) as unknown as JSONValue,
        });
      }

      // OpenSearch Service and EFS, at their Region.
      const service: string = labels[0] || "";
      const region: string = labels[1] || "";
      const fakeRegion: FakeRegion | undefined = options.regions[region];

      // AppSync's GraphQL APIs, over its REST API.
      if (service === "appsync") {
        const query: JSONObject = {};

        url.searchParams.forEach((value: string, name: string) => {
          query[name] = value;
        });
        listingCalls.push({
          action: "appsync:ListGraphqlApis",
          region,
          body: query,
        });

        if (!fakeRegion) {
          return {
            status: 403,
            body: JSON.stringify({
              message: "The security token included in the request is invalid.",
            }),
          };
        }

        const failure: FakeResponse | undefined =
          fakeRegion.listingErrors?.["appsync:ListGraphqlApis"];

        return failure || json({ graphqlApis: fakeRegion.appSyncApis || [] });
      }

      // EKS's clusters, over its REST API.
      if (service === "eks") {
        eksCalls.push({ region, path: url.pathname });

        if (!fakeRegion) {
          return {
            status: 403,
            body: JSON.stringify({
              message: "The security token included in the request is invalid.",
            }),
          };
        }

        if (fakeRegion.eksError) {
          return fakeRegion.eksError;
        }

        const clusters: Array<JSONObject> = fakeRegion.eksClusters || [];

        if (url.pathname === "/clusters") {
          const offset: number =
            Number(url.searchParams.get("nextToken") || "0") || 0;
          const size: number =
            Number(url.searchParams.get("maxResults") || "100") || 100;
          const next: string =
            offset + size < clusters.length ? String(offset + size) : "";

          return json({
            clusters: clusters
              .slice(offset, offset + size)
              .map((cluster: JSONObject): string => {
                return String(cluster["name"]);
              }),
            ...(next ? { nextToken: next } : {}),
          });
        }

        const name: string = decodeURIComponent(
          url.pathname.replace(/^\/clusters\//, ""),
        );
        const cluster: JSONObject | undefined = clusters.find(
          (candidate: JSONObject): boolean => {
            return candidate["name"] === name;
          },
        );

        return cluster
          ? json({ cluster })
          : {
              status: 404,
              body: JSON.stringify({
                message: `No cluster found for name: ${name}.`,
              }),
            };
      }

      const action: string =
        service === "es"
          ? request.method === "POST"
            ? "DescribeDomains"
            : "ListDomainNames"
          : "DescribeFileSystems";

      dataCalls.push({ service, action, region, account: caller });

      if (!fakeRegion) {
        // An opt-in Region the account has not enabled, in REST-JSON's words.
        return {
          status: 403,
          body: JSON.stringify({
            message: "The security token included in the request is invalid.",
          }),
        };
      }

      const error: FakeResponse | undefined =
        fakeRegion.dataErrors?.[`${service}:${action}`];

      if (error) {
        return error;
      }

      if (service === "es" && action === "ListDomainNames") {
        return json({
          DomainNames: (fakeRegion.openSearchDomains || []).map(
            (domain: JSONObject): JSONValue => {
              return {
                DomainName: domain["DomainName"]!,
                EngineType: "OpenSearch",
              };
            },
          ),
        });
      }

      if (service === "es") {
        const wanted: Array<string> = (bodyOf(request)["DomainNames"] ||
          []) as Array<string>;

        return json({
          DomainStatusList: (fakeRegion.openSearchDomains || []).filter(
            (domain: JSONObject): boolean => {
              return wanted.includes(String(domain["DomainName"]));
            },
          ),
        });
      }

      if (service === "elasticfilesystem") {
        return json({ FileSystems: fakeRegion.fileSystems || [] });
      }

      return awsError(400, "UnknownOperationException");
    },
  };

  const api: FakeProviderApi = createFakeProviderApi([route, restRoute]);

  /*
   * The production transport's keepBodyBytes: a request that keeps them
   * gets the body's own bytes as bodyBytes - an object's as stored, any
   * other answer's text as UTF-8 - and one that does not gets text alone.
   */
  const transport: LlmConnectorTransport = async (
    request: DataSourceHttpRequest,
  ): Promise<DataSourceHttpResponse> => {
    const response: DataSourceHttpResponse = await api.transport(request);

    if (!request.keepBodyBytes) {
      return response;
    }

    return {
      ...response,
      bodyBytes:
        bytesOfAnswer.get(request) || Buffer.from(response.bodyText, "utf8"),
    };
  };

  return {
    ...api,
    transport,
    cloudWatchCalls,
    listingCalls,
    stsCalls,
    taggingCalls,
    cloudControlCalls,
    beanstalkCalls,
    classicLoadBalancerCalls,
    targetGroupAttributeCalls,
    networkInterfaceCalls,
    natGatewayCalls,
    eksCalls,
    organizationsCalls,
    assumedRoles,
    cloudTrailCalls,
    healthCalls,
    costCalls,
    expiredSignatures,
    s3Calls,
    dataCalls,
    iamCalls,
  };
}
