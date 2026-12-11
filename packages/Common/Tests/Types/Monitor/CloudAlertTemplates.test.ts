import "../../Server/TestingUtils/Init";
import { describe, expect, test } from "@jest/globals";
import MetricMonitorCriteria from "../../../Server/Utils/Monitor/Criteria/MetricMonitorCriteria";
import AggregateModel from "../../../Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import {
  AWS_CLOUDWATCH_RESOURCE_RULES,
  AwsCloudWatchResourceRule,
  GCP_MONITORED_RESOURCE_RULES,
  getCloudResourceTypeDescriptor,
} from "../../../Types/Cloud/CloudResourceCatalog";
import {
  AwsKeyMetric,
  GCP_KEY_METRICS,
  GcpKeyMetric,
  GcpTypeKeyMetrics,
  getAzureKeyMetricNames,
} from "../../../Types/Cloud/CloudKeyMetrics";
import {
  CLOUD_AVAILABILITY_LOW_PERCENT,
  CLOUD_BACKLOG_AGE_SECONDS,
  CLOUD_CPU_HIGH_PERCENT,
  CLOUD_FAILED_SHARE_WARNING_PERCENT,
  CLOUD_HEALTH_MIN_REQUESTS,
  CLOUD_MEMORY_HIGH_PERCENT,
  CLOUD_STORAGE_HIGH_PERCENT,
  CloudResourceReadings,
  getCloudReadingKey,
} from "../../../Types/Cloud/CloudResourceHealth";
import {
  AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE,
  GCP_RESOURCE_TYPE_ATTRIBUTE,
} from "../../../Types/Cloud/CloudMonitoredResource";
import Dictionary from "../../../Types/Dictionary";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import MetricFormulaConfigData from "../../../Types/Metrics/MetricFormulaConfigData";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricsViewConfig from "../../../Types/Metrics/MetricsViewConfig";
import {
  CLOUD_ALERT_MONITORING_INTERVAL,
  CLOUD_ALERT_WINDOWS,
  CLOUD_CERTIFICATE_EXPIRY_DAYS,
  CLOUD_COMPUTE_CPU_HIGH_PERCENT,
  CLOUD_CONNECTIONS_HIGH_PERCENT,
  CLOUD_RDS_FREE_STORAGE_LOW_PERCENT,
  CLOUD_SLOW_METRIC_MONITORING_INTERVAL,
  CLOUD_SLOW_METRIC_WINDOW,
  CloudAlertMetric,
  CloudAlertQuery,
  CloudAlertTemplate,
  CloudAlertTemplateArgs,
  getAllCloudAlertTemplates,
  getAwsKeyMetricOf,
  getCloudAlertMetricReadingKey,
  getCloudAlertStoredMetricName,
  getCloudAlertIncidentDescription,
  getCloudAlertTemplate,
  getCloudAlertTemplateReadingKeys,
  getCloudAlertTemplatesFor,
  getCloudAlertTemplatesForType,
  getCloudMonitoringServiceName,
  getCloudConnectionsThreshold,
  getCloudResourceTypesWithAlertTemplates,
  isCloudSlowMetricTemplate,
  isCloudFiveMinuteMetricTemplate,
  CLOUD_FIVE_MINUTE_METRIC_WINDOW,
  quoteCloudShellArgument,
  readAllocatedStorageGiB,
  readCloudTelemetryAttributes,
} from "../../../Types/Monitor/CloudAlertTemplates";
import { getRdsDefaultConnectionLimit } from "../../../Types/Cloud/RdsConnectionLimits";
import { hasCloudResourceSummedMetrics } from "../../../Types/Cloud/CloudResourceMetricAggregation";
import { JSONObject } from "../../../Types/JSON";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MetricQueryCloudAggregation from "../../../Utils/Metrics/MetricQueryCloudAggregation";
import {
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "../../../Types/Monitor/CriteriaFilter";
import MetricMonitorResponse from "../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import { MonitorStepMetricMonitorUtil } from "../../../Types/Monitor/MonitorStepMetricMonitor";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import RollingTimeUtil from "../../../Types/RollingTime/RollingTimeUtil";
import MetricFormulaEvaluator from "../../../Utils/Metrics/MetricFormulaEvaluator";
import MetricWholeWindow from "../../../Utils/Metrics/MetricWholeWindow";

/*
 * THE MONITORS ONEUPTIME RECOMMENDS FOR A CLOUD RESOURCE
 * (Types/Monitor/CloudAlertTemplates).
 *
 * Three things are held here:
 *
 *   - the library: one template per thing people most need to be told
 *     about on each kind of resource, each reading only metrics its cloud's
 *     connection already reads (CloudKeyMetrics), by the name and the
 *     attributes they are stored under, on the health rules' thresholds;
 *   - which templates one resource is offered, from what its row says;
 *   - what each kind of template decides, through the criteria evaluator
 *     the telemetry worker runs, on data shaped as each connection writes
 *     it: a read-only AWS account's five-minute periods, 15 to 30 minutes
 *     late; a streamed account's minutes; Azure's and Google Cloud's
 *     minutes. A count and a share of counts are read whole
 *     (aggregatesWholeWindow), so both AWS connections read the same
 *     total and the same share.
 */

const RESOURCE_ID: string = "6f1c4f2a-0c1e-4a43-9a3b-2c1d6c1a7b10";

const EC2_ATTRIBUTES: Dictionary<string> = {
  [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/EC2",
  "Dimensions.InstanceId": "i-0abc123def",
  "resource.cloud.account.id": "123456789012",
  "resource.cloud.region": "eu-west-1",
};

const LAMBDA_ATTRIBUTES: Dictionary<string> = {
  [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/Lambda",
  "Dimensions.FunctionName": "checkout-worker",
  "resource.cloud.account.id": "123456789012",
  "resource.cloud.region": "eu-west-1",
};

const ALB_ATTRIBUTES: Dictionary<string> = {
  [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/ApplicationELB",
  "Dimensions.LoadBalancer": "app/web/0123456789abcdef",
  "resource.cloud.account.id": "123456789012",
  "resource.cloud.region": "eu-west-1",
};

const NLB_ATTRIBUTES: Dictionary<string> = {
  [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/NetworkELB",
  "Dimensions.LoadBalancer": "net/edge/0123456789abcdef",
  "resource.cloud.account.id": "123456789012",
  "resource.cloud.region": "eu-west-1",
};

const RDS_ATTRIBUTES: Dictionary<string> = {
  [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/RDS",
  "Dimensions.DBInstanceIdentifier": "orders-db",
  "resource.cloud.account.id": "123456789012",
  "resource.cloud.region": "eu-west-1",
};

const CERTIFICATE_ARN: string =
  "arn:aws:acm:us-east-1:123456789012:certificate/0f4a8f3e-6c2b-4e7a-9d1c-2b3a4c5d6e7f";

const ACM_ATTRIBUTES: Dictionary<string> = {
  [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]: "AWS/CertificateManager",
  "Dimensions.CertificateArn": CERTIFICATE_ARN,
  "resource.cloud.account.id": "123456789012",
  "resource.cloud.region": "us-east-1",
};

// A db.r6g.large running PostgreSQL: about 1,700 connections by default.
const R6G_LARGE_POSTGRES_LIMIT: number = getRdsDefaultConnectionLimit({
  instanceClass: "db.r6g.large",
  engine: "postgres",
})!;

const AZURE_SQL_ID: string =
  "/subscriptions/00000000-0000-0000-0000-000000000001/resourceGroups/rg-prod/providers/Microsoft.Sql/servers/sql-prod/databases/orders";

const AZURE_SQL_ATTRIBUTES: Dictionary<string> = {
  "azuremonitor.resource_id": AZURE_SQL_ID,
};

const AZURE_VM_ATTRIBUTES: Dictionary<string> = {
  "azuremonitor.resource_id":
    "/subscriptions/00000000-0000-0000-0000-000000000001/resourceGroups/rg-prod/providers/Microsoft.Compute/virtualMachines/vm-prod-01",
};

const GCE_ATTRIBUTES: Dictionary<string> = {
  [GCP_RESOURCE_TYPE_ATTRIBUTE]: "gce_instance",
  "resource.project_id": "shop-prod",
  "resource.instance_id": "1234567890123456789",
  "resource.zone": "europe-west1-b",
};

const PUBSUB_ATTRIBUTES: Dictionary<string> = {
  [GCP_RESOURCE_TYPE_ATTRIBUTE]: "pubsub_subscription",
  "resource.project_id": "shop-prod",
  "resource.subscription_id": "orders-worker",
};

function template(id: string): CloudAlertTemplate {
  const found: CloudAlertTemplate | undefined = getCloudAlertTemplate(id);

  if (!found) {
    throw new Error(`No cloud alert template ${id}`);
  }

  return found;
}

function argsFor(
  attributes: Dictionary<string>,
  overrides: Partial<CloudAlertTemplateArgs> = {},
): CloudAlertTemplateArgs {
  return {
    cloudResourceId: RESOURCE_ID,
    telemetryAttributes: attributes,
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
    monitorName: "orders",
    ...overrides,
  };
}

function viewConfigOf(step: MonitorStep): MetricsViewConfig {
  return MonitorStep.getMetricsViewConfig(step)!;
}

function instancesOf(step: MonitorStep): Array<MonitorCriteriaInstance> {
  return step.data!.monitorCriteria.data!.monitorCriteriaInstanceArray;
}

// The resource attributes a template's resource reports its metrics under.
const ATTRIBUTES_BY_PROVIDER: Record<CloudProvider, Dictionary<string>> = {
  [CloudProvider.AWS]: EC2_ATTRIBUTES,
  [CloudProvider.Azure]: AZURE_VM_ATTRIBUTES,
  [CloudProvider.GCP]: GCE_ATTRIBUTES,
};

function attributesFor(cloudTemplate: CloudAlertTemplate): Dictionary<string> {
  if (cloudTemplate.provider !== CloudProvider.AWS) {
    return ATTRIBUTES_BY_PROVIDER[cloudTemplate.provider];
  }

  // An AWS resource's namespace is its template's: the template reads it.
  return {
    ...EC2_ATTRIBUTES,
    [AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE]:
      cloudTemplate.queries[0]!.metric.namespace || "",
  };
}

function stepOf(cloudTemplate: CloudAlertTemplate): MonitorStep {
  return cloudTemplate.getMonitorStep(
    argsFor(attributesFor(cloudTemplate), {
      allocatedStorageGiB: 100,
      connectionLimit: R6G_LARGE_POSTGRES_LIMIT,
    }),
  );
}

/*
 * ---------------------------------------------------------------------------
 * The library
 * ---------------------------------------------------------------------------
 */

const ALL: Array<CloudAlertTemplate> = getAllCloudAlertTemplates();

describe("the cloud alert template library", () => {
  test("holds templates for each cloud", () => {
    const byProvider: Record<string, number> = {};

    for (const cloudTemplate of ALL) {
      byProvider[cloudTemplate.provider] =
        (byProvider[cloudTemplate.provider] || 0) + 1;
    }

    expect(byProvider[CloudProvider.AWS]).toBeGreaterThanOrEqual(30);
    expect(byProvider[CloudProvider.Azure]).toBeGreaterThanOrEqual(30);
    expect(byProvider[CloudProvider.GCP]).toBeGreaterThanOrEqual(8);
  });

  test("ids are unique, stable in shape and found by getCloudAlertTemplate", () => {
    const ids: Array<string> = ALL.map((cloudTemplate: CloudAlertTemplate) => {
      return cloudTemplate.id;
    });

    expect(new Set<string>(ids).size).toBe(ids.length);

    for (const cloudTemplate of ALL) {
      expect(cloudTemplate.id).toMatch(
        new RegExp(`^cloud-${cloudTemplate.provider}-[a-z0-9-]+$`),
      );
      expect(getCloudAlertTemplate(cloudTemplate.id)).toBe(cloudTemplate);
    }

    expect(getCloudAlertTemplate("cloud-aws-no-such-template")).toBeUndefined();
  });

  test.each(
    ALL.map(
      (cloudTemplate: CloudAlertTemplate): [string, CloudAlertTemplate] => {
        return [cloudTemplate.id, cloudTemplate];
      },
    ),
  )(
    "%s is a Metrics monitor on its metric's window and schedule",
    (_id: string, cloudTemplate: CloudAlertTemplate) => {
      const isSlow: boolean = isCloudSlowMetricTemplate(cloudTemplate);

      expect(cloudTemplate.monitorType).toBe(MonitorType.Metrics);
      /*
       * Every five minutes over its cloud's window - but a metric published
       * a few times a day, read once an hour: over 2 days, once an hour;
       * and an Azure metric kept at five minutes, read every 15: over 30
       * minutes, still every five (#9981).
       */
      expect(cloudTemplate.rollingTime).toBe(
        isSlow
          ? CLOUD_SLOW_METRIC_WINDOW
          : isCloudFiveMinuteMetricTemplate(cloudTemplate)
            ? CLOUD_FIVE_MINUTE_METRIC_WINDOW
            : CLOUD_ALERT_WINDOWS[cloudTemplate.provider],
      );
      expect(cloudTemplate.monitoringInterval).toBe(
        isSlow
          ? CLOUD_SLOW_METRIC_MONITORING_INTERVAL
          : CLOUD_ALERT_MONITORING_INTERVAL,
      );
      expect(cloudTemplate.isBetterStreamed).toBe(
        cloudTemplate.provider === CloudProvider.AWS && !isSlow,
      );
      expect(cloudTemplate.name.trim().length).toBeGreaterThan(0);
      expect(cloudTemplate.summary.trim().length).toBeGreaterThan(0);
      expect(cloudTemplate.summary.length).toBeLessThanOrEqual(90);
      expect(cloudTemplate.incidentDescription.trim().length).toBeGreaterThan(
        40,
      );
      expect(cloudTemplate.resourceTypes.length).toBeGreaterThan(0);
    },
  );

  test("AWS reads 30 minutes, Azure and Google Cloud 15, each every five minutes", () => {
    expect(CLOUD_ALERT_WINDOWS[CloudProvider.AWS]).toBe(
      RollingTime.Past30Minutes,
    );
    expect(CLOUD_ALERT_WINDOWS[CloudProvider.Azure]).toBe(
      RollingTime.Past15Minutes,
    );
    expect(CLOUD_ALERT_WINDOWS[CloudProvider.GCP]).toBe(
      RollingTime.Past15Minutes,
    );
    expect(CLOUD_ALERT_MONITORING_INTERVAL).toBe("*/5 * * * *");
  });

  test("a metric published a few times a day is read over 2 days, once an hour - and only ACM's is", () => {
    expect(CLOUD_SLOW_METRIC_WINDOW).toBe(RollingTime.Past2Days);
    expect(CLOUD_SLOW_METRIC_MONITORING_INTERVAL).toBe("0 * * * *");
    expect(
      ALL.filter((cloudTemplate: CloudAlertTemplate): boolean => {
        return isCloudSlowMetricTemplate(cloudTemplate);
      }).map((cloudTemplate: CloudAlertTemplate): string => {
        return cloudTemplate.id;
      }),
    ).toEqual(["cloud-aws-acm-certificate-expiring"]);
    // Azure and Google Cloud are read a minute at a time: never slow.
    expect(
      isCloudSlowMetricTemplate({
        provider: CloudProvider.Azure,
        queries: template("cloud-aws-acm-certificate-expiring").queries,
      }),
    ).toBe(false);
    expect(
      isCloudSlowMetricTemplate({ provider: CloudProvider.AWS, queries: [] }),
    ).toBe(false);
  });

  test("every description says where its numbers come from", () => {
    const sources: Record<CloudProvider, string> = {
      // Every AWS template says it works better streamed (isBetterStreamed).
      [CloudProvider.AWS]:
        "Read from Amazon CloudWatch by the account's connection, or streamed through Amazon Data Firehose: works better streamed, whose metrics arrive within minutes, so it fires sooner.",
      [CloudProvider.Azure]:
        "Read from Azure Monitor by the subscription's connection.",
      [CloudProvider.GCP]:
        "Read from Google Cloud Monitoring by the project's connection.",
    };
    // But one over a metric published a few times a day, which a stream makes no sooner that matters.
    const slowSource: string =
      "Read from Amazon CloudWatch by the account's connection once an hour, whether or not the account streams its metrics: a stream would not make it fire sooner.";

    for (const cloudTemplate of ALL) {
      expect(cloudTemplate.description).toContain(
        isCloudSlowMetricTemplate(cloudTemplate)
          ? slowSource
          : sources[cloudTemplate.provider],
      );
      // Only a template that works better streamed says so.
      expect(
        `${cloudTemplate.id}: ${cloudTemplate.description.includes("works better streamed")}`,
      ).toBe(`${cloudTemplate.id}: ${cloudTemplate.isBetterStreamed}`);
    }

    expect(getCloudMonitoringServiceName("aws")).toBe("Amazon CloudWatch");
    expect(getCloudMonitoringServiceName("Azure")).toBe("Azure Monitor");
    expect(getCloudMonitoringServiceName(" gcp ")).toBe(
      "Google Cloud Monitoring",
    );
    expect(getCloudMonitoringServiceName("oracle")).toBeUndefined();
    expect(getCloudMonitoringServiceName(undefined)).toBeUndefined();
  });

  test("every resource type a template is for is one the catalog lists, for its cloud", () => {
    for (const cloudTemplate of ALL) {
      for (const type of cloudTemplate.resourceTypes) {
        expect(
          `${cloudTemplate.id} ${type}: ${Boolean(
            getCloudResourceTypeDescriptor(cloudTemplate.provider, type),
          )}`,
        ).toBe(`${cloudTemplate.id} ${type}: true`);
      }
    }
  });

  test("an AWS template reads a key metric of its resource types' own namespace, with its statistic", () => {
    for (const cloudTemplate of ALL.filter((candidate: CloudAlertTemplate) => {
      return candidate.provider === CloudProvider.AWS;
    })) {
      for (const query of cloudTemplate.queries) {
        const namespace: string = query.metric.namespace || "";
        const keyMetric: AwsKeyMetric | undefined = getAwsKeyMetricOf(
          namespace,
          query.metric.metricName,
        );

        // A connection reads it: the monitor costs no call to the cloud.
        expect(
          `${cloudTemplate.id} ${namespace} ${query.metric.metricName}: ${Boolean(keyMetric)}`,
        ).toBe(
          `${cloudTemplate.id} ${namespace} ${query.metric.metricName}: true`,
        );

        const statisticAggregation: Record<string, AggregationType> = {
          Average: AggregationType.Avg,
          Sum: AggregationType.Sum,
          Maximum: AggregationType.Max,
          Minimum: AggregationType.Min,
        };

        expect(query.metric.aggregationType).toBe(
          statisticAggregation[keyMetric!.statistic],
        );

        // Each of its resource types is discovered from that namespace.
        for (const type of cloudTemplate.resourceTypes) {
          const namespaces: Array<string> =
            AWS_CLOUDWATCH_RESOURCE_RULES.filter(
              (rule: AwsCloudWatchResourceRule): boolean => {
                return rule.type === type;
              },
            ).map((rule: AwsCloudWatchResourceRule): string => {
              return rule.namespace;
            });

          expect(namespaces).toContain(namespace);
        }
      }
    }
  });

  test("an Azure template reads a key metric of each of its resource types", () => {
    for (const cloudTemplate of ALL.filter((candidate: CloudAlertTemplate) => {
      return candidate.provider === CloudProvider.Azure;
    })) {
      for (const query of cloudTemplate.queries) {
        for (const type of cloudTemplate.resourceTypes) {
          const metrics: Array<string> = getAzureKeyMetricNames(type);

          expect(
            `${cloudTemplate.id} ${type}: ${metrics.includes(query.metric.metricName)}`,
          ).toBe(`${cloudTemplate.id} ${type}: true`);
        }

        expect(query.metric.azureAggregation).toBeTruthy();
      }
    }
  });

  test("a Google Cloud template reads a key metric of its monitored resource type", () => {
    for (const cloudTemplate of ALL.filter((candidate: CloudAlertTemplate) => {
      return candidate.provider === CloudProvider.GCP;
    })) {
      for (const type of cloudTemplate.resourceTypes) {
        const entry: GcpTypeKeyMetrics | undefined = GCP_KEY_METRICS.find(
          (candidate: GcpTypeKeyMetrics): boolean => {
            return candidate.resourceType === type;
          },
        );

        for (const query of cloudTemplate.queries) {
          expect(
            (entry?.metrics || []).some((metric: GcpKeyMetric): boolean => {
              return metric.metricType === query.metric.metricName;
            }),
          ).toBe(true);
        }

        expect(
          GCP_MONITORED_RESOURCE_RULES.some(
            (rule: { type: string }): boolean => {
              return rule.type === type;
            },
          ),
        ).toBe(true);
      }
    }
  });

  test("a count or a share of counts is read whole; nothing else is", () => {
    for (const cloudTemplate of ALL) {
      const step: MonitorStep = stepOf(cloudTemplate);
      const isWhole: boolean =
        cloudTemplate.measure === "total" || cloudTemplate.measure === "share";

      expect(
        `${cloudTemplate.id}: ${MonitorStepMetricMonitorUtil.aggregatesWholeWindow(
          step.data!.metricMonitor,
        )}`,
      ).toBe(`${cloudTemplate.id}: ${isWhole}`);
    }
  });

  /*
   * A Sum metric's points stand for a period: five minutes on a read-only
   * AWS account, one on a streamed one. Compared a point at a time, a
   * threshold on it would read five times less on one than the other, so
   * every template that reads one totals it over the window.
   */
  test("every template that reads a Sum metric totals it over the window", () => {
    for (const cloudTemplate of ALL) {
      const readsSum: boolean = cloudTemplate.queries.some(
        (query: CloudAlertQuery): boolean => {
          return query.metric.aggregationType === AggregationType.Sum;
        },
      );

      if (readsSum) {
        expect(`${cloudTemplate.id}: ${cloudTemplate.measure}`).toMatch(
          /: (total|share)$/,
        );
      }
    }
  });

  test("a level judged a point at a time must hold for the whole window; a broken state, an age and a window read whole fire on a point; a countdown is its window's largest reading", () => {
    for (const cloudTemplate of ALL) {
      const step: MonitorStep = stepOf(cloudTemplate);
      const [unhealthy] = instancesOf(step);
      const fires: CriteriaFilter = unhealthy!.data!.filters[0]!;

      expect(fires.metricMonitorOptions?.metricAggregationType).toBe(
        cloudTemplate.measure === "countdown"
          ? EvaluateOverTimeType.MaximumValue
          : cloudTemplate.measure === "sustained"
            ? EvaluateOverTimeType.AllValues
            : EvaluateOverTimeType.AnyValue,
      );
      // Only a countdown fires on an empty window: what it counts down to stops it.
      expect(
        `${cloudTemplate.id}: ${fires.metricMonitorOptions?.onNoDataPolicy}`,
      ).toBe(
        `${cloudTemplate.id}: ${
          cloudTemplate.measure === "countdown"
            ? NoDataPolicy.Trigger
            : undefined
        }`,
      );
      expect(fires.metricMonitorOptions?.metricAlias).toBe(
        cloudTemplate.comparedAlias,
      );
    }
  });

  test("thresholds are the health rules' where a rule judges the metric", () => {
    expect(template("cloud-aws-rds-high-cpu").threshold).toBe(
      CLOUD_CPU_HIGH_PERCENT,
    );
    expect(template("cloud-aws-ecs-high-memory").threshold).toBe(
      CLOUD_MEMORY_HIGH_PERCENT,
    );
    expect(template("cloud-azure-sql-storage-full").threshold).toBe(
      CLOUD_STORAGE_HIGH_PERCENT,
    );
    expect(template("cloud-aws-alb-server-errors").threshold).toBe(
      CLOUD_FAILED_SHARE_WARNING_PERCENT,
    );
    expect(template("cloud-aws-alb-server-errors").minimumRequests?.value).toBe(
      CLOUD_HEALTH_MIN_REQUESTS,
    );
    expect(template("cloud-azure-availability-low").threshold).toBe(
      CLOUD_AVAILABILITY_LOW_PERCENT,
    );
    expect(template("cloud-aws-sqs-oldest-message").threshold).toBe(
      CLOUD_BACKLOG_AGE_SECONDS,
    );
    // Kinesis writes its age in milliseconds.
    expect(template("cloud-aws-kinesis-consumers-behind").threshold).toBe(
      CLOUD_BACKLOG_AGE_SECONDS * 1000,
    );
    // Where no rule judges it, an instance's CPU: 90%.
    expect(template("cloud-aws-ec2-high-cpu").threshold).toBe(
      CLOUD_COMPUTE_CPU_HIGH_PERCENT,
    );
    expect(CLOUD_RDS_FREE_STORAGE_LOW_PERCENT).toBe(
      100 - CLOUD_STORAGE_HIGH_PERCENT,
    );
  });

  test("a function's share is judged however few its invocations; every other share once 20 requests came", () => {
    for (const cloudTemplate of ALL.filter((candidate: CloudAlertTemplate) => {
      return candidate.measure === "share";
    })) {
      if (cloudTemplate.id === "cloud-aws-lambda-errors") {
        expect(cloudTemplate.minimumRequests).toBeUndefined();
      } else {
        expect(cloudTemplate.minimumRequests?.value).toBe(
          CLOUD_HEALTH_MIN_REQUESTS,
        );
      }
    }
  });

  /*
   * What the task asked to be watched on each cloud: an instance or VM's
   * status and CPU, a managed database's storage and connections, a load
   * balancer's 5xx and latency, a function's errors and throttles, a
   * queue's oldest message.
   */
  test.each([
    ["an EC2 instance's status checks", "cloud-aws-ec2-status-check-failed"],
    ["an EC2 instance's CPU", "cloud-aws-ec2-high-cpu"],
    ["an Azure VM's availability", "cloud-azure-vm-unavailable"],
    ["an Azure VM's CPU", "cloud-azure-vm-high-cpu"],
    ["a Compute Engine VM's CPU", "cloud-gcp-compute-high-cpu"],
    ["an RDS instance's storage", "cloud-aws-rds-low-storage"],
    ["an RDS instance's connections", "cloud-aws-rds-connections-near-limit"],
    ["an ACM certificate's expiry", "cloud-aws-acm-certificate-expiring"],
    ["an Azure SQL database's storage", "cloud-azure-sql-storage-full"],
    ["an Azure SQL database's sessions", "cloud-azure-sql-sessions-high"],
    [
      "an Azure SQL database's failed connections",
      "cloud-azure-sql-failed-connections",
    ],
    [
      "a PostgreSQL flexible server's failed connections",
      "cloud-azure-postgresql-failed-connections",
    ],
    ["a Cloud SQL instance's disk", "cloud-gcp-cloudsql-disk-full"],
    ["a classic load balancer's 5xx", "cloud-aws-elb-server-errors"],
    ["an application load balancer's 5xx", "cloud-aws-alb-server-errors"],
    ["an application load balancer's latency", "cloud-aws-alb-slow-responses"],
    [
      "an application gateway's failed requests",
      "cloud-azure-appgateway-failed-requests",
    ],
    ["a Google Cloud load balancer's latency", "cloud-gcp-lb-slow-responses"],
    ["a Lambda function's errors", "cloud-aws-lambda-errors"],
    ["a Lambda function's throttles", "cloud-aws-lambda-throttles"],
    ["an SQS queue's oldest message", "cloud-aws-sqs-oldest-message"],
    [
      "a Pub/Sub subscription's oldest message",
      "cloud-gcp-pubsub-oldest-message",
    ],
  ])("watches %s", (_what: string, id: string) => {
    expect(getCloudAlertTemplate(id)).toBeDefined();
  });

  test("the resource types with templates are listed once each, per cloud", () => {
    const all: Array<string> = getCloudResourceTypesWithAlertTemplates();
    const aws: Array<string> = getCloudResourceTypesWithAlertTemplates(
      CloudProvider.AWS,
    );

    expect(new Set<string>(all).size).toBe(all.length);
    expect(aws).toContain("AWS::EC2::Instance");
    expect(aws).not.toContain("Microsoft.Compute/virtualMachines");
    expect(all).toContain("Microsoft.Compute/virtualMachines");
    expect(all).toContain("gce_instance");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Which templates one resource is offered
 * ---------------------------------------------------------------------------
 */

function idsOf(templates: Array<CloudAlertTemplate>): Array<string> {
  return templates.map((cloudTemplate: CloudAlertTemplate): string => {
    return cloudTemplate.id;
  });
}

describe("getCloudAlertTemplatesFor", () => {
  test("an EC2 instance whose metrics arrived is offered its status checks and CPU", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "aws",
          resourceType: "AWS::EC2::Instance",
          telemetryAttributes: EC2_ATTRIBUTES,
        }),
      ),
    ).toEqual(["cloud-aws-ec2-status-check-failed", "cloud-aws-ec2-high-cpu"]);
  });

  test("nothing before its metrics arrive: a query filtered on nothing would read every resource's", () => {
    for (const attributes of [undefined, null, {}, { Namespace: "  " }]) {
      expect(
        getCloudAlertTemplatesFor({
          provider: "aws",
          resourceType: "AWS::EC2::Instance",
          telemetryAttributes: attributes as Dictionary<string> | null,
        }),
      ).toEqual([]);
    }
  });

  test("nothing for a cloud or a type it does not know", () => {
    expect(
      getCloudAlertTemplatesFor({
        provider: "oracle",
        resourceType: "AWS::EC2::Instance",
        telemetryAttributes: EC2_ATTRIBUTES,
      }),
    ).toEqual([]);
    expect(
      getCloudAlertTemplatesFor({
        provider: "aws",
        resourceType: "AWS::S3::Bucket",
        telemetryAttributes: EC2_ATTRIBUTES,
      }),
    ).toEqual([]);
    expect(
      getCloudAlertTemplatesForType({ provider: "", resourceType: "x" }),
    ).toEqual([]);
  });

  test("the cloud and the type are matched in any case", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "AWS",
          resourceType: "aws::ec2::instance",
          telemetryAttributes: EC2_ATTRIBUTES,
        }),
      ),
    ).toEqual(["cloud-aws-ec2-status-check-failed", "cloud-aws-ec2-high-cpu"]);
  });

  test("an application and a network load balancer are one type: each is offered its own namespace's", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "aws",
          resourceType: "AWS::ElasticLoadBalancingV2::LoadBalancer",
          telemetryAttributes: ALB_ATTRIBUTES,
        }),
      ),
    ).toEqual(["cloud-aws-alb-server-errors", "cloud-aws-alb-slow-responses"]);
    expect(
      getCloudAlertTemplatesFor({
        provider: "aws",
        resourceType: "AWS::ElasticLoadBalancingV2::LoadBalancer",
        telemetryAttributes: NLB_ATTRIBUTES,
      }),
    ).toEqual([]);
  });

  test("an AWS resource whose metrics come in the JSON stream shape is offered nothing: no template reads it", () => {
    expect(
      getCloudAlertTemplatesFor({
        provider: "aws",
        resourceType: "AWS::EC2::Instance",
        telemetryAttributes: {
          "resource.service.name": "EC2",
          "resource.service.namespace": "AWS",
          "service.instance.id": "i-0abc123def",
        },
      }),
    ).toEqual([]);
  });

  test("an RDS instance is offered Low Free Storage once its inventory lists its allocated storage", () => {
    const without: Array<string> = idsOf(
      getCloudAlertTemplatesFor({
        provider: "aws",
        resourceType: "AWS::RDS::DBInstance",
        telemetryAttributes: RDS_ATTRIBUTES,
      }),
    );
    const withStorage: Array<string> = idsOf(
      getCloudAlertTemplatesFor({
        provider: "aws",
        resourceType: "AWS::RDS::DBInstance",
        telemetryAttributes: RDS_ATTRIBUTES,
        allocatedStorageGiB: 200,
      }),
    );

    expect(without).toEqual(["cloud-aws-rds-high-cpu"]);
    expect(withStorage).toEqual([
      "cloud-aws-rds-high-cpu",
      "cloud-aws-rds-low-storage",
    ]);
    // And Connections Near the Limit once its connection limit is known.
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "aws",
          resourceType: "AWS::RDS::DBInstance",
          telemetryAttributes: RDS_ATTRIBUTES,
          allocatedStorageGiB: 200,
          connectionLimit: R6G_LARGE_POSTGRES_LIMIT,
        }),
      ),
    ).toEqual([
      "cloud-aws-rds-high-cpu",
      "cloud-aws-rds-low-storage",
      "cloud-aws-rds-connections-near-limit",
    ]);
    // An Aurora cluster has no allocated storage: its storage grows itself.
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "aws",
          resourceType: "AWS::RDS::DBCluster",
          telemetryAttributes: RDS_ATTRIBUTES,
          allocatedStorageGiB: 200,
        }),
      ),
    ).toEqual(["cloud-aws-rds-high-cpu"]);
  });

  test("Azure and Google Cloud resources are offered their type's templates", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "azure",
          resourceType: "Microsoft.Sql/servers/databases",
          telemetryAttributes: AZURE_SQL_ATTRIBUTES,
        }),
      ),
    ).toEqual([
      "cloud-azure-sql-storage-full",
      "cloud-azure-sql-high-cpu",
      "cloud-azure-sql-sessions-high",
      "cloud-azure-sql-failed-connections",
      // DTU Usage High waits for a reading: only a DTU database sends it.
      "cloud-azure-sql-deadlocks",
    ]);
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "gcp",
          resourceType: "pubsub_subscription",
          telemetryAttributes: PUBSUB_ATTRIBUTES,
        }),
      ),
    ).toEqual(["cloud-gcp-pubsub-oldest-message"]);
  });
});

describe("reading what a resource's row says", () => {
  test("telemetry attributes: only text values, as stored", () => {
    expect(
      readCloudTelemetryAttributes({
        Namespace: "AWS/EC2",
        empty: "",
        blank: "  ",
        count: 3,
        nested: { a: "b" },
      }),
    ).toEqual({ Namespace: "AWS/EC2" });
    expect(readCloudTelemetryAttributes(null)).toEqual({});
    expect(readCloudTelemetryAttributes(["Namespace"])).toEqual({});
    expect(readCloudTelemetryAttributes("Namespace")).toEqual({});
  });

  test("allocated storage: a positive number of GiB, as the inventory lists it", () => {
    expect(readAllocatedStorageGiB({ AllocatedStorage: 200 })).toBe(200);
    expect(readAllocatedStorageGiB({ AllocatedStorage: "50" })).toBe(50);
    expect(readAllocatedStorageGiB({ AllocatedStorage: 0 })).toBeNull();
    expect(readAllocatedStorageGiB({ AllocatedStorage: -1 })).toBeNull();
    expect(readAllocatedStorageGiB({ AllocatedStorage: "" })).toBeNull();
    expect(readAllocatedStorageGiB({ AllocatedStorage: "lots" })).toBeNull();
    expect(readAllocatedStorageGiB({})).toBeNull();
    expect(readAllocatedStorageGiB(null)).toBeNull();
  });
});

/*
 * ---------------------------------------------------------------------------
 * The monitor a template builds
 * ---------------------------------------------------------------------------
 */

describe("the monitor a template builds", () => {
  test("every query reads the resource's own metric, by its stored name and attributes, and names the resource", () => {
    for (const cloudTemplate of ALL) {
      const attributes: Dictionary<string> = attributesFor(cloudTemplate);
      const step: MonitorStep = stepOf(cloudTemplate);
      const queries: Array<MetricQueryConfigData> =
        viewConfigOf(step).queryConfigs;

      expect(queries.length).toBe(cloudTemplate.queries.length);

      queries.forEach((query: MetricQueryConfigData, index: number) => {
        const metric: CloudAlertMetric = cloudTemplate.queries[index]!.metric;
        const filterData: MetricQueryConfigData["metricQueryData"]["filterData"] =
          query.metricQueryData.filterData;

        expect(filterData.metricName).toBe(
          getCloudAlertStoredMetricName({ metric: metric }),
        );
        expect(filterData.metricName).toBe(
          String(filterData.metricName).toLowerCase(),
        );
        expect(filterData.attributes).toEqual(attributes);
        expect(filterData.aggegationType).toBe(metric.aggregationType);
        expect(query.eventScope).toEqual({ cloudResourceId: RESOURCE_ID });
        expect(query.metricAliasData?.metricVariable).toBe(
          cloudTemplate.queries[index]!.alias,
        );
      });

      expect((viewConfigOf(step).formulaConfigs || []).length).toBe(
        cloudTemplate.formula ? 1 : 0,
      );
    }
  });

  test("the stored names, as each cloud's read writes them", () => {
    expect(
      getCloudAlertStoredMetricName({
        metric: template("cloud-aws-ec2-status-check-failed").queries[0]!
          .metric,
      }),
    ).toBe("amazonaws.com/aws/ec2/statuscheckfailed");
    expect(
      getCloudAlertStoredMetricName({
        metric: template("cloud-azure-vm-high-cpu").queries[0]!.metric,
      }),
    ).toBe("azure_percentage_cpu_average");
    expect(
      getCloudAlertStoredMetricName({
        metric: template("cloud-gcp-compute-high-cpu").queries[0]!.metric,
      }),
    ).toBe("compute.googleapis.com/instance/cpu/utilization");
  });

  /*
   * An Azure metric is stored with the aggregation its definition calls
   * primary, which only the read knows: its reading of the metric says
   * the name, and the documented aggregation stands in until there is one.
   */
  test("an Azure metric is read under the name its own reading was stored with", () => {
    const metric: CloudAlertMetric = template("cloud-azure-sql-storage-full")
      .queries[0]!.metric;
    const key: string = getCloudAlertMetricReadingKey(metric)!;

    expect(key).toBe(
      getCloudReadingKey(CloudProvider.Azure, "azure_storage_percent_average"),
    );

    const readings: CloudResourceReadings = {
      [key]: {
        value: 42,
        at: "2026-11-02T12:00:00.000Z",
        metric: "azure_storage_percent_maximum",
      },
    } as unknown as CloudResourceReadings;

    expect(getCloudAlertStoredMetricName({ metric: metric, readings })).toBe(
      "azure_storage_percent_maximum",
    );
    expect(getCloudAlertStoredMetricName({ metric: metric })).toBe(
      "azure_storage_percent_average",
    );

    const step: MonitorStep = template(
      "cloud-azure-sql-storage-full",
    ).getMonitorStep(argsFor(AZURE_SQL_ATTRIBUTES, { readings: readings }));

    expect(
      viewConfigOf(step).queryConfigs[0]!.metricQueryData.filterData.metricName,
    ).toBe("azure_storage_percent_maximum");
  });

  test("an AWS metric's name is fixed: a reading never renames it", () => {
    const metric: CloudAlertMetric = template("cloud-aws-ec2-high-cpu")
      .queries[0]!.metric;

    expect(
      getCloudAlertStoredMetricName({
        metric: metric,
        readings: {
          [getCloudAlertMetricReadingKey(metric)!]: {
            value: 1,
            at: "2026-11-02T12:00:00.000Z",
            metric: "something_else",
          },
        } as unknown as CloudResourceReadings,
      }),
    ).toBe("amazonaws.com/aws/ec2/cpuutilization");
  });

  test("Low Free Storage compares with 10% of the instance's own allocated storage, in bytes", () => {
    const step: MonitorStep = template(
      "cloud-aws-rds-low-storage",
    ).getMonitorStep(argsFor(RDS_ATTRIBUTES, { allocatedStorageGiB: 200 }));
    const [unhealthy, healthy] = instancesOf(step);
    const fires: CriteriaFilter = unhealthy!.data!.filters[0]!;

    expect(fires.filterType).toBe(FilterType.LessThan);
    expect(Number(fires.value)).toBe(Math.round(200 * 1024 ** 3 * 0.1));
    // Clears above a dead band, never at the line itself.
    expect(Number(healthy!.data!.filters[0]!.value)).toBeGreaterThan(
      Number(fires.value),
    );
  });

  test("incident and alert titles name the resource once", () => {
    const step: MonitorStep = template(
      "cloud-aws-lambda-errors",
    ).getMonitorStep(
      argsFor(LAMBDA_ATTRIBUTES, { monitorName: "checkout-worker" }),
    );
    const [unhealthy] = instancesOf(step);

    expect(unhealthy!.data!.incidents[0]!.title).toBe(
      "[Cloud] Function Errors - checkout-worker",
    );
    expect(unhealthy!.data!.alerts[0]!.title).toBe(
      "[Cloud] Function Errors - checkout-worker",
    );
  });

  test("a share needs both its share and its request floor, and clears on either", () => {
    const step: MonitorStep = stepOf(template("cloud-aws-alb-server-errors"));
    const [unhealthy, healthy] = instancesOf(step);

    expect(unhealthy!.data!.filterCondition).toBe(FilterCondition.All);
    expect(
      unhealthy!.data!.filters.map((filter: CriteriaFilter) => {
        return [filter.metricMonitorOptions?.metricAlias, filter.filterType];
      }),
    ).toEqual([
      ["failed_share", FilterType.GreaterThanOrEqualTo],
      ["requests", FilterType.GreaterThanOrEqualTo],
    ]);
    expect(healthy!.data!.filterCondition).toBe(FilterCondition.Any);
  });

  test("a window read whole reads an empty window as zero when it recovers", () => {
    const step: MonitorStep = stepOf(template("cloud-aws-lambda-throttles"));
    const [, healthy] = instancesOf(step);

    expect(
      healthy!.data!.filters[0]!.metricMonitorOptions?.onNoDataPolicy,
    ).toBe(NoDataPolicy.TreatAsZero);
  });
});

/*
 * ---------------------------------------------------------------------------
 * What each kind of template decides
 * ---------------------------------------------------------------------------
 */

// The check that is evaluated: 12:30:30 UTC.
const NOW: Date = new Date(Date.UTC(2026, 10, 2, 12, 30, 30));
const MINUTE: number = 60_000;

// A point a connection wrote: when (12:mm UTC) and its value.
interface Point {
  minute: number;
  value: number;
}

function at(minute: number): Date {
  return new Date(Date.UTC(2026, 10, 2, 12, 0, 0) + minute * MINUTE);
}

/*
 * A read-only AWS account's points: one per five-minute CloudWatch period,
 * stamped with its start, the newest 15 minutes old - 12:05, 12:10, 12:15
 * in the 12:00:30 to 12:30:30 window.
 */
function readOnly(values: Array<number>): Array<Point> {
  const newest: number = 15;

  return values.map((value: number, index: number): Point => {
    return { minute: newest - (values.length - 1 - index) * 5, value: value };
  });
}

/*
 * A streamed AWS account's points, and Azure's and Google Cloud's: one a
 * minute, the newest a few minutes old.
 */
function everyMinute(data: {
  from: number;
  to: number;
  value: number | ((minute: number) => number);
}): Array<Point> {
  const points: Array<Point> = [];

  for (let minute: number = data.from; minute <= data.to; minute++) {
    points.push({
      minute: minute,
      value: typeof data.value === "function" ? data.value(minute) : data.value,
    });
  }

  return points;
}

function fold(aggregation: AggregationType, values: Array<number>): number {
  switch (aggregation) {
    case AggregationType.Sum:
      return values.reduce((sum: number, value: number) => {
        return sum + value;
      }, 0);
    case AggregationType.Max:
      return Math.max(...values);
    case AggregationType.Min:
      return Math.min(...values);
    default:
      return (
        values.reduce((sum: number, value: number) => {
          return sum + value;
        }, 0) / values.length
      );
  }
}

/*
 * What the telemetry worker hands the criteria evaluator for one of these
 * monitors (monitorMetric): each query's read of the points in its window -
 * a minute bucket per point, or, read whole, one row folded by its
 * aggregation and stamped at the earliest point (as the analytics store
 * does) before MetricWholeWindow stamps it at the window's end and makes an
 * empty count a zero - then the formula over them.
 */
function responseFor(data: {
  step: MonitorStep;
  window: InBetween<Date>;
  pointsByAlias: Record<string, Array<Point>>;
}): MetricMonitorResponse {
  const viewConfig: MetricsViewConfig = viewConfigOf(data.step);
  const wholeWindow: boolean =
    MonitorStepMetricMonitorUtil.aggregatesWholeWindow(
      data.step.data!.metricMonitor,
    );
  const startMs: number = (data.window.startValue as Date).getTime();
  const endMs: number = (data.window.endValue as Date).getTime();

  const results: Array<AggregatedResult> = viewConfig.queryConfigs.map(
    (query: MetricQueryConfigData): AggregatedResult => {
      const alias: string = query.metricAliasData?.metricVariable || "";
      const aggregation: AggregationType = query.metricQueryData.filterData
        .aggegationType as AggregationType;
      const points: Array<Point> = (data.pointsByAlias[alias] || []).filter(
        (point: Point): boolean => {
          const time: number = at(point.minute).getTime();
          return time >= startMs && time <= endMs;
        },
      );

      if (!wholeWindow) {
        return {
          data: points.map((point: Point): AggregateModel => {
            return { timestamp: at(point.minute), value: point.value };
          }),
        };
      }

      return MetricWholeWindow.toWholeWindowResult({
        result: {
          data:
            points.length === 0
              ? []
              : [
                  {
                    timestamp: at(points[0]!.minute),
                    value: fold(
                      aggregation,
                      points.map((point: Point): number => {
                        return point.value;
                      }),
                    ),
                  },
                ],
        },
        windowEnd: data.window.endValue as Date,
        aggregationType: aggregation,
        isGrouped: false,
      });
    },
  );

  const formulaConfigs: Array<MetricFormulaConfigData> =
    viewConfig.formulaConfigs || [];

  formulaConfigs.forEach(
    (formulaConfig: MetricFormulaConfigData, index: number): void => {
      results.push(
        MetricFormulaEvaluator.evaluateFormula({
          formula: formulaConfig.metricFormulaData.metricFormula,
          queryConfigs: viewConfig.queryConfigs,
          formulaConfigs: formulaConfigs.slice(0, index),
          results: results,
        }),
      );
    },
  );

  return {
    projectId: ObjectID.generate(),
    monitorId: ObjectID.generate(),
    metricViewConfig: viewConfig,
    metricResult: results,
    startAndEndDate: data.window,
  };
}

async function isInstanceMet(
  step: MonitorStep,
  instance: MonitorCriteriaInstance,
  response: MetricMonitorResponse,
): Promise<boolean> {
  const results: Array<boolean> = [];

  for (const filter of instance.data!.filters) {
    results.push(
      (await MetricMonitorCriteria.isMonitorInstanceCriteriaFilterMet({
        dataToProcess: response,
        // A copy: the evaluator writes its context back onto the filter.
        criteriaFilter: JSON.parse(JSON.stringify(filter)) as CriteriaFilter,
        monitorStep: step,
      })) !== null,
    );
  }

  return instance.data!.filterCondition === FilterCondition.All
    ? results.every((met: boolean): boolean => {
        return met;
      })
    : results.some((met: boolean): boolean => {
        return met;
      });
}

interface Outcome {
  breached: boolean;
  healthy: boolean;
}

async function evaluate(data: {
  id: string;
  pointsByAlias: Record<string, Array<Point>>;
  args?: Partial<CloudAlertTemplateArgs> | undefined;
}): Promise<Outcome> {
  const cloudTemplate: CloudAlertTemplate = template(data.id);
  const step: MonitorStep = cloudTemplate.getMonitorStep(
    argsFor(attributesFor(cloudTemplate), {
      allocatedStorageGiB: 100,
      ...(data.args || {}),
    }),
  );
  const window: InBetween<Date> = RollingTimeUtil.convertToStartAndEndDate(
    cloudTemplate.rollingTime,
    NOW,
  );
  const response: MetricMonitorResponse = responseFor({
    step: step,
    window: window,
    pointsByAlias: data.pointsByAlias,
  });
  const [unhealthy, healthy] = instancesOf(step);

  return {
    breached: await isInstanceMet(step, unhealthy!, response),
    healthy: await isInstanceMet(step, healthy!, response),
  };
}

describe("a broken state fires on its first reading (Status Checks Failing)", () => {
  const id: string = "cloud-aws-ec2-status-check-failed";

  test("read-only: one failed period is enough", async () => {
    expect(
      await evaluate({ id, pointsByAlias: { value: readOnly([0, 0, 1]) } }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("streamed: one failed minute is enough", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          value: everyMinute({
            from: 1,
            to: 27,
            value: (minute: number): number => {
              return minute === 20 ? 1 : 0;
            },
          }),
        },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("a window with no failure is healthy, on either connection", async () => {
    expect(
      await evaluate({ id, pointsByAlias: { value: readOnly([0, 0, 0]) } }),
    ).toEqual({ breached: false, healthy: true });
    expect(
      await evaluate({
        id,
        pointsByAlias: { value: everyMinute({ from: 1, to: 27, value: 0 }) },
      }),
    ).toEqual({ breached: false, healthy: true });
  });
});

describe("a level must hold for the whole window (High CPU)", () => {
  const id: string = "cloud-aws-ec2-high-cpu";

  test("read-only: every period at 90% or more", async () => {
    expect(
      await evaluate({ id, pointsByAlias: { value: readOnly([92, 95, 97]) } }),
    ).toEqual({ breached: true, healthy: false });
  });

  /*
   * The newest period is 15 to 30 minutes old, so the 30 minutes hold one
   * to three of them - the first always within a period of the window's
   * start, since every earlier period was read before: the window is
   * covered from its start to where the data reaches.
   */
  test("read-only: two periods in the window, the newest 20 minutes old, both at the line, are a breach", async () => {
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: {
            value: [
              { minute: 5, value: 95 },
              { minute: 10, value: 96 },
            ],
          },
        })
      ).breached,
    ).toBe(true);
  });

  test("read-only: a window holding one period, 25 minutes old, is judged on it", async () => {
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: { value: [{ minute: 5, value: 95 }] },
        })
      ).breached,
    ).toBe(true);
  });

  test("a period missing in the middle of the window is a hole: the level waits", async () => {
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: {
            value: everyMinute({ from: 1, to: 27, value: 96 }).filter(
              (point: Point): boolean => {
                return point.minute < 8 || point.minute > 14;
              },
            ),
          },
        })
      ).breached,
    ).toBe(false);
  });

  test("read-only: one period under the line is no breach", async () => {
    expect(
      (await evaluate({ id, pointsByAlias: { value: readOnly([92, 60, 97]) } }))
        .breached,
    ).toBe(false);
  });

  test("streamed: every minute at 90% or more", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: { value: everyMinute({ from: 1, to: 27, value: 96 }) },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("streamed: a spike of a few minutes is no breach", async () => {
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: {
            value: everyMinute({
              from: 1,
              to: 27,
              value: (minute: number): number => {
                return minute >= 20 && minute <= 23 ? 99 : 40;
              },
            }),
          },
        })
      ).breached,
    ).toBe(false);
  });

  test("an idle instance is healthy", async () => {
    expect(
      await evaluate({ id, pointsByAlias: { value: readOnly([5, 6, 4]) } }),
    ).toEqual({ breached: false, healthy: true });
  });
});

/*
 * Errors over invocations, each totalled over the window. Read a minute at
 * a time, CloudWatch writes no point for a period with no error, so the
 * share would be read only for the periods that failed; read whole, both
 * connections read the window's own share.
 */
describe("a share of counts reads the window's own share (Function Errors)", () => {
  const id: string = "cloud-aws-lambda-errors";

  test("read-only: 20 errors of 300 invocations is 6.7%, a breach", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          // CloudWatch writes no Errors point for the periods without one.
          failed: [{ minute: 10, value: 20 }],
          requests: readOnly([100, 100, 100]),
        },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("streamed: the same errors and invocations, a minute at a time, read the same", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          failed: everyMinute({
            from: 10,
            to: 13,
            value: 5,
          }),
          requests: everyMinute({ from: 1, to: 27, value: 11 }),
        },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  /*
   * What reading the window whole is for: a quiet window with one bad
   * period. A point at a time, the formula joins the errors' one point
   * with that period's invocations and reads 6% - the bad period, not the
   * window. Read whole, it is 6 of 300: 2%.
   */
  test("one bad period in a quiet window is the window's 2%, not the period's 6%", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          failed: [{ minute: 10, value: 6 }],
          requests: readOnly([100, 100, 100]),
        },
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("a few errors among many invocations is no breach", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          failed: [{ minute: 10, value: 2 }],
          requests: readOnly([100, 100, 100]),
        },
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("a nightly job's one failed invocation of two is judged: no request floor", async () => {
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: {
            failed: [{ minute: 10, value: 1 }],
            requests: [{ minute: 10, value: 2 }],
          },
        })
      ).breached,
    ).toBe(true);
  });

  test("a window with no invocation and no error neither fires nor changes anything", async () => {
    expect(
      (await evaluate({ id, pointsByAlias: { failed: [], requests: [] } }))
        .breached,
    ).toBe(false);
  });
});

/*
 * The load balancer's own 5xx and its targets', added up, over its
 * requests. A balancer whose targets failed while it did not has no
 * HTTPCode_ELB_5XX_Count point at all: read whole, that count is zero, and
 * the share is the targets' alone.
 */
describe("two counts over requests (an application load balancer's Server Errors)", () => {
  const id: string = "cloud-aws-alb-server-errors";

  test("the targets' errors alone breach, though the balancer's count has no point", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          failed: readOnly([10, 10, 10]),
          failed_second: [],
          requests: readOnly([100, 100, 100]),
        },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("both counts are added up", async () => {
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: {
            failed: [{ minute: 10, value: 8 }],
            failed_second: [{ minute: 15, value: 8 }],
            requests: readOnly([100, 100, 100]),
          },
        })
      ).breached,
    ).toBe(true);
  });

  test("a share of too few requests is not judged, and counts as healthy", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          failed: [{ minute: 10, value: 5 }],
          failed_second: [],
          requests: [{ minute: 10, value: 10 }],
        },
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("streamed: the same share, a minute at a time", async () => {
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: {
            failed: everyMinute({ from: 5, to: 20, value: 2 }),
            failed_second: [],
            requests: everyMinute({ from: 1, to: 27, value: 20 }),
          },
        })
      ).breached,
    ).toBe(true);
  });
});

describe("a count totalled over the window (Function Throttled)", () => {
  const id: string = "cloud-aws-lambda-throttles";

  test("one throttled invocation fires, on either connection", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: { failed: [{ minute: 10, value: 1 }] },
      }),
    ).toEqual({ breached: true, healthy: false });
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: { failed: [{ minute: 24, value: 1 }] },
        })
      ).breached,
    ).toBe(true);
  });

  test("no point at all is no throttle: healthy", async () => {
    expect(await evaluate({ id, pointsByAlias: { failed: [] } })).toEqual({
      breached: false,
      healthy: true,
    });
  });

  test("a table's read and write throttles are added up", async () => {
    expect(
      (
        await evaluate({
          id: "cloud-aws-dynamodb-throttled",
          pointsByAlias: {
            failed: [],
            failed_second: [{ minute: 12, value: 3 }],
          },
        })
      ).breached,
    ).toBe(true);
  });
});

describe("an age fires on its first reading at the line (Oldest Message Waiting)", () => {
  const id: string = "cloud-aws-sqs-oldest-message";

  test("a message an hour old fires", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: { value: readOnly([3000, 3400, 3700]) },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("consumers keeping up are healthy", async () => {
    expect(
      await evaluate({ id, pointsByAlias: { value: readOnly([20, 35, 12]) } }),
    ).toEqual({ breached: false, healthy: true });
  });
});

describe("Azure and Google Cloud, a minute at a time", () => {
  test("an Azure SQL database 90% full for 15 minutes", async () => {
    expect(
      await evaluate({
        id: "cloud-azure-sql-storage-full",
        pointsByAlias: { value: everyMinute({ from: 16, to: 26, value: 93 }) },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("an Azure VM that becomes unavailable fires on its first reading", async () => {
    expect(
      (
        await evaluate({
          id: "cloud-azure-vm-unavailable",
          pointsByAlias: {
            value: everyMinute({
              from: 16,
              to: 26,
              value: (minute: number): number => {
                return minute >= 24 ? 0 : 1;
              },
            }),
          },
        })
      ).breached,
    ).toBe(true);
  });

  test("an Azure SQL database's failed connections are totalled", async () => {
    expect(
      (
        await evaluate({
          id: "cloud-azure-sql-failed-connections",
          pointsByAlias: { failed: [{ minute: 20, value: 2 }] },
        })
      ).breached,
    ).toBe(true);
  });

  test("a Compute Engine VM's utilization, 0 to 1, is compared as a percent", async () => {
    expect(
      await evaluate({
        id: "cloud-gcp-compute-high-cpu",
        pointsByAlias: {
          value: everyMinute({ from: 16, to: 26, value: 0.95 }),
        },
      }),
    ).toEqual({ breached: true, healthy: false });
    expect(
      (
        await evaluate({
          id: "cloud-gcp-compute-high-cpu",
          pointsByAlias: {
            value: everyMinute({ from: 16, to: 26, value: 0.5 }),
          },
        })
      ).breached,
    ).toBe(false);
  });
});

describe("a resource's own threshold (Low Free Storage)", () => {
  const id: string = "cloud-aws-rds-low-storage";
  const gib: number = 1024 ** 3;

  test("under 10% of 100 GiB free for the whole window fires", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: { value: readOnly([8 * gib, 7 * gib, 6 * gib]) },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("half of it free is healthy", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: { value: readOnly([50 * gib, 50 * gib, 49 * gib]) },
      }),
    ).toEqual({ breached: false, healthy: true });
  });
});

/*
 * ---------------------------------------------------------------------------
 * Connections Near the Limit: a share of the instance's own limit
 * ---------------------------------------------------------------------------
 *
 * An RDS instance refuses connections past max_connections, which RDS sets
 * from the memory of its class, by its engine's formula - about 60 on a
 * db.t3.micro running MySQL, about 1,700 on a db.r6g.large running
 * PostgreSQL. One count for every database would be wrong for most of
 * them: the line is 90% of the instance's own limit (RdsConnectionLimits).
 */
describe("Connections Near the Limit", () => {
  const id: string = "cloud-aws-rds-connections-near-limit";

  function lineOf(connectionLimit: number): number {
    const step: MonitorStep = template(id).getMonitorStep(
      argsFor(RDS_ATTRIBUTES, { connectionLimit: connectionLimit }),
    );
    const [unhealthy] = instancesOf(step);

    return Number(unhealthy!.data!.filters[0]!.value);
  }

  test("reads DatabaseConnections, an average held for the window, and is offered only with a limit", () => {
    const cloudTemplate: CloudAlertTemplate = template(id);

    expect(
      cloudTemplate.queries.map((query: CloudAlertQuery) => {
        return [query.metric.namespace, query.metric.metricName];
      }),
    ).toEqual([["AWS/RDS", "DatabaseConnections"]]);
    expect(cloudTemplate.measure).toBe("sustained");
    expect(cloudTemplate.requiresConnectionLimit).toBe(true);
    expect(cloudTemplate.resourceTypes).toEqual(["AWS::RDS::DBInstance"]);
    expect(cloudTemplate.rollingTime).toBe(RollingTime.Past30Minutes);
    expect(cloudTemplate.severity).toBe("Warning");
    expect(CLOUD_CONNECTIONS_HIGH_PERCENT).toBe(90);
    expect(cloudTemplate.thresholdLabel).toBe(
      "at or above 90% of its connection limit",
    );

    // Without a usable limit it is never offered: a line at 0 would always fire.
    for (const connectionLimit of [undefined, null, 0, -5, Number.NaN]) {
      expect(
        idsOf(
          getCloudAlertTemplatesFor({
            provider: "aws",
            resourceType: "AWS::RDS::DBInstance",
            telemetryAttributes: RDS_ATTRIBUTES,
            connectionLimit: connectionLimit as number | null | undefined,
          }),
        ),
      ).not.toContain(id);
    }

    // Nor to an Aurora cluster: each of its instances has a limit of its own.
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "aws",
          resourceType: "AWS::RDS::DBCluster",
          telemetryAttributes: RDS_ATTRIBUTES,
          connectionLimit: 1000,
        }),
      ),
    ).not.toContain(id);
  });

  /*
   * The share for several classes and engines: 90% of each one's default,
   * in whole connections.
   */
  test.each([
    ["db.t3.micro", "mysql", undefined, 60, 54],
    ["db.m7g.large", "mysql", undefined, 629, 566],
    ["db.t3.micro", "postgres", undefined, 79, 71],
    ["db.r6g.large", "postgres", undefined, 1691, 1521],
    ["db.r6g.xlarge", "postgres", undefined, 3410, 3069],
    // PostgreSQL's default stops at 5,000.
    ["db.r6g.2xlarge", "postgres", undefined, 5000, 4500],
    ["db.t3.micro", "mariadb", "10.11.8", 30, 27],
    ["db.t3.micro", "mariadb", "10.4.30", 60, 54],
    ["db.r6g.large", "aurora-mysql", undefined, 1000, 900],
    ["db.t4g.medium", "aurora-mysql", undefined, 90, 81],
    ["db.r6g.large", "aurora-postgresql", undefined, 1691, 1521],
  ])(
    "a %s running %s %s: a limit of %i, a line at %i",
    (
      instanceClass: string,
      engine: string,
      engineVersion: string | undefined,
      limit: number,
      line: number,
    ) => {
      expect(
        getRdsDefaultConnectionLimit({ instanceClass, engine, engineVersion }),
      ).toBe(limit);
      expect(getCloudConnectionsThreshold(limit)).toBe(line);
      expect(lineOf(limit)).toBe(line);
    },
  );

  test("its criteria say the line and the limit in connections, and it clears below a dead band", () => {
    const step: MonitorStep = template(id).getMonitorStep(
      argsFor(RDS_ATTRIBUTES, { connectionLimit: R6G_LARGE_POSTGRES_LIMIT }),
    );
    const [unhealthy, healthy] = instancesOf(step);
    const fires: CriteriaFilter = unhealthy!.data!.filters[0]!;
    const clears: CriteriaFilter = healthy!.data!.filters[0]!;

    expect(fires.filterType).toBe(FilterType.GreaterThanOrEqualTo);
    expect(Number(fires.value)).toBe(1521);
    expect(fires.metricMonitorOptions?.metricAggregationType).toBe(
      EvaluateOverTimeType.AllValues,
    );
    expect(unhealthy!.data!.description).toBe(
      "Triggers when every reading of the past 30 minutes is at or above 90% of its connection limit (1,521 of 1,691 connections).",
    );
    expect(unhealthy!.data!.name).toBe(
      "Connections Near the Limit - at or above 90% of its connection limit",
    );
    // A level near its line does not flap: it clears 10% under it.
    expect(clears.filterType).toBe(FilterType.LessThan);
    expect(Number(clears.value)).toBeCloseTo(1521 * 0.9, 6);
  });

  test("read-only: every period at 90% or more of the limit fires", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: { value: readOnly([1530, 1560, 1600]) },
        args: { connectionLimit: R6G_LARGE_POSTGRES_LIMIT },
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("read-only: one period under the line is no breach", async () => {
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: { value: readOnly([1400, 1560, 1600]) },
          args: { connectionLimit: R6G_LARGE_POSTGRES_LIMIT },
        })
      ).breached,
    ).toBe(false);
  });

  test("streamed: every minute at the line fires, a burst of a few minutes does not", async () => {
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          value: everyMinute({ from: 1, to: 27, value: 1600 }),
        },
        args: { connectionLimit: R6G_LARGE_POSTGRES_LIMIT },
      }),
    ).toEqual({ breached: true, healthy: false });
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: {
            value: everyMinute({
              from: 1,
              to: 27,
              value: (minute: number): number => {
                return minute >= 20 && minute <= 23 ? 1690 : 900;
              },
            }),
          },
          args: { connectionLimit: R6G_LARGE_POSTGRES_LIMIT },
        })
      ).breached,
    ).toBe(false);
  });

  /*
   * The same connections are a breach on one class and nothing on another:
   * what one count would get wrong.
   */
  test("the same 1,600 connections fire on a db.r6g.large and are healthy on a db.r6g.2xlarge", async () => {
    const points: Array<Point> = readOnly([1600, 1600, 1600]);

    expect(
      await evaluate({
        id,
        pointsByAlias: { value: points },
        args: { connectionLimit: R6G_LARGE_POSTGRES_LIMIT },
      }),
    ).toEqual({ breached: true, healthy: false });
    expect(
      await evaluate({
        id,
        pointsByAlias: { value: points },
        args: {
          connectionLimit: getRdsDefaultConnectionLimit({
            instanceClass: "db.r6g.2xlarge",
            engine: "postgres",
          })!,
        },
      }),
    ).toEqual({ breached: false, healthy: true });
    // And 55 connections are a breach on a db.t3.micro running MySQL (60).
    expect(
      (
        await evaluate({
          id,
          pointsByAlias: { value: readOnly([55, 56, 58]) },
          args: { connectionLimit: 60 },
        })
      ).breached,
    ).toBe(true);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Certificate Expiring: a countdown published twice a day
 * ---------------------------------------------------------------------------
 *
 * ACM publishes a certificate's DaysToExpiry twice a day, and stops once it
 * expires. The connection reads it once an hour, so a read-only account
 * stores each reading at the start of the hour it was published in; a
 * stream stores it at the minute. The monitor reads the last 2 days once an
 * hour: about four readings, and still one when a read or two were missed.
 */

// Twice a day, the newest at 07:00 (07:10 streamed) today, oldest first.
function twiceADay(
  values: Array<number>,
  options: { streamed?: boolean | undefined } = {},
): Array<Point> {
  // 07:00 is 300 minutes before 12:00.
  const newest: number = -300 + (options.streamed ? 10 : 0);

  return values.map((value: number, index: number): Point => {
    return {
      minute: newest - (values.length - 1 - index) * 12 * 60,
      value: value,
    };
  });
}

describe("Certificate Expiring", () => {
  const id: string = "cloud-aws-acm-certificate-expiring";

  async function judge(
    values: Array<number>,
    options: { streamed?: boolean | undefined } = {},
  ): Promise<Outcome> {
    return await evaluate({
      id,
      pointsByAlias: { value: twiceADay(values, options) },
    });
  }

  test("reads DaysToExpiry over 2 days, once an hour, at 30 days or fewer", () => {
    const cloudTemplate: CloudAlertTemplate = template(id);

    expect(
      cloudTemplate.queries.map((query: CloudAlertQuery) => {
        return [
          query.metric.namespace,
          query.metric.metricName,
          query.metric.aggregationType,
        ];
      }),
    ).toEqual([
      ["AWS/CertificateManager", "DaysToExpiry", AggregationType.Min],
    ]);
    expect(cloudTemplate.resourceTypes).toEqual([
      "AWS::CertificateManager::Certificate",
    ]);
    expect(cloudTemplate.measure).toBe("countdown");
    expect(cloudTemplate.rollingTime).toBe(RollingTime.Past2Days);
    expect(cloudTemplate.monitoringInterval).toBe("0 * * * *");
    expect(cloudTemplate.isBetterStreamed).toBe(false);
    expect(CLOUD_CERTIFICATE_EXPIRY_DAYS).toBe(30);
    expect(cloudTemplate.threshold).toBe(30);
    expect(cloudTemplate.thresholdLabel).toBe("30 days or fewer");
    expect(cloudTemplate.summary).toBe(
      "The certificate expires in 30 days or fewer.",
    );
    expect(cloudTemplate.incidentDescription).toContain(
      "expires in 30 days or fewer",
    );
  });

  test("is offered to a certificate whose days have arrived, and to nothing before", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "aws",
          resourceType: "AWS::CertificateManager::Certificate",
          telemetryAttributes: ACM_ATTRIBUTES,
        }),
      ),
    ).toEqual([id]);
    expect(
      getCloudAlertTemplatesFor({
        provider: "aws",
        resourceType: "AWS::CertificateManager::Certificate",
        telemetryAttributes: {},
      }),
    ).toEqual([]);
  });

  test("fires on its window's largest reading at or under the line, or on none; clears on the first above it", () => {
    const step: MonitorStep = template(id).getMonitorStep(
      argsFor(ACM_ATTRIBUTES),
    );
    const [unhealthy, healthy] = instancesOf(step);
    const fires: CriteriaFilter = unhealthy!.data!.filters[0]!;
    const clears: CriteriaFilter = healthy!.data!.filters[0]!;

    expect(fires.filterType).toBe(FilterType.LessThanOrEqualTo);
    expect(Number(fires.value)).toBe(30);
    expect(fires.metricMonitorOptions?.metricAggregationType).toBe(
      EvaluateOverTimeType.MaximumValue,
    );
    expect(fires.metricMonitorOptions?.onNoDataPolicy).toBe(
      NoDataPolicy.Trigger,
    );
    // A count of days only rises when renewed: no dead band to wait out.
    expect(clears.filterType).toBe(FilterType.GreaterThan);
    expect(Number(clears.value)).toBe(30);
    expect(clears.metricMonitorOptions?.metricAggregationType).toBe(
      EvaluateOverTimeType.MaximumValue,
    );
    expect(clears.metricMonitorOptions?.onNoDataPolicy).toBeUndefined();
    expect(unhealthy!.data!.description).toBe(
      "Triggers when every reading of the past 2 days is 30 days or fewer, or the past 2 days hold no reading.",
    );
    expect(unhealthy!.data!.incidents[0]!.title).toBe(
      "[Cloud] Certificate Expiring - orders",
    );
  });

  test("a certificate far from expiry is healthy", async () => {
    expect(await judge([301, 301, 300, 300])).toEqual({
      breached: false,
      healthy: true,
    });
  });

  test("31 days left is not yet 30", async () => {
    expect(await judge([32, 32, 31, 31])).toEqual({
      breached: false,
      healthy: true,
    });
  });

  test("days from expiry, every reading of the 2 days at 30 or fewer: fires", async () => {
    expect(await judge([30, 30, 29, 29])).toEqual({
      breached: true,
      healthy: false,
    });
    expect(await judge([6, 6, 5, 5])).toEqual({
      breached: true,
      healthy: false,
    });
  });

  test("it fires once the 2 days are all at 30 or fewer, not on the first reading there", async () => {
    // The newest is 29, but the window still holds 31: not yet.
    expect((await judge([31, 30, 30, 29])).breached).toBe(false);
    expect((await judge([30, 30, 29, 29])).breached).toBe(true);
  });

  test("renewed: the first reading after it clears it at once, though the window still holds the old days", async () => {
    expect(await judge([29, 29, 28, 395])).toEqual({
      breached: false,
      healthy: true,
    });
  });

  test("expired: ACM stops publishing, and the silence fires", async () => {
    expect(await evaluate({ id, pointsByAlias: { value: [] } })).toEqual({
      breached: true,
      healthy: false,
    });
  });

  test("a reading older than the 2 days is not judged", async () => {
    // Three days ago it read 25, before it was renewed: only the newer count.
    expect(
      await evaluate({
        id,
        pointsByAlias: {
          value: [
            { minute: -3 * 24 * 60, value: 25 },
            ...twiceADay([390, 390, 389]),
          ],
        },
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("streamed, each reading stamped at its minute, it reads the same", async () => {
    for (const values of [
      [301, 301, 300, 300],
      [30, 30, 29, 29],
      [31, 30, 30, 29],
      [29, 29, 28, 395],
    ]) {
      expect(await judge(values, { streamed: true })).toEqual(
        await judge(values),
      );
    }
  });

  test("a read or two missed still leaves a reading in the window", async () => {
    // Only yesterday morning's reading arrived: still judged on it.
    expect(
      await evaluate({
        id,
        pointsByAlias: { value: [{ minute: -300 - 24 * 60, value: 120 }] },
      }),
    ).toEqual({ breached: false, healthy: true });
  });
});

/*
 * ---------------------------------------------------------------------------
 * An Azure resource a connection reads: the names its metrics are stored under
 * ---------------------------------------------------------------------------
 */

/*
 * A connection stores each Azure metric under the aggregation its definition
 * calls primary ("azure_storage_percent_maximum"), which only the read
 * knows. A resource it reads is offered an Azure template once its readings
 * name each metric the template reads; a collector's resource, whose
 * receiver writes every aggregation, is read under the documented one.
 */
describe("an Azure resource a connection reads", () => {
  const time: string = "2026-11-02T12:20:00.000Z";

  const SQL_AGGREGATIONS: Record<string, string> = {
    storage_percent: "maximum",
    cpu_percent: "average",
    sessions_percent: "average",
    connection_failed: "total",
    deadlock: "total",
    dtu_consumption_percent: "average",
  };

  function sqlReadings(
    withNames: boolean,
    keys: Array<string> = [
      "storage_percent",
      "cpu_percent",
      "sessions_percent",
      "connection_failed",
      "deadlock",
    ],
  ): CloudResourceReadings {
    const readings: CloudResourceReadings = {};

    for (const key of keys) {
      readings[key] = withNames
        ? {
            value: 1,
            time,
            metric: `azure_${key}_${SQL_AGGREGATIONS[key] || "average"}`,
          }
        : { value: 1, time };
    }

    return readings;
  }

  test("before its readings name its metrics, a resource its connection reads is offered nothing", () => {
    for (const readings of [undefined, null, {}, sqlReadings(false)]) {
      expect(
        getCloudAlertTemplatesFor({
          provider: "azure",
          resourceType: "Microsoft.Sql/servers/databases",
          telemetryAttributes: AZURE_SQL_ATTRIBUTES,
          readings: readings as CloudResourceReadings | null | undefined,
          isReadByConnection: true,
        }),
      ).toEqual([]);
    }
  });

  test("once they do, it is offered each template whose metrics it reports", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "azure",
          resourceType: "Microsoft.Sql/servers/databases",
          telemetryAttributes: AZURE_SQL_ATTRIBUTES,
          readings: sqlReadings(true),
          isReadByConnection: true,
        }),
      ),
    ).toEqual([
      "cloud-azure-sql-storage-full",
      "cloud-azure-sql-high-cpu",
      "cloud-azure-sql-sessions-high",
      "cloud-azure-sql-failed-connections",
      "cloud-azure-sql-deadlocks",
    ]);
  });

  test("a template whose metric it has no reading of waits for one", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "azure",
          resourceType: "Microsoft.Sql/servers/databases",
          telemetryAttributes: AZURE_SQL_ATTRIBUTES,
          readings: sqlReadings(true, ["storage_percent", "cpu_percent"]),
          isReadByConnection: true,
        }),
      ),
    ).toEqual(["cloud-azure-sql-storage-full", "cloud-azure-sql-high-cpu"]);
  });

  test("its monitor reads each metric under the name its reading keeps", () => {
    const readings: CloudResourceReadings = sqlReadings(true);
    const step: MonitorStep = template(
      "cloud-azure-sql-storage-full",
    ).getMonitorStep(argsFor(AZURE_SQL_ATTRIBUTES, { readings }));

    expect(
      viewConfigOf(step).queryConfigs[0]!.metricQueryData.filterData.metricName,
    ).toBe("azure_storage_percent_maximum");
  });

  test("a collector's resource is read under the aggregation Azure documents", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "azure",
          resourceType: "Microsoft.Sql/servers/databases",
          telemetryAttributes: AZURE_SQL_ATTRIBUTES,
          isReadByConnection: false,
        }),
      ),
    ).toContain("cloud-azure-sql-storage-full");
  });

  test("AWS and Google Cloud never wait: their stored names are fixed", () => {
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "aws",
          resourceType: "AWS::EC2::Instance",
          telemetryAttributes: EC2_ATTRIBUTES,
          readings: {},
          isReadByConnection: true,
        }),
      ),
    ).toEqual(["cloud-aws-ec2-status-check-failed", "cloud-aws-ec2-high-cpu"]);
    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "gcp",
          resourceType: "pubsub_subscription",
          telemetryAttributes: PUBSUB_ATTRIBUTES,
          readings: {},
          isReadByConnection: true,
        }),
      ),
    ).toEqual(["cloud-gcp-pubsub-oldest-message"]);
  });

  /*
   * DTUs are a metric of the DTU purchasing model: a vCore database never
   * sends one, so its monitor would watch nothing. Offered on a reading,
   * whoever reads the database.
   */
  test("DTU Usage High is offered only to a database that reports DTUs", () => {
    const withDtu: CloudResourceReadings = sqlReadings(true, [
      "storage_percent",
      "cpu_percent",
      "sessions_percent",
      "connection_failed",
      "deadlock",
      "dtu_consumption_percent",
    ]);

    expect(
      idsOf(
        getCloudAlertTemplatesFor({
          provider: "azure",
          resourceType: "Microsoft.Sql/servers/databases",
          telemetryAttributes: AZURE_SQL_ATTRIBUTES,
          readings: withDtu,
          isReadByConnection: true,
        }),
      ),
    ).toContain("cloud-azure-sql-dtu-high");

    for (const isReadByConnection of [true, false]) {
      expect(
        idsOf(
          getCloudAlertTemplatesFor({
            provider: "azure",
            resourceType: "Microsoft.Sql/servers/databases",
            telemetryAttributes: AZURE_SQL_ATTRIBUTES,
            readings: sqlReadings(true),
            isReadByConnection: isReadByConnection,
          }),
        ),
      ).not.toContain("cloud-azure-sql-dtu-high");
    }

    expect(template("cloud-azure-sql-dtu-high").requiresReading).toBe(true);
  });
});

describe("getCloudAlertTemplateReadingKeys", () => {
  test("an Azure type keeps a reading of every metric its templates read", () => {
    const keys: ReadonlySet<string> = getCloudAlertTemplateReadingKeys({
      provider: "azure",
      resourceType: "Microsoft.Sql/servers/databases",
    });

    for (const cloudTemplate of getCloudAlertTemplatesForType({
      provider: "azure",
      resourceType: "Microsoft.Sql/servers/databases",
    })) {
      for (const query of cloudTemplate.queries) {
        expect(keys.has(getCloudAlertMetricReadingKey(query.metric)!)).toBe(
          true,
        );
      }
    }

    expect(keys.has("dtu_consumption_percent")).toBe(true);
    expect(keys.has("deadlock")).toBe(true);
  });

  test("every Azure template's metrics are kept, for each of its types", () => {
    for (const cloudTemplate of ALL.filter((candidate: CloudAlertTemplate) => {
      return candidate.provider === CloudProvider.Azure;
    })) {
      for (const type of cloudTemplate.resourceTypes) {
        const keys: ReadonlySet<string> = getCloudAlertTemplateReadingKeys({
          provider: "AZURE",
          resourceType: type.toUpperCase(),
        });

        for (const query of cloudTemplate.queries) {
          const key: string = getCloudAlertMetricReadingKey(query.metric)!;

          expect(`${cloudTemplate.id} ${type} ${key}: ${keys.has(key)}`).toBe(
            `${cloudTemplate.id} ${type} ${key}: true`,
          );
        }
      }
    }
  });

  test("an AWS or Google Cloud type keeps none: their names are fixed", () => {
    expect(
      getCloudAlertTemplateReadingKeys({
        provider: "aws",
        resourceType: "AWS::EC2::Instance",
      }).size,
    ).toBe(0);
    expect(
      getCloudAlertTemplateReadingKeys({
        provider: "gcp",
        resourceType: "gce_instance",
      }).size,
    ).toBe(0);
    expect(
      getCloudAlertTemplateReadingKeys({ provider: "", resourceType: "" }).size,
    ).toBe(0);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Every Sum template, read-only and streamed
 * ---------------------------------------------------------------------------
 */

/*
 * A streamed AWS connection writes a Sum metric once a minute, a read-only
 * one once per five-minute CloudWatch period: the same failures are five
 * times smaller points on one than on the other, and CloudWatch writes no
 * point for a period without a failure. Every AWS template that reads a Sum
 * metric totals it over its window (aggregatesWholeWindow), so each reads
 * the same decision from both: a breach, a quiet window, and an empty one.
 */
/*
 * A share of its own: a web ACL's blocked requests over all it saw (blocked
 * and allowed), from half of them - not the failed share of requests the
 * tests below read. Its own tests follow them.
 */
const SHARES_OF_THEIR_OWN: Array<string> = ["cloud-aws-wafv2-requests-blocked"];

const AWS_SUM_TEMPLATES: Array<CloudAlertTemplate> = ALL.filter(
  (cloudTemplate: CloudAlertTemplate): boolean => {
    return (
      cloudTemplate.provider === CloudProvider.AWS &&
      !SHARES_OF_THEIR_OWN.includes(cloudTemplate.id) &&
      cloudTemplate.queries.some((query: CloudAlertQuery): boolean => {
        return query.metric.aggregationType === AggregationType.Sum;
      })
    );
  },
);

type Shape = "read-only" | "streamed";

const SHAPES: Array<Shape> = ["read-only", "streamed"];

/*
 * The same counts, as each connection writes them: `failed` failures and
 * `requests` requests in the window - a read-only account's in its three
 * five-minute periods (12:05, 12:10, 12:15), the failures in one of them; a
 * streamed account's a minute at a time, the failures spread over minutes.
 */
function countsAs(data: { shape: Shape; failed: number; requests: number }): {
  failed: Array<Point>;
  requests: Array<Point>;
} {
  if (data.shape === "read-only") {
    const third: number = data.requests / 3;

    return {
      failed: data.failed > 0 ? [{ minute: 10, value: data.failed }] : [],
      requests: data.requests > 0 ? readOnly([third, third, third]) : [],
    };
  }

  const failed: Array<Point> = [];

  for (let index: number = 0; index < data.failed; index++) {
    failed.push({ minute: 2 + (index % 25), value: 1 });
  }

  return {
    failed: failed,
    requests:
      data.requests > 0
        ? everyMinute({ from: 1, to: 25, value: data.requests / 25 })
        : [],
  };
}

function pointsFor(data: {
  cloudTemplate: CloudAlertTemplate;
  shape: Shape;
  failed: number;
  requests: number;
}): Record<string, Array<Point>> {
  const counts: { failed: Array<Point>; requests: Array<Point> } = countsAs({
    shape: data.shape,
    failed: data.failed,
    requests: data.requests,
  });
  const points: Record<string, Array<Point>> = {};

  for (const query of data.cloudTemplate.queries) {
    if (query.alias === "requests") {
      points[query.alias] = counts.requests;
    } else if (query.alias === "failed") {
      points[query.alias] = counts.failed;
    } else {
      // A second count (an ALB's own 5xx, a table's write throttles): none.
      points[query.alias] = [];
    }
  }

  return points;
}

describe.each(
  AWS_SUM_TEMPLATES.map(
    (cloudTemplate: CloudAlertTemplate): [string, CloudAlertTemplate] => {
      return [cloudTemplate.id, cloudTemplate];
    },
  ),
)(
  "%s, read-only and streamed",
  (_id: string, cloudTemplate: CloudAlertTemplate) => {
    async function outcomeOf(data: {
      shape: Shape;
      failed: number;
      requests: number;
    }): Promise<Outcome> {
      return await evaluate({
        id: cloudTemplate.id,
        pointsByAlias: pointsFor({ cloudTemplate, ...data }),
      });
    }

    test("is read whole", () => {
      expect(
        MonitorStepMetricMonitorUtil.aggregatesWholeWindow(
          stepOf(cloudTemplate).data!.metricMonitor,
        ),
      ).toBe(true);
    });

    test("a window that fails breaches on both, and is not healthy", async () => {
      // 12 failures of 200 requests: 6%, past 5% and over the 20-request floor.
      for (const shape of SHAPES) {
        expect({
          shape,
          ...(await outcomeOf({ shape, failed: 12, requests: 200 })),
        }).toEqual({ shape, breached: true, healthy: false });
      }
    });

    test("a quiet window is healthy on both", async () => {
      for (const shape of SHAPES) {
        const failed: number = cloudTemplate.measure === "share" ? 2 : 0;

        expect({
          shape,
          ...(await outcomeOf({ shape, failed, requests: 1000 })),
        }).toEqual({ shape, breached: false, healthy: true });
      }
    });

    test("an empty window fires on neither", async () => {
      for (const shape of SHAPES) {
        expect(
          (await outcomeOf({ shape, failed: 0, requests: 0 })).breached,
        ).toBe(false);
      }
    });

    test("both read the same decision, whatever the counts", async () => {
      for (const [failed, requests] of [
        [1, 25],
        [3, 40],
        [5, 100],
        [6, 120],
        [25, 500],
        [0, 60],
      ] as Array<[number, number]>) {
        expect(
          await outcomeOf({ shape: "read-only", failed, requests }),
        ).toEqual(await outcomeOf({ shape: "streamed", failed, requests }));
      }
    });
  },
);

/*
 * #9692: a web ACL's blocked requests over all it saw, read whole on a
 * read-only and a streamed account alike: half or more of them, once 20
 * were blocked, is an attack or a rule turning real users away.
 */
describe("cloud-aws-wafv2-requests-blocked, read-only and streamed", () => {
  const waf: CloudAlertTemplate = getCloudAlertTemplate(
    "cloud-aws-wafv2-requests-blocked",
  )!;

  async function outcomeOf(data: {
    shape: Shape;
    blocked: number;
    allowed: number;
  }): Promise<Outcome> {
    return await evaluate({
      id: waf.id,
      pointsByAlias: pointsFor({
        cloudTemplate: waf,
        shape: data.shape,
        failed: data.blocked,
        requests: data.allowed,
      }),
    });
  }

  test("is read whole, blocked over blocked and allowed", () => {
    expect(
      MonitorStepMetricMonitorUtil.aggregatesWholeWindow(
        stepOf(waf).data!.metricMonitor,
      ),
    ).toBe(true);
    expect(waf.formula?.formula).toBe("$failed / ($failed + $requests) * 100");
    expect(waf.threshold).toBe(50);
  });

  test("60 blocked of 100 breaches on both", async () => {
    for (const shape of SHAPES) {
      expect({
        shape,
        ...(await outcomeOf({ shape, blocked: 60, allowed: 40 })),
      }).toEqual({ shape, breached: true, healthy: false });
    }
  });

  test("a few blocked among many allowed is healthy on both", async () => {
    for (const shape of SHAPES) {
      expect({
        shape,
        ...(await outcomeOf({ shape, blocked: 30, allowed: 970 })),
      }).toEqual({ shape, breached: false, healthy: true });
    }
  });

  test("fewer than 20 blocked are not judged, however few were allowed", async () => {
    for (const shape of SHAPES) {
      expect(
        (await outcomeOf({ shape, blocked: 15, allowed: 0 })).breached,
      ).toBe(false);
    }
  });
});

/*
 * ---------------------------------------------------------------------------
 * A namespace's totals (#6460)
 * ---------------------------------------------------------------------------
 */

/*
 * A Service Bus or Event Hubs namespace's metrics arrive once per queue,
 * topic and event hub, and the namespace's number is their Sum: a count's
 * over any interval, an amount held's while an interval is a minute
 * (CloudResourceMetricAggregation). A monitor OneUptime recommends for a
 * namespace reads what its Metrics tab and the monitor form read: the
 * catalog's aggregation at the intervals the monitor reads in. Where no
 * aggregation reads the namespace's amount (one read whole), it watches its
 * largest queue against 1: the namespace holds one or more exactly when one
 * of its queues does. Each query carries its aggregation, so a write fills
 * none in (MetricQueryCloudAggregation.fillMissingAggregations) and the
 * data migration moves none (restoreResourceTotals).
 */
describe("the monitors recommended for a namespace read its totals", () => {
  const NAMESPACE_TYPES: Array<string> = [
    "Microsoft.ServiceBus/namespaces",
    "Microsoft.EventHub/namespaces",
  ];

  interface NamespaceStep {
    label: string;
    step: MonitorStep;
  }

  function namespaceSteps(): Array<NamespaceStep> {
    return NAMESPACE_TYPES.flatMap((type: string): Array<NamespaceStep> => {
      const attributes: Dictionary<string> = {
        "azuremonitor.resource_id": `/subscriptions/00000000-0000-0000-0000-000000000001/resourceGroups/rg-prod/providers/${type}/shop`,
      };

      return getCloudAlertTemplatesForType({
        provider: CloudProvider.Azure,
        resourceType: type,
      }).map((cloudTemplate: CloudAlertTemplate): NamespaceStep => {
        return {
          label: `${type} ${cloudTemplate.id}`,
          step: cloudTemplate.getMonitorStep(argsFor(attributes)),
        };
      });
    });
  }

  test("each namespace type adds its metrics up, and is offered its monitors", () => {
    for (const type of NAMESPACE_TYPES) {
      expect(
        hasCloudResourceSummedMetrics({ provider: CloudProvider.Azure, type }),
      ).toBe(true);
    }

    expect(
      namespaceSteps().map((namespaceStep: NamespaceStep): string => {
        return namespaceStep.label;
      }),
    ).toEqual([
      "Microsoft.ServiceBus/namespaces cloud-azure-messaging-dead-lettered",
      "Microsoft.ServiceBus/namespaces cloud-azure-messaging-server-errors",
      "Microsoft.ServiceBus/namespaces cloud-azure-messaging-throttled",
      "Microsoft.EventHub/namespaces cloud-azure-messaging-server-errors",
      "Microsoft.EventHub/namespaces cloud-azure-messaging-throttled",
    ]);
  });

  test("a count reads its Sum, and an amount held read whole its largest queue against 1", () => {
    const read: Array<string> = [];

    for (const { label, step } of namespaceSteps()) {
      const metricMonitor: unknown = step.data!.metricMonitor;
      const aggregationInterval: AggregationInterval =
        MetricQueryCloudAggregation.getMetricMonitorReadInterval(metricMonitor);
      const fires: CriteriaFilter = instancesOf(step)[0]!.data!.filters[0]!;

      for (const query of viewConfigOf(step).queryConfigs) {
        const filterData: MetricQueryConfigData["metricQueryData"]["filterData"] =
          query.metricQueryData.filterData;
        const reads: string = `${label} ${filterData.metricName}`;
        const catalog: AggregationType | undefined =
          MetricQueryCloudAggregation.getCatalogAggregation({
            metricName: filterData.metricName,
            attributes: filterData.attributes,
            aggregationInterval,
          });
        const byTheMinute: AggregationType | undefined =
          MetricQueryCloudAggregation.getCatalogAggregation({
            metricName: filterData.metricName,
            attributes: filterData.attributes,
            aggregationInterval: AggregationInterval.Minute,
          });

        if (catalog) {
          expect(`${reads}: ${filterData.aggegationType}`).toBe(
            `${reads}: ${catalog}`,
          );
          read.push(`${filterData.metricName} ${aggregationInterval} Sum`);
        } else if (byTheMinute) {
          expect(
            `${reads}: ${filterData.aggegationType} ${fires.filterType} ${fires.value}`,
          ).toBe(
            `${reads}: ${AggregationType.Max} ${FilterType.GreaterThanOrEqualTo} 1`,
          );
          read.push(`${filterData.metricName} ${aggregationInterval} Max`);
        } else {
          // A metric the namespace does not add up is never summed.
          expect(`${reads}: ${filterData.aggegationType}`).not.toBe(
            `${reads}: ${AggregationType.Sum}`,
          );
          read.push(`${filterData.metricName} ${aggregationInterval} own`);
        }
      }
    }

    // A count and an amount held, each read whole: neither branch is empty.
    expect(Array.from(new Set(read)).sort()).toEqual([
      `azure_deadletteredmessages_average ${AggregationInterval.Total} Max`,
      `azure_servererrors_total ${AggregationInterval.Total} Sum`,
      `azure_throttledrequests_total ${AggregationInterval.Total} Sum`,
    ]);
  });

  test("every query carries its aggregation: a write fills none in, and the data migration moves none", () => {
    for (const { label, step } of namespaceSteps()) {
      const monitorSteps: MonitorSteps = new MonitorSteps();
      monitorSteps.setMonitorStepsInstanceArray([step]);
      monitorSteps.setDefaultMonitorStatusId(ObjectID.generate());
      const stored: JSONObject = JSON.parse(
        JSON.stringify(monitorSteps.toJSON()),
      ) as JSONObject;
      const before: string = JSON.stringify(stored);
      const metricMonitors: Array<Record<string, unknown>> =
        MetricQueryCloudAggregation.getStoredMetricMonitors(stored);

      expect(`${label}: ${metricMonitors.length}`).toBe(`${label}: 1`);
      expect(
        `${label}: ${MetricQueryCloudAggregation.fillMissingAggregationsOfSteps(monitorSteps)}`,
      ).toBe(`${label}: 0`);

      for (const metricMonitor of metricMonitors) {
        expect(
          `${label}: ${MetricQueryCloudAggregation.fillMissingAggregations(metricMonitor)}`,
        ).toBe(`${label}: 0`);
        expect(
          MetricQueryCloudAggregation.restoreResourceTotals(metricMonitor),
        ).toEqual([]);
      }

      expect(JSON.stringify(stored)).toBe(before);
    }
  });
});

/*
 * #9692: the monitors recommended for the types read since #9567 say the
 * first command to run when they fire, written for the resource they watch
 * from its own attributes, in its own Region.
 */
describe("the first command an incident says", () => {
  function attributes(
    dimensions: Record<string, string>,
    region: string = "eu-west-1",
  ): Record<string, string> {
    const stored: Record<string, string> = {
      "resource.cloud.account.id": "123456789012",
      "resource.cloud.region": region,
    };

    for (const [name, value] of Object.entries(dimensions)) {
      stored[`Dimensions.${name}`] = value;
    }

    return stored;
  }

  function commandOf(
    id: string,
    stored: Record<string, string>,
  ): string | null {
    const cloudTemplate: CloudAlertTemplate = getCloudAlertTemplate(id)!;

    return cloudTemplate.firstCommand
      ? cloudTemplate.firstCommand(stored)
      : null;
  }

  test("each template of the types read since #9567 names one, for its resource and Region", () => {
    expect(
      commandOf(
        "cloud-aws-apprunner-server-errors",
        attributes({ ServiceName: "checkout", ServiceID: "a1b2c3" }),
      ),
    ).toBe(
      "aws logs tail /aws/apprunner/checkout/a1b2c3/application --since 30m --region eu-west-1",
    );
    // Without the id its log group's name holds: the service, found by name.
    expect(
      commandOf(
        "cloud-aws-apprunner-server-errors",
        attributes({ ServiceName: "checkout" }),
      ),
    ).toBe(
      "aws apprunner list-services --query 'ServiceSummaryList[?ServiceName=='\\''checkout'\\'']' --region eu-west-1",
    );
    expect(
      commandOf(
        "cloud-aws-globalaccelerator-no-healthy-endpoints",
        attributes(
          { Accelerator: "1234abcd-abcd-1234-abcd-1234abcdefgh" },
          "us-west-2",
        ),
      ),
    ).toBe(
      "aws globalaccelerator list-listeners --accelerator-arn arn:aws:globalaccelerator::123456789012:accelerator/1234abcd-abcd-1234-abcd-1234abcdefgh --region us-west-2",
    );
    expect(
      commandOf(
        "cloud-aws-elasticbeanstalk-health-degraded",
        attributes({ EnvironmentName: "shop-prod" }),
      ),
    ).toBe(
      "aws elasticbeanstalk describe-environment-health --environment-name shop-prod --attribute-names All --region eu-west-1",
    );

    for (const id of [
      "cloud-aws-autoscaling-short-of-desired",
      "cloud-aws-autoscaling-pending-instances",
    ]) {
      expect(
        commandOf(id, attributes({ AutoScalingGroupName: "web-asg" })),
      ).toBe(
        "aws autoscaling describe-scaling-activities --auto-scaling-group-name web-asg --max-items 10 --region eu-west-1",
      );
    }

    expect(
      commandOf(
        "cloud-aws-wafv2-requests-blocked",
        attributes({ WebACL: "edge", Rule: "ALL" }),
      ),
    ).toBe(
      "aws cloudwatch list-metrics --namespace AWS/WAFV2 --metric-name BlockedRequests --dimensions Name=WebACL,Value=edge --recently-active PT3H --region eu-west-1",
    );
    expect(
      commandOf(
        "cloud-aws-sagemaker-invocation-errors",
        attributes({ EndpointName: "recommender" }),
      ),
    ).toBe(
      "aws logs tail /aws/sagemaker/Endpoints/recommender --since 30m --region eu-west-1",
    );
    expect(
      commandOf(
        "cloud-aws-apigatewayv2-server-errors",
        attributes({ ApiId: "a1b2c3d4e5" }),
      ),
    ).toBe(
      "aws apigatewayv2 get-integrations --api-id a1b2c3d4e5 --region eu-west-1",
    );
    expect(
      commandOf(
        "cloud-aws-networkfirewall-packets-dropped-outside-rules",
        attributes({ FirewallName: "egress" }),
      ),
    ).toBe(
      "aws network-firewall describe-firewall --firewall-name egress --region eu-west-1",
    );
    expect(
      commandOf("cloud-aws-cognito-throttled", attributes({ UserPool: "x" })),
    ).toBe(
      "aws service-quotas list-service-quotas --service-code cognito-idp --region eu-west-1",
    );
    expect(
      commandOf(
        "cloud-aws-appsync-server-errors",
        attributes({ GraphQLAPIId: "abcdefghij" }),
      ),
    ).toBe(
      "aws logs tail /aws/appsync/apis/abcdefghij --since 30m --region eu-west-1",
    );
  });

  test("none when the resource's attributes do not name enough of it", () => {
    // No Region: AWS CloudShell's own may be another.
    expect(
      commandOf("cloud-aws-elasticbeanstalk-health-degraded", {
        "Dimensions.EnvironmentName": "shop-prod",
      }),
    ).toBeNull();
    expect(
      commandOf("cloud-aws-elasticbeanstalk-health-degraded", attributes({})),
    ).toBeNull();
    // An accelerator's ARN needs its account.
    expect(
      commandOf("cloud-aws-globalaccelerator-unhealthy-endpoints", {
        "Dimensions.Accelerator": "1234",
        "resource.cloud.region": "us-west-2",
      }),
    ).toBeNull();
  });

  test("a value the shell would read is quoted, so the command runs as written", () => {
    expect(quoteCloudShellArgument("web-asg")).toBe("web-asg");
    expect(quoteCloudShellArgument("my group")).toBe("'my group'");
    expect(quoteCloudShellArgument("it's $HOME")).toBe("'it'\\''s $HOME'");
    expect(
      commandOf(
        "cloud-aws-autoscaling-pending-instances",
        attributes({ AutoScalingGroupName: "web; rm -rf /" }),
      ),
    ).toBe(
      "aws autoscaling describe-scaling-activities --auto-scaling-group-name 'web; rm -rf /' --max-items 10 --region eu-west-1",
    );
  });

  test("the incident's description ends with it, and is the template's own without it", () => {
    const beanstalk: CloudAlertTemplate = getCloudAlertTemplate(
      "cloud-aws-elasticbeanstalk-health-degraded",
    )!;

    expect(
      getCloudAlertIncidentDescription(
        beanstalk,
        attributes({ EnvironmentName: "shop-prod" }),
      ),
    ).toBe(
      `${beanstalk.incidentDescription} First, run this in AWS CloudShell: \`aws elasticbeanstalk describe-environment-health --environment-name shop-prod --attribute-names All --region eu-west-1\``,
    );
    expect(getCloudAlertIncidentDescription(beanstalk, {})).toBe(
      beanstalk.incidentDescription,
    );

    // The monitor it builds says it in its incident.
    const step: MonitorStep = beanstalk.getMonitorStep(
      argsFor(attributes({ EnvironmentName: "shop-prod" })),
    );
    const incidents: Array<{ description?: string | undefined }> = step.data!
      .monitorCriteria.data!.monitorCriteriaInstanceArray[0]!.data!
      .incidents as Array<{ description?: string | undefined }>;

    expect(incidents[0]!.description).toContain(
      "aws elasticbeanstalk describe-environment-health --environment-name shop-prod",
    );
  });

  test("the templates of the types read since #9567 are offered to each of them", () => {
    for (const [type, ids] of [
      ["AWS::AppRunner::Service", ["cloud-aws-apprunner-server-errors"]],
      [
        "AWS::GlobalAccelerator::Accelerator",
        [
          "cloud-aws-globalaccelerator-no-healthy-endpoints",
          "cloud-aws-globalaccelerator-unhealthy-endpoints",
        ],
      ],
      [
        "AWS::ElasticBeanstalk::Environment",
        ["cloud-aws-elasticbeanstalk-health-degraded"],
      ],
      [
        "AWS::AutoScaling::AutoScalingGroup",
        [
          "cloud-aws-autoscaling-short-of-desired",
          "cloud-aws-autoscaling-pending-instances",
        ],
      ],
      ["AWS::WAFv2::WebACL", ["cloud-aws-wafv2-requests-blocked"]],
      ["AWS::SageMaker::Endpoint", ["cloud-aws-sagemaker-invocation-errors"]],
      [
        "AWS::ApiGatewayV2::Api",
        [
          "cloud-aws-apigateway-slow-responses",
          "cloud-aws-apigatewayv2-server-errors",
        ],
      ],
      [
        "AWS::NetworkFirewall::Firewall",
        ["cloud-aws-networkfirewall-packets-dropped-outside-rules"],
      ],
      ["AWS::Cognito::UserPool", ["cloud-aws-cognito-throttled"]],
      ["AWS::AppSync::GraphQLApi", ["cloud-aws-appsync-server-errors"]],
    ] as Array<[string, Array<string>]>) {
      expect({
        type,
        ids: getCloudAlertTemplatesForType({
          provider: "aws",
          resourceType: type,
        })
          .map((cloudTemplate: CloudAlertTemplate): string => {
            return cloudTemplate.id;
          })
          .sort(),
      }).toEqual({ type, ids: [...ids].sort() });
    }
  });

  test("regression: sustainedBelow availability/success templates keep reachable recovery thresholds", () => {
    const cases: Array<{ id: string; expectedRecovery: number }> = [
      { id: "cloud-aws-firehose-deliveries-failing", expectedRecovery: 0.99 },
      { id: "cloud-azure-availability-low", expectedRecovery: 99.9 },
      { id: "cloud-azure-loadbalancer-data-path", expectedRecovery: 99.9 },
      { id: "cloud-azure-loadbalancer-health-probes", expectedRecovery: 100 },
      { id: "cloud-azure-firewall-health", expectedRecovery: 100 },
      { id: "cloud-azure-nat-gateway-data-path", expectedRecovery: 99.9 },
    ];

    for (const tc of cases) {
      const step: MonitorStep = stepOf(template(tc.id));
      const [, healthy] = instancesOf(step);
      const filter: CriteriaFilter = healthy!.data!.filters[0]!;

      expect({ id: tc.id, value: filter.value }).toEqual({
        id: tc.id,
        value: tc.expectedRecovery,
      });
    }
  });

  test("regression: SQS oldest-message recovers on empty window, while Azure dead-lettered gauge does not", () => {
    const sqsHealthy: CriteriaFilter = instancesOf(
      stepOf(template("cloud-aws-sqs-oldest-message")),
    )[1]!.data!.filters[0]!;
    expect(sqsHealthy.metricMonitorOptions?.onNoDataPolicy).toBe(
      NoDataPolicy.TreatAsZero,
    );

    const azureDlqHealthy: CriteriaFilter = instancesOf(
      stepOf(template("cloud-azure-messaging-dead-lettered")),
    )[1]!.data!.filters[0]!;
    expect(
      azureDlqHealthy.metricMonitorOptions?.onNoDataPolicy,
    ).toBeUndefined();
  });

  test("regression: share templates complement their minimumRequests guard cleanly at the exact floor", () => {
    const [, healthy] = instancesOf(
      stepOf(template("cloud-aws-alb-server-errors")),
    );
    const requestGuard: CriteriaFilter = healthy!.data!.filters[1]!;

    expect(requestGuard.metricMonitorOptions?.metricAlias).toBe("requests");
    expect(requestGuard.filterType).toBe(FilterType.LessThan);
    expect(requestGuard.value).toBe(CLOUD_HEALTH_MIN_REQUESTS);
  });
});
