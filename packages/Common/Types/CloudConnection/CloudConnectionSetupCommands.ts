import Crypto from "../../Utils/Crypto";
import { CloudProvider } from "../Cloud/CloudPlatform";
import BadDataException from "../Exception/BadDataException";
import { JSONObject } from "../JSON";
import {
  CloudConnectionAuthMethod,
  CloudConnectionDataSecurityLevel,
  CloudConnectionDataSecurityResponse,
  CloudConnectionSecurityCaseChecks,
  CloudConnectionWafBlocklist,
  DATA_SECURITY_FIELD_KEY,
  DATA_SECURITY_RESPONSE_FIELD_KEY,
  READ_SCOPE_FIELD_KEY,
  SAVINGS_ACTIONS_FIELD_KEY,
  SECURITY_CASE_CHECKS_FIELD_KEY,
  WAF_BLOCKLIST_FIELD_KEY,
  doesCloudConnectionWafBlocklistAddRule,
  getCloudConnectionDataSecurityLevel,
  getCloudConnectionSavingsActions,
  getCloudConnectionWafBlocklist,
  isCloudConnectionDataSecurityResponseOn,
  isCloudConnectionSavingsActionsOn,
  isCloudConnectionSecurityCaseChecksOn,
  isCloudConnectionWafBlocklistOn,
} from "./CloudConnectionCatalog";
import { CloudSavingsActionsAccess } from "../Cloud/CloudSavingsAction";
import {
  AWS_SAVINGS_ACTIONS_GROUP_NAME,
  AWS_SAVINGS_ACTIONS_POLICY_NAME,
  GCP_SAVINGS_ACTIONS_ROLE_ID,
  getAwsSavingsActionsPolicy,
  getAwsSavingsActionsPolicyDocument,
  getAzureSavingsActionsRoleLines,
  getGcpSavingsActionsRoleLines,
} from "./CloudSavingsActionsAccess";
import { getAzureWafBlocklistRoleLines } from "./AzureWafBlocklist";
import {
  GCP_CLOUD_ARMOR_BLOCKLIST_ROLE_ID,
  getGcpCloudArmorBlocklistRoleLines,
} from "./CloudArmorBlocklist";

/*
 * THE ONE COMMAND EACH CLOUD'S SETUP STEP SHOWS.
 *
 * Connecting a cloud takes one paste: the customer opens their cloud's own
 * browser terminal (AWS CloudShell, Azure Cloud Shell, Google Cloud Shell),
 * runs the command shown, and pastes back what it printed. Each command
 * creates access that can only read - metrics, the resources and how they
 * are configured, what changed, the provider's health events, and, while
 * OneUptime AI investigates, a resource's live status, recent events and
 * quotas - and nothing more than a connection uses. OneUptime reads no
 * data or secrets with it but for one thing: a resource's log lines, which
 * can hold data, and which it reads only for an account whose AI log
 * reading someone turned on.
 *
 *   - AWS, IAM role: a role trusting this OneUptime's AWS account with an
 *     external id only this project's connections use, with an inline
 *     read-only policy (AWS_READ_ONLY_ACTION_GROUPS). Prints the role's ARN.
 *     For a whole organization, the same role in every account through a
 *     CloudFormation StackSet of this project's own, and in the management
 *     account itself - the one role that may also list the organization's
 *     accounts (AWS_ORGANIZATION_ACTION_GROUP).
 *   - AWS, access key: a user with the same policy, and an access key.
 *     Prints the key.
 *   - Azure: an app registration (service principal) with the built-in
 *     Monitoring Reader role on the current subscription - or on the
 *     tenant's root management group, for every subscription. Prints its
 *     app id, password, tenant and when the password expires.
 *   - Google Cloud: a service account with the built-in Monitoring Viewer,
 *     Cloud Asset Viewer, Logs Viewer and Service Health Viewer roles on the
 *     current project - or on its organization, for every project - and a
 *     JSON key. Prints the key.
 *
 * Each can be run again: a role, a user or a service account that is
 * already there is updated, not duplicated.
 *
 * Data Security's access is opt-in, per connection (the dataSecurity
 * setting, CloudConnectionDataSecurityLevel), and added by the same command
 * only when it is asked for - with it off, every command is exactly the
 * one described above. See "DATA SECURITY'S OPT-IN ACCESS" below. So are
 * the writes a command grants, each on a setting of its own: closing a
 * data store's exposure (dataSecurityResponse, "DATA SECURITY RESPONSE"
 * below), and keeping the blocklist's IP sets and rule in AWS WAF
 * (wafBlocklist, "THE BLOCKLIST IN AWS WAF" below), and acting on the
 * savings an owner approves (savingsActions, CloudSavingsActionsAccess).
 * And so is what a security case reads of the IAM users an attack changed
 * (securityCaseChecks, "SECURITY CASE CHECKS" below).
 *
 * The dashboard shows these, written from the settings its form holds
 * (getCloudConnectionCommandSettings, read as the server reads them), so
 * the command a person runs grants what they picked: no more, no less. The
 * docs page shows the same ones (CloudConnectDocsFacts holds them equal),
 * and the server checks that a role to assume carries this project's
 * external id.
 */

// What every resource OneUptime creates in a customer's cloud is called.
export const CLOUD_CONNECTION_READ_ONLY_NAME: string = "OneUptimeReadOnly";
export const GCP_SERVICE_ACCOUNT_ID: string = "oneuptime-read-only";

/*
 * Whom one command gives access: the account the shell is in, or every
 * account of its organization (an AWS Organization, an Azure tenant, a
 * Google Cloud organization).
 */
export enum CloudConnectionSetupScope {
  Account = "account",
  Organization = "organization",
}

export interface AwsReadOnlyActionGroup {
  // What OneUptime reads with them, in the reader's words.
  purpose: string;
  actions: Array<string>;
}

/*
 * The one group that reads data: a resource's recent log lines, which can
 * hold anything an application logs. OneUptime reads them only while it
 * investigates an account whose AI log reading someone turned on; until
 * then its read-logs live read is off, and these two actions go unused.
 */
export const AWS_LOG_READ_ACTION_GROUP: AwsReadOnlyActionGroup = {
  purpose: "Read log lines, only when you let AI read an account's logs",
  actions: ["logs:DescribeLogGroups", "logs:FilterLogEvents"],
};

/*
 * Every AWS action a connection uses, by what it is for. Each reads, and
 * none writes. None reads data (an object, a row, a message) or a secret
 * store, but for the log lines of AWS_LOG_READ_ACTION_GROUP. Configuration
 * is what a team wrote into it, though: a Lambda function's and a task
 * definition's environment variables come with theirs.
 *
 * Listing a resource type through Cloud Control calls that service's own
 * List or Describe action as the role, which is why those are here. The
 * groups after the health events are the live reads an investigation
 * makes (the cloud catalog's describe, recent-events, quota-usage and
 * read-logs), which run on the server through this connection.
 */
export const AWS_READ_ONLY_ACTION_GROUPS: Array<AwsReadOnlyActionGroup> = [
  {
    purpose: "Find the resources that report metrics, and read their metrics",
    actions: ["cloudwatch:GetMetricData", "cloudwatch:ListMetrics"],
  },
  {
    purpose: "Name each resource and read its tags",
    actions: ["tag:GetResources", "iam:ListAccountAliases"],
  },
  {
    purpose:
      "List every resource and how it is configured, through Cloud Control",
    actions: [
      "cloudformation:ListResources",
      "ec2:DescribeInstances",
      "ec2:DescribeVolumes",
      "ec2:DescribeVpcs",
      "ec2:DescribeSubnets",
      "ec2:DescribeSecurityGroups",
      "ec2:DescribeNatGateways",
      /*
       * The account's Elastic IPs (#10504), and through them the public
       * addresses of its NAT gateways: the addresses its own traffic leaves
       * from, which the blocklist never blocks.
       */
      "ec2:DescribeAddresses",
      /*
       * The network interfaces Elastic Load Balancing reaches targets from
       * (#11492, #11495): an Application Load Balancer's private addresses,
       * which Security Events trusts as its own, and a Network Load
       * Balancer's, which it never trusts while it passes on what a client
       * wrote. Read filtered to the load balancers' own; a role set up
       * before reads everything else as it did.
       */
      "ec2:DescribeNetworkInterfaces",
      "autoscaling:DescribeAutoScalingGroups",
      /*
       * Every Describe of Elastic Load Balancing: its load balancers, their
       * attributes, listeners and tags, its target groups and their health.
       * Each reads how a load balancer is set up, and none reads a
       * certificate's key. One entry rather than six keeps the policy under
       * the 2,048 characters IAM allows an access key's user.
       */
      "elasticloadbalancing:Describe*",
      "ecs:ListClusters",
      "ecs:DescribeClusters",
      "ecs:ListServices",
      "ecs:DescribeServices",
      "eks:ListClusters",
      "eks:DescribeCluster",
      "lambda:ListFunctions",
      "rds:DescribeDBInstances",
      "rds:DescribeDBClusters",
      "elasticache:DescribeReplicationGroups",
      "sqs:ListQueues",
      "sqs:GetQueueAttributes",
      "sns:ListTopics",
      "sns:GetTopicAttributes",
      "sns:ListSubscriptionsByTopic",
      "dynamodb:ListTables",
      "dynamodb:DescribeTable",
      "kinesis:ListStreams",
      "kinesis:DescribeStreamSummary",
      "states:ListStateMachines",
      "states:DescribeStateMachine",
      "cloudfront:ListDistributions",
      "elasticfilesystem:DescribeFileSystems",
      "es:ListDomainNames",
      "es:DescribeDomains",
      "apprunner:ListServices",
      "apprunner:DescribeService",
      // Elastic Beanstalk's own list, which names each environment's ARN.
      "elasticbeanstalk:DescribeEnvironments",
      /*
       * The services' own lists of the types read since #9567, so each is
       * on the account's page before it reports a metric (#9692): a web
       * ACL's (and its metric name, which only GetWebACL says), a
       * firewall's, an accelerator's, a user pool's, a GraphQL API's and an
       * endpoint's. A role made before reads everything else as it did.
       */
      "wafv2:ListWebACLs",
      "wafv2:GetWebACL",
      "network-firewall:ListFirewalls",
      "globalaccelerator:ListAccelerators",
      "cognito-idp:ListUserPools",
      "appsync:ListGraphqlApis",
      "sagemaker:ListEndpoints",
      "apigateway:GET",
    ],
  },
  {
    purpose: "Read what changed: the account's management events",
    actions: ["cloudtrail:LookupEvents"],
  },
  /*
   * DescribeEvents and DescribeEventDetails, as one entry: every action it
   * also grants (DescribeEventTypes, DescribeEventAggregates and the
   * organization's own, which answer only a management account with
   * organizational view on) reads AWS Health's events and nothing else.
   * One entry rather than two kept the access key's user under its 2,048
   * characters when ec2:DescribeAddresses joined the policy (#10504).
   */
  {
    purpose: "Read AWS's own health events for the account",
    actions: ["health:DescribeEvent*"],
  },
  /*
   * What the account costs and how to spend less: Cost Explorer's daily
   * costs, billed, amortized and net ($0.01 a request, a few requests
   * twice a day) - each resource's too, for a connection that turns Costs
   * per resource on - how much of them its Savings Plans and Reserved
   * Instances cover and how much of those is used, and each plan and
   * reservation with its own use (#11011: a few requests a day); the
   * Savings Plans bought, queued ones included (free); and Cost
   * Optimization Hub's recommendations with what each commitment it
   * suggests would buy (free).
   *
   * Each Cost Explorer family is granted by its prefix - GetCostAndUsage*,
   * GetSavingsPlans*, GetReservation* - all of them reads: the access
   * key's user holds its inline policy to IAM's 2,048 characters, and the
   * names written out one by one no longer fit beside the rest.
   */
  {
    purpose: "Read what the account costs, from Cost Explorer",
    actions: [
      "ce:GetCostAndUsage*",
      "ce:GetSavingsPlans*",
      "ce:GetReservation*",
      "savingsplans:DescribeSavingsPlans",
    ],
  },
  {
    purpose: "Read the ways to spend less, from Cost Optimization Hub",
    actions: [
      "cost-optimization-hub:ListRecommendations",
      "cost-optimization-hub:GetRecommendation",
    ],
  },
  {
    purpose:
      "Read a resource's live status and recent events during an investigation",
    actions: [
      "rds:DescribeEvents",
      "autoscaling:DescribeScalingActivities",
      "ec2:DescribeInstanceStatus",
      "ecs:DescribeTaskDefinition",
      "lambda:GetFunctionConfiguration",
      "lambda:GetFunctionConcurrency",
      "lambda:GetAlias",
    ],
  },
  {
    purpose: "Read the account's quotas during an investigation",
    actions: ["servicequotas:ListServiceQuotas"],
  },
  AWS_LOG_READ_ACTION_GROUP,
];

/*
 * What only the organization's management account's role may do besides:
 * list the accounts the other roles are in. Never in an account's own
 * role, nor in the roles the StackSet puts in every member account.
 */
export const AWS_ORGANIZATION_ACTION_GROUP: AwsReadOnlyActionGroup = {
  purpose: "List the organization's accounts, from its management account",
  actions: ["organizations:ListAccounts"],
};

export const AWS_READ_ONLY_ACTIONS: Array<string> =
  AWS_READ_ONLY_ACTION_GROUPS.flatMap(
    (group: AwsReadOnlyActionGroup): Array<string> => {
      return group.actions;
    },
  );

/*
 * Whether an action is one of those granted, the way IAM reads a policy:
 * case aside, and with a `*` in a granted action standing for any run of
 * characters ("elasticloadbalancing:Describe*" grants
 * "elasticloadbalancing:DescribeTargetHealth").
 */
export function isAwsActionGranted(
  action: string,
  granted: ReadonlyArray<string> = AWS_READ_ONLY_ACTIONS,
): boolean {
  const wanted: string = action.trim().toLowerCase();

  return granted.some((entry: string): boolean => {
    const pattern: string = entry.trim().toLowerCase();

    if (!pattern.includes("*")) {
      return pattern === wanted;
    }

    const parts: Array<string> = pattern.split("*");
    let position: number = 0;

    for (let index: number = 0; index < parts.length; index++) {
      const part: string = parts[index]!;

      if (index === 0) {
        if (!wanted.startsWith(part)) {
          return false;
        }

        position = part.length;
        continue;
      }

      if (index === parts.length - 1) {
        return wanted.length - part.length >= position && wanted.endsWith(part);
      }

      const found: number = wanted.indexOf(part, position);

      if (found < 0) {
        return false;
      }

      position = found + part.length;
    }

    return true;
  });
}

/*
 * Actions allowed only on some resources. API Gateway's reads are one
 * action for every path, so it is allowed on the APIs' own definitions
 * only - never on /apikeys, which can return a key's value.
 *
 * One pattern a kind of API: /restapis* is /restapis and every path under
 * it, as /restapis and /restapis/* were, since no other path of API
 * Gateway's starts with /restapis (nor with /apis). The access key's user
 * holds this policy inline, where IAM allows 2,048 characters in all:
 * with Cost Explorer's commitment reads and Elastic Beanstalk's list, the
 * four patterns took it to 2,070.
 */
export const AWS_SCOPED_READ_RESOURCES: Record<string, Array<string>> = {
  "apigateway:GET": [
    "arn:aws:apigateway:*::/restapis*",
    "arn:aws:apigateway:*::/apis*",
  ],
};

/*
 * The built-in roles Azure and Google Cloud connections are given. They
 * already cover an investigation's live reads: Monitoring Reader may read
 * every resource provider's settings, which takes in the Resource Manager
 * reads, Resource Health, the Activity Log, Compute usages and a
 * resource's Log Analytics query; the four Google Cloud roles take in
 * Cloud Asset's search, Logging's entries and Cloud Monitoring's time
 * series.
 */
export const AZURE_READ_ONLY_ROLE: string = "Monitoring Reader";
export const GCP_READ_ONLY_ROLE: string = "roles/monitoring.viewer";
export const GCP_INVENTORY_ROLE: string = "roles/cloudasset.viewer";
export const GCP_AUDIT_LOG_ROLE: string = "roles/logging.viewer";
export const GCP_SERVICE_HEALTH_ROLE: string = "roles/servicehealth.viewer";
export const GCP_READ_ONLY_ROLES: Array<string> = [
  GCP_READ_ONLY_ROLE,
  GCP_INVENTORY_ROLE,
  GCP_AUDIT_LOG_ROLE,
  GCP_SERVICE_HEALTH_ROLE,
];

/*
 * What a connection reads costs and the ways to spend less with. Azure:
 * Cost Management Reader on the same scope - Monitoring Reader already
 * reads Azure Advisor's recommendations. Google Cloud: BigQuery Job User,
 * to query the billing export (whose dataset a person gives the service
 * account BigQuery Data Viewer on, wherever it is), and the Recommender's
 * Compute Viewer, for the machine type and idle resource recommendations.
 */
export const AZURE_COST_ROLE: string = "Cost Management Reader";

/*
 * What lists a tenant's reservations and savings plans (#11011): each is a
 * tenant resource that takes no role from a subscription, so the app is
 * given its reader role at the tenant's provider scope. Only a Global
 * Administrator with elevated access may grant one there, so the command
 * tries and, when refused, says how to grant it later - the rest of the
 * connection works without it, and Cloud > Spend > Commitments says what is
 * missing.
 */
export const AZURE_COMMITMENT_READER_ROLES: ReadonlyArray<{
  role: string;
  scope: string;
}> = [
  { role: "Reservations Reader", scope: "/providers/Microsoft.Capacity" },
  {
    role: "Savings plan Reader",
    scope: "/providers/Microsoft.BillingBenefits",
  },
];

export function getAzureCommitmentRoleLines(): Array<string> {
  return AZURE_COMMITMENT_READER_ROLES.map(
    (entry: { role: string; scope: string }): string => {
      return `az role assignment create --assignee "$APP" --role "${entry.role}" --scope "${entry.scope}" > /dev/null 2>&1 || echo "${entry.role} was not granted: a Global Administrator with elevated access can run this line again to list reservations and savings plans." >&2`;
    },
  );
}
export const GCP_COST_QUERY_ROLE: string = "roles/bigquery.jobUser";
export const GCP_RECOMMENDER_ROLE: string = "roles/recommender.computeViewer";
export const GCP_COST_ROLES: Array<string> = [
  GCP_COST_QUERY_ROLE,
  GCP_RECOMMENDER_ROLE,
];

/*
 * The Google Cloud APIs the blocklist calls in Cloud Armor (#10349):
 * security policies are Compute Engine's, address groups Network
 * Security's.
 */
export const GCP_CLOUD_ARMOR_BLOCKLIST_SERVICES: Array<string> = [
  "compute.googleapis.com",
  "networksecurity.googleapis.com",
];

// The Google Cloud APIs a connection calls, turned on by the command.
export const GCP_SERVICES: Array<string> = [
  "monitoring.googleapis.com",
  "cloudasset.googleapis.com",
  "logging.googleapis.com",
  "cloudresourcemanager.googleapis.com",
  "servicehealth.googleapis.com",
  "bigquery.googleapis.com",
  "recommender.googleapis.com",
];

/*
 * DATA SECURITY'S OPT-IN ACCESS: what each level adds to a cloud's command.
 *
 *   - "configuration": how every data store is set up - who can reach it,
 *     how it is encrypted, backed up, logged and copied. Still no data and
 *     no secret.
 *       AWS: a second inline policy, OneUptimeDataSecurity, with exactly
 *       the read actions the data security reader calls
 *       (AWS_DATA_SECURITY_CONFIGURATION_ACTIONS).
 *       Azure: nothing more. Monitoring Reader's wildcard read action
 *       reads every resource's configuration through Azure Resource
 *       Manager.
 *       Google Cloud: nothing more. Cloud Asset Viewer reads every
 *       resource's configuration and IAM policy.
 *   - "content": that, and samples of what the stores hold, to find
 *     sensitive data in them.
 *       AWS: the same policy, with s3:ListBucket and s3:GetObject on every
 *       bucket, and kms:Decrypt only as S3 asks for it (an object
 *       encrypted with a KMS key).
 *       Azure: Storage Blob Data Reader, on the same scope.
 *       Google Cloud: Storage Object Viewer and BigQuery Data Viewer, and
 *       the BigQuery API turned on.
 *
 * Choosing a lower level later and running the command again replaces the
 * AWS policy with the lower one; "off" adds nothing, so it leaves what an
 * earlier command granted until it is removed (aws iam delete-role-policy
 * --policy-name OneUptimeDataSecurity).
 */

export const AWS_DATA_SECURITY_POLICY_NAME: string = "OneUptimeDataSecurity";

/*
 * Every AWS action the data security reader calls (AwsDataSecurityReader),
 * by what it is for. Each reads a setting; none reads data or writes - the
 * credential report IAM makes on request holds dates and flags, never a
 * secret. A few are in the read-only policy too: this one stands on its
 * own.
 * organizations:ListAccounts, which an organization's read also calls,
 * stays in the management account's role alone.
 */
export const AWS_DATA_SECURITY_CONFIGURATION_ACTION_GROUPS: Array<AwsReadOnlyActionGroup> =
  [
    {
      purpose:
        "List the buckets, and read who can reach each one and how it is encrypted, versioned, logged, copied and tagged",
      actions: [
        "s3:ListAllMyBuckets",
        "s3:GetBucketLocation",
        "s3:GetBucketPolicyStatus",
        "s3:GetBucketPublicAccessBlock",
        "s3:GetAccountPublicAccessBlock",
        "s3:GetBucketAcl",
        "s3:GetBucketPolicy",
        "s3:GetEncryptionConfiguration",
        "s3:GetBucketVersioning",
        "s3:GetBucketLogging",
        "s3:GetBucketOwnershipControls",
        "s3:GetReplicationConfiguration",
        "s3:GetBucketTagging",
      ],
    },
    {
      purpose:
        "Read how the databases are reached, encrypted and backed up, and whom their manual snapshots are shared with",
      actions: [
        "rds:DescribeDBInstances",
        "rds:DescribeDBClusters",
        "rds:DescribeDBSnapshots",
        "rds:DescribeDBSnapshotAttributes",
        "rds:DescribeDBClusterSnapshots",
        "rds:DescribeDBClusterSnapshotAttributes",
        "dynamodb:ListTables",
        "dynamodb:DescribeTable",
        "dynamodb:DescribeContinuousBackups",
        "redshift:DescribeClusters",
        "redshift:DescribeLoggingStatus",
      ],
    },
    {
      purpose:
        "Read how the search domains, caches and file systems are set up",
      actions: [
        "es:ListDomainNames",
        "es:DescribeDomains",
        "elasticache:DescribeReplicationGroups",
        "elasticfilesystem:DescribeFileSystems",
      ],
    },
    {
      purpose: "Tell AWS's own keys (alias/aws/...) from the keys you manage",
      actions: ["kms:ListAliases"],
    },
    {
      purpose:
        "Read which users and roles reach each bucket and table through their own IAM policies, who may assume each role, and when each was last used",
      actions: [
        "iam:GetAccountAuthorizationDetails",
        "iam:GenerateCredentialReport",
        "iam:GetCredentialReport",
      ],
    },
  ];

export const AWS_DATA_SECURITY_CONFIGURATION_ACTIONS: Array<string> =
  AWS_DATA_SECURITY_CONFIGURATION_ACTION_GROUPS.flatMap(
    (group: AwsReadOnlyActionGroup): Array<string> => {
      return group.actions;
    },
  );

// What "content" adds: reading objects, and the KMS key they are encrypted with.
export const AWS_DATA_SECURITY_CONTENT_ACTIONS: Array<string> = [
  "s3:ListBucket",
  "s3:GetObject",
  "kms:Decrypt",
];

// Where each content action is allowed: buckets, their objects, any key.
export const AWS_DATA_SECURITY_CONTENT_RESOURCES: Record<string, string> = {
  "s3:ListBucket": "arn:aws:s3:::*",
  "s3:GetObject": "arn:aws:s3:::*/*",
  "kms:Decrypt": "*",
};

/*
 * kms:Decrypt only when S3 asks for it, reading an object encrypted with a
 * KMS key: never a direct decrypt of anything else the key protects.
 */
export const AWS_DATA_SECURITY_KMS_CONDITION: Record<
  string,
  Record<string, string>
> = {
  StringLike: { "kms:ViaService": "s3.*.amazonaws.com" },
};

/*
 * Azure: "configuration" needs nothing beyond Monitoring Reader (its
 * wildcard read action covers every Azure Resource Manager read);
 * "content" adds the built-in role that reads blobs.
 */
export const AZURE_DATA_SECURITY_CONTENT_ROLE: string =
  "Storage Blob Data Reader";

/*
 * Google Cloud: "configuration" needs nothing beyond the roles above
 * (Cloud Asset Viewer reads IAM policies and resource data); "content"
 * adds these roles and the API they read through.
 */
export const GCP_DATA_SECURITY_CONTENT_ROLES: Array<string> = [
  "roles/storage.objectViewer",
  "roles/bigquery.dataViewer",
];
export const GCP_DATA_SECURITY_CONTENT_SERVICES: Array<string> = [
  "bigquery.googleapis.com",
];

function isDataSecurityOn(
  level: CloudConnectionDataSecurityLevel | undefined,
): boolean {
  return level === "configuration" || level === "content";
}

export interface AwsPolicyStatement {
  Effect: string;
  Action: Array<string>;
  Resource: string | Array<string>;
  Condition?: Record<string, Record<string, string>> | undefined;
}

/*
 * The data security policy for a level, or null when it is off: the
 * configuration reads on every resource, and - for content - each content
 * action on its own resources, kms:Decrypt with its condition.
 */
export function getAwsDataSecurityPolicy(
  level: CloudConnectionDataSecurityLevel | undefined,
): { Version: string; Statement: Array<AwsPolicyStatement> } | null {
  if (!isDataSecurityOn(level)) {
    return null;
  }

  return {
    Version: "2012-10-17",
    Statement: [
      {
        Effect: "Allow",
        Action: [...AWS_DATA_SECURITY_CONFIGURATION_ACTIONS],
        Resource: "*",
      },
      ...(level === "content"
        ? AWS_DATA_SECURITY_CONTENT_ACTIONS.map(
            (action: string): AwsPolicyStatement => {
              return {
                Effect: "Allow",
                Action: [action],
                Resource: AWS_DATA_SECURITY_CONTENT_RESOURCES[action]!,
                ...(action === "kms:Decrypt"
                  ? { Condition: AWS_DATA_SECURITY_KMS_CONDITION }
                  : {}),
              };
            },
          )
        : []),
    ],
  };
}

// The policy as the commands write it; "" when data security is off.
export function getAwsDataSecurityPolicyDocument(
  level: CloudConnectionDataSecurityLevel | undefined,
): string {
  const policy: ReturnType<typeof getAwsDataSecurityPolicy> =
    getAwsDataSecurityPolicy(level);

  return policy ? JSON.stringify(policy) : "";
}

/*
 * DATA SECURITY RESPONSE: the one write any command grants, on its own
 * setting (dataSecurityResponse) and only when it is "block" - Security
 * Operations playbooks closing a data store's exposure, each run approved
 * by a person unless the playbook says otherwise (AwsDataSecurityResponse).
 * Nothing it grants deletes, reads data, or changes who may sign in.
 *
 *   AWS: a third inline policy, OneUptimeDataSecurityResponse: read and
 *     turn on a bucket's Block Public Access, versioning and Bucket owner
 *     enforced ownership; read and narrow whom an RDS manual snapshot is
 *     shared with; read and turn on a DynamoDB table's point-in-time
 *     recovery.
 *   Azure: a custom role, OneUptime Data Security Response, that reads and
 *     updates storage accounts' settings (public blob access, secure
 *     transfer) and their blob services' (soft delete) on the same scope -
 *     never their keys.
 *   Google Cloud: a custom role, oneuptimeDataSecurityResponse, that reads
 *     and updates buckets' settings (public access prevention, uniform
 *     access, versioning), on the project or organization the command
 *     targets.
 */
export const AWS_DATA_SECURITY_RESPONSE_POLICY_NAME: string =
  "OneUptimeDataSecurityResponse";

export const AWS_DATA_SECURITY_RESPONSE_ACTIONS: Array<string> = [
  "s3:GetBucketPublicAccessBlock",
  "s3:PutBucketPublicAccessBlock",
  "s3:GetBucketVersioning",
  "s3:PutBucketVersioning",
  "s3:GetBucketOwnershipControls",
  "s3:PutBucketOwnershipControls",
  "rds:DescribeDBSnapshotAttributes",
  "rds:DescribeDBClusterSnapshotAttributes",
  "rds:ModifyDBSnapshotAttribute",
  "rds:ModifyDBClusterSnapshotAttribute",
  "dynamodb:DescribeContinuousBackups",
  "dynamodb:UpdateContinuousBackups",
];

export const AZURE_DATA_SECURITY_RESPONSE_ROLE: string =
  "OneUptime Data Security Response";

// Reading and updating a storage account's settings and its blob service's; never listKeys.
export const AZURE_DATA_SECURITY_RESPONSE_ACTIONS: Array<string> = [
  "Microsoft.Storage/storageAccounts/read",
  "Microsoft.Storage/storageAccounts/write",
  "Microsoft.Storage/storageAccounts/blobServices/read",
  "Microsoft.Storage/storageAccounts/blobServices/write",
];

export const GCP_DATA_SECURITY_RESPONSE_ROLE_ID: string =
  "oneuptimeDataSecurityResponse";

export const GCP_DATA_SECURITY_RESPONSE_PERMISSIONS: Array<string> = [
  "storage.buckets.get",
  "storage.buckets.update",
];

// The response policy, or null when the setting is not "block".
export function getAwsDataSecurityResponsePolicy(
  response: CloudConnectionDataSecurityResponse | undefined,
): { Version: string; Statement: Array<AwsPolicyStatement> } | null {
  if (!isCloudConnectionDataSecurityResponseOn(response)) {
    return null;
  }

  return {
    Version: "2012-10-17",
    Statement: [
      {
        Effect: "Allow",
        Action: [...AWS_DATA_SECURITY_RESPONSE_ACTIONS],
        Resource: "*",
      },
    ],
  };
}

// The response policy as the commands write it; "" when it is off.
export function getAwsDataSecurityResponsePolicyDocument(
  response: CloudConnectionDataSecurityResponse | undefined,
): string {
  const policy: ReturnType<typeof getAwsDataSecurityResponsePolicy> =
    getAwsDataSecurityResponsePolicy(response);

  return policy ? JSON.stringify(policy) : "";
}

/*
 * Azure's custom role, as az role definition takes it: built by jq in the
 * shell, where the scope it may be assigned at ($SCOPE) is known.
 */
function getAzureResponseRoleLines(): Array<string> {
  const actions: string = AZURE_DATA_SECURITY_RESPONSE_ACTIONS.map(
    (action: string): string => {
      return `"${action}"`;
    },
  ).join(", ");

  return [
    `RESPONSE_ROLE=$(jq -n --arg scope "$SCOPE" '{Name: "${AZURE_DATA_SECURITY_RESPONSE_ROLE}", IsCustom: true, Description: "OneUptime: turn off public access to storage accounts, and turn on secure transfer and soft delete. Never lists their keys.", Actions: [${actions}], NotActions: [], AssignableScopes: [$scope]}')`,
    `az role definition create --role-definition "$RESPONSE_ROLE" > /dev/null 2>&1 || az role definition update --role-definition "$RESPONSE_ROLE" > /dev/null`,
    `az role assignment create --assignee "$APP" --role "${AZURE_DATA_SECURITY_RESPONSE_ROLE}" --scope "$SCOPE" > /dev/null`,
  ];
}

const EXTERNAL_ID_PREFIX: string = "oneuptime-";

// The hexadecimal digits of an external id, after its prefix.
export const AWS_EXTERNAL_ID_DIGITS: number = 32;

/*
 * An external id as every project's is written: "oneuptime-" and 32
 * lowercase hexadecimal digits. The project's own digits are its hash
 * (getAwsExternalIdForProject); the role check's are random
 * (AwsSts.probeRoleExternalId), so a trust policy that lets in any id of
 * this shape ("oneuptime-*") lets the check in too.
 */
export function formatAwsExternalId(digits: string): string {
  return `${EXTERNAL_ID_PREFIX}${digits
    .toLowerCase()
    .slice(0, AWS_EXTERNAL_ID_DIGITS)}`;
}

/*
 * The external id an AWS role trusts OneUptime with, for one project.
 *
 * AWS asks a third party that assumes customers' roles to use an external
 * id it chooses, unique per customer, so nobody can make it assume a role
 * that was made for someone else (the "confused deputy"). This one is
 * derived from the project and nothing a request carries: a connection is
 * always read with its own project's external id, so a role ARN copied
 * from another project fails to assume - its trust policy names a
 * different id. It is not a secret.
 *
 * Only AWS enforces it, and only for a role whose trust policy has the
 * condition (getAwsExternalIdCondition): OneUptime refuses a role without
 * it before reading anything through it (#10405).
 */
export function getAwsExternalIdForProject(projectId: string): string {
  return formatAwsExternalId(
    Crypto.getSha256Hash(
      `cloud-connection-aws-external-id:${projectId.trim().toLowerCase()}`,
    ),
  );
}

// The condition of a role's trust policy that holds OneUptime to one project's external id.
export function getAwsExternalIdCondition(externalId: string): {
  StringEquals: { "sts:ExternalId": string };
} {
  return { StringEquals: { "sts:ExternalId": externalId } };
}

/*
 * The condition as the trust policy the setup command writes has it,
 * `"Condition":{...}`: what a role made by hand is told to add.
 */
export function getAwsExternalIdConditionText(externalId: string): string {
  return `"Condition":${JSON.stringify(getAwsExternalIdCondition(externalId))}`;
}

/*
 * The role a project's command creates: one per project, so connecting one
 * AWS account to two projects makes two roles instead of one trusting only
 * the project that ran the command last.
 */
export function getAwsRoleNameForExternalId(externalId: string): string {
  return `${CLOUD_CONNECTION_READ_ONLY_NAME}-${getAwsExternalIdSuffix(externalId)}`;
}

/*
 * What tells one project's resources in an AWS account from another's: the
 * first eight hexadecimal digits of its external id, as its role's name
 * carries them ("OneUptimeReadOnly-1a2b3c4d") and its AWS WAF IP sets'
 * names do ("oneuptime-1a2b3c4d-block-ipv4").
 */
export function getAwsExternalIdSuffix(externalId: string): string {
  return externalId.startsWith(EXTERNAL_ID_PREFIX)
    ? externalId.slice(EXTERNAL_ID_PREFIX.length, EXTERNAL_ID_PREFIX.length + 8)
    : externalId.slice(0, 8);
}

/*
 * THE BLOCKLIST IN AWS WAF (#10344): what a connection whose "Block
 * addresses in AWS WAF" is on may do, on a setting of its own
 * (wafBlocklist) - the project's blocklist kept in IP sets of OneUptime's
 * own, and those sets blocked by a rule in the web ACLs picked on the
 * Blocklist page (Types/CloudConnection/AwsWafBlocklist says what each is
 * called and how its rule reads).
 *
 *   Both choices: a fourth inline policy, OneUptimeWafBlocklist, that lists
 *     the account's IP sets (wafv2:ListIPSets, which names no resource),
 *     reads, creates, updates and deletes the project's own IP sets - those
 *     named oneuptime-<the project's suffix>-, never another project's or
 *     the customer's - and reads the requests a web ACL's rules sampled
 *     (wafv2:GetSampledRequests), the evidence a case's block step shows.
 *   "rule" adds wafv2:UpdateWebACL, which writes a web ACL whole: on the
 *     web ACLs, and on every IP set, regex pattern set, rule group and
 *     managed rule set one may reference, since AWS checks the call against
 *     each resource the web ACL names, the customer's own included.
 *     OneUptime changes nothing in a web ACL but its own two rules.
 *   "code" leaves it out: the team adds the rule to the web ACL it keeps in
 *     Terraform or CloudFormation, and OneUptime reads it back
 *     (wafv2:GetWebACL, in the read-only policy already).
 *
 * The access key's user takes the policy through a group of the project's
 * own, OneUptimeWafBlocklist-<suffix>: its inline policies are full, and
 * the user is shared by every project connected with a key.
 *
 * "off" adds nothing, so it leaves what an earlier command granted until it
 * is removed (aws iam delete-role-policy --policy-name
 * OneUptimeWafBlocklist).
 */
export const AWS_WAF_BLOCKLIST_POLICY_NAME: string = "OneUptimeWafBlocklist";

// The project's own group the access key's user takes the policy through.
export function getAwsWafBlocklistGroupName(externalId: string): string {
  return `${AWS_WAF_BLOCKLIST_POLICY_NAME}-${getAwsExternalIdSuffix(externalId)}`;
}

/*
 * The start of the name of every IP set the project keeps in AWS WAF:
 * "oneuptime-1a2b3c4d". AWS WAF names allow letters, digits, "_" and "-".
 */
export function getAwsWafIpSetNamePrefix(externalId: string): string {
  return `oneuptime-${getAwsExternalIdSuffix(externalId)}`;
}

// Listing a scope's IP sets, which AWS checks against no resource.
export const AWS_WAF_BLOCKLIST_LIST_ACTIONS: Array<string> = [
  "wafv2:ListIPSets",
];

// What OneUptime does with its own IP sets.
export const AWS_WAF_BLOCKLIST_IP_SET_ACTIONS: Array<string> = [
  "wafv2:GetIPSet",
  "wafv2:CreateIPSet",
  "wafv2:UpdateIPSet",
  "wafv2:DeleteIPSet",
];

// The requests a web ACL's rules sampled: the evidence a block holds.
export const AWS_WAF_BLOCKLIST_EVIDENCE_ACTIONS: Array<string> = [
  "wafv2:GetSampledRequests",
];

// Only when OneUptime adds its rule itself.
export const AWS_WAF_BLOCKLIST_RULE_ACTIONS: Array<string> = [
  "wafv2:UpdateWebACL",
];

// Every action the blocklist's AWS WAF writes may call, by choice.
export function getAwsWafBlocklistActions(
  choice: CloudConnectionWafBlocklist | undefined,
): Array<string> {
  if (!isCloudConnectionWafBlocklistOn(choice)) {
    return [];
  }

  return [
    ...AWS_WAF_BLOCKLIST_LIST_ACTIONS,
    ...AWS_WAF_BLOCKLIST_IP_SET_ACTIONS,
    ...AWS_WAF_BLOCKLIST_EVIDENCE_ACTIONS,
    ...(doesCloudConnectionWafBlocklistAddRule(choice)
      ? AWS_WAF_BLOCKLIST_RULE_ACTIONS
      : []),
  ];
}

// The project's own IP sets, in every Region and scope ("regional", "global").
export function getAwsWafIpSetResource(externalId: string): string {
  return `arn:aws:wafv2:*:*:*/ipset/${getAwsWafIpSetNamePrefix(externalId)}-*/*`;
}

// Any web ACL, for its sampled requests and - "rule" - its update.
export const AWS_WAF_WEB_ACL_RESOURCE: string =
  "arn:aws:wafv2:*:*:*/webacl/*/*";

/*
 * What wafv2:UpdateWebACL is checked against: the web ACL, and everything
 * a web ACL may reference.
 */
export const AWS_WAF_WEB_ACL_UPDATE_RESOURCES: Array<string> = [
  AWS_WAF_WEB_ACL_RESOURCE,
  "arn:aws:wafv2:*:*:*/ipset/*/*",
  "arn:aws:wafv2:*:*:*/regexpatternset/*/*",
  "arn:aws:wafv2:*:*:*/rulegroup/*/*",
  "arn:aws:wafv2:*:*:*/managedruleset/*/*",
];

/*
 * The blocklist's policy for a choice, or null when it is off: a statement
 * for each kind of resource, so each action is allowed on what it needs
 * and no more.
 */
export function getAwsWafBlocklistPolicy(
  choice: CloudConnectionWafBlocklist | undefined,
  externalId: string,
): { Version: string; Statement: Array<AwsPolicyStatement> } | null {
  if (!isCloudConnectionWafBlocklistOn(choice)) {
    return null;
  }

  return {
    Version: "2012-10-17",
    Statement: [
      {
        Effect: "Allow",
        Action: [...AWS_WAF_BLOCKLIST_LIST_ACTIONS],
        Resource: "*",
      },
      {
        Effect: "Allow",
        Action: [...AWS_WAF_BLOCKLIST_IP_SET_ACTIONS],
        Resource: getAwsWafIpSetResource(externalId),
      },
      {
        Effect: "Allow",
        Action: [...AWS_WAF_BLOCKLIST_EVIDENCE_ACTIONS],
        Resource: AWS_WAF_WEB_ACL_RESOURCE,
      },
      ...(doesCloudConnectionWafBlocklistAddRule(choice)
        ? [
            {
              Effect: "Allow",
              Action: [...AWS_WAF_BLOCKLIST_RULE_ACTIONS],
              Resource: [...AWS_WAF_WEB_ACL_UPDATE_RESOURCES],
            },
          ]
        : []),
    ],
  };
}

// The blocklist's policy as the commands write it; "" when it is off.
export function getAwsWafBlocklistPolicyDocument(
  choice: CloudConnectionWafBlocklist | undefined,
  externalId: string,
): string {
  const policy: ReturnType<typeof getAwsWafBlocklistPolicy> =
    getAwsWafBlocklistPolicy(choice, externalId);

  return policy ? JSON.stringify(policy) : "";
}

/*
 * SECURITY CASE CHECKS (#10900, #11038, #11377): what a connection whose
 * "Security case checks" is on may read, on a setting of its own
 * (securityCaseChecks)
 * - exactly the reads the Fix step "Undo what changed on the account" makes
 * of an IAM user or role its case's CloudTrail events name, each a change
 * an attack can make (AttackAccountChanges):
 *
 *   iam:GetUser                    the user is still there (CreateUser)
 *   iam:ListAccessKeys             the key is still there and active
 *                                  (CreateAccessKey): its id and status,
 *                                  never its secret
 *   iam:GetLoginProfile            the user still has a console password
 *                                  (CreateLoginProfile): that one is set,
 *                                  never the password
 *   iam:ListAttachedUserPolicies   a managed policy is still attached
 *                                  (AttachUserPolicy)
 *   iam:ListUserPolicies           an inline policy is still there, by its
 *                                  name (PutUserPolicy)
 *   iam:GetUserPolicy              its document is still the one the attack
 *                                  wrote (#11377): a policy put back as it
 *                                  was is the attack's undone
 *   iam:ListGroupsForUser          the user is still in the group
 *                                  (AddUserToGroup)
 *   iam:ListMFADevices             the MFA device is still the user's
 *                                  (EnableMFADevice)
 *   iam:GetRole                    the role is still there (CreateRole),
 *                                  and whom its trust policy trusts now
 *                                  (UpdateAssumeRolePolicy)
 *   iam:ListAttachedRolePolicies   a managed policy is still attached to
 *                                  the role (AttachRolePolicy)
 *   iam:ListRolePolicies           the role's inline policy is still
 *                                  there, by its name (PutRolePolicy)
 *   iam:GetRolePolicy              and its document is still the attack's
 *                                  (#11377)
 *
 * A fifth inline policy, OneUptimeSecurityCaseChecks, on every resource:
 * each action acts on an IAM user or role and nothing else, so "*" grants
 * no more than every user's and role's ARN would, in every partition.
 * Nothing reads a secret, a managed policy's versions, a group's settings,
 * or anything IAM writes, and OneUptime never deletes or edits a user or a
 * role: the undoing is a person's. An inline policy's document says what
 * it grants, and only the policy an attack wrote is read. The access key's
 * user, whose inline policies are full, takes it through a group of the
 * same name, as it takes Data Security's.
 *
 * A connection set up before the role reads were added grants only the
 * user's, and one set up before the documents' reads (#11377) grants
 * neither document: its command, run again, grants them, and until it is
 * the step says to run it (CHECK_ACCOUNT_CHANGES_FACT_AWS_RUN_AGAIN).
 *
 * "off" adds nothing, so it leaves what an earlier command granted until
 * it is removed (aws iam delete-role-policy --policy-name
 * OneUptimeSecurityCaseChecks).
 */
export const AWS_SECURITY_CASE_CHECKS_POLICY_NAME: string =
  "OneUptimeSecurityCaseChecks";

// The group the access key's user takes the policy through.
export const AWS_SECURITY_CASE_CHECKS_GROUP_NAME: string =
  AWS_SECURITY_CASE_CHECKS_POLICY_NAME;

export const AWS_SECURITY_CASE_CHECKS_ACTIONS: ReadonlyArray<string> = [
  "iam:GetUser",
  "iam:ListAccessKeys",
  "iam:GetLoginProfile",
  "iam:ListAttachedUserPolicies",
  "iam:ListUserPolicies",
  "iam:GetUserPolicy",
  "iam:ListGroupsForUser",
  "iam:ListMFADevices",
  "iam:GetRole",
  "iam:ListAttachedRolePolicies",
  "iam:ListRolePolicies",
  "iam:GetRolePolicy",
];

// The policy, or null when Security case checks are off.
export function getAwsSecurityCaseChecksPolicy(
  choice: CloudConnectionSecurityCaseChecks | undefined,
): { Version: string; Statement: Array<AwsPolicyStatement> } | null {
  if (!isCloudConnectionSecurityCaseChecksOn(choice)) {
    return null;
  }

  return {
    Version: "2012-10-17",
    Statement: [
      {
        Effect: "Allow",
        Action: [...AWS_SECURITY_CASE_CHECKS_ACTIONS],
        Resource: "*",
      },
    ],
  };
}

// The policy as the commands write it; "" when it is off.
export function getAwsSecurityCaseChecksPolicyDocument(
  choice: CloudConnectionSecurityCaseChecks | undefined,
): string {
  const policy: ReturnType<typeof getAwsSecurityCaseChecksPolicy> =
    getAwsSecurityCaseChecksPolicy(choice);

  return policy ? JSON.stringify(policy) : "";
}

/*
 * The StackSet that puts the role in every account of an AWS Organization:
 * one per project, named like the project's role, so a second project that
 * connects the same organization adds its own roles instead of replacing
 * the first project's.
 */
export function getAwsOrganizationStackSetName(externalId: string): string {
  return getAwsRoleNameForExternalId(externalId);
}

/*
 * The read-only policy as an object, for the commands and the template.
 * An organization's management account's role (organization: true) may
 * also list the organization's accounts.
 */
export function getAwsReadOnlyPolicy(
  options: { organization?: boolean | undefined } = {},
): {
  Version: string;
  Statement: Array<{
    Effect: string;
    Action: Array<string>;
    Resource: string | Array<string>;
  }>;
} {
  const scoped: Array<string> = Object.keys(AWS_SCOPED_READ_RESOURCES);

  return {
    Version: "2012-10-17",
    Statement: [
      {
        Effect: "Allow",
        Action: [
          ...AWS_READ_ONLY_ACTIONS.filter((action: string): boolean => {
            return !scoped.includes(action);
          }),
          ...(options.organization
            ? AWS_ORGANIZATION_ACTION_GROUP.actions
            : []),
        ],
        Resource: "*",
      },
      ...scoped.map(
        (
          action: string,
        ): {
          Effect: string;
          Action: Array<string>;
          Resource: Array<string>;
        } => {
          return {
            Effect: "Allow",
            Action: [action],
            Resource: AWS_SCOPED_READ_RESOURCES[action]!,
          };
        },
      ),
    ],
  };
}

export function getAwsReadOnlyPolicyDocument(
  options: { organization?: boolean | undefined } = {},
): string {
  return JSON.stringify(getAwsReadOnlyPolicy(options));
}

export function getAwsTrustPolicyDocument(data: {
  trustedPrincipalArn: string;
  externalId: string;
}): string {
  return JSON.stringify({
    Version: "2012-10-17",
    Statement: [
      {
        Effect: "Allow",
        Principal: { AWS: data.trustedPrincipalArn },
        Action: "sts:AssumeRole",
        Condition: getAwsExternalIdCondition(data.externalId),
      },
    ],
  });
}

/*
 * The role and what it trusts are set first, once each, so the command
 * reads top to bottom - who may sign in, under which external id - and the
 * trust policy is written out once rather than in both of the calls that
 * use it.
 */
export function getAwsRoleSetupCommand(data: {
  trustedPrincipalArn: string;
  externalId: string;
  // The organization's management account's role: it also lists the accounts.
  organization?: boolean | undefined;
  // Data Security's policy beside the read-only one; none when off or absent.
  dataSecurity?: CloudConnectionDataSecurityLevel | undefined;
  // The response policy, a third; none unless "block".
  dataSecurityResponse?: CloudConnectionDataSecurityResponse | undefined;
  // The blocklist's AWS WAF policy, a fourth; none unless on.
  wafBlocklist?: CloudConnectionWafBlocklist | undefined;
  // Security case checks' IAM reads, a fifth; none unless on.
  securityCaseChecks?: CloudConnectionSecurityCaseChecks | undefined;
  // Savings actions' policy, a sixth; none unless on.
  savingsActions?: CloudSavingsActionsAccess | undefined;
}): string {
  const role: string = getAwsRoleNameForExternalId(data.externalId);
  const trust: string = getAwsTrustPolicyDocument(data);

  return [
    `ROLE=${role}`,
    `TRUST='${trust}'`,
    `aws iam create-role --role-name "$ROLE" --assume-role-policy-document "$TRUST" > /dev/null 2>&1 || aws iam update-assume-role-policy --role-name "$ROLE" --policy-document "$TRUST"`,
    `aws iam put-role-policy --role-name "$ROLE" --policy-name ${CLOUD_CONNECTION_READ_ONLY_NAME} --policy-document '${getAwsReadOnlyPolicyDocument({ organization: data.organization })}'`,
    ...(isDataSecurityOn(data.dataSecurity)
      ? [
          `aws iam put-role-policy --role-name "$ROLE" --policy-name ${AWS_DATA_SECURITY_POLICY_NAME} --policy-document '${getAwsDataSecurityPolicyDocument(data.dataSecurity)}'`,
        ]
      : []),
    ...(isCloudConnectionDataSecurityResponseOn(data.dataSecurityResponse)
      ? [
          `aws iam put-role-policy --role-name "$ROLE" --policy-name ${AWS_DATA_SECURITY_RESPONSE_POLICY_NAME} --policy-document '${getAwsDataSecurityResponsePolicyDocument(data.dataSecurityResponse)}'`,
        ]
      : []),
    ...(isCloudConnectionWafBlocklistOn(data.wafBlocklist)
      ? [
          `aws iam put-role-policy --role-name "$ROLE" --policy-name ${AWS_WAF_BLOCKLIST_POLICY_NAME} --policy-document '${getAwsWafBlocklistPolicyDocument(data.wafBlocklist, data.externalId)}'`,
        ]
      : []),
    ...(isCloudConnectionSecurityCaseChecksOn(data.securityCaseChecks)
      ? [
          `aws iam put-role-policy --role-name "$ROLE" --policy-name ${AWS_SECURITY_CASE_CHECKS_POLICY_NAME} --policy-document '${getAwsSecurityCaseChecksPolicyDocument(data.securityCaseChecks)}'`,
        ]
      : []),
    ...(isCloudConnectionSavingsActionsOn(data.savingsActions)
      ? [
          `aws iam put-role-policy --role-name "$ROLE" --policy-name ${AWS_SAVINGS_ACTIONS_POLICY_NAME} --policy-document '${getAwsSavingsActionsPolicyDocument(data.savingsActions)}'`,
        ]
      : []),
    `aws iam get-role --role-name "$ROLE" --query Role.Arn --output text`,
  ].join("\n");
}

/*
 * The CloudFormation template of the role: what a StackSet puts in every
 * account of an organization, and what a team that keeps its IAM in
 * CloudFormation deploys itself.
 */
export function getAwsReadOnlyRoleTemplate(data: {
  trustedPrincipalArn: string;
  externalId: string;
  // Data Security's policy beside the read-only one; none when off or absent.
  dataSecurity?: CloudConnectionDataSecurityLevel | undefined;
  // The response policy, a third; none unless "block".
  dataSecurityResponse?: CloudConnectionDataSecurityResponse | undefined;
  // The blocklist's AWS WAF policy, a fourth; none unless on.
  wafBlocklist?: CloudConnectionWafBlocklist | undefined;
  // Security case checks' IAM reads, a fifth; none unless on.
  securityCaseChecks?: CloudConnectionSecurityCaseChecks | undefined;
  // Savings actions' policy, a sixth; none unless on.
  savingsActions?: CloudSavingsActionsAccess | undefined;
}): string {
  const savings: ReturnType<typeof getAwsSavingsActionsPolicy> =
    getAwsSavingsActionsPolicy(data.savingsActions);
  const dataSecurity: ReturnType<typeof getAwsDataSecurityPolicy> =
    getAwsDataSecurityPolicy(data.dataSecurity);
  const response: ReturnType<typeof getAwsDataSecurityResponsePolicy> =
    getAwsDataSecurityResponsePolicy(data.dataSecurityResponse);
  const waf: ReturnType<typeof getAwsWafBlocklistPolicy> =
    getAwsWafBlocklistPolicy(data.wafBlocklist, data.externalId);
  const caseChecks: ReturnType<typeof getAwsSecurityCaseChecksPolicy> =
    getAwsSecurityCaseChecksPolicy(data.securityCaseChecks);
  const dataStores: string =
    data.dataSecurity === "content"
      ? "its data stores' configuration and samples of their content"
      : dataSecurity
        ? "its data stores' configuration"
        : "";
  // Which of each, never a key's secret or a password.
  const iamUsers: string = caseChecks
    ? "which keys, console passwords, policies, groups and MFA devices its IAM users have, and which policies its IAM roles have and whom they trust"
    : "";
  const reads: string = [dataStores, iamUsers]
    .filter((what: string): boolean => {
      return Boolean(what);
    })
    .map((what: string): string => {
      return `, and ${what}`;
    })
    .join("");
  /*
   * A role that may write does not "only read": it may close a data
   * store's exposures and fix its settings, as Data security response's
   * choice says - its versioning, ownership and point-in-time recovery as
   * well as its public access and sharing - and keep the blocklist's IP
   * sets in AWS WAF, and its rule in web ACLs when it adds it itself.
   */
  const mayAlso: Array<string> = [
    ...(response
      ? ["close a data store's exposures and fix its settings"]
      : []),
    ...(waf
      ? [
          doesCloudConnectionWafBlocklistAddRule(data.wafBlocklist)
            ? "keep OneUptime's IP sets in AWS WAF and its rule in web ACLs"
            : "keep OneUptime's IP sets in AWS WAF",
        ]
      : []),
    ...(savings
      ? [
          data.savingsActions === CloudSavingsActionsAccess.Resize
            ? "act on the savings an owner approves, resizing included"
            : "act on the savings an owner approves",
        ]
      : []),
  ];
  const verb: string = mayAlso.length > 0 ? "reads" : "can only read";
  const writes: string =
    mayAlso.length > 0 ? `; it may also ${mayAlso.join(", and ")}` : "";

  return JSON.stringify({
    AWSTemplateFormatVersion: "2010-09-09",
    Description: `OneUptime: a role that ${verb} this account's metrics, resources, changes and health events${reads}${writes}.`,
    Resources: {
      OneUptimeReadOnlyRole: {
        Type: "AWS::IAM::Role",
        Properties: {
          RoleName: getAwsRoleNameForExternalId(data.externalId),
          AssumeRolePolicyDocument: JSON.parse(getAwsTrustPolicyDocument(data)),
          Policies: [
            {
              PolicyName: CLOUD_CONNECTION_READ_ONLY_NAME,
              PolicyDocument: getAwsReadOnlyPolicy(),
            },
            ...(dataSecurity
              ? [
                  {
                    PolicyName: AWS_DATA_SECURITY_POLICY_NAME,
                    PolicyDocument: dataSecurity,
                  },
                ]
              : []),
            ...(response
              ? [
                  {
                    PolicyName: AWS_DATA_SECURITY_RESPONSE_POLICY_NAME,
                    PolicyDocument: response,
                  },
                ]
              : []),
            ...(waf
              ? [
                  {
                    PolicyName: AWS_WAF_BLOCKLIST_POLICY_NAME,
                    PolicyDocument: waf,
                  },
                ]
              : []),
            ...(caseChecks
              ? [
                  {
                    PolicyName: AWS_SECURITY_CASE_CHECKS_POLICY_NAME,
                    PolicyDocument: caseChecks,
                  },
                ]
              : []),
            ...(savings
              ? [
                  {
                    PolicyName: AWS_SAVINGS_ACTIONS_POLICY_NAME,
                    PolicyDocument: savings,
                  },
                ]
              : []),
          ],
        },
      },
    },
    Outputs: {
      RoleArn: {
        Value: { "Fn::GetAtt": ["OneUptimeReadOnlyRole", "Arn"] },
      },
    },
  });
}

/*
 * A whole AWS Organization, from its management account: StackSets'
 * trusted access to the organization turned on (nothing happens when it
 * is on already), the role in every member account (a service-managed
 * StackSet of this project's own that also reaches accounts added later),
 * then in the management account itself, whose ARN it prints. IAM is
 * global, so the StackSet deploys to one Region.
 */
export function getAwsOrganizationSetupCommand(data: {
  trustedPrincipalArn: string;
  externalId: string;
  // Data Security's policy in every account's role; none when off or absent.
  dataSecurity?: CloudConnectionDataSecurityLevel | undefined;
  // The response policy in every account's role; none unless "block".
  dataSecurityResponse?: CloudConnectionDataSecurityResponse | undefined;
  // The blocklist's AWS WAF policy in every account's role; none unless on.
  wafBlocklist?: CloudConnectionWafBlocklist | undefined;
  // Security case checks' IAM reads in every account's role; none unless on.
  securityCaseChecks?: CloudConnectionSecurityCaseChecks | undefined;
  // Savings actions' policy in every account's role; none unless on.
  savingsActions?: CloudSavingsActionsAccess | undefined;
}): string {
  const stackSet: string = getAwsOrganizationStackSetName(data.externalId);

  return [
    `cat > oneuptime-read-only.json <<'TEMPLATE'`,
    getAwsReadOnlyRoleTemplate(data),
    "TEMPLATE",
    `aws cloudformation activate-organizations-access > /dev/null 2>&1 || true`,
    `aws cloudformation create-stack-set --stack-set-name ${stackSet} --template-body file://oneuptime-read-only.json --capabilities CAPABILITY_NAMED_IAM --permission-model SERVICE_MANAGED --auto-deployment Enabled=true,RetainStacksOnAccountRemoval=false > /dev/null 2>&1 || aws cloudformation update-stack-set --stack-set-name ${stackSet} --template-body file://oneuptime-read-only.json --capabilities CAPABILITY_NAMED_IAM > /dev/null`,
    `aws cloudformation create-stack-instances --stack-set-name ${stackSet} --deployment-targets OrganizationalUnitIds=$(aws organizations list-roots --query "Roots[0].Id" --output text) --regions us-east-1 > /dev/null 2>&1 || true`,
    getAwsRoleSetupCommand({ ...data, organization: true }),
  ].join("\n");
}

/*
 * IAM holds a user's inline policies to 2,048 characters in all, and the
 * read-only policy takes most of them, so the access key's user gets Data
 * Security's policies - reading, and the response's - through a group of
 * its own (a group's inline policies may total 5,120): created once, its
 * policies put again on every run.
 */
export const AWS_DATA_SECURITY_GROUP_NAME: string =
  AWS_DATA_SECURITY_POLICY_NAME;

export function getAwsAccessKeySetupCommand(
  options: {
    dataSecurity?: CloudConnectionDataSecurityLevel | undefined;
    dataSecurityResponse?: CloudConnectionDataSecurityResponse | undefined;
    // The blocklist's AWS WAF policy, in the project's own group; none unless on.
    wafBlocklist?: CloudConnectionWafBlocklist | undefined;
    // The project's external id, which names its IP sets: needed once the blocklist is on.
    externalId?: string | undefined;
    // Security case checks' IAM reads, in a group of their own; none unless on.
    securityCaseChecks?: CloudConnectionSecurityCaseChecks | undefined;
    // Savings actions' policy, in a group of its own; none unless on.
    savingsActions?: CloudSavingsActionsAccess | undefined;
  } = {},
): string {
  const user: string = CLOUD_CONNECTION_READ_ONLY_NAME;
  const group: string = AWS_DATA_SECURITY_GROUP_NAME;
  const reads: boolean = isDataSecurityOn(options.dataSecurity);
  const responds: boolean = isCloudConnectionDataSecurityResponseOn(
    options.dataSecurityResponse,
  );
  const blocks: boolean = isCloudConnectionWafBlocklistOn(options.wafBlocklist);
  const checksCases: boolean = isCloudConnectionSecurityCaseChecksOn(
    options.securityCaseChecks,
  );
  const caseChecksGroup: string = AWS_SECURITY_CASE_CHECKS_GROUP_NAME;

  if (blocks && !options.externalId) {
    throw new BadDataException(
      "The blocklist's AWS WAF policy names the project's IP sets, so the command needs the project's external id.",
    );
  }

  const wafGroup: string = blocks
    ? getAwsWafBlocklistGroupName(options.externalId!)
    : "";

  return [
    `aws iam create-user --user-name ${user} > /dev/null 2>&1 || true`,
    `aws iam put-user-policy --user-name ${user} --policy-name ${CLOUD_CONNECTION_READ_ONLY_NAME} --policy-document '${getAwsReadOnlyPolicyDocument()}'`,
    ...(reads || responds
      ? [`aws iam create-group --group-name ${group} > /dev/null 2>&1 || true`]
      : []),
    ...(reads
      ? [
          `aws iam put-group-policy --group-name ${group} --policy-name ${AWS_DATA_SECURITY_POLICY_NAME} --policy-document '${getAwsDataSecurityPolicyDocument(options.dataSecurity)}'`,
        ]
      : []),
    ...(responds
      ? [
          `aws iam put-group-policy --group-name ${group} --policy-name ${AWS_DATA_SECURITY_RESPONSE_POLICY_NAME} --policy-document '${getAwsDataSecurityResponsePolicyDocument(options.dataSecurityResponse)}'`,
        ]
      : []),
    ...(reads || responds
      ? [`aws iam add-user-to-group --user-name ${user} --group-name ${group}`]
      : []),
    ...(blocks
      ? [
          `aws iam create-group --group-name ${wafGroup} > /dev/null 2>&1 || true`,
          `aws iam put-group-policy --group-name ${wafGroup} --policy-name ${AWS_WAF_BLOCKLIST_POLICY_NAME} --policy-document '${getAwsWafBlocklistPolicyDocument(options.wafBlocklist, options.externalId!)}'`,
          `aws iam add-user-to-group --user-name ${user} --group-name ${wafGroup}`,
        ]
      : []),
    ...(checksCases
      ? [
          `aws iam create-group --group-name ${caseChecksGroup} > /dev/null 2>&1 || true`,
          `aws iam put-group-policy --group-name ${caseChecksGroup} --policy-name ${AWS_SECURITY_CASE_CHECKS_POLICY_NAME} --policy-document '${getAwsSecurityCaseChecksPolicyDocument(options.securityCaseChecks)}'`,
          `aws iam add-user-to-group --user-name ${user} --group-name ${caseChecksGroup}`,
        ]
      : []),
    ...(isCloudConnectionSavingsActionsOn(options.savingsActions)
      ? [
          `aws iam create-group --group-name ${AWS_SAVINGS_ACTIONS_GROUP_NAME} > /dev/null 2>&1 || true`,
          `aws iam put-group-policy --group-name ${AWS_SAVINGS_ACTIONS_GROUP_NAME} --policy-name ${AWS_SAVINGS_ACTIONS_POLICY_NAME} --policy-document '${getAwsSavingsActionsPolicyDocument(options.savingsActions)}'`,
          `aws iam add-user-to-group --user-name ${user} --group-name ${AWS_SAVINGS_ACTIONS_GROUP_NAME}`,
        ]
      : []),
    `aws iam create-access-key --user-name ${user}`,
  ].join("\n");
}

/*
 * Azure: the app, its role on the scope, and what it printed with the
 * password's expiry added, so OneUptime can say before the password stops
 * working. The tenant's root management group is named after the tenant.
 */
export function getAzureSetupCommand(
  scope: CloudConnectionSetupScope = CloudConnectionSetupScope.Account,
  // "content" adds Storage Blob Data Reader on the same scope; the others nothing.
  dataSecurity: CloudConnectionDataSecurityLevel = "off",
  // "block" adds the response's custom role, made for and assigned on the same scope.
  dataSecurityResponse: CloudConnectionDataSecurityResponse = "off",
  /*
   * On adds the blocklist's custom role (#10348), OneUptime WAF Blocklist:
   * read and write on both kinds of WAF policy, made for and assigned on
   * the same scope. The Add WAF dialog gives the lines that assign it on
   * one policy alone, for a connection set up without it.
   */
  wafBlocklist: CloudConnectionWafBlocklist = "off",
  /*
   * On adds Savings actions' custom role (#11010), OneUptime Savings
   * Actions, made for and assigned on the same scope.
   */
  savingsActions: CloudSavingsActionsAccess = CloudSavingsActionsAccess.Off,
): string {
  const scopeLine: string =
    scope === CloudConnectionSetupScope.Organization
      ? `SCOPE="/providers/Microsoft.Management/managementGroups/$(az account show --query tenantId --output tsv)"`
      : `SCOPE="/subscriptions/$(az account show --query id --output tsv)"`;

  return [
    scopeLine,
    `OUT=$(az ad sp create-for-rbac --name ${CLOUD_CONNECTION_READ_ONLY_NAME} --role "${AZURE_READ_ONLY_ROLE}" --scopes "$SCOPE")`,
    `APP=$(echo "$OUT" | jq -r .appId)`,
    `az role assignment create --assignee "$APP" --role "${AZURE_COST_ROLE}" --scope "$SCOPE" > /dev/null`,
    ...(dataSecurity === "content"
      ? [
          `az role assignment create --assignee "$APP" --role "${AZURE_DATA_SECURITY_CONTENT_ROLE}" --scope "$SCOPE" > /dev/null`,
        ]
      : []),
    ...(isCloudConnectionDataSecurityResponseOn(dataSecurityResponse)
      ? getAzureResponseRoleLines()
      : []),
    ...(isCloudConnectionWafBlocklistOn(wafBlocklist)
      ? getAzureWafBlocklistRoleLines()
      : []),
    ...getAzureSavingsActionsRoleLines(savingsActions),
    // Last of the roles: the two only a Global Administrator may grant, which may be refused.
    ...getAzureCommitmentRoleLines(),
    `END=$(az ad app credential list --id "$APP" --query "max([].endDateTime)" --output tsv)`,
    `echo "$OUT" | jq --arg end "$END" '. + {endDateTime: $end}'`,
  ].join("\n");
}

/*
 * Google Cloud: the APIs a connection calls, the service account, its
 * roles on the project - or on the project's organization, for every
 * project - and a key it prints and then deletes from the shell.
 */
export function getGcpSetupCommand(
  scope: CloudConnectionSetupScope = CloudConnectionSetupScope.Account,
  // "content" adds the object and dataset readers and the BigQuery API; the others nothing.
  dataSecurity: CloudConnectionDataSecurityLevel = "off",
  // "block" adds the response's custom role, made where the command binds roles.
  dataSecurityResponse: CloudConnectionDataSecurityResponse = "off",
  /*
   * On adds the blocklist's custom role (#10349),
   * oneuptimeCloudArmorBlocklist, made and bound where the command binds
   * roles, and turns on the Compute and Network Security APIs it calls.
   */
  wafBlocklist: CloudConnectionWafBlocklist = "off",
  /*
   * On adds Savings actions' custom role (#11010), oneuptimeSavingsActions,
   * made and bound where the command binds roles, and turns on the
   * Compute Engine API it calls.
   */
  savingsActions: CloudSavingsActionsAccess = CloudSavingsActionsAccess.Off,
): string {
  const member: string = `${GCP_SERVICE_ACCOUNT_ID}@$PROJECT_ID.iam.gserviceaccount.com`;
  const organization: boolean =
    scope === CloudConnectionSetupScope.Organization;
  const bind: (role: string) => string = (role: string): string => {
    return organization
      ? `gcloud organizations add-iam-policy-binding "$ORG_ID" --member "serviceAccount:${member}" --role ${role} --condition=None > /dev/null`
      : `gcloud projects add-iam-policy-binding "$PROJECT_ID" --member "serviceAccount:${member}" --role ${role} --condition=None > /dev/null`;
  };
  const content: boolean = dataSecurity === "content";
  // The custom role lives where it is bound: the project, or the organization.
  const roleHome: string = organization
    ? `--organization "$ORG_ID"`
    : `--project "$PROJECT_ID"`;
  const responseRole: string = organization
    ? `organizations/$ORG_ID/roles/${GCP_DATA_SECURITY_RESPONSE_ROLE_ID}`
    : `projects/$PROJECT_ID/roles/${GCP_DATA_SECURITY_RESPONSE_ROLE_ID}`;
  const permissions: string = GCP_DATA_SECURITY_RESPONSE_PERMISSIONS.join(",");
  const responseLines: Array<string> = isCloudConnectionDataSecurityResponseOn(
    dataSecurityResponse,
  )
    ? [
        `gcloud iam roles create ${GCP_DATA_SECURITY_RESPONSE_ROLE_ID} ${roleHome} --title "OneUptime Data Security Response" --description "OneUptime: turn on public access prevention for buckets." --permissions ${permissions} --stage GA --quiet > /dev/null 2>&1 || gcloud iam roles update ${GCP_DATA_SECURITY_RESPONSE_ROLE_ID} ${roleHome} --permissions ${permissions} --quiet > /dev/null`,
        bind(responseRole),
      ]
    : [];

  const blocks: boolean = isCloudConnectionWafBlocklistOn(wafBlocklist);
  /*
   * The APIs it calls on a line of their own, before its role: a choice
   * only adds lines to the command it changes.
   */
  const wafLines: Array<string> = blocks
    ? [
        `gcloud services enable ${GCP_CLOUD_ARMOR_BLOCKLIST_SERVICES.join(" ")}`,
        ...getGcpCloudArmorBlocklistRoleLines({
          roleHome,
          roleName: organization
            ? `organizations/$ORG_ID/roles/${GCP_CLOUD_ARMOR_BLOCKLIST_ROLE_ID}`
            : `projects/$PROJECT_ID/roles/${GCP_CLOUD_ARMOR_BLOCKLIST_ROLE_ID}`,
          bind,
        }),
      ]
    : [];

  return [
    "PROJECT_ID=$(gcloud config get-value project)",
    ...(scope === CloudConnectionSetupScope.Organization
      ? [
          `ORG_ID=$(gcloud projects get-ancestors "$PROJECT_ID" --format="value(id)" | tail -1)`,
        ]
      : []),
    `gcloud services enable ${Array.from(
      new Set<string>([
        ...GCP_SERVICES,
        ...(content ? GCP_DATA_SECURITY_CONTENT_SERVICES : []),
      ]),
    ).join(" ")}`,
    `gcloud iam service-accounts create ${GCP_SERVICE_ACCOUNT_ID} --display-name "OneUptime (read only)" > /dev/null 2>&1 || true`,
    ...GCP_READ_ONLY_ROLES.map(bind),
    ...GCP_COST_ROLES.map(bind),
    ...(content ? GCP_DATA_SECURITY_CONTENT_ROLES.map(bind) : []),
    ...responseLines,
    ...wafLines,
    ...getGcpSavingsActionsRoleLines({
      access: savingsActions,
      roleHome,
      roleName: organization
        ? `organizations/$ORG_ID/roles/${GCP_SAVINGS_ACTIONS_ROLE_ID}`
        : `projects/$PROJECT_ID/roles/${GCP_SAVINGS_ACTIONS_ROLE_ID}`,
      bind,
    }),
    `gcloud iam service-accounts keys create oneuptime-key.json --iam-account "${member}"`,
    "cat oneuptime-key.json && rm oneuptime-key.json",
  ].join("\n");
}

export interface CloudConnectionCommandContext {
  // AWS role only: what the role trusts (CloudConnectionAwsRoleSetup).
  trustedPrincipalArn?: string | undefined;
  externalId?: string | undefined;
  // One account, or the whole organization. One account when absent.
  scope?: CloudConnectionSetupScope | undefined;
  // What Data Security may read (the connection's dataSecurity setting). Off when absent.
  dataSecurity?: CloudConnectionDataSecurityLevel | undefined;
  // Whether playbooks may close an exposure (dataSecurityResponse). Off when absent.
  dataSecurityResponse?: CloudConnectionDataSecurityResponse | undefined;
  // AWS: whether the blocklist may block addresses in AWS WAF (wafBlocklist). Off when absent.
  wafBlocklist?: CloudConnectionWafBlocklist | undefined;
  // AWS: whether security cases may read IAM users back (securityCaseChecks). Off when absent.
  securityCaseChecks?: CloudConnectionSecurityCaseChecks | undefined;
  // Whether OneUptime may act on savings (savingsActions). Off when absent.
  savingsActions?: CloudSavingsActionsAccess | undefined;
}

/*
 * The command for a cloud and sign-in method, or undefined when it cannot
 * be written yet (an AWS role before this OneUptime's AWS identity is
 * known, or the blocklist's AWS WAF policy before the project's external
 * id that names its IP sets is). An AWS organization is read through roles
 * only: an access key's user cannot sign in to the member accounts' roles.
 */
export function getCloudConnectionSetupCommand(
  provider: CloudProvider,
  method: CloudConnectionAuthMethod,
  context: CloudConnectionCommandContext = {},
): string | undefined {
  const scope: CloudConnectionSetupScope =
    context.scope || CloudConnectionSetupScope.Account;
  const dataSecurity: CloudConnectionDataSecurityLevel =
    context.dataSecurity || "off";
  const dataSecurityResponse: CloudConnectionDataSecurityResponse =
    context.dataSecurityResponse || "off";
  const wafBlocklist: CloudConnectionWafBlocklist =
    getCloudConnectionWafBlocklist(context.wafBlocklist);
  const securityCaseChecks: CloudConnectionSecurityCaseChecks =
    isCloudConnectionSecurityCaseChecksOn(context.securityCaseChecks)
      ? "on"
      : "off";
  const savingsActions: CloudSavingsActionsAccess =
    getCloudConnectionSavingsActions(context.savingsActions);

  if (provider === CloudProvider.AWS) {
    if (method === CloudConnectionAuthMethod.AwsRole) {
      if (!context.trustedPrincipalArn || !context.externalId) {
        return undefined;
      }

      const role: {
        trustedPrincipalArn: string;
        externalId: string;
        dataSecurity: CloudConnectionDataSecurityLevel;
        dataSecurityResponse: CloudConnectionDataSecurityResponse;
        wafBlocklist: CloudConnectionWafBlocklist;
        securityCaseChecks: CloudConnectionSecurityCaseChecks;
        savingsActions: CloudSavingsActionsAccess;
      } = {
        trustedPrincipalArn: context.trustedPrincipalArn,
        externalId: context.externalId,
        dataSecurity,
        dataSecurityResponse,
        wafBlocklist,
        securityCaseChecks,
        savingsActions,
      };

      return scope === CloudConnectionSetupScope.Organization
        ? getAwsOrganizationSetupCommand(role)
        : getAwsRoleSetupCommand(role);
    }

    if (isCloudConnectionWafBlocklistOn(wafBlocklist) && !context.externalId) {
      return undefined;
    }

    return getAwsAccessKeySetupCommand({
      dataSecurity,
      dataSecurityResponse,
      wafBlocklist,
      externalId: context.externalId,
      securityCaseChecks,
      savingsActions,
    });
  }

  if (provider === CloudProvider.Azure) {
    return getAzureSetupCommand(
      scope,
      dataSecurity,
      dataSecurityResponse,
      wafBlocklist,
      savingsActions,
    );
  }

  return getGcpSetupCommand(
    scope,
    dataSecurity,
    dataSecurityResponse,
    wafBlocklist,
    savingsActions,
  );
}

/*
 * THE SETTINGS A COMMAND IS WRITTEN FROM, as a connection keeps them.
 *
 * A connection's command grants what its settings say OneUptime will use
 * through it: the account or its organization (readScope), what Data
 * Security may read (dataSecurity), whether it may close an exposure
 * (dataSecurityResponse) and, for AWS, whether the blocklist may block
 * addresses in AWS WAF (wafBlocklist) and whether security cases may read
 * IAM users back (securityCaseChecks), and whether OneUptime may act on
 * savings (savingsActions) - the catalog's fields marked
 * changesSetupCommand. They are read here the way the server reads them
 * (the connectors' readCloudSetting for the scope, DataSecurityRunner's
 * level, DataSecurityResponse's opt-in, the AWS WAF destinations' choice),
 * so the command a form shows for the settings it is about to save grants
 * exactly what the server will use: no more, no less. Anything else reads
 * as off, and as the one account.
 */
export interface CloudConnectionCommandSettings {
  scope: CloudConnectionSetupScope;
  dataSecurity: CloudConnectionDataSecurityLevel;
  dataSecurityResponse: CloudConnectionDataSecurityResponse;
  wafBlocklist: CloudConnectionWafBlocklist;
  securityCaseChecks: CloudConnectionSecurityCaseChecks;
  savingsActions: CloudSavingsActionsAccess;
}

export function getCloudConnectionCommandSettings(
  config: JSONObject | undefined | null,
): CloudConnectionCommandSettings {
  const settings: JSONObject = config || {};
  const scope: unknown = settings[READ_SCOPE_FIELD_KEY];

  return {
    scope:
      typeof scope === "string" &&
      scope.trim() === CloudConnectionSetupScope.Organization
        ? CloudConnectionSetupScope.Organization
        : CloudConnectionSetupScope.Account,
    dataSecurity: getCloudConnectionDataSecurityLevel(
      settings[DATA_SECURITY_FIELD_KEY],
    ),
    dataSecurityResponse: isCloudConnectionDataSecurityResponseOn(
      settings[DATA_SECURITY_RESPONSE_FIELD_KEY],
    )
      ? "block"
      : "off",
    wafBlocklist: getCloudConnectionWafBlocklist(
      settings[WAF_BLOCKLIST_FIELD_KEY],
    ),
    securityCaseChecks: isCloudConnectionSecurityCaseChecksOn(
      settings[SECURITY_CASE_CHECKS_FIELD_KEY],
    )
      ? "on"
      : "off",
    savingsActions: getCloudConnectionSavingsActions(
      settings[SAVINGS_ACTIONS_FIELD_KEY],
    ),
  };
}

/*
 * WHAT A COMMAND GRANTS BEYOND READING HOW THINGS ARE SET UP.
 *
 * Each cloud's explanation, under its command, and each method's hint,
 * above it, say the access can only read, and never data or secrets. That
 * holds for every command but one that takes either of these:
 *   - content samples: Data Security reads samples of what the data
 *     stores hold (s3:GetObject, Storage Blob Data Reader, Storage Object
 *     Viewer and BigQuery Data Viewer);
 *   - Data security response: Data Security may change a data store's
 *     settings;
 *   - the blocklist's IP sets in AWS WAF: OneUptime may write its own IP
 *     sets in the account, and read the requests web ACLs sampled;
 *   - the blocklist's rule: OneUptime may add its rule to the web ACLs
 *     picked, which writes those web ACLs;
 *   - Azure WAF and Cloud Armor (#10348, #10349): OneUptime may keep its own
 *     rules in the policies picked, which writes those policies;
 *   - Savings actions (#11010): OneUptime may stop, start and clean up what
 *     a saving names once an owner approves it, and resize it when that is
 *     picked too.
 * A command that takes one is shown with words of its own instead, and a
 * line for each of these (CloudSetupCommand), so nothing beside a command
 * says it grants less than it does. In the order the lines are drawn.
 */
export enum CloudConnectionAccessExtra {
  ContentSamples = "content-samples",
  DataSecurityResponse = "data-security-response",
  WafIpSets = "waf-ip-sets",
  WafRule = "waf-rule",
  WafPolicyRules = "waf-policy-rules",
  SavingsActions = "savings-actions",
  SavingsResize = "savings-resize",
}

export function getCloudConnectionAccessExtras(settings: {
  dataSecurity?: CloudConnectionDataSecurityLevel | undefined;
  dataSecurityResponse?: CloudConnectionDataSecurityResponse | undefined;
  wafBlocklist?: CloudConnectionWafBlocklist | undefined;
  // The cloud whose command it is: AWS when absent, as the setting was AWS's alone.
  provider?: CloudProvider | undefined;
  savingsActions?: CloudSavingsActionsAccess | undefined;
}): Array<CloudConnectionAccessExtra> {
  const isAws: boolean =
    !settings.provider || settings.provider === CloudProvider.AWS;

  return [
    ...(settings.dataSecurity === "content"
      ? [CloudConnectionAccessExtra.ContentSamples]
      : []),
    ...(isCloudConnectionDataSecurityResponseOn(settings.dataSecurityResponse)
      ? [CloudConnectionAccessExtra.DataSecurityResponse]
      : []),
    ...(isAws && isCloudConnectionWafBlocklistOn(settings.wafBlocklist)
      ? [CloudConnectionAccessExtra.WafIpSets]
      : []),
    ...(isAws && doesCloudConnectionWafBlocklistAddRule(settings.wafBlocklist)
      ? [CloudConnectionAccessExtra.WafRule]
      : []),
    ...(!isAws && isCloudConnectionWafBlocklistOn(settings.wafBlocklist)
      ? [CloudConnectionAccessExtra.WafPolicyRules]
      : []),
    ...(isCloudConnectionSavingsActionsOn(settings.savingsActions)
      ? [CloudConnectionAccessExtra.SavingsActions]
      : []),
    ...(getCloudConnectionSavingsActions(settings.savingsActions) ===
    CloudSavingsActionsAccess.Resize
      ? [CloudConnectionAccessExtra.SavingsResize]
      : []),
  ];
}

/*
 * Whether a cloud and sign-in method can be set up for a whole
 * organization: Azure and Google Cloud always, AWS through a role.
 */
export function canSetUpOrganization(
  provider: CloudProvider,
  method: CloudConnectionAuthMethod,
): boolean {
  if (provider === CloudProvider.AWS) {
    return method === CloudConnectionAuthMethod.AwsRole;
  }

  return true;
}

/*
 * What the server tells the form about AWS roles: whether this OneUptime
 * can assume one (it has an AWS identity of its own), the principal a
 * role must trust, and the external id this project's roles carry.
 */
export interface CloudConnectionAwsRoleSetup {
  isAvailable: boolean;
  trustedPrincipalArn?: string | undefined;
  externalId: string;
}
