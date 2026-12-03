import { CLOUD_ACCOUNTS, CLOUD_COSTS } from "./CloudDocsPages";
import {
  DocsHeading,
  NAV_PAGES,
  anchorsOf,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import { tables } from "./DocsPageShape";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  AZURE_ENTITY_NAME_DIMENSION,
  AZURE_FIVE_MINUTE_GRAIN,
  AZURE_FIVE_MINUTE_READ_MINUTES,
  AZURE_MAX_METRICS_PER_RESOURCE,
  AZURE_MAX_SPLIT_SERIES_PER_METRIC,
  AzureTypeKeyMetrics,
  GCP_OPS_AGENT_INSTALL_URL,
  GcpReadMetric,
  getAzureKeyMetricNames,
  getAzureKeyMetricSplit,
  getAzureKeyMetrics,
  getAzureReadMetricNames,
  getGcpReadMetrics,
  getGcpRetiredMetricCount,
  hasAzureFiveMinuteKeyMetrics,
} from "Common/Types/Cloud/CloudKeyMetrics";
import {
  AZURE_FIVE_MINUTE_READING_HOLD_MS,
  AZURE_HOURLY_READING_HOLD_MS,
  AZURE_SIX_HOURLY_READING_HOLD_MS,
  CLOUD_HEALTH_CHECK_CRITICAL_PERCENT,
  CLOUD_MEMORY_HIGH_PERCENT,
  CLOUD_STORAGE_FULL_PERCENT,
  CLOUD_STORAGE_HIGH_PERCENT,
  CloudHeadlineReading,
  getCloudHeadlineReadings,
} from "Common/Types/Cloud/CloudResourceHealth";
import {
  CLOUD_ALERT_WINDOWS,
  CLOUD_FIVE_MINUTE_METRIC_WINDOW,
  CloudAlertTemplate,
  getCloudAlertTemplate,
  getAllCloudAlertTemplates,
  getCloudAlertWindow,
  getGceSshCommand,
  isCloudAlertTemplateOfOpsAgent,
} from "Common/Types/Monitor/CloudAlertTemplates";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import {
  PUBSUB_MESSAGES_PUBLISHED_METRIC,
  PUBSUB_PUBLISH_OPERATIONS_METRIC,
  PUBSUB_PUBLISH_OPERATIONS_SCALE,
  RetiredCloudMetricKeptReason,
} from "Common/Utils/Metrics/RetiredCloudMetricMoves";
import { GCP_OPS_AGENT_ASK_EVERY_MS } from "Common/Server/Utils/CloudConnection/Gcp/GcpCloudConnector";
import {
  CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES,
  CLOUD_MAX_ADDED_METRICS_PER_CONNECTION,
  CLOUD_MAX_ADDED_METRICS_PER_RESOURCE,
  GCP_SPLIT_LEARN_EVERY_MINUTES,
} from "Common/Types/Cloud/CloudAddedMetrics";
import { CLOUD_RESOURCE_FIVE_MINUTE_ROW_CAPTION } from "../../../FeatureSet/Dashboard/src/Pages/Cloud/Utils/CloudMonitoredResourceScope";
import {
  CloudConnectionAuthMethod,
  CloudConnectionCatalog,
  CloudConnectionDefinition,
  GCP_BILLING_EXPORT_TABLE_FIELD_KEY,
  READ_INTERVAL_FIELD_KEY,
  READ_SCOPE_FIELD_KEY,
  RESOURCE_COSTS_FIELD_KEY,
  SAVINGS_ACTIONS_FIELD_KEY,
  getCloudConnectionDefinition,
} from "Common/Types/CloudConnection/CloudConnectionCatalog";
import {
  AZURE_CONTAINER_APPS_FREE_GIB_SECONDS,
  AZURE_CONTAINER_APPS_FREE_VCPU_SECONDS,
  CloudAiAgentCostEstimate,
  GCP_CLOUD_RUN_FREE_GIB_SECONDS,
  GCP_CLOUD_RUN_FREE_VCPU_SECONDS,
  estimateCloudAiAgentMonthlyCost,
} from "Common/Types/CloudConnection/CloudAiAgentCost";
import {
  CLOUD_AI_AGENT_DEFAULT_FIXES_MODE,
  CLOUD_AI_AGENT_SIZES,
  CLOUD_AI_AGENT_STARTED_MESSAGE,
  CloudAiAgentSetupOptions,
  CloudAiAgentSize,
  GCP_CLOUD_AI_AGENT_BOOT_DISK_GB,
  GCP_CLOUD_AI_AGENT_BOOT_DISK_TYPE,
  GCP_CLOUD_AI_AGENT_MACHINE_TYPE,
  getCloudAiAgentRolePermissions,
  getGcpCloudAiAgentSetupCommand,
} from "Common/Types/CloudConnection/CloudAiAgentSetupCommands";
import {
  GCP_CLOUD_AI_AGENT_DEFAULT_HOST,
  GCP_CLOUD_AI_AGENT_INSTANCE_NAME,
} from "Common/Types/ResourceAiAgent/CloudAiAgentNames";
import { GCP_HOST_TITLES } from "../../../FeatureSet/Dashboard/src/Components/Cloud/CloudAiAgentSetup";
import { buildCloudAiAgentKey } from "Common/Types/CloudConnection/CloudAiAgentKey";
import {
  AWS_GET_METRIC_DATA_USD_PER_THOUSAND_METRICS,
  AZURE_FREE_METRIC_READS_PER_SUBSCRIPTION,
  AZURE_USD_PER_THOUSAND_METRIC_READS,
  GCP_FREE_TIME_SERIES_PER_MONTH,
  GCP_USD_PER_MILLION_TIME_SERIES,
  getAzureFiveMinuteReadsPerMonth,
} from "Common/Types/CloudConnection/CloudConnectionCost";
import {
  CLOUD_BUDGET_DEFAULT_THRESHOLDS,
  CLOUD_COSTS_INTERVAL_MS,
  CLOUD_COST_PACE_DAYS,
  CLOUD_SAVINGS_INTERVAL_MS,
  CloudAccountCostSummary,
  CloudCostState,
  getCloudCostTotalsCurrency,
} from "Common/Types/Cloud/CloudCost";
import {
  CLOUD_BUDGET_ALERT_FROM_PERCENT,
  CloudBudgetPeriod,
  CloudBudgetPlanSplit,
  CloudBudgetScope,
  isCloudBudgetNoticeOnly,
} from "Common/Types/Cloud/CloudBudget";
import {
  CLOUD_COST_FORECAST_CONFIDENCE_PERCENT,
  CLOUD_COST_FORECAST_MAX_MONTHS_AHEAD,
  CLOUD_COST_FORECAST_MIN_MONTHS_FOR_SEASON,
  CLOUD_COST_FORECAST_MIN_MONTHS_FOR_TREND,
  CLOUD_COST_FORECAST_MIN_SPREAD,
  CLOUD_COST_FORECAST_MONTHS_AHEAD,
  CloudCostForecastMethod,
} from "Common/Types/Cloud/CloudCostForecast";
import {
  CLOUD_COMMITMENT_KINDS,
  CLOUD_COMMITMENT_WINDOW_DAYS,
  CloudCommitmentKind,
  getCloudCommitmentKindLabel,
} from "Common/Types/Cloud/CloudCommitments";
import { ELASTIC_BEANSTALK_ENVIRONMENT_TAG } from "Common/Types/Cloud/CloudPlatformCosts";
import {
  CloudCostDimension,
  isCloudCostColumnDimension,
} from "Common/Types/Cloud/CloudCostBreakdowns";
import { getCloudCostDimensionOptions } from "../../../FeatureSet/Dashboard/src/Components/Cloud/CloudCostBreakdown";
import {
  AWS_SAVINGS_ACTIONS_CLEAN_UP_ACTIONS,
  AWS_SAVINGS_ACTIONS_POLICY_NAME,
  AWS_SAVINGS_ACTIONS_RESIZE_ACTIONS,
  AZURE_SAVINGS_ACTIONS_CLEAN_UP_ACTIONS,
  AZURE_SAVINGS_ACTIONS_RESIZE_ACTIONS,
  AZURE_SAVINGS_ACTIONS_ROLE,
  GCP_SAVINGS_ACTIONS_CLEAN_UP_PERMISSIONS,
  GCP_SAVINGS_ACTIONS_RESIZE_PERMISSIONS,
  GCP_SAVINGS_ACTIONS_ROLE_ID,
} from "Common/Types/CloudConnection/CloudSavingsActionsAccess";
import {
  CLOUD_COST_ANOMALY_ACCOUNT_RATIO,
  CLOUD_COST_ANOMALY_BASELINE_DAYS,
  CLOUD_COST_ANOMALY_DAYS_JUDGED,
  CLOUD_COST_ANOMALY_MIN_HISTORY_DAYS,
  CLOUD_COST_ANOMALY_MIN_INCREASE,
  CLOUD_COST_ANOMALY_MIN_SHARE_PERCENT,
  CLOUD_COST_ANOMALY_SERVICE_RATIO,
} from "Common/Types/Cloud/CloudCostAnomaly";
import {
  CLOUD_RIGHT_SIZING_CPU_HOT_PERCENT,
  CLOUD_RIGHT_SIZING_CPU_PEAK_PERCENT,
  CLOUD_RIGHT_SIZING_CPU_TARGET_PERCENT,
  CLOUD_RIGHT_SIZING_MAX_STEPS_DOWN,
  CLOUD_RIGHT_SIZING_MEMORY_HOT_PERCENT,
  CLOUD_RIGHT_SIZING_MEMORY_TARGET_PERCENT,
  CLOUD_RIGHT_SIZING_MIN_OBSERVED_HOURS,
  CLOUD_RIGHT_SIZING_PROFILES,
  CLOUD_RIGHT_SIZING_WINDOW_DAYS,
  CLOUD_SAVINGS_SOURCE_ONEUPTIME,
  CloudRightSizingProfile,
  RIGHT_SIZING_TITLE,
} from "Common/Types/Cloud/CloudRightSizing";
import {
  AWS_ORGANIZATION_ACTION_GROUP,
  AWS_READ_ONLY_ACTION_GROUPS,
  AWS_READ_ONLY_ACTIONS,
  AZURE_COST_ROLE,
  AZURE_READ_ONLY_ROLE,
  AwsReadOnlyActionGroup,
  CloudConnectionSetupScope,
  GCP_COST_QUERY_ROLE,
  GCP_COST_ROLES,
  GCP_READ_ONLY_ROLE,
  GCP_READ_ONLY_ROLES,
  GCP_RECOMMENDER_ROLE,
  getAwsAccessKeySetupCommand,
  getAwsExternalIdConditionText,
  getAwsExternalIdForProject,
  getAwsRoleSetupCommand,
  getAzureSetupCommand,
  getCloudConnectionSetupCommand,
  getGcpSetupCommand,
  isAwsActionGranted,
} from "Common/Types/CloudConnection/CloudConnectionSetupCommands";
import {
  ROLE_CHECK_PASS_MS,
  ROLE_CHECK_REFUSAL_MS,
  getRoleWithoutExternalIdMessage,
} from "Common/Server/Utils/CloudConnection/Aws/AwsSts";
import { MORE_FIELDS_SECTION_TITLE } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import {
  getAwsInventoryRowTypes,
  getAwsInventoryType,
} from "Common/Server/Utils/CloudConnection/Aws/AwsInventoryCatalog";
import {
  GLOBAL_ACCELERATOR_REGION,
  WAF_CLOUDFRONT_REGION,
} from "Common/Server/Utils/CloudConnection/Aws/AwsServiceListings";
import { AZURE_LISTED_ONLY_TYPES } from "Common/Server/Utils/CloudConnection/Azure/AzureInventory";
import { AZURE_METRICS_BATCH_MAX_RESOURCES } from "Common/Server/Utils/CloudConnection/Azure/AzureArm";
import { isInventoryOnlyCloudResourceType } from "Common/Types/Cloud/CloudResourceCatalog";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Connect a Cloud Account, held to the code that connects one: the commands
 * the form shows (CloudConnectionSetupCommands), word for word; the AWS
 * actions and the Azure and Google Cloud roles they grant; how often each
 * cloud is read and how far back (the catalog and CloudMetricWindows); the
 * prices the test's estimate uses (CloudConnectionCost); when a resource
 * gone from the cloud is archived; the variables a self-hosted OneUptime
 * gives its own AWS identity in; and the form's words the page names. Its
 * translations are held to it by CloudDocsTranslations.
 *
 * App tests read no React module, so the Dashboard's words are read from
 * its source files as text, and so are the server modules that reach a
 * database or a cloud.
 */

const REPO_DIR: string = path.resolve(__dirname, "../../../../..");
const DASHBOARD: string = "packages/App/FeatureSet/Dashboard/src";
const SERVER: string = "packages/Common/Server";

const SOURCES: Record<string, string> = {
  form: `${DASHBOARD}/Components/Cloud/Connect/CloudConnectionFormModal.tsx`,
  table: `${DASHBOARD}/Components/Cloud/Connect/CloudConnectionsTable.tsx`,
  sideMenu: `${DASHBOARD}/Pages/Cloud/SideMenu.tsx`,
  serverIdentity: `${SERVER}/Utils/CloudConnection/Aws/AwsServerIdentity.ts`,
  connectorTypes: `${SERVER}/Utils/CloudConnection/CloudConnectorTypes.ts`,
  lanes: `${SERVER}/Utils/CloudConnection/CloudConnectionLanes.ts`,
  changeWindow: `${SERVER}/Utils/CloudConnection/CloudChangeWindow.ts`,
  azure: `${SERVER}/Utils/CloudConnection/Azure/AzureCloudConnector.ts`,
  awsHealth: `${SERVER}/Utils/CloudConnection/Aws/AwsCloudConnector.ts`,
  windows: `${SERVER}/Utils/CloudConnection/CloudMetricWindows.ts`,
  resources: `${SERVER}/Services/CloudResourceService.ts`,
  resourceSync: `${SERVER}/Utils/CloudConnection/CloudConnectionResourceSync.ts`,
  aiAgentCard: `${DASHBOARD}/Components/Cloud/CloudAiAgentCard.tsx`,
  aiAgentDialog: `${DASHBOARD}/Components/Cloud/CloudAiAgentSetupModal.tsx`,
  aiAgentSetup: `${DASHBOARD}/Components/Cloud/CloudAiAgentSetup.ts`,
  aiChangeWords: `${DASHBOARD}/Components/Cloud/CloudAiChangeWords.ts`,
  costWords: `${DASHBOARD}/Components/Cloud/CloudCostWords.ts`,
  // The budget form (#11008), and the words its fields are titled with.
  budgets: `${DASHBOARD}/Components/Cloud/Budgets/CloudBudgetForm.tsx`,
  budgetWords: `${DASHBOARD}/Components/Cloud/Budgets/CloudBudgetWords.ts`,
  budgetScopeTarget: `${DASHBOARD}/Components/Cloud/Budgets/CloudBudgetScopeTarget.tsx`,
  budgetNotices: `${SERVER}/Utils/CloudCost/CloudBudgetNotices.ts`,
  budgetApi: `${SERVER}/API/CloudBudgetAPI.ts`,
  forecastPage: `${DASHBOARD}/Pages/Cloud/Forecast.tsx`,
  costWindow: "packages/Common/Types/Cloud/CloudCost.ts",
  budgetJob:
    "packages/App/FeatureSet/Workers/Jobs/Cloud/EvaluateCloudBudgets.ts",
  budgetEvaluator: `${SERVER}/Utils/CloudConnection/CloudBudgetEvaluator.ts`,
  gcpCosts: `${SERVER}/Utils/CloudConnection/Gcp/GcpCosts.ts`,
  // Each Azure cost's US dollars, as Cost Management converted it (#12585).
  azureCosts: `${SERVER}/Utils/CloudConnection/Azure/AzureCosts.ts`,
  costsView: `${DASHBOARD}/Components/Cloud/CloudCostsView.tsx`,
  unusualDays: `${DASHBOARD}/Components/Cloud/CloudUnusualDaysCard.tsx`,
  unusualDayMarkers: `${DASHBOARD}/Components/Cloud/CloudUnusualDayMarkers.ts`,
  breakdownCard: `${DASHBOARD}/Components/Cloud/CloudCostBreakdownCard.tsx`,
  breakdown: `${DASHBOARD}/Components/Cloud/CloudCostBreakdown.ts`,
  commitmentsCard: `${DASHBOARD}/Components/Cloud/CloudCommitmentsCard.tsx`,
  savingsPage: `${DASHBOARD}/Pages/Cloud/Savings.tsx`,
  accountCostsPage: `${DASHBOARD}/Pages/Cloud/Accounts/View/Costs.tsx`,
  awsResourceCosts: `${SERVER}/Utils/CloudConnection/Aws/AwsResourceCosts.ts`,
  awsCommitments: `${SERVER}/Utils/CloudConnection/Aws/AwsCommitments.ts`,
  gcpCommitments: `${SERVER}/Utils/CloudConnection/Gcp/GcpCosts.ts`,
  cliReadme: "packages/CLI/README.md",
  moreMetrics: `${DASHBOARD}/Components/Cloud/ResourceMetrics/CloudResourceMoreMetrics.tsx`,
  removeMetric: `${DASHBOARD}/Components/Cloud/ResourceMetrics/CloudRemoveMetricModal.tsx`,
  resourceSideMenu: `${DASHBOARD}/Pages/Cloud/View/SideMenu.tsx`,
  monitorActivity: `${DASHBOARD}/Components/Monitor/Overview/MonitorActivityCard.tsx`,
  dataMigrations: "packages/App/FeatureSet/Workers/DataMigrations/Index.ts",
  workers: "packages/App/FeatureSet/Workers/Index.ts",
  retiredMetricNotice: `${DASHBOARD}/Components/Metrics/RetiredCloudMetricNotice.tsx`,
  monitorMetricsCard: `${DASHBOARD}/Components/Monitor/MetricMonitor/MonitorMetricsCard.tsx`,
  retiredMetricMoves:
    "packages/App/FeatureSet/Workers/DataMigrations/MoveMonitorsOffRetiredCloudMetrics.ts",
};

const BASH_FENCE: RegExp = /```bash\n([\s\S]*?)\n```/g;
const LINE_BREAK: RegExp = /\n/;
const HEADING_ANCHOR: RegExp = /#([a-z0-9-]+)$/;

function source(name: string): string {
  return fs.readFileSync(path.join(REPO_DIR, SOURCES[name] as string), "utf8");
}

/*
 * A migration by its name, whatever timestamp it is numbered with: a merge
 * may renumber it past another task's.
 */
function migrationSource(name: string): string {
  const directory: string = path.join(
    REPO_DIR,
    SERVER,
    "Infrastructure/Postgres/SchemaMigrations",
  );
  const files: Array<string> = fs
    .readdirSync(directory)
    .filter((file: string): boolean => {
      return file.endsWith(`-${name}.ts`);
    });

  expect(files).toHaveLength(1);
  return fs.readFileSync(path.join(directory, files[0] as string), "utf8");
}

const PAGE: string = readPage("en", CLOUD_ACCOUNTS);

function bashBlocks(): Array<string> {
  return Array.from(PAGE.matchAll(BASH_FENCE)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

function section(heading: string): string {
  const headings: Array<DocsHeading> = scanMarkdown(PAGE).headings;
  const index: number = headings.findIndex((entry: DocsHeading): boolean => {
    return entry.text === heading;
  });

  expect({ heading, found: index >= 0 }).toEqual({ heading, found: true });

  const start: DocsHeading = headings[index] as DocsHeading;
  const next: DocsHeading | undefined = headings
    .slice(index + 1)
    .find((entry: DocsHeading): boolean => {
      return entry.level <= start.level;
    });
  const lines: Array<string> = PAGE.split(LINE_BREAK);

  return lines
    .slice(start.line, next ? next.line - 1 : lines.length)
    .join("\n");
}

function definition(provider: CloudProvider): CloudConnectionDefinition {
  return getCloudConnectionDefinition(provider) as CloudConnectionDefinition;
}

// "1,000,000" as the page writes a count of things.
function written(value: number): string {
  return value.toLocaleString("en-US");
}

describe("Connect a Cloud Account", () => {
  it("is in the docs, under the Cloud group", () => {
    expect(NAV_PAGES).toContain(CLOUD_ACCOUNTS);
  });

  it("is where each cloud's guide link in the form lands, on that cloud's heading", () => {
    const anchors: Set<string> = anchorsOf("en", CLOUD_ACCOUNTS);

    for (const cloud of CloudConnectionCatalog) {
      expect(cloud.docsPath.startsWith(`/docs/${CLOUD_ACCOUNTS}#`)).toBe(true);
      expect(
        anchors.has(
          (
            cloud.docsPath.match(HEADING_ANCHOR) as RegExpMatchArray
          )[1] as string,
        ),
      ).toBe(true);
      expect(scanMarkdown(PAGE).headings).toContainEqual(
        expect.objectContaining({ level: 2, text: cloud.title }),
      );
    }
  });

  it("shows the access key, Azure and Google Cloud commands word for word, as the form shows them", () => {
    const blocks: Array<string> = bashBlocks();

    expect(blocks).toContain(getAwsAccessKeySetupCommand());
    expect(blocks).toContain(getAzureSetupCommand());
    expect(blocks).toContain(getGcpSetupCommand());
    // What to read: every subscription of the tenant, every project of the organization.
    expect(blocks).toContain(
      getAzureSetupCommand(CloudConnectionSetupScope.Organization),
    );
    expect(blocks).toContain(
      getGcpSetupCommand(CloudConnectionSetupScope.Organization),
    );
    expect(
      getCloudConnectionSetupCommand(
        CloudProvider.AWS,
        CloudConnectionAuthMethod.AwsAccessKey,
      ),
    ).toBe(getAwsAccessKeySetupCommand());
    // The role's command is the project's own: the page shows none.
    expect(PAGE).not.toContain("aws iam create-role");
  });

  it("lists every AWS action the access gets, by what it is for, and no other", () => {
    const rows: Array<Array<string>> = (
      tables(section("Amazon Web Services"))[0] as Array<Array<string>>
    ).slice(1);
    const groups: Array<AwsReadOnlyActionGroup> = [
      ...AWS_READ_ONLY_ACTION_GROUPS,
      AWS_ORGANIZATION_ACTION_GROUP,
    ];

    expect(
      rows.map((row: Array<string>): Array<unknown> => {
        return [
          row[0],
          (row[1] as string)
            .split(",")
            .map((action: string): string => {
              return action.split("`").join("").trim();
            })
            .sort(),
        ];
      }),
    ).toEqual(
      groups.map((group: AwsReadOnlyActionGroup): Array<unknown> => {
        return [group.purpose, [...group.actions].sort()];
      }),
    );
    // Every action of the role and the user is a row's.
    expect(
      rows
        .flatMap((row: Array<string>): Array<string> => {
          return (row[1] as string).split(",").map((action: string) => {
            return action.split("`").join("").trim();
          });
        })
        .filter((action: string): boolean => {
          return !AWS_ORGANIZATION_ACTION_GROUP.actions.includes(action);
        })
        .sort(),
    ).toEqual([...AWS_READ_ONLY_ACTIONS].sort());
  });

  it("says what an AWS connection lists in each Region and how it connects them, and that a role set up before lists more once its command runs again", () => {
    const aws: string = section("Amazon Web Services");

    // The types #9375 added, each listed by the inventory, each quiet when an older role is refused.
    for (const [type, words] of [
      ["AWS::EC2::Subnet", "subnets"],
      ["AWS::EC2::SecurityGroup", "security groups"],
      ["AWS::ElasticLoadBalancing::LoadBalancer", "Classic"],
      ["AWS::EKS::Cluster", "EKS clusters"],
    ] as Array<[string, string]>) {
      expect(getAwsInventoryRowTypes()).toContain(type);
      expect(getAwsInventoryType(type)?.quietWhenRefused).toBe(true);
      expect(aws).toContain(words);
    }

    expect(aws).toContain(
      "the subnet and VPC each resource runs in and the security groups that guard it, what each load balancer sends traffic to, and the network and node instances of each EKS cluster",
    );
    expect(aws).toContain("run the command again to list that type too");

    /*
     * #9692: the types each service lists itself (AwsServiceListings), on
     * the account's page before they report a metric - each quiet when a
     * role set up before is refused.
     */
    for (const [type, words] of [
      ["AWS::WAFv2::WebACL", "WAF web ACLs"],
      ["AWS::NetworkFirewall::Firewall", "Network Firewall firewalls"],
      [
        "AWS::GlobalAccelerator::Accelerator",
        "Global Accelerator accelerators",
      ],
      ["AWS::Cognito::UserPool", "Cognito user pools"],
      ["AWS::AppSync::GraphQLApi", "AppSync GraphQL APIs"],
      ["AWS::SageMaker::Endpoint", "SageMaker endpoints"],
    ] as Array<[string, string]>) {
      expect(getAwsInventoryRowTypes()).toContain(type);
      expect(getAwsInventoryType(type)?.quietWhenRefused).toBe(true);
      expect(aws).toContain(words);
    }

    expect(aws).toContain(
      `CloudFront distributions and their web ACLs once, in ${WAF_CLOUDFRONT_REGION}, and Global Accelerator accelerators once, in ${GLOBAL_ACCELERATOR_REGION}.`,
    );
    expect(aws).toContain("which are then listed before they report a metric");
  });

  it("says what an Azure connection lists in each subscription and how it connects them, with no role but Monitoring Reader", () => {
    const azure: string = section("Microsoft Azure");

    // Listed only (#9375): subnets out of their networks, and network security groups.
    for (const type of AZURE_LISTED_ONLY_TYPES) {
      expect(isInventoryOnlyCloudResourceType(CloudProvider.Azure, type)).toBe(
        true,
      );
    }

    expect(azure).toContain(
      "and also each virtual network's subnets and every network security group, with its rules",
    );
    expect(azure).toContain(
      "what each load balancer and application gateway sends traffic to, and the network and node scale sets of each AKS cluster",
    );
    expect(azure).toContain(
      `**${AZURE_READ_ONLY_ROLE}** reads all of it, so there is nothing more to grant.`,
    );
  });

  it("names the roles the Azure and Google Cloud commands grant", () => {
    expect(section("Microsoft Azure")).toContain(`**${AZURE_READ_ONLY_ROLE}**`);
    // The role costs are read with, on the same scope.
    expect(section("Microsoft Azure")).toContain(`**${AZURE_COST_ROLE}**`);
    expect(GCP_READ_ONLY_ROLE).toBe("roles/monitoring.viewer");

    // Each Google Cloud role the command grants, by the name its console shows.
    const consoleNames: Record<string, string> = {
      "roles/monitoring.viewer": "Monitoring Viewer",
      "roles/cloudasset.viewer": "Cloud Asset Viewer",
      "roles/logging.viewer": "Logs Viewer",
      "roles/servicehealth.viewer": "Service Health Viewer",
      "roles/bigquery.jobUser": "BigQuery Job User",
      "roles/recommender.computeViewer": "Compute Recommender Viewer",
    };

    expect(Object.keys(consoleNames).sort()).toEqual(
      [...GCP_READ_ONLY_ROLES, ...GCP_COST_ROLES].sort(),
    );

    for (const role of [...GCP_READ_ONLY_ROLES, ...GCP_COST_ROLES]) {
      expect(section("Google Cloud")).toContain(`**${consoleNames[role]}**`);
    }

    /*
     * Another subscription gets both of the app's roles; another project
     * every role but the query's, which runs in the key's own project.
     */
    expect(bashBlocks()).toContain(
      [
        `az role assignment create --assignee <APP_ID> --role "${AZURE_READ_ONLY_ROLE}" --scope /subscriptions/<SUBSCRIPTION_ID>`,
        `az role assignment create --assignee <APP_ID> --role "${AZURE_COST_ROLE}" --scope /subscriptions/<SUBSCRIPTION_ID>`,
      ].join("\n"),
    );
    expect(bashBlocks()).toContain(
      `for ROLE in ${[...GCP_READ_ONLY_ROLES, GCP_RECOMMENDER_ROLE].join(" ")}; do gcloud projects add-iam-policy-binding <PROJECT_ID> --member "serviceAccount:oneuptime-read-only@<KEY_PROJECT_ID>.iam.gserviceaccount.com" --role "$ROLE"; done`,
    );
  });

  it("says how often costs and the ways to spend less are read", () => {
    expect(CLOUD_COSTS_INTERVAL_MS).toBe(12 * 60 * 60 * 1000);
    expect(CLOUD_SAVINGS_INTERVAL_MS).toBe(24 * 60 * 60 * 1000);
    expect(PAGE).toContain(
      "Costs are read twice a day, and the ways to spend less and the commitments once a day.",
    );
    // The commitments are read with the ways to spend less: the savings lane.
    expect(source("lanes")).toContain("keepCommitments(");
  });

  it("names What to read as the form asks it, and the limits a connection reads to", () => {
    const scope: string | undefined = definition(
      CloudProvider.Azure,
    ).configFields.find((field: { key: string }): boolean => {
      return field.key === READ_SCOPE_FIELD_KEY;
    })?.title;

    expect(PAGE).toContain(`**${scope}**`);
    expect(source("connectorTypes")).toContain(
      "export const CLOUD_MAX_ORGANIZATION_ACCOUNTS: number = 50;",
    );
    expect(source("azure")).toContain(
      "export const AZURE_MAX_SUBSCRIPTIONS: number = 50;",
    );
    expect(PAGE).toContain("One connection reads up to 50 accounts.");
    expect(PAGE).toContain(
      "up to 50, unless you list some under **Subscriptions**",
    );
    expect(PAGE).toContain("reads up to 50 of its projects");
  });

  it("says how often the inventory is listed, how far back changes are read, and when an Azure secret is warned about", () => {
    expect(source("lanes")).toContain(
      "export const CLOUD_INVENTORY_INTERVAL_MS: number = 30 * 60 * 1000;",
    );
    expect(PAGE).toContain(
      "every 30 minutes a read lists every resource again",
    );
    expect(source("changeWindow")).toContain(
      "export const CLOUD_CHANGE_FIRST_LOOK_BACK_MS: number = 2 * 60 * 60 * 1000;",
    );
    expect(PAGE).toContain("2 hours back for changes");
    expect(source("azure")).toContain(
      "export const AZURE_SECRET_EXPIRY_WARNING_DAYS: number = 30;",
    );
    expect(PAGE).toContain("from 30 days before, each read warns about it");
    // An account on no support plan that includes AWS Health is asked a day later.
    expect(source("awsHealth")).toContain(
      "const HEALTH_PAUSE_MS: number = DAY_MS;",
    );
    expect(PAGE).toContain("OneUptime asks again a day later");
  });

  it("says how often each cloud is read, as the catalog defaults", () => {
    const rows: Array<Array<string>> = tables(
      section("What OneUptime reads"),
    )[0] as Array<Array<string>>;
    const header: Array<string> = rows[0] as Array<string>;
    const readEvery: Array<string> = rows.find(
      (row: Array<string>): boolean => {
        return row[0] === "Read every";
      },
    ) as Array<string>;

    expect(header).toEqual(["", "AWS", "Azure", "Google Cloud"]);

    for (const [column, provider] of [
      [1, CloudProvider.AWS],
      [2, CloudProvider.Azure],
      [3, CloudProvider.GCP],
    ] as Array<[number, CloudProvider]>) {
      expect(readEvery[column]).toBe(
        `${definition(provider).defaultReadIntervalInMinutes} minutes`,
      );
    }

    expect(PAGE).toContain(
      `Every ${definition(CloudProvider.Azure).defaultReadIntervalInMinutes} minutes for Azure and Google Cloud, and every ${definition(CloudProvider.AWS).defaultReadIntervalInMinutes} minutes for AWS`,
    );
  });

  it("says how many key metrics an Azure resource is read with", () => {
    expect(PAGE).toContain(
      `Up to ${AZURE_MAX_METRICS_PER_RESOURCE} key metrics per resource`,
    );
  });

  it("says how far back a first read and a read after a pause go", () => {
    const windows: string = source("windows");

    expect(windows).toContain("firstReadBackMs: HOUR_MS");
    expect(windows).toContain("maxBackMs: 6 * HOUR_MS");
    expect(PAGE).toContain("goes an hour back");
    expect(PAGE).toContain("goes back 6 hours at most");
  });

  it("says when a resource gone from the cloud is archived", () => {
    expect(source("resources")).toContain(
      "const DEFAULT_MONITORED_RESOURCE_AUTO_ARCHIVE_DAYS: number = 7;",
    );
    // A complete Azure listing archives what it no longer has, at once.
    expect(source("resourceSync")).toContain(
      "A resource gone from an account listed in full is archived.",
    );

    const row: Array<string> = (
      tables(section("What OneUptime reads"))[0] as Array<Array<string>>
    ).find((cells: Array<string>): boolean => {
      return cells[0] === "A deleted resource";
    }) as Array<string>;

    expect(row).toEqual([
      "A deleted resource",
      "Archived once a full listing no longer has it",
      "Archived once a full listing no longer has it",
      "Archived once a full listing no longer has it",
    ]);
    // A resource no listing has, only metrics: after the 7 days.
    expect(PAGE).toContain(
      "A resource that only reports metrics, which no listing has, is archived after 7 days without metrics.",
    );
  });

  it("states each cloud's price as the test's estimate uses it", () => {
    const rows: Array<Array<string>> = (
      tables(section("What OneUptime reads"))[1] as Array<Array<string>>
    ).slice(1);
    const price: (cloud: string) => string = (cloud: string): string => {
      return (
        rows.find((row: Array<string>): boolean => {
          return row[0] === cloud;
        }) as Array<string>
      )[1] as string;
    };

    expect(price("AWS")).toContain(
      `$${AWS_GET_METRIC_DATA_USD_PER_THOUSAND_METRICS} per 1,000 metrics`,
    );
    expect(price("Azure")).toContain(
      `The first ${written(AZURE_FREE_METRIC_READS_PER_SUBSCRIPTION)} metric reads a month of each subscription are free, then $${AZURE_USD_PER_THOUSAND_METRIC_READS} per 1,000`,
    );
    expect(price("Google Cloud")).toContain(
      `The first ${written(GCP_FREE_TIME_SERIES_PER_MONTH)} time series read a month are free, then $${GCP_USD_PER_MILLION_TIME_SERIES.toFixed(2)} per million`,
    );
  });

  /*
   * A Service Bus or Event Hubs namespace's key metrics are split per
   * queue, topic and event hub by the EntityName dimension, in the one
   * Azure Monitor call its read makes anyway. Azure bills a call, not a
   * series, so the page states the cost of a namespace of 50 queues at the
   * default read interval: an hour's reads, one call each.
   */
  it("says a namespace's queues are read in its one call a read, what that costs an hour, and how many a read takes", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith(
          "A Service Bus or Event Hubs namespace's key metrics",
        );
      });
    const minutes: number = definition(
      CloudProvider.Azure,
    ).defaultReadIntervalInMinutes;

    expect(paragraph).toBeDefined();

    for (const type of [
      "Microsoft.ServiceBus/namespaces",
      "Microsoft.EventHub/namespaces",
    ]) {
      const keyMetrics: AzureTypeKeyMetrics = getAzureKeyMetrics(
        type,
      ) as AzureTypeKeyMetrics;

      expect({ type, splitBy: keyMetrics.splitByDimension }).toEqual({
        type,
        splitBy: AZURE_ENTITY_NAME_DIMENSION,
      });
      // One call reads them all.
      expect(keyMetrics.metrics.length).toBeLessThanOrEqual(
        AZURE_MAX_METRICS_PER_RESOURCE,
      );
    }

    // The split rides on the resource's own call, never a call per queue.
    expect(source("azure")).toContain(
      "? { splitBy, top: AZURE_MAX_SPLIT_SERIES_PER_METRIC }",
    );
    expect(60 % minutes).toBe(0);
    expect(paragraph).toContain(
      `split by the \`${AZURE_ENTITY_NAME_DIMENSION}\` dimension, in the same one call per namespace and read`,
    );
    expect(paragraph).toContain(
      `read every ${minutes} minutes, a namespace of 50 queues costs ${60 / minutes} calls an hour, as a namespace of one does`,
    );
    expect(paragraph).toContain(
      `A read takes up to ${written(AZURE_MAX_SPLIT_SERIES_PER_METRIC)} of them per namespace, and says so when there are more.`,
    );
    expect(paragraph).toContain("](/docs/telemetry/queues#azure-service-bus)");
    expect(paragraph).toContain(
      "where that receiver also reads a metric of a queue, its figures are kept and the connection's left out",
    );
  });

  /*
   * A Container App's Requests are read split by statusCodeCategory
   * (#10837), in a call of their own - a call's filter splits every metric
   * in it that has the dimension - which the Container Apps of a
   * subscription and Region share in batches of 50: the page states what
   * that adds an hour at the default read interval.
   */
  it("says a Container App's Requests are a call of their own by status code category, which 50 share, and what that costs an hour", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith("A Container App's `Requests` are read");
      });
    const minutes: number = definition(
      CloudProvider.Azure,
    ).defaultReadIntervalInMinutes;

    expect(paragraph).toBeDefined();
    expect(
      getAzureKeyMetricSplit("Microsoft.App/containerApps", "Requests"),
    ).toBe("statusCodeCategory");
    // Its resources share the split's batches, of as many as any batch holds.
    expect(source("azure")).toContain("batchesSplit: true,");
    expect(AZURE_METRICS_BATCH_MAX_RESOURCES).toBe(50);
    expect(60 % minutes).toBe(0);
    expect(paragraph).toContain("read once per status code category");
    expect(paragraph).toContain(
      `read every ${minutes} minutes, up to ${AZURE_METRICS_BATCH_MAX_RESOURCES} Container Apps cost ${60 / minutes} more calls an hour, as one does.`,
    );
  });

  /*
   * A metric Azure Monitor keeps at five minutes at its finest takes a call
   * of its own (#9566): the few marked as earning it are read every 15
   * minutes, three points a call, which the page states with what it costs
   * an hour at the default read interval.
   */
  it("says which Azure metrics are read at five minutes, how often and what that costs an hour", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith("A few key metrics Azure Monitor keeps");
      });
    const minutes: number = definition(
      CloudProvider.Azure,
    ).defaultReadIntervalInMinutes;

    expect(paragraph).toBeDefined();
    expect(AZURE_FIVE_MINUTE_GRAIN).toBe("PT5M");
    expect(paragraph).toContain(
      "keeps at five minutes at their finest, such as an App Service app's health check and an Azure Cosmos DB account's storage",
    );
    expect(hasAzureFiveMinuteKeyMetrics("Microsoft.Web/sites")).toBe(true);
    expect(
      hasAzureFiveMinuteKeyMetrics("Microsoft.DocumentDB/databaseAccounts"),
    ).toBe(true);
    expect(paragraph).toContain(
      `are read in a call of their own every ${AZURE_FIVE_MINUTE_READ_MINUTES} minutes, ${AZURE_FIVE_MINUTE_READ_MINUTES / 5} points a call`,
    );
    // An hour's reads at the default interval: one five-minute call each 15.
    expect(
      (60 / (60 * 24 * 30)) * getAzureFiveMinuteReadsPerMonth(minutes),
    ).toBe(60 / AZURE_FIVE_MINUTE_READ_MINUTES);
    expect(paragraph).toContain(
      `read every ${minutes} minutes, such a resource costs ${60 / AZURE_FIVE_MINUTE_READ_MINUTES} more calls an hour, and a resource without them nothing more`,
    );
    // Its row on the resource's page says so (CloudMonitoredResourceScope).
    expect(paragraph).toContain(
      `says it comes ${CLOUD_RESOURCE_FIVE_MINUTE_ROW_CAPTION}`,
    );
  });

  /*
   * Between their calls (#9740), a five-minute reading is kept for as long
   * as AZURE_FIVE_MINUTE_READING_HOLD_MS, an App Service app is judged by
   * its health check on the lines its rule draws, and a Cosmos DB account's
   * page leads with what it stores.
   */
  it("says how long a five-minute reading is kept, how a health check judges an app, and what a Cosmos DB account's page leads with", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith("A few key metrics Azure Monitor keeps");
      });

    expect(paragraph).toBeDefined();
    expect(AZURE_FIVE_MINUTE_READING_HOLD_MS % (60 * 1000)).toBe(0);
    expect(paragraph).toContain(
      `Between their calls, a resource keeps their last values until those are ${AZURE_FIVE_MINUTE_READING_HOLD_MS / (60 * 1000)} minutes old, so they do not come and go from its page and its health, and the tile of each says how old its value is.`,
    );

    // Degraded under every instance passing, Unhealthy under half of them.
    expect(CLOUD_HEALTH_CHECK_CRITICAL_PERCENT).toBe(50);
    expect(paragraph).toContain(
      "An App Service app with a health check is judged by it: **Degraded** once an instance fails it, and **Unhealthy** once fewer than half of its instances pass it.",
    );

    expect(
      getCloudHeadlineReadings(
        CloudProvider.Azure,
        "Microsoft.DocumentDB/databaseAccounts",
      )
        .slice(0, 3)
        .map((reading: CloudHeadlineReading): string => {
          return reading.label;
        }),
    ).toEqual(["Data size", "Index size", "Documents"]);
    expect(paragraph).toContain(
      "An Azure Cosmos DB account's page leads with its data size, its index size and its documents.",
    );
  });

  /*
   * A Compute Engine VM's memory and disks come from the Ops Agent (#9568):
   * the page says so with Google's install link, and how often a project
   * without it is asked.
   */
  it("says a VM's memory and disk use need the Ops Agent, with Google's install link, and how often a project without it is asked", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith("A Compute Engine VM's memory and disk use");
      });

    expect(paragraph).toBeDefined();
    expect(paragraph).toContain(`[Ops Agent](${GCP_OPS_AGENT_INSTALL_URL})`);
    expect(paragraph).toContain(
      "and links to Google's instructions for installing it",
    );
    expect(GCP_OPS_AGENT_ASK_EVERY_MS).toBe(60 * 60 * 1000);
    expect(paragraph).toContain(
      "A project none of whose VMs runs it is asked once an hour, not every read.",
    );
  });

  /*
   * The recommended monitors of a VM's memory and disks (#9741): the three
   * templates of what only the Ops Agent reports, offered to a VM that
   * reports it, on the window and the lines the page states, each with a
   * command over SSH from Cloud Shell.
   */
  it("says which recommended monitors a VM running the Ops Agent is offered, on what lines, and that one without it is offered none", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith("A Compute Engine VM's memory and disk use");
      });
    const templates: Array<CloudAlertTemplate> =
      getAllCloudAlertTemplates().filter(isCloudAlertTemplateOfOpsAgent);

    expect(paragraph).toBeDefined();
    expect(
      templates.map((template: CloudAlertTemplate): string => {
        return `${template.name} at ${template.threshold}`;
      }),
    ).toEqual([
      `Memory Nearly Full at ${CLOUD_MEMORY_HIGH_PERCENT}`,
      `Disk Nearly Full at ${CLOUD_STORAGE_HIGH_PERCENT}`,
      `Disk Full at ${CLOUD_STORAGE_FULL_PERCENT}`,
    ]);

    for (const template of templates) {
      // Offered only to a VM that reports what it reads.
      expect({
        id: template.id,
        requiresReading: template.requiresReading,
      }).toEqual({ id: template.id, requiresReading: true });
    }

    expect(CLOUD_ALERT_WINDOWS[CloudProvider.GCP]).toBe(
      RollingTime.Past15Minutes,
    );
    expect(paragraph).toContain(
      `A VM that reports them is offered three more recommended monitors, each over 15 minutes: its memory at ${CLOUD_MEMORY_HIGH_PERCENT}% or more, and any one of its disks at ${CLOUD_STORAGE_HIGH_PERCENT}% or more and at ${CLOUD_STORAGE_FULL_PERCENT}% or more.`,
    );

    expect(
      getGceSshCommand({
        attributes: {
          "resource.project_id": "shop-prod",
          "resource.zone": "us-central1-a",
        },
        resourceName: "web-1",
        command: "df -h",
      }),
    ).toBe(
      "gcloud compute ssh web-1 --zone us-central1-a --project shop-prod --command 'df -h'",
    );
    expect(paragraph).toContain(
      "Each one's incident gives the `gcloud compute ssh` command that shows what fills the VM, to run in Google Cloud Shell.",
    );
    expect(paragraph).toContain(
      "A VM without the agent is offered none of the three.",
    );
  });

  /*
   * The two key metrics their clouds deprecate (#9739): no longer read,
   * what replaces each, how a moved Metrics monitor's thresholds changed,
   * where it says so, and that its criteria want a review.
   */
  it("says which deprecated metrics are no longer read, what replaces them, and that a moved monitor's criteria want a review", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith(
          "Two key metrics their clouds deprecate are no longer read",
        );
      });
    const cosmos: AzureTypeKeyMetrics = getAzureKeyMetrics(
      "Microsoft.DocumentDB/databaseAccounts",
    ) as AzureTypeKeyMetrics;
    const gcpRead: Array<string> = getGcpReadMetrics().map(
      (metric: GcpReadMetric): string => {
        return metric.storedName;
      },
    );

    expect(paragraph).toBeDefined();

    // Azure Cosmos DB: ServerSideLatency is not read, its two successors are.
    expect(getAzureReadMetricNames(cosmos)).not.toContain("ServerSideLatency");
    expect(
      getAzureKeyMetricNames("Microsoft.DocumentDB/databaseAccounts"),
    ).toEqual(
      expect.arrayContaining([
        "ServerSideLatencyDirect",
        "ServerSideLatencyGateway",
      ]),
    );
    expect(paragraph).toContain(
      "an Azure Cosmos DB account's `ServerSideLatency`, which `ServerSideLatencyDirect` and `ServerSideLatencyGateway` replace",
    );

    // Pub/Sub: the publish operations are not read, the messages published are.
    expect(gcpRead).not.toContain(PUBSUB_PUBLISH_OPERATIONS_METRIC);
    expect(gcpRead).toContain(PUBSUB_MESSAGES_PUBLISHED_METRIC);
    expect(getGcpRetiredMetricCount("pubsub_topic")).toBe(0);
    expect(paragraph).toContain(
      `a Pub/Sub topic's \`${PUBSUB_PUBLISH_OPERATIONS_METRIC}\`, which \`${PUBSUB_MESSAGES_PUBLISHED_METRIC}\` replaces`,
    );
    expect(paragraph).toContain(
      `so each threshold compared with it is ${PUBSUB_PUBLISH_OPERATIONS_SCALE} times what it was`,
    );

    // The data migration that moved them, and the feed item each one gets.
    expect(source("dataMigrations")).toContain(
      "new MoveMonitorsOffRetiredCloudMetrics()",
    );
    expect(source("retiredMetricMoves")).toContain(
      "Review its criteria: its thresholds were set against the metric it read before.",
    );
    expect(source("monitorActivity")).toContain(
      'MONITOR_ACTIVITY_TITLE: string = "Recent activity"',
    );
    expect(paragraph).toContain(
      "A Metrics monitor that read one now reads what replaces it, and **Recent activity** on its **Overview** says what changed",
    );
    expect(paragraph).toContain("Review the criteria of a moved monitor.");

    // Charts and SLOs move as monitors do (#9980).
    expect(source("dataMigrations")).toContain(
      "new MoveChartsAndSlosOffRetiredCloudMetrics()",
    );
    expect(paragraph).toContain(
      "A dashboard's charts and an SLO's metric move the same way.",
    );

    /*
     * A monitor left on one is still read for (#9739's gap), says so on its
     * Overview (its Metrics card), and is moved once it can be: every hour.
     */
    expect(RetiredCloudMetricKeptReason.ResponseCode).toBeDefined();
    expect(source("monitorMetricsCard")).toContain(
      "<RetiredCloudMetricNotice queryConfigs={reads.queryConfigs} />",
    );
    expect(source("retiredMetricNotice")).toContain(
      "OneUptime still reads it for saved monitors and charts",
    );
    expect(source("workers")).toContain(
      'import "./Jobs/Cloud/MoveOffRetiredCloudMetrics";',
    );
    expect(paragraph).toContain(
      "One that could not be moved, such as a Pub/Sub monitor that reads publishes by their response code, still has its metric read for it, and its **Overview** says what to read instead; one of a Cosmos DB account that had reported neither latency moves within an hour of the account reporting one.",
    );
    expect(paragraph).not.toContain("reads nothing new");
  });

  /*
   * #9982: an Azure key metric kept at an hour, such as a Storage account's
   * used capacity, is kept between its hourly reads until it is 4 hours old.
   */
  it("says how long an hourly reading is kept", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith("A few key metrics Azure Monitor keeps");
      });

    expect(AZURE_HOURLY_READING_HOLD_MS).toBe(4 * 60 * 60 * 1000);
    expect(paragraph).toContain(
      `Azure Monitor keeps a few key metrics at an hour, such as an Azure Storage account's used capacity: they are read once an hour, when they are 2 hours old, and kept until they are ${AZURE_HOURLY_READING_HOLD_MS / (60 * 60 * 1000)} hours old.`,
    );
  });

  /*
   * #10026: an App Service app's file system usage, which Azure Monitor
   * keeps at six hours, is kept between its reads until it is 19 hours old.
   */
  it("says how long a six-hourly reading is kept", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith("A few key metrics Azure Monitor keeps");
      });

    expect(AZURE_SIX_HOURLY_READING_HOLD_MS).toBe(19 * 60 * 60 * 1000);
    expect(paragraph).toContain(
      `An App Service app's file system usage, which Azure Monitor keeps at six hours, comes every 6 hours, 12 to 18 hours after the period it measures, and is kept until it is ${AZURE_SIX_HOURLY_READING_HOLD_MS / (60 * 60 * 1000)} hours old.`,
    );
  });

  /*
   * #10028: a recommended monitor's window follows its connection's read
   * interval - read every hour, a 15-minute window is the past 2 hours -
   * and a monitor made before keeps its window.
   */
  it("says a monitor's window follows how often its connection is read", () => {
    const window: RollingTime = getCloudAlertWindow({
      template: getCloudAlertTemplate("cloud-azure-vm-high-cpu")!,
      readIntervalInMinutes: 60,
    });

    expect(window).toBe(RollingTime.Past2Hours);
    expect(PAGE).toContain(
      `A connection read less often gives each monitor a longer window, enough to judge every reading a read brings: read every hour, the last ${window.replace("Past ", "").toLowerCase()}. A monitor made before the interval changed keeps its window.`,
    );
  });

  /*
   * #9981: an App Service app with a health check is offered two monitors,
   * over the 30 minutes a metric Azure Monitor keeps at five minutes needs.
   */
  it("says which monitors an App Service app's health check is offered, over what window, and their first command", () => {
    const bullet: string | undefined = section("What you see in OneUptime")
      .split("\n")
      .find((line: string): boolean => {
        return line.startsWith("- **Recommended monitors.**");
      });
    const failing: CloudAlertTemplate | undefined = getCloudAlertTemplate(
      "cloud-azure-appservice-health-check-failing",
    );
    const mostFailing: CloudAlertTemplate | undefined = getCloudAlertTemplate(
      "cloud-azure-appservice-health-check-most-failing",
    );

    expect(CLOUD_FIVE_MINUTE_METRIC_WINDOW).toBe(RollingTime.Past30Minutes);
    expect(failing?.rollingTime).toBe(RollingTime.Past30Minutes);
    expect(mostFailing?.rollingTime).toBe(RollingTime.Past30Minutes);
    expect(failing?.threshold).toBe(100);
    expect(mostFailing?.threshold).toBe(CLOUD_HEALTH_CHECK_CRITICAL_PERCENT);
    expect(failing?.requiresReading).toBe(true);
    expect(failing?.firstCommand).toBeDefined();
    expect(bullet).toContain(
      "An App Service app with a health check is offered two more, over the last 30 minutes, as Azure Monitor keeps its metric at five minutes: one for an instance failing it, and one for fewer than half of its instances passing it, each incident giving the command for Azure Cloud Shell that names the instance that fails.",
    );
  });

  /*
   * A resource's other metrics (#9563) and the key metrics it did not
   * report (#9569): where they are listed and added, in the card's own
   * words, the caps the server keeps, and who may add them.
   */
  it("says where a resource's other metrics are listed and added, how many can be, and who may add them", () => {
    const paragraph: string | undefined = section("What OneUptime reads")
      .split(/\n\s*\n/)
      .find((block: string): boolean => {
        return block.startsWith(
          "A resource's **Metrics** tab lists, under **More Metrics**",
        );
      });

    expect(paragraph).toBeDefined();
    expect(paragraph).toContain(
      `At most ${CLOUD_MAX_ADDED_METRICS_PER_RESOURCE} added metrics are read for a resource, and ${CLOUD_MAX_ADDED_METRICS_PER_CONNECTION} for a connection`,
    );
    expect(paragraph).toContain(
      "Project Owners and Project Admins can add and remove them",
    );
    // A split's cap (#9808), and what Remove says first (#9807).
    expect(paragraph).toContain(
      `as a series for each value, up to ${CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES} for each resource`,
    );
    expect(paragraph).toContain(
      "**Remove** first names the monitors, dashboard widgets, SLOs and recording rules that read the metric",
    );
    // A Google Cloud split read for its busiest values alone, learned every hour (#10076).
    expect(GCP_SPLIT_LEARN_EVERY_MINUTES).toBe(60);
    expect(paragraph).toContain(
      `On Google Cloud, which bills every time series a read returns, OneUptime asks only for each resource's ${CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES} busiest values, and checks every hour which they are.`,
    );
    // A type's addition kept for the resources its readers read (#10078).
    expect(paragraph).toContain(
      "For a metric added for every resource of its type, **Remove** can instead keep it for just the resources they read, so the rest stop costing anything.",
    );
    expect(source("removeMetric")).toContain(
      'translationKey("Keep for These Resources")',
    );

    // The tab, the card and its button, as the Dashboard names them.
    expect(source("resourceSideMenu")).toContain('title: "Metrics"');
    for (const words of [
      '"More Metrics"',
      '"List Metrics"',
      "Project Owners and Project Admins can add and remove metrics.",
    ]) {
      expect(source("moreMetrics")).toContain(words);
    }
  });

  /*
   * A read that worked can still leave something out - a namespace's queues
   * past the cap among them - and says so in its warnings: the connection's
   * status on Cloud > Connect counts them and opens what each says.
   */
  it("says where a read's warnings show: the connection's status, which opens each one", () => {
    const table: string = source("table");

    expect(table).toContain('data-testid="cloud-connection-warnings"');
    expect(table).toContain("getReadWarningsWords(");
    expect(source("azure")).toContain(
      "queues, topics or event hubs: a read takes the metrics of",
    );
    expect(PAGE).toContain(":::details A read has warnings");
    expect(PAGE).toContain(
      `or the queues of a namespace past the first ${written(AZURE_MAX_SPLIT_SERIES_PER_METRIC)}.`,
    );
    expect(PAGE).toContain(
      "On **Cloud → Connect**, the connection's status then says how many warnings its last read had: select them to read each one.",
    );
  });

  it("names the variables a self-hosted OneUptime's AWS identity is read from", () => {
    const identity: string = source("serverIdentity");

    for (const variable of [
      "CLOUD_CONNECT_AWS_ACCESS_KEY_ID",
      "CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY",
    ]) {
      expect(identity).toContain(`process.env["${variable}"]`);
      expect(PAGE).toContain(`\`${variable}\``);
    }
  });

  /*
   * A role is used only when it requires the project's external id: checked
   * by signing in once with an id no project has, the pass kept a day and a
   * refusal an hour (AwsSts, #10405), for every server at once, and a test
   * of a saved connection kept the same way (#10424). The page says so, and
   * what the refusal means, in the words the check and its message use.
   */
  it("says a role must require the project's external ID, how and how often OneUptime checks it, and what the refusal means", () => {
    const projectId: string = "11111111-1111-4111-8111-111111111111";
    const externalId: string = getAwsExternalIdForProject(projectId);
    const heading: string =
      ":::details The role lets OneUptime sign in without your project's external ID";

    expect(PAGE).toContain(
      "OneUptime signs in to a role only when its trust policy requires your project's external ID, with the `sts:ExternalId` condition the command writes.",
    );
    // The condition the refusal names is the one the command writes.
    expect(
      getAwsRoleSetupCommand({
        trustedPrincipalArn: "arn:aws:iam::999988887777:root",
        externalId,
      }),
    ).toContain(getAwsExternalIdConditionText(externalId));
    expect(getRoleWithoutExternalIdMessage(projectId)).toContain(
      getAwsExternalIdConditionText(externalId),
    );

    // A pass holds a day, for every server that reads the role.
    expect(ROLE_CHECK_PASS_MS).toBe(24 * 60 * 60 * 1000);
    expect(PAGE).toContain(
      "Before it reads anything through a role, and again each day, it signs in once with an external ID no project has: AWS refusing that sign-in is the pass, so the role's CloudTrail shows an `AccessDenied` from OneUptime about once a day, however many OneUptime servers read it.",
    );
    expect(PAGE).not.toContain("for each OneUptime server that reads it");
    // A refusal holds an hour, unless a test that passes replaces it.
    expect(ROLE_CHECK_REFUSAL_MS).toBe(60 * 60 * 1000);
    expect(PAGE).toContain(
      "A test checks the role again right away, and once it passes, reads use the role straight away; without a test, they check it again within the hour.",
    );

    // The troubleshooting entry is named after what the refusal says.
    expect(PAGE).toContain(heading);
    expect(getRoleWithoutExternalIdMessage(projectId)).toContain(
      heading.replace(":::details The role", "This role"),
    );
  });

  /*
   * Savings actions (#11010): each choice as the form names it, and every
   * action it grants, as the setup commands grant them.
   */
  it("says what each Savings actions choice lets OneUptime change, and lists every action it grants", () => {
    const savings: string = section("Savings actions");
    const field: { title: string; options?: Array<{ label: string }> } =
      definition(CloudProvider.AWS).configFields.find(
        (candidate: { key: string }): boolean => {
          return candidate.key === SAVINGS_ACTIONS_FIELD_KEY;
        },
      ) as { title: string; options?: Array<{ label: string }> };
    const [choices, grants] = tables(savings) as [
      Array<Array<string>>,
      Array<Array<string>>,
    ];
    const actionsOf: (cell: string) => Array<string> = (
      cell: string,
    ): Array<string> => {
      return cell
        .split(",")
        .map((action: string): string => {
          return action.split("`").join("").trim();
        })
        .sort();
    };

    expect(savings).toContain(`**${field.title}**`);
    expect(
      choices.slice(1).map((row: Array<string>): string => {
        return (row[0] as string).split("*").join("");
      }),
    ).toEqual(
      (field.options || []).map((option: { label: string }): string => {
        return option.label;
      }),
    );
    expect(savings).toContain(`\`${AWS_SAVINGS_ACTIONS_POLICY_NAME}\``);
    expect(savings).toContain(`**${AZURE_SAVINGS_ACTIONS_ROLE}**`);
    expect(savings).toContain(`\`${GCP_SAVINGS_ACTIONS_ROLE_ID}\``);
    expect(
      grants.slice(1).map((row: Array<string>): Array<unknown> => {
        return [
          row[0],
          actionsOf(row[1] as string),
          actionsOf(row[2] as string),
        ];
      }),
    ).toEqual([
      [
        "AWS",
        [...AWS_SAVINGS_ACTIONS_CLEAN_UP_ACTIONS, "ec2:CreateTags"].sort(),
        [...AWS_SAVINGS_ACTIONS_RESIZE_ACTIONS].sort(),
      ],
      [
        "Azure",
        [...AZURE_SAVINGS_ACTIONS_CLEAN_UP_ACTIONS].sort(),
        [...AZURE_SAVINGS_ACTIONS_RESIZE_ACTIONS].sort(),
      ],
      [
        "Google Cloud",
        [...GCP_SAVINGS_ACTIONS_CLEAN_UP_PERMISSIONS].sort(),
        [...GCP_SAVINGS_ACTIONS_RESIZE_PERMISSIONS].sort(),
      ],
    ]);
  });

  it("names the form's fields, buttons and menu as the dashboard draws them", () => {
    const form: string = source("form");
    const table: string = source("table");
    const readInterval: string | undefined = definition(
      CloudProvider.AWS,
    ).configFields.find((field: { key: string }): boolean => {
      return field.key === READ_INTERVAL_FIELD_KEY;
    })?.title;

    expect(form).toContain('title: "What the command printed"');
    expect(PAGE).toContain("**What the command printed**");
    expect(PAGE).toContain(`**${readInterval}**`);
    expect(PAGE).toContain(`**${MORE_FIELDS_SECTION_TITLE}**`);
    expect(table).toContain('title: "View error"');
    expect(PAGE).toContain("**View error**");
    expect(source("sideMenu")).toContain('title: "Connect"');
    expect(PAGE).toContain("**Cloud → Connect**");

    for (const method of definition(CloudProvider.AWS).authMethods) {
      expect(PAGE).toContain(`**${method.title}**`);
    }

    for (const cloud of CloudConnectionCatalog) {
      expect(PAGE).toContain(`pick **${cloud.title}**`);
    }
  });
});

/*
 * Cloud Costs and Savings, held to the code that reads them: where the
 * Dashboard's setup steps link, the roles and actions it names, how far a
 * read goes back and how the month is projected, the billing export a
 * Google Cloud connection is told about, and the budgets' form and checks.
 */
describe("Cloud Costs and Savings", () => {
  const COSTS_PAGE: string = readPage("en", CLOUD_COSTS);

  function costsSection(heading: string): string {
    const headings: Array<DocsHeading> = scanMarkdown(COSTS_PAGE).headings;
    const index: number = headings.findIndex((entry: DocsHeading): boolean => {
      return entry.level === 2 && entry.text === heading;
    });

    expect({ heading, found: index >= 0 }).toEqual({ heading, found: true });

    const next: DocsHeading | undefined = headings
      .slice(index + 1)
      .find((entry: DocsHeading): boolean => {
        return entry.level <= 2;
      });
    const lines: Array<string> = COSTS_PAGE.split(LINE_BREAK);

    return lines
      .slice(
        (headings[index] as DocsHeading).line,
        next ? next.line - 1 : lines.length,
      )
      .join("\n");
  }

  it("is in the docs, under the Cloud group, after the account and its resources", () => {
    expect(NAV_PAGES).toContain(CLOUD_COSTS);
    // Connect a Cloud Account, Cloud Resources, then what the accounts cost.
    expect(NAV_PAGES.indexOf(CLOUD_COSTS)).toBe(
      NAV_PAGES.indexOf(CLOUD_ACCOUNTS) + 2,
    );
    expect(NAV_PAGES[NAV_PAGES.indexOf(CLOUD_ACCOUNTS) + 1]).toBe(
      "telemetry/cloud-resources",
    );
  });

  it("is where the Dashboard's cost and savings steps link, on each cloud's heading, and where turning on AWS's costs per resource is", () => {
    const words: string = source("costWords");
    const anchors: Set<string> = anchorsOf("en", CLOUD_COSTS);
    const links: Array<string> = Array.from(
      words.matchAll(/"\/docs\/telemetry\/cloud-costs#([a-z-]+)"/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(links.sort()).toEqual(
      [
        "amazon-web-services",
        "costs-per-resource",
        "google-cloud",
        "microsoft-azure",
      ].sort(),
    );
    // Costs per resource is its own heading, under AWS's section.
    expect(costsSection("Amazon Web Services")).toContain(
      "### Costs per resource",
    );
    // Commitments link where costs do: each cloud's own section.
    expect(source("commitmentsCard")).toContain(
      "COST_SETUP_DOCS_PATHS[row.account.provider as CloudProvider]",
    );
    // Savings link where costs do: each cloud's own section.
    expect(words).toContain(
      "SAVINGS_SETUP_DOCS_PATHS: Readonly<Record<CloudProvider, string>> =\n  COST_SETUP_DOCS_PATHS;",
    );

    for (const anchor of links) {
      expect(anchors.has(anchor)).toBe(true);
    }

    for (const cloud of CloudConnectionCatalog) {
      expect(scanMarkdown(COSTS_PAGE).headings).toContainEqual(
        expect.objectContaining({ level: 2, text: cloud.title }),
      );
    }
  });

  /*
   * A change for a saving waits for an owner under Waiting for Approval,
   * and the Cloud side menu counts what waits beside Savings (#12553), in
   * amber, as Data Security's AI counts its proposals.
   */
  it("says the side menu counts the changes waiting for approval beside Savings, as the Cloud menu counts them", () => {
    const sideMenu: string = source("sideMenu").replace(/\s+/g, " ");

    expect(sideMenu).toContain("modelType: CloudSavingsAction,");
    expect(sideMenu).toContain("status: CloudSavingsActionStatus.Proposed,");
    expect(sideMenu).toContain("badgeType: BadgeType.WARNING,");
    expect(sideMenu).toContain("...(getSavingsWaitingCount() || {}),");
    // The Savings page lists them under the same words.
    expect(source("savingsPage")).toContain("CloudSavingsWaitingCard");
    expect(costsSection("Act on savings")).toContain(
      "Otherwise it waits under **Waiting for Approval** for an owner to **Approve** it, or to **Dismiss** it with a reason. While it waits, the side menu counts it beside **Savings**, with every other change waiting for approval.",
    );
  });

  it("names the AWS actions costs and recommendations are read with, as the access gets them", () => {
    const aws: string = costsSection("Amazon Web Services");

    for (const action of [
      "ce:GetCostAndUsage",
      "savingsplans:DescribeSavingsPlans",
      "cost-optimization-hub:ListRecommendations",
      "cost-optimization-hub:GetRecommendation",
    ]) {
      expect({ action, granted: isAwsActionGranted(action) }).toEqual({
        action,
        granted: true,
      });
      expect(aws).toContain(`\`${action}\``);
    }

    // Cost Explorer's reads, granted as the three families the page names.
    for (const family of [
      "ce:GetCostAndUsage*",
      "ce:GetSavingsPlans*",
      "ce:GetReservation*",
    ]) {
      expect(AWS_READ_ONLY_ACTIONS).toContain(family);
      expect(aws).toContain(`\`${family}\``);
    }
  });

  it("names the roles Azure and Google Cloud read them with, and gives an older Azure app the role word for word", () => {
    const azure: string = costsSection("Microsoft Azure");
    const gcp: string = costsSection("Google Cloud");

    expect(azure).toContain(`**${AZURE_COST_ROLE}**`);
    expect(azure).toContain(`**${AZURE_READ_ONLY_ROLE}**`);
    expect(azure).toContain(
      `az role assignment create --assignee <APP_ID> --role "${AZURE_COST_ROLE}" --scope /subscriptions/<SUBSCRIPTION_ID>`,
    );
    expect(GCP_COST_QUERY_ROLE).toBe("roles/bigquery.jobUser");
    expect(GCP_RECOMMENDER_ROLE).toBe("roles/recommender.computeViewer");
    expect(gcp).toContain("**BigQuery Job User**");
    expect(gcp).toContain("**Compute Recommender Viewer**");
    // What the billing export's dataset is read with, as the read asks for it.
    expect(source("gcpCosts")).toContain(
      "Give it BigQuery Data Viewer on the export's dataset",
    );
    expect(gcp).toContain("**BigQuery Data Viewer**");
  });

  it("names the billing export's field as the form draws it, and the detailed export's table", () => {
    const field: string | undefined = definition(
      CloudProvider.GCP,
    ).configFields.find((entry: { key: string }): boolean => {
      return entry.key === GCP_BILLING_EXPORT_TABLE_FIELD_KEY;
    })?.title;

    expect(field).toBe("Billing export table");
    expect(costsSection("Google Cloud")).toContain(`**${field}**`);
    expect(PAGE).toContain(`**${field}**`);
    expect(source("gcpCosts")).toContain('"gcp_billing_export_resource_v1_"');
    expect(COSTS_PAGE).toContain(
      "`<PROJECT_ID>.<DATASET>.gcp_billing_export_resource_v1_<BILLING_ACCOUNT_ID>`",
    );
    expect(COSTS_PAGE).toContain(`**${MORE_FIELDS_SECTION_TITLE}**`);
  });

  it("says how far a first read goes back, how the month is projected and how often each is read", () => {
    const window: string = source("costWindow");

    expect(window).toContain(
      "return { start: addUtcMonths(startOfUtcMonth(today), -2), end };",
    );
    expect(COSTS_PAGE).toContain(
      "A connection's first read goes back to the start of the month before last.",
    );
    expect(window).toContain("today.getUTCDate() <= 5 && lastMonth < weekBack");
    expect(COSTS_PAGE).toContain(
      "Each read takes the last week again, and all of last month in a month's first days",
    );
    expect(CLOUD_COST_PACE_DAYS).toBe(7);
    expect(COSTS_PAGE).toContain("the average of the last seven full days");
    expect(COSTS_PAGE).toContain("read twice a day");
    expect(COSTS_PAGE).toContain("read once a day");
    // Not set up: the next read of the costs, its interval at most.
    expect(COSTS_PAGE).toContain(
      "The first figures come with the next read, within 12 hours.",
    );
  });

  it("names the budget form's fields as the page draws them, its default thresholds, and when budgets are checked", () => {
    const budgets: string = source("budgets");
    // A title wrapped onto lines of its own reads as one line here.
    const words: string =
      `${source("budgetWords")}\n${source("budgetScopeTarget")}`
        .replace(/\(\s+/g, "(")
        .replace(/,\s*\)/g, ")");
    const section: string = costsSection("Budgets");

    // The titles the form writes as they are.
    for (const title of [
      "Cost Basis",
      "Alert At",
      "Alert When On Course To Pass",
      "Alert On Unusual Days",
      "Alert Severity",
      "On-Call Policies",
    ]) {
      expect(budgets).toContain(`title: "${title}",`);
      expect(section).toContain(`**${title}**`);
    }

    // The titles it holds as words the reader's language says (#11008).
    for (const title of [
      "Applies To",
      "Account",
      "Cost Group",
      "Filter",
      "Period",
      "Amount",
      "First Month of the Year",
      "Budget Plan",
      "Monthly Plan",
      "Notify",
      "Notify the Cost Group's Team",
    ]) {
      expect(words).toContain(`translationKey("${title}")`);
      expect(section).toContain(`**${title}**`);
    }

    expect(CLOUD_BUDGET_DEFAULT_THRESHOLDS).toEqual([80, 100]);
    expect(section).toContain("80 and 100 to start with");
    expect(source("budgetJob")).toContain("schedule: EVERY_HOUR");
    expect(section).toContain(
      "A budget is checked after every read of the costs and every hour.",
    );
    expect(source("sideMenu")).toContain('title: "Budgets"');
    expect(COSTS_PAGE).toContain("**Cloud → Spend → Budgets**");
  });

  it("says what makes a day unusual as findCloudCostAnomalies judges it, where Costs lists it and when a budget tells it", () => {
    const unusual: string = costsSection("Budgets").replace(/\s+/g, " ");

    expect(CLOUD_COST_ANOMALY_DAYS_JUDGED).toBe(14);
    expect(CLOUD_COST_ANOMALY_BASELINE_DAYS).toBe(14);
    expect(unusual).toContain(
      "each of an account's last 14 full days is held to the 14 days before it.",
    );
    expect(CLOUD_COST_ANOMALY_SERVICE_RATIO).toBe(2);
    expect(CLOUD_COST_ANOMALY_ACCOUNT_RATIO).toBe(1.5);
    expect(unusual).toContain(
      "A day is unusual when a service cost twice its usual day or more, or the whole account one and a half times its usual day or more.",
    );
    expect(CLOUD_COST_ANOMALY_MIN_INCREASE).toBe(10);
    expect(CLOUD_COST_ANOMALY_MIN_SHARE_PERCENT).toBe(5);
    expect(unusual).toContain(
      "at least 10 more than usual, in the account's currency, and at least 5% of the account's usual day",
    );
    expect(CLOUD_COST_ANOMALY_MIN_HISTORY_DAYS).toBe(7);
    expect(unusual).toContain(
      "A day's usual is the median of the 14 days before it, so one spike moves it little, and an account is judged only once it has a week of costs.",
    );

    // Costs lists them, under the daily spend: the card's own title.
    expect(source("unusualDays")).toContain(
      'UNUSUAL_DAYS_TITLE: string = translationKey("Unusual days");',
    );
    const view: string = source("costsView");
    expect(view.indexOf("<CloudUnusualDaysCard")).toBeGreaterThan(
      view.indexOf("<CloudDailySpendCard"),
    );
    expect(unusual).toContain(
      "**Cloud → Spend → Costs** marks the unusual days on the daily spend, above their bars, and lists them under it. Over every account, each mark opens its account's **Costs**.",
    );
    // The chart draws the card's own rows, and a mark opens the account's Costs.
    expect(view).toContain("markers={markers}");
    expect(view).toContain("getCloudUnusualDayMarkers({");
    expect(source("unusualDayMarkers")).toContain(
      "RouteMap[PageMap.CLOUD_ACCOUNT_VIEW_COSTS]",
    );

    // A budget tells each account's day once, the day it began, a week back at most.
    const evaluator: string = source("budgetEvaluator");
    expect(evaluator).toContain(
      "export const CLOUD_BUDGET_ANOMALY_MAX_AGE_DAYS: number = 7;",
    );
    expect(evaluator).toContain("getStartedCloudCostAnomalies(");
    expect(unusual).toContain(
      "A spike that goes on for days is reported on the day it began, and a day more than a week old is not reported.",
    );

    /*
     * A budget made before them keeps alerting as it did: the column comes
     * in false for the rows already there, and defaults to true after.
     */
    const migration: string = migrationSource(
      "AddCloudRightSizingEvidenceAndBudgetUnusualDays",
    );
    expect(migration).toContain(
      'ADD "alertOnAnomaly" boolean NOT NULL DEFAULT false',
    );
    expect(migration).toContain(
      'ALTER COLUMN "alertOnAnomaly" SET DEFAULT true',
    );
    expect(migration.indexOf("DEFAULT false")).toBeLessThan(
      migration.indexOf("SET DEFAULT true"),
    );
    expect(source("budgets")).toContain("alertOnAnomaly: true,");
    expect(unusual).toContain(
      "A budget made before these alerts existed does not raise them until you edit it and turn them on.",
    );
    expect(unusual).toContain("[Unusual days](#unusual-days)");
    expect(anchorsOf("en", CLOUD_COSTS).has("unusual-days")).toBe(true);
  });

  it("says how OneUptime sizes a resource no recommender speaks for, as CloudRightSizing sizes it", () => {
    const savings: string = costsSection("Ways to spend less").replace(
      /\s+/g,
      " ",
    );

    expect(CLOUD_RIGHT_SIZING_WINDOW_DAYS).toBe(14);
    expect(savings).toContain(
      "the CPU and memory readings its connection took over the last 14 days",
    );
    expect(CLOUD_RIGHT_SIZING_MAX_STEPS_DOWN).toBe(2);
    expect(CLOUD_RIGHT_SIZING_CPU_TARGET_PERCENT).toBe(60);
    expect(CLOUD_RIGHT_SIZING_CPU_PEAK_PERCENT).toBe(100);
    expect(CLOUD_RIGHT_SIZING_MEMORY_TARGET_PERCENT).toBe(70);
    expect(savings).toContain(
      "**Over-provisioned** when the size half as big, or a quarter, would still have room: on the smaller size, its CPU's 95th percentile would be at most 60%, its highest CPU reading at most 100%, and its memory's peak at most 70% when its memory is read.",
    );
    expect(CLOUD_RIGHT_SIZING_CPU_HOT_PERCENT).toBe(85);
    expect(CLOUD_RIGHT_SIZING_MEMORY_HOT_PERCENT).toBe(90);
    expect(savings).toContain(
      "**Under-provisioned** when its CPU's 95th percentile is 85% or more, or its memory's peak 90% or more: the size twice as big.",
    );
    expect(CLOUD_RIGHT_SIZING_MIN_OBSERVED_HOURS).toBe(6 * 24);
    expect(savings).toContain(
      "A resource is sized once it has 6 days of readings.",
    );
    expect(RIGHT_SIZING_TITLE).toBe("Right-sizing");
    expect(savings).toContain(`**${RIGHT_SIZING_TITLE}**`);
    expect(savings).toContain(
      `with ${CLOUD_SAVINGS_SOURCE_ONEUPTIME} as its source`,
    );

    // Every kind of resource it sizes is named, and none it does not.
    const named: Record<string, string> = {
      "AWS::EC2::Instance": "EC2 instances",
      "AWS::RDS::DBInstance": "RDS databases",
      "AWS::ElastiCache::CacheCluster": "ElastiCache clusters",
      "AWS::ElastiCache::ReplicationGroup": "ElastiCache clusters",
      "Microsoft.Compute/virtualMachines": "virtual machines",
      "Microsoft.DBforPostgreSQL/flexibleServers":
        "PostgreSQL and MySQL flexible servers",
      "Microsoft.DBforMySQL/flexibleServers":
        "PostgreSQL and MySQL flexible servers",
      "Microsoft.Web/serverfarms": "App Service plans",
      gce_instance: "Compute Engine VMs",
      cloudsql_database: "Cloud SQL instances",
    };
    expect(
      CLOUD_RIGHT_SIZING_PROFILES.map(
        (profile: CloudRightSizingProfile): string => {
          return profile.type;
        },
      ).sort(),
    ).toEqual(Object.keys(named).sort());
    for (const words of Object.values(named)) {
      expect(savings).toContain(words);
    }
  });

  it("says how AWS's costs per resource are turned on and read, as the setting and the read do it", () => {
    const aws: string = costsSection("Amazon Web Services").replace(
      /\s+/g,
      " ",
    );
    const field: { title: string; isAdvanced?: boolean | undefined } =
      definition(CloudProvider.AWS).configFields.find(
        (entry: { key: string }): boolean => {
          return entry.key === RESOURCE_COSTS_FIELD_KEY;
        },
      )!;
    const read: string = source("awsResourceCosts");

    // The setting, under the form's fold, by the title the form draws.
    expect(field.title).toBe("Costs per resource");
    expect(field.isAdvanced).toBe(true);
    expect(aws).toContain("### Costs per resource");
    expect(aws).toContain(
      `under **${MORE_FIELDS_SECTION_TITLE}** turn on **${field.title}**`,
    );
    // AWS alone: Azure and Google Cloud have no such setting.
    for (const provider of [CloudProvider.Azure, CloudProvider.GCP]) {
      expect(
        definition(provider).configFields.some(
          (entry: { key: string }): boolean => {
            return entry.key === RESOURCE_COSTS_FIELD_KEY;
          },
        ),
      ).toBe(false);
    }

    // The action, as the access gets it: in Cost Explorer's GetCostAndUsage family.
    expect(isAwsActionGranted("ce:GetCostAndUsageWithResources")).toBe(true);
    expect(AWS_READ_ONLY_ACTIONS).toContain("ce:GetCostAndUsage*");
    expect(aws).toContain("`ce:GetCostAndUsageWithResources`");
    expect(read).toContain(
      'AWS_RESOURCE_COST_ACTION: string =\n  "ce:GetCostAndUsageWithResources";',
    );

    // The 14 days Cost Explorer keeps, then the last three, once a day.
    expect(read).toContain("export const AWS_RESOURCE_COST_DAYS: number = 14;");
    expect(read).toContain(
      "export const AWS_RESOURCE_COST_RECENT_DAYS: number = 3;",
    );
    expect(read).toContain(
      "export const AWS_RESOURCE_COSTS_INTERVAL_MS: number = 24 * 60 * 60 * 1000;",
    );
    expect(aws).toContain(
      "for the last 14 days, once resource-level data is turned on",
    );
    expect(aws).toContain(
      "once a day: the 14 days the first time, then the last three again",
    );
    // What to turn on, as the read's own word for a refusal says it.
    expect(read).toContain(
      "Turn on resource-level data at daily granularity in the AWS Billing and Cost Management console's Cost Management preferences",
    );
    expect(aws).toContain(
      "open Cost Management preferences and turn on resource-level data at daily granularity",
    );
    expect(read).toContain("AWS prepares it within 48 hours.");
    expect(aws).toContain("AWS prepares it within 48 hours.");
    // An older connection's role needs the action: its command again.
    expect(aws).toContain(
      "A connection made before needs its setup command run again, which adds the action.",
    );
    expect(read).toContain("Run the setup command again to allow it.");
  });

  it("says how each cloud's commitments are read and shown, as the readers and the card do it", () => {
    const aws: string = costsSection("Amazon Web Services").replace(
      /\s+/g,
      " ",
    );
    const savings: string = costsSection("Ways to spend less").replace(
      /\s+/g,
      " ",
    );
    const card: string = source("commitmentsCard");

    /*
     * Read with the actions the access gets, in Cost Explorer's families:
     * four requests a day for their coverage and use, and six to twelve
     * for each commitment's own (AwsCommitmentInventory).
     */
    expect(source("awsCommitments")).toContain(
      'export const AWS_COMMITMENT_ACTIONS: ReadonlyArray<string> = [\n  "ce:GetSavingsPlansCoverage",\n  "ce:GetSavingsPlansUtilization",\n  "ce:GetReservationCoverage",\n  "ce:GetReservationUtilization",\n];',
    );
    for (const action of [
      "ce:GetSavingsPlansCoverage",
      "ce:GetSavingsPlansUtilization",
      "ce:GetSavingsPlansUtilizationDetails",
      "ce:GetReservationCoverage",
      "ce:GetReservationUtilization",
      "savingsplans:DescribeSavingsPlans",
    ]) {
      expect({ action, granted: isAwsActionGranted(action) }).toEqual({
        action,
        granted: true,
      });
      expect(aws).toContain(`\`${action}\``);
    }
    expect(aws).toContain(
      "the commitments are read with four a day for their coverage and use, and six to twelve more a day for each one's own",
    );
    expect(COSTS_PAGE).toContain("it adds the actions they are read with");

    // Over the last 30 days, on Savings and an account's Costs.
    expect(CLOUD_COMMITMENT_WINDOW_DAYS).toBe(30);
    expect(savings).toContain("### Commitments");
    expect(savings).toContain(
      "**Cloud → Spend → Savings** and an account's **Costs** show how much of the last 30 days' spend each account's commitments paid for, and how much of them was used, a line for each kind:",
    );
    expect(card).toContain(
      'COMMITMENTS_TITLE: string = translationKey("Commitments")',
    );
    expect(source("savingsPage")).toContain("<CloudCommitmentsCard");
    expect(source("accountCostsPage")).toContain("<CloudCommitmentsCard");

    // Each cloud's kinds, by the names the card draws them with.
    const kinds: Record<string, Array<string>> = {
      [CloudProvider.AWS]: ["Savings Plans", "Reserved Instances"],
      [CloudProvider.Azure]: ["savings plans", "reservations"],
      [CloudProvider.GCP]: ["committed use discounts"],
    };
    for (const provider of [
      CloudProvider.AWS,
      CloudProvider.Azure,
      CloudProvider.GCP,
    ]) {
      expect(
        CLOUD_COMMITMENT_KINDS[provider].map(
          (kind: CloudCommitmentKind): string => {
            return getCloudCommitmentKindLabel({ provider, kind });
          },
        ),
      ).toEqual(
        (kinds[provider] as Array<string>).map((name: string): string => {
          return provider === CloudProvider.AWS
            ? name
            : name.charAt(0).toUpperCase() + name.slice(1);
        }),
      );
      for (const name of kinds[provider] as Array<string>) {
        expect(savings).toContain(name);
      }
    }

    // Google Cloud's export does not say what went unused: neither does the card.
    expect(card).toContain('"Utilization not reported"');
    expect(savings).toContain(
      "The export does not say how much of a commitment went unused, so how much is used is not shown.",
    );
    // An organization's management account reads them for every account.
    expect(card).toContain('"Every account of the organization"');
    expect(savings).toContain(
      "An organization's management account reads them for every account of the organization.",
    );
    // Never added together across kinds.
    expect(card).toContain("so they are never added together");
    expect(savings).toContain("kinds are never added together");
  });

  it("says what Costs breaks the spend down by, as its breakdown card does", () => {
    const where: string = costsSection("Where the money goes").replace(
      /\s+/g,
      " ",
    );
    const card: string = source("breakdownCard");
    const options: string = source("breakdown");

    // The card's own title is the section's.
    expect(card).toContain(
      'BREAKDOWN_TITLE: string = translationKey("Where the money goes");',
    );
    for (const [label, value] of [
      ["Environments", "environment"],
      ["Apps", "app"],
      ["Tags", "tag"],
    ]) {
      expect(options).toContain(
        `{ label: translationKey("${label}"), value: "${value}" }`,
      );
    }
    /*
     * And as many more ways as the card offers that are no column of the
     * costs, counted from its own breakdowns: four since cost groups came
     * (#11625). CloudCostBreakdownDocs holds a bullet for each.
     */
    const moreWays: number = getCloudCostDimensionOptions(false).filter(
      (option: { value: CloudCostDimension }): boolean => {
        return !isCloudCostColumnDimension(option.value);
      },
    ).length;
    const countWord: string | undefined = [
      "zero",
      "one",
      "two",
      "three",
      "four",
      "five",
      "six",
      "seven",
    ][moreWays];

    expect(moreWays).toBeGreaterThan(2);
    expect(where).toContain(
      `**Cloud → Spend → Costs** breaks a period's spend down by service, Region, account or resource, and ${countWord} more ways:`,
    );
    // An Elastic Beanstalk environment's resources, by the tag AWS gives them.
    expect(ELASTIC_BEANSTALK_ENVIRONMENT_TAG).toBe(
      "elasticbeanstalk:environment-name",
    );
    expect(where).toContain(
      "an Elastic Beanstalk environment's resources by the tag AWS gives them",
    );
    expect(card).toContain(
      "Amazon ECS bills its tasks and App Service its plans, so their apps' costs stay their environment's.",
    );
    expect(where).toContain(
      "Amazon ECS bills its tasks and App Service its plans, so their apps' costs stay their environment's.",
    );
    // Tags: kept as read, and on AWS only with Costs per resource.
    expect(card).toContain(
      '"Each cost keeps the tags it had when it was read."',
    );
    expect(card).toContain(
      '"AWS costs carry tags once Costs per resource is turned on in their connection\'s settings."',
    );
    expect(where).toContain(
      "A cost keeps the tags it had when it was read: a Google Cloud billing export's labels, else the tags of the resource it is billed to, which on AWS needs Costs per resource.",
    );
    // The rest, under the list: a cost group's too since #11625.
    expect(options).toContain(
      '"{{amount}} is not in an App Platforms environment."',
    );
    expect(options).toContain('"{{amount}} is in no group."');
    expect(where).toContain(
      "Under the list, the card says what the rest came to: what is in no environment, what an environment is billed as a whole, what does not carry the tag, or what is in no group.",
    );
    /*
     * Read again once, as far back as a first read: for their tags (2),
     * for their amortized and net figures (3), then for their US dollars
     * (4, #12585).
     */
    expect(source("lanes")).toContain(
      "export const CLOUD_COSTS_READ_VERSION: number = 4;",
    );
    expect(where).toContain(
      "Costs read before tags were kept are read again once, as far back as a first read, so their tags fill in.",
    );
    expect(costsSection("Billed, amortized and net")).toContain(
      "Each connection reads its costs again once, as far back as a first read, so each basis fills in.",
    );
  });

  it("says which currency the figures are in, and what each cloud gives in US dollars, as the reads and Costs do (#12585)", () => {
    const section: string = costsSection(
      "Accounts in several currencies",
    ).replace(/\s+/g, " ");

    // Never converted here: each cloud's own US dollars, or none.
    expect(section).toContain("OneUptime never converts a cost itself.");
    expect(section).toContain(
      "AWS Cost Explorer gives costs in US dollars, whatever currency the invoice is paid in.",
    );
    expect(source("azureCosts")).toContain('name: "CostUSD"');
    expect(section).toContain(
      "Azure Cost Management gives US dollars beside the billing currency under a Microsoft Customer Agreement.",
    );
    expect(source("gcpCosts")).toContain(
      "SUM(SAFE_DIVIDE(cost, currency_conversion_rate)) AS billed_cost_usd,",
    );
    expect(section).toContain(
      "Google Cloud's billing export gives each cost's exchange rate, which turns it back into US dollars.",
    );

    // The figures' currency: the one that counts the most of the accounts.
    expect(section).toContain(
      "Figures over several accounts are in the currency that counts the most of them.",
    );

    const account: (
      currency: string,
      isConverted: boolean,
    ) => CloudAccountCostSummary = (
      currency: string,
      isConverted: boolean,
    ): CloudAccountCostSummary => {
      const figures: CloudAccountCostSummary = {
        state: CloudCostState.Reading,
        currency,
        monthToDate: 1,
        lastMonth: 1,
        monthFullDays: 1,
        lastMonthToDate: 1,
        projectedMonth: 1,
        last30Days: 1,
        topServices: [],
        readAt: "",
      };

      return isConverted ? { ...figures, inUsd: { ...figures } } : figures;
    };

    // "accounts all billed in euros add up in euros, as their invoices do"
    expect(
      getCloudCostTotalsCurrency([account("EUR", true), account("EUR", true)]),
    ).toBe("EUR");
    // "accounts billed in several currencies add up in US dollars when their clouds give enough of them"
    expect(
      getCloudCostTotalsCurrency([account("EUR", true), account("GBP", true)]),
    ).toBe("USD");
    expect(
      getCloudCostTotalsCurrency([account("EUR", true), account("USD", false)]),
    ).toBe("USD");

    // The note the pages show, in the section's words.
    expect(source("costWords")).toContain(
      '"Costs billed in another currency are shown in US dollars, as their cloud converted them."',
    );
    expect(section).toContain(
      "A note then says that costs billed in another currency are shown in US dollars, as their cloud converted them",
    );

    // Savings and commitments in the currency most accounts are billed in.
    expect(source("accountCostsPage")).toContain(
      "currency={read.totals.costs.billedCurrency}",
    );
    expect(section).toContain(
      "Savings and commitments add up in the currency most accounts are billed in, as no cloud converts them.",
    );

    // Read again once for them.
    expect(section).toContain(
      "Costs read before their US dollars were kept are read again once, as far back as a first read, so the US dollars fill in.",
    );
    expect(source("lanes")).toContain(
      "export const CLOUD_COSTS_READ_VERSION_BEFORE_USD: number = 3;",
    );
  });

  it("says who a budget tells below 100% and who it pages from 100%, as its notices and alerts do", () => {
    const section: string = costsSection("Budgets").replace(/\s+/g, " ");

    expect(section).toContain(
      "The people and teams to **Notify** are told by email and chat as the spend passes a share below 100%, with no alert, so nobody is paged for spend within the budget.",
    );
    expect(section).toContain(
      "From 100%, an alert is raised, they own it, and the **On-Call Policies** are paged. A budget with nobody to tell raises an alert at every share.",
    );
    // A share below 100% is told, with no alert, when there is someone to tell.
    expect(CLOUD_BUDGET_ALERT_FROM_PERCENT).toBe(100);
    expect(
      isCloudBudgetNoticeOnly({ threshold: 80, hasPeopleToNotify: true }),
    ).toBe(true);
    expect(
      isCloudBudgetNoticeOnly({ threshold: 100, hasPeopleToNotify: true }),
    ).toBe(false);
    expect(
      isCloudBudgetNoticeOnly({ threshold: 80, hasPeopleToNotify: false }),
    ).toBe(false);
    // A split year is held a month at a time.
    expect(section).toContain(
      "A year split by month is checked a month at a time, against that month's share.",
    );
  });

  it("says how a forecast is made as CloudCostForecast makes it, and how sure it is", () => {
    const forecasts: string = costsSection("Forecasts").replace(/\s+/g, " ");

    expect(CLOUD_COST_FORECAST_MONTHS_AHEAD).toBe(12);
    expect(forecasts).toContain(
      "**Cloud → Spend → Forecast** says what the spend is on course to cost in each of the next 12 months, for everything, an account, a cost group or a service",
    );
    expect(CLOUD_COST_PACE_DAYS).toBe(7);
    expect(forecasts).toContain(
      "**This month** is what it cost so far, with each day still to come at the average of the last seven full days, as a budget projects it.",
    );
    expect(CLOUD_COST_FORECAST_MIN_MONTHS_FOR_TREND).toBe(3);
    expect(forecasts).toContain(
      "**With fewer than 3 full months**, each month ahead is that pace carried forward, with no likely range",
    );
    expect(forecasts).toContain("**From 3 full months**, a trend runs through");
    expect(CLOUD_COST_FORECAST_MIN_MONTHS_FOR_SEASON).toBe(12);
    expect(forecasts).toContain("**From 12 full months**, each calendar month");
    expect(CLOUD_COST_FORECAST_CONFIDENCE_PERCENT).toBe(80);
    expect(forecasts).toContain("where it should land 8 times in 10");
    expect(CLOUD_COST_FORECAST_MIN_SPREAD).toBe(0.05);
    expect(forecasts).toContain("never narrower than 5% either side");
    expect(forecasts).toContain(
      "A forecast is no promise: a new service, a migration or a price change moves the months ahead in ways no past month shows.",
    );
    expect(forecasts).toContain("**What If**");
    expect(forecasts).toContain("**Save as Budget Plan**");
    // The page applies the what-if as it is typed, and saves the plan.
    expect(source("forecastPage")).toContain("applyCloudCostGrowth(");
    expect(source("forecastPage")).toContain("<CloudForecastSavePlan");
    expect(source("budgetWords")).toContain('translationKey("What If")');
    expect(source("budgetWords")).toMatch(
      /translationKey\(\s*"Save as Budget Plan",?\s*\)/,
    );
    expect(source("sideMenu")).toContain('title: "Forecast"');
    expect(anchorsOf("en", CLOUD_COSTS).has("forecasts")).toBe(true);
  });

  it("names the API's budget fields and reads as the API takes them", () => {
    const api: string = costsSection("Budgets and forecasts in the API");

    for (const scope of Object.values(CloudBudgetScope)) {
      expect(api).toContain(`\`${scope}\``);
    }

    for (const period of Object.values(CloudBudgetPeriod)) {
      expect(api).toContain(`\`${period}\``);
    }

    for (const split of Object.values(CloudBudgetPlanSplit)) {
      expect(api).toContain(`\`${split}\``);
    }

    for (const method of Object.values(CloudCostForecastMethod)) {
      expect(api).toContain(`\`${method}\``);
    }

    expect(CLOUD_COST_FORECAST_MAX_MONTHS_AHEAD).toBe(24);
    expect(api).toContain("for 1 to 24 months ahead");
    expect(source("budgetApi")).toContain("`${path}/forecast`");
    expect(source("budgetApi")).toContain("`${path}/:budgetId/spend`");
    expect(api).toContain("/api/cloud-budget/forecast");
    expect(api).toContain("/api/cloud-budget/<budget ID>/spend");
  });

  it("names the MCP server and the CLI's command an AI agent or a script manages budgets with", () => {
    const budgets: string = costsSection("Budgets");

    expect(budgets).toContain("[MCP server](/docs/ai/mcp-server)");
    expect(budgets).toContain("`oneuptime cloud-budget`");
    expect(source("cliReadme")).toContain("`cloud-budget`");
    // The MCP page's Cloud row: budgets, with the cost groups' records beside them.
    expect(readPage("en", "ai/mcp-server")).toMatch(
      /^\| Cloud \| [^\n]*\bCloud Budget\b[^\n]* \|$/m,
    );
  });

  it("names Cloud's pages as the side menu draws them: the Spend pages under their section", () => {
    const sideMenu: string = source("sideMenu");

    expect(sideMenu).toContain('title: "Spend"');

    for (const page of ["Overview", "Connect"]) {
      expect(sideMenu).toContain(`title: "${page}"`);
      expect(COSTS_PAGE).toContain(`**Cloud → ${page}**`);
    }

    for (const page of ["Costs", "Savings", "Budgets", "Forecast"]) {
      expect(sideMenu).toContain(`title: "${page}"`);
      expect(COSTS_PAGE).toContain(`**Cloud → Spend → ${page}**`);
      expect(PAGE).toContain(`**Cloud → Spend → ${page}**`);
    }
  });
});

/*
 * Let AI fix problems, the step after connecting: the Overview's AI agent
 * card and its button, the dialog's one question and the command it writes
 * (Components/Cloud and CloudAiAgentSetupCommands), and what the agent the
 * command starts costs, as the dialog's estimate (CloudAiAgentCost) prices
 * it.
 */
describe("Let AI fix problems", () => {
  const fix: string = section("Let AI fix problems").replace(/\s+/g, " ");

  it("is one of the page's opening cards", () => {
    expect(PAGE).toContain(
      "- [Let AI fix problems](#let-ai-fix-problems): One more command, and OneUptime AI can fix what it finds.",
    );
    expect(anchorsOf("en", CLOUD_ACCOUNTS).has("let-ai-fix-problems")).toBe(
      true,
    );
  });

  it("names the card, its button, the one question and its answers as the Dashboard draws them", () => {
    const card: string = source("aiAgentCard");
    const dialog: string = source("aiAgentDialog");
    const setup: string = source("aiAgentSetup").replace(/\s+/g, " ");

    expect(card).toContain('title="AI agent"');
    expect(card).toContain('title="Let AI fix problems"');
    expect(dialog).toContain('translationKey("How far may AI go?")');
    // Its fold of the rest is the forms' More fields, never Advanced.
    expect(dialog).toContain("title={MORE_FIELDS_SECTION_TITLE}");
    expect(dialog).not.toContain('title="Advanced"');
    expect(setup).toContain('translationKey("Ask me first")');
    expect(setup).toContain(
      'translationKey( "Fix safe problems on its own", )',
    );
    expect(setup).toContain(
      '"OneUptime AI proposes each fix, and a person approves it with one click."',
    );
    expect(setup).toContain(
      '"Safe changes, such as a rolling restart or scaling out, run on their own. Riskier ones still wait for approval."',
    );
    expect(CLOUD_AI_AGENT_DEFAULT_FIXES_MODE).toBe("RequireApproval");
    expect(fix).toContain(
      "select **Let AI fix problems** in the **AI agent** card of its **Overview**.",
    );
    expect(fix).toContain(
      "The dialog asks one question, **How far may AI go?**: **Ask me first**, the default, where OneUptime AI proposes each fix and a person approves it with one click, or **Fix safe problems on its own**, where safe changes run on their own and riskier ones still wait for approval. Everything else has a safe default under **More fields**.",
    );
  });

  it("runs the command in the cloud's own shell, and has nothing pasted back", () => {
    const setup: string = source("aiAgentSetup");
    const dialog: string = source("aiAgentDialog").replace(/\s+/g, " ");

    for (const shell of [
      "AWS CloudShell",
      "Azure Cloud Shell",
      "Google Cloud Shell",
    ]) {
      expect(setup).toContain(`translationKey("${shell}")`);
    }

    expect(fix).toContain(
      "run it in AWS CloudShell, Azure Cloud Shell or Google Cloud Shell",
    );
    expect(CLOUD_AI_AGENT_STARTED_MESSAGE).toContain(
      "so there is nothing to paste back",
    );
    expect(dialog).toContain(
      "It connects within a few minutes of the command finishing.",
    );
    expect(fix).toContain(
      "The agent connects on its own within a few minutes, and the dialog says so: there is nothing to paste back.",
    );
  });

  it("writes a role that may make only the changes turned on", () => {
    const one: Array<string> = getCloudAiAgentRolePermissions(
      CloudProvider.GCP,
      ["start-instance"],
    );

    expect(one).toContain("compute.instances.start");
    expect(one).not.toContain("run.services.update");
    expect(getCloudAiAgentRolePermissions(CloudProvider.GCP)).toContain(
      "run.services.update",
    );
    expect(fix).toContain(
      "The command creates a role that may make only the changes turned on, and starts the Cloud AI agent with it in your account.",
    );
  });

  it("states what the agent costs a month in each cloud, as the dialog's estimate prices it", () => {
    const rows: Array<Array<string>> = (
      tables(section("Let AI fix problems"))[0] as Array<Array<string>>
    ).slice(1);
    const rowOf: (cloud: string) => Array<string> = (
      cloud: string,
    ): Array<string> => {
      return rows.find((row: Array<string>): boolean => {
        return row[0] === cloud;
      }) as Array<string>;
    };
    const units: Record<CloudProvider, string> = {
      [CloudProvider.AWS]: "GB",
      [CloudProvider.Azure]: "GiB",
      [CloudProvider.GCP]: "GiB",
    };

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(["AWS", "Azure", "Google Cloud", "Google Cloud, on Cloud Run"]);

    // Google Cloud's agent on its VM, by default: the VM the command makes.
    const vm: CloudAiAgentCostEstimate = estimateCloudAiAgentMonthlyCost(
      CloudProvider.GCP,
    );
    expect(GCP_CLOUD_AI_AGENT_DEFAULT_HOST).toBe("compute-engine");
    expect(rowOf("Google Cloud")[2]).toBe(`$${vm.usd} a month`);
    expect(rowOf("Google Cloud")[1]).toContain(
      `One \`${GCP_CLOUD_AI_AGENT_MACHINE_TYPE}\` Compute Engine VM, with its ${GCP_CLOUD_AI_AGENT_BOOT_DISK_GB} GB standard boot disk and its external IPv4 address, at \`us-central1\` prices.`,
    );
    expect(vm.description).toContain(
      `One ${GCP_CLOUD_AI_AGENT_MACHINE_TYPE} Compute Engine VM running all month, with its ${GCP_CLOUD_AI_AGENT_BOOT_DISK_GB} GB standard boot disk and its external IPv4 address, at us-central1 list prices.`,
    );
    expect(GCP_CLOUD_AI_AGENT_BOOT_DISK_TYPE).toBe("pd-standard");
    expect(rowOf("Google Cloud")[1]).toContain(
      `Google Cloud's free tier covers one \`${GCP_CLOUD_AI_AGENT_MACHINE_TYPE}\` VM a month in \`us-central1\`, \`us-west1\` and \`us-east1\``,
    );
    expect(vm.description).toContain(
      `Google Cloud's free tier covers one ${GCP_CLOUD_AI_AGENT_MACHINE_TYPE} VM a month in us-central1, us-west1 and us-east1.`,
    );

    for (const [cloud, provider, host] of [
      ["AWS", CloudProvider.AWS, undefined],
      ["Azure", CloudProvider.Azure, undefined],
      ["Google Cloud, on Cloud Run", CloudProvider.GCP, "cloud-run"],
    ] as Array<[string, CloudProvider, "cloud-run" | undefined]>) {
      const estimate: CloudAiAgentCostEstimate =
        estimateCloudAiAgentMonthlyCost(provider, host);
      const size: CloudAiAgentSize = CLOUD_AI_AGENT_SIZES[provider];
      const row: Array<string> = rowOf(cloud);

      expect({ cloud, about: row[2] }).toEqual({
        cloud,
        about: `$${estimate.usd} a month`,
      });
      expect(row[1]).toContain(
        `${size.vcpu} vCPU and ${size.memoryGiB} ${units[provider]}`,
      );
      expect(estimate.description).toContain(
        `${size.vcpu} vCPU and ${size.memoryGiB} ${units[provider]}`,
      );
    }

    expect(
      estimateCloudAiAgentMonthlyCost(CloudProvider.AWS).description,
    ).toContain("and its public IPv4 address, at us-east-1 list prices");
    expect(rowOf("AWS")[1]).toContain(
      "and its public IPv4 address, at `us-east-1` prices",
    );
    expect(rowOf("Azure")[1]).toContain(
      `after the subscription's monthly free grant of ${written(AZURE_CONTAINER_APPS_FREE_VCPU_SECONDS)} vCPU-seconds and ${written(AZURE_CONTAINER_APPS_FREE_GIB_SECONDS)} GiB-seconds`,
    );
    expect(
      estimateCloudAiAgentMonthlyCost(CloudProvider.GCP, "cloud-run")
        .description,
    ).toContain("with CPU always allocated");
    expect(rowOf("Google Cloud, on Cloud Run")[1]).toContain(
      `with CPU always allocated, which takes a whole vCPU, after the monthly free tier of ${written(GCP_CLOUD_RUN_FREE_VCPU_SECONDS)} vCPU-seconds and ${written(GCP_CLOUD_RUN_FREE_GIB_SECONDS)} GiB-seconds`,
    );
    // The dialog says the same: one small always-on container or VM, at list prices.
    const dialog: string = source("aiAgentDialog");
    expect(dialog).toContain(
      "It runs one small always-on container in your account: about ${{usd}} a month at list prices, billed by your cloud.",
    );
    expect(dialog).toContain(
      "It runs on one small always-on VM in your project: about ${{usd}} a month at list prices, billed by your cloud. Google Cloud's free tier can cover it.",
    );
    expect(fix).toContain(
      "The agent runs all month in your account, billed by your cloud at its list prices.",
    );
  });

  it("says where Google Cloud's agent runs, and how to run it on Cloud Run, as the dialog's More fields ask it", () => {
    const setup: string = source("aiAgentSetup");
    const dialog: string = source("aiAgentDialog");

    expect(GCP_HOST_TITLES["cloud-run"]).toBe("Cloud Run");
    expect(setup).toContain('"cloud-run": translationKey("Cloud Run")');
    expect(dialog).toContain('translationKey("Where the agent runs")');
    expect(dialog).toContain("title={MORE_FIELDS_SECTION_TITLE}");
    expect(fix).toContain(
      "On Google Cloud it runs on a small VM of its own, in a network that lets nothing in; for a project whose organization lets no VM have an external IP address, choose **Cloud Run** in **Where the agent runs**, under **More fields**:",
    );
    // The VM's network lets nothing in: the command writes no firewall rule.
    const options: CloudAiAgentSetupOptions = {
      provider: CloudProvider.GCP,
      oneuptimeUrl: "https://oneuptime.com",
      agentKey: buildCloudAiAgentKey({
        cloudAccountId: "11111111-1111-1111-1111-111111111111",
        secret: "a".repeat(64),
      }),
      cloudAccountId: "11111111-1111-1111-1111-111111111111",
      accountId: "my-project",
      fixesMode: "RequireApproval",
    };
    const vm: string = getGcpCloudAiAgentSetupCommand(options);
    expect(vm).toContain(
      `gcloud compute instances create ${GCP_CLOUD_AI_AGENT_INSTANCE_NAME} `,
    );
    expect(vm).not.toContain("firewall-rules create");
    expect(
      getGcpCloudAiAgentSetupCommand({ ...options, gcpHost: "cloud-run" }),
    ).toContain("gcloud run deploy oneuptime-ai-agent ");
  });

  it("marks the changes OneUptime AI made on an account's Changes, with their fix", () => {
    const what: string = section("What you see in OneUptime").replace(
      /\s+/g,
      " ",
    );
    const words: string = source("aiChangeWords").replace(/\s+/g, " ");

    expect(what).toContain(
      "On **Changes**, a change OneUptime AI made reads **OneUptime AI**, with the incident or alert it fixed, who approved it or that it ran on its own, and a link to its entry in the account's **AI Activity**.",
    );
    expect(words).toContain('translationKey("OneUptime AI")');
    expect(words).toContain('translationKey("AI Activity")');
    expect(words).toContain('translationKey( "Approved by {{name}}", )');
    expect(words).toContain('translationKey( "Applied automatically", )');
  });

  it("sends the reader to the Cloud AI agent's part of Infrastructure AI Agents", () => {
    expect(fix).toContain(
      "What the agent may change, how each change is tiered and undone, and how to read its logs: [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents#in-a-cloud-account).",
    );
    expect(
      anchorsOf("en", "ai/infrastructure-ai-agents").has("in-a-cloud-account"),
    ).toBe(true);
  });
});
