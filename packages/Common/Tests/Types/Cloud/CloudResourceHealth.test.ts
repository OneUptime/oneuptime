import { describe, expect, test } from "@jest/globals";
import {
  AWS_DEFAULT_PERIOD_SECONDS,
  AWS_KEY_METRICS,
  AwsKeyMetric,
  AwsNamespaceKeyMetrics,
  AZURE_KEY_METRICS,
  AzureTypeKeyMetrics,
  DAILY_PERIOD_SECONDS,
  GCP_KEY_METRICS,
  GcpKeyMetric,
  GcpTypeKeyMetrics,
  getAwsStoredMetricName,
  getAzureKeyMetricNames,
  getAzureStoredMetricName,
  getGcpStoredMetricName,
} from "../../../Types/Cloud/CloudKeyMetrics";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import {
  AWS_CLOUDWATCH_RESOURCE_RULES,
  AwsCloudWatchResourceRule,
  getCloudResourceTypeDescriptor,
} from "../../../Types/Cloud/CloudResourceCatalog";
import {
  CLOUD_BACKLOG_AGE_SECONDS,
  CLOUD_HEADLINE_READINGS,
  CLOUD_HEALTH_MIN_REQUESTS,
  CLOUD_HEALTH_RULES,
  CLOUD_READINGS_STALE_MS,
  CLOUD_STATUS_DEGRADED,
  CLOUD_STATUS_HEALTHY,
  CLOUD_STATUS_NOT_REPORTING,
  CLOUD_STATUS_REPORTING,
  CLOUD_STATUS_UNHEALTHY,
  CloudHeadlineReading,
  CloudHealthAssessment,
  CloudHealthRow,
  CloudHealthSeverity,
  CloudHealthText,
  CloudResourceReadings,
  GCP_OPS_AGENT_DISK_KEY,
  GCP_OPS_AGENT_MEMORY_KEY,
  HEADLINE_INSTALL_OPS_AGENT,
  HEADLINE_NEEDS_OPS_AGENT,
  HEADLINE_NEEDS_OPS_AGENT_DESCRIPTION,
  REASON_CONSUMERS_BEHIND,
  REASON_INVOCATIONS_FAILED,
  REASON_NOT_AVAILABLE,
  REASON_OLDEST_MESSAGE_WAITING,
  REASON_REQUESTS_FAILED,
  REASON_STATUS_CHECKS_FAILING,
  REASON_STORAGE_FULL,
  REASON_THROTTLED,
  REASON_UNHEALTHY_HOSTS,
  assessCloudResourceHealth,
  findCloudHealthProblems,
  formatCloudPercent,
  getCloudBacklogText,
  getCloudHeadlineReadingKeys,
  getCloudHeadlineReadingOf,
  getCloudHeadlineReadings,
  getCloudHealthPropertyPaths,
  getCloudHealthSeverity,
  getCloudReadingKey,
  getCloudReadingKeysForType,
  getCloudReadingPeriodSeconds,
  hasCloudHealthRules,
  hasFreshCloudReadings,
  isCloudHeadlineExpected,
  isCloudReadingTheHighestOfItsSeries,
  readCloudResourceReadings,
} from "../../../Types/Cloud/CloudResourceHealth";
import { fillTemplate } from "../../../Types/Translator";

/*
 * What on a cloud resource needs someone, and how bad it is
 * (CloudResourceHealth): the one set of rules the Cloud Overview's and an
 * account's Needs attention, the lists' Status, a resource's hero and the
 * server's stored severity all follow. Every rule reads a metric a cloud
 * connection really reads, for a type the catalog knows; each judges at
 * both of its bounds; a resource that stopped reporting, or whose readings
 * are stale, is not judged; and the keys readings are kept under are the
 * ones the stored metric names give.
 */

const NOW: Date = new Date("2026-11-03T10:00:00.000Z");
const MINUTE: number = 60 * 1000;

function minutesAgo(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * MINUTE);
}

function reading(
  value: number,
  at: Date = minutesAgo(5),
): {
  value: number;
  time: string;
} {
  return { value, time: at.toISOString() };
}

function row(data: {
  provider: CloudProvider;
  type: string;
  readings: CloudResourceReadings;
  properties?: Record<string, unknown> | undefined;
  status?: string | undefined;
  writtenAt?: Date | undefined;
}): CloudHealthRow {
  return {
    cloudProvider: data.provider,
    cloudResourceType: data.type,
    otelCollectorStatus: data.status ?? "connected",
    cloudReadings: data.readings,
    cloudReadingsAt: data.writtenAt ?? minutesAgo(2),
    cloudProperties: data.properties,
  };
}

function assess(data: Parameters<typeof row>[0]): CloudHealthAssessment {
  return assessCloudResourceHealth(row(data), { now: NOW });
}

// A reason as an English reader sees it: "one" for a count of 1.
function english(text: CloudHealthText): string {
  const template: string =
    text.plural && text.plural.count === 1 ? text.plural.one : text.text;
  return fillTemplate(template, text.values || {});
}

function reasonsOf(data: Parameters<typeof row>[0]): Array<string> {
  return assess(data).reasons.map(english);
}

const EC2: string = "AWS::EC2::Instance";
const ALB: string = "AWS::ElasticLoadBalancingV2::LoadBalancer";
const RDS: string = "AWS::RDS::DBInstance";
const GIB: number = 1024 * 1024 * 1024;

describe("CloudResourceHealth", () => {
  describe("reading keys", () => {
    test("an AWS stored name drops amazonaws.com/ and reads in lower case", () => {
      expect(
        getCloudReadingKey("aws", "amazonaws.com/AWS/EC2/StatusCheckFailed"),
      ).toBe("aws/ec2/statuscheckfailed");
      expect(
        getCloudReadingKey(
          "aws",
          "amazonaws.com/AWS/Kinesis/GetRecords.IteratorAgeMilliseconds",
        ),
      ).toBe("aws/kinesis/getrecords.iteratoragemilliseconds");
    });

    test("an Azure stored name drops azure_ and its aggregation, whichever it is", () => {
      for (const aggregation of [
        "Average",
        "Total",
        "Maximum",
        "Minimum",
        "Count",
      ]) {
        expect(
          getCloudReadingKey(
            "azure",
            getAzureStoredMetricName("Percentage CPU", aggregation),
          ),
        ).toBe("percentage_cpu");
      }
      // Only its last aggregation goes: a name that ends like one keeps the rest.
      expect(getCloudReadingKey("azure", "azure_connection_count_count")).toBe(
        "connection_count",
      );
    });

    test("a Google Cloud metric type is its own key", () => {
      expect(
        getCloudReadingKey(
          "gcp",
          "cloudsql.googleapis.com/database/disk/utilization",
        ),
      ).toBe("cloudsql.googleapis.com/database/disk/utilization");
    });

    test("a name of another cloud, or of no cloud, has no key", () => {
      expect(getCloudReadingKey("aws", "azure_percentage_cpu_average")).toBe(
        null,
      );
      expect(getCloudReadingKey("azure", "amazonaws.com/AWS/EC2/X")).toBe(null);
      expect(getCloudReadingKey("gcp", "system.cpu.utilization")).toBe(null);
      expect(getCloudReadingKey("aws", "")).toBe(null);
      expect(getCloudReadingKey("other", "amazonaws.com/AWS/EC2/X")).toBe(null);
    });
  });

  describe("every rule reads what a connection really reads", () => {
    // Every key a connection's reads can bring in, by provider.
    const readKeys: Record<string, Set<string>> = {
      aws: new Set<string>(),
      azure: new Set<string>(),
      gcp: new Set<string>(),
    };

    for (const namespace of AWS_KEY_METRICS as ReadonlyArray<AwsNamespaceKeyMetrics>) {
      for (const metric of namespace.metrics as Array<AwsKeyMetric>) {
        readKeys["aws"]!.add(
          getCloudReadingKey(
            "aws",
            getAwsStoredMetricName(namespace.namespace, metric.metricName),
          ) as string,
        );
      }
    }

    for (const entry of AZURE_KEY_METRICS as ReadonlyArray<AzureTypeKeyMetrics>) {
      for (const name of getAzureKeyMetricNames(entry.type)) {
        readKeys["azure"]!.add(
          getCloudReadingKey(
            "azure",
            getAzureStoredMetricName(name, "Average"),
          ) as string,
        );
      }
    }

    for (const entry of GCP_KEY_METRICS as ReadonlyArray<GcpTypeKeyMetrics>) {
      for (const metric of entry.metrics as Array<GcpKeyMetric>) {
        // A distribution read for its count is stored as its own.
        readKeys["gcp"]!.add(getGcpStoredMetricName(metric).toLowerCase());
      }
    }

    test("each rule's types are catalogued types of its cloud", () => {
      for (const entry of CLOUD_HEALTH_RULES) {
        for (const type of entry.types) {
          expect({
            type,
            known: Boolean(
              getCloudResourceTypeDescriptor(entry.provider, type),
            ),
          }).toEqual({ type, known: true });
        }
      }
    });

    test("each rule's readings are key metrics its cloud's connection reads", () => {
      for (const entry of CLOUD_HEALTH_RULES) {
        for (const type of entry.types) {
          for (const key of getCloudReadingKeysForType(entry.provider, type)) {
            expect({
              type,
              key,
              read: readKeys[entry.provider]!.has(key),
            }).toEqual({
              type,
              key,
              read: true,
            });
          }
        }
      }
    });

    test("each headline reading is a key metric its cloud's connection reads, its fallbacks too", () => {
      for (const entry of CLOUD_HEADLINE_READINGS) {
        for (const headline of entry.readings) {
          for (const key of getCloudHeadlineReadingKeys(headline)) {
            expect({
              key,
              read: readKeys[entry.provider]!.has(key),
            }).toEqual({ key, read: true });
          }
        }

        for (const type of entry.types) {
          expect(
            Boolean(getCloudResourceTypeDescriptor(entry.provider, type)),
          ).toBe(true);
        }
      }
    });

    test("an AWS rule reads the namespace its type's metrics come from", () => {
      const namespacesOfType: Map<string, Set<string>> = new Map();

      for (const rule of AWS_CLOUDWATCH_RESOURCE_RULES as ReadonlyArray<AwsCloudWatchResourceRule>) {
        const set: Set<string> =
          namespacesOfType.get(rule.type.toLowerCase()) || new Set<string>();
        set.add(rule.namespace.toLowerCase());
        namespacesOfType.set(rule.type.toLowerCase(), set);
      }

      for (const entry of CLOUD_HEALTH_RULES) {
        if (entry.provider !== CloudProvider.AWS) {
          continue;
        }

        for (const type of entry.types) {
          for (const key of getCloudReadingKeysForType(entry.provider, type)) {
            const namespace: string = key.split("/").slice(0, 2).join("/");
            expect({
              type,
              key,
              namespaceOfType: Boolean(
                namespacesOfType.get(type.toLowerCase())?.has(namespace),
              ),
            }).toEqual({ type, key, namespaceOfType: true });
          }
        }
      }
    });

    test("a type with neither rules nor headline numbers keeps no reading", () => {
      expect(getCloudReadingKeysForType("aws", "AWS::S3::Bucket").size).toBe(0);
      expect(getCloudReadingKeysForType("aws", "AWS::EC2::VPC").size).toBe(0);
      expect(hasCloudHealthRules("aws", "AWS::S3::Bucket")).toBe(false);
    });

    test("a type keeps its rules' readings and its headline numbers, in any case", () => {
      const keys: ReadonlySet<string> = getCloudReadingKeysForType(
        "aws",
        "aws::rds::dbinstance",
      );

      expect(keys.has("aws/rds/freestoragespace")).toBe(true);
      expect(keys.has("aws/rds/cpuutilization")).toBe(true);
      expect(keys.has("aws/rds/databaseconnections")).toBe(true);
      expect(hasCloudHealthRules("AWS", RDS)).toBe(true);
      expect(
        getCloudHeadlineReadings("aws", RDS).map(
          (headline: { key: string }): string => {
            return headline.key;
          },
        ),
      ).toEqual([
        "aws/rds/cpuutilization",
        "aws/rds/freestoragespace",
        "aws/rds/databaseconnections",
        "aws/rds/freeablememory",
        "aws/rds/readlatency",
        "aws/rds/writelatency",
      ]);
      // Its page's numbers are kept too: the read writes them with the rules'.
      expect(keys.has("aws/rds/freeablememory")).toBe(true);
    });

    test("a type's headline numbers are each listed once, at most two rows of them", () => {
      for (const entry of CLOUD_HEADLINE_READINGS) {
        for (const type of entry.types) {
          const keys: Array<string> = getCloudHeadlineReadings(
            entry.provider,
            type,
          ).map((headline: { key: string }): string => {
            return headline.key;
          });

          expect({ type, keys: new Set(keys).size }).toEqual({
            type,
            keys: keys.length,
          });
          expect(keys.length).toBeLessThanOrEqual(8);
        }
      }
    });

    test("a level every resource of the type reports is expected; a sum, or a number only some report, is not", () => {
      const expectedOf: (
        provider: string,
        type: string,
        key: string,
      ) => boolean = (provider: string, type: string, key: string): boolean => {
        return isCloudHeadlineExpected(
          getCloudHeadlineReadings(provider, type).find(
            (headline: { key: string }): boolean => {
              return headline.key === key;
            },
          )!,
        );
      };
      const VM: string = "Microsoft.Compute/virtualMachines";

      expect(expectedOf("azure", VM, "percentage_cpu")).toBe(true);
      expect(expectedOf("azure", VM, "available_memory_bytes")).toBe(true);
      expect(expectedOf("azure", VM, "vmavailabilitymetric")).toBe(true);
      // Bytes summed over the minute: a quiet minute may not be written.
      expect(expectedOf("azure", VM, "network_in_total")).toBe(false);
      expect(
        expectedOf("aws", "AWS::Lambda::Function", "aws/lambda/errors"),
      ).toBe(false);
      // Only some resources of the type report it.
      expect(expectedOf("aws", RDS, "aws/rds/freestoragespace")).toBe(false);
      expect(
        expectedOf(
          "aws",
          "AWS::ElasticLoadBalancingV2::LoadBalancer",
          "aws/networkelb/activeflowcount",
        ),
      ).toBe(false);
      expect(
        expectedOf("azure", "Microsoft.Web/sites", "functionexecutioncount"),
      ).toBe(false);
    });
  });

  describe("the rules, at their bounds", () => {
    test("an instance failing its status checks is unhealthy; one passing them is healthy", () => {
      const failing: CloudHealthAssessment = assess({
        provider: CloudProvider.AWS,
        type: EC2,
        readings: { "aws/ec2/statuscheckfailed": reading(1) },
      });

      expect(failing.state).toBe("unhealthy");
      expect(failing.severity).toBe(CloudHealthSeverity.Critical);
      expect(failing.tone).toBe("danger");
      expect(failing.status.text).toBe(CLOUD_STATUS_UNHEALTHY);
      expect(failing.reasons).toEqual([{ text: REASON_STATUS_CHECKS_FAILING }]);

      const passing: CloudHealthAssessment = assess({
        provider: CloudProvider.AWS,
        type: EC2,
        readings: { "aws/ec2/statuscheckfailed": reading(0) },
      });

      expect(passing.state).toBe("healthy");
      expect(passing.status.text).toBe(CLOUD_STATUS_HEALTHY);
      expect(passing.tone).toBe("positive");
    });

    test("a busy instance is not a problem by itself", () => {
      const busy: CloudHealthAssessment = assess({
        provider: CloudProvider.AWS,
        type: EC2,
        readings: {
          "aws/ec2/statuscheckfailed": reading(0),
          "aws/ec2/cpuutilization": reading(100),
        },
      });

      expect(busy.state).toBe("healthy");
    });

    test("a load balancer's failed share: under 5% is fine, from 5% a look, from 50% broken", () => {
      const at: Date = minutesAgo(5);
      const share: (failed: number, total: number) => CloudHealthAssessment = (
        failed: number,
        total: number,
      ): CloudHealthAssessment => {
        return assess({
          provider: CloudProvider.AWS,
          type: ALB,
          readings: {
            "aws/applicationelb/requestcount": reading(total, at),
            "aws/applicationelb/httpcode_target_5xx_count": reading(failed, at),
          },
        });
      };

      expect(share(49, 1000).state).toBe("healthy");
      expect(share(50, 1000).state).toBe("degraded");
      expect(share(50, 1000).reasons.map(english)).toEqual([
        "5% of requests failed",
      ]);
      expect(share(499, 1000).severity).toBe(CloudHealthSeverity.Warning);
      expect(share(500, 1000).severity).toBe(CloudHealthSeverity.Critical);
      expect(share(500, 1000).reasons[0]!.text).toBe(REASON_REQUESTS_FAILED);
    });

    /*
     * An HTTP API counts its server errors as 5xx, a REST API as 5XXError:
     * the HTTP API's rule and headline read 5XXError, which it never
     * publishes, so its server errors were never judged or shown.
     */
    test("an HTTP API's server errors are its 5xx, a REST API's its 5XXError", () => {
      const at: Date = minutesAgo(5);
      const apis: Array<{ type: string; key: string; other: string }> = [
        {
          type: "AWS::ApiGatewayV2::Api",
          key: "aws/apigateway/5xx",
          other: "aws/apigateway/5xxerror",
        },
        {
          type: "AWS::ApiGateway::RestApi",
          key: "aws/apigateway/5xxerror",
          other: "aws/apigateway/5xx",
        },
      ];

      for (const api of apis) {
        expect(
          assess({
            provider: CloudProvider.AWS,
            type: api.type,
            readings: {
              "aws/apigateway/count": reading(1000, at),
              [api.key]: reading(80, at),
            },
          }).reasons.map(english),
        ).toEqual(["8% of requests failed"]);
        // The other kind's errors are none of its own.
        expect(
          assess({
            provider: CloudProvider.AWS,
            type: api.type,
            readings: {
              "aws/apigateway/count": reading(1000, at),
              [api.other]: reading(80, at),
            },
          }).state,
        ).toBe("healthy");
        expect(getCloudReadingKeysForType("aws", api.type).has(api.key)).toBe(
          true,
        );
        expect(
          getCloudHeadlineReadings("aws", api.type).map(
            (headline: { key: string }) => {
              return headline.key;
            },
          ),
        ).toEqual(["aws/apigateway/count", "aws/apigateway/latency", api.key]);
      }
    });

    test("the load balancer's own 5xx count with its targets'", () => {
      const at: Date = minutesAgo(5);

      expect(
        reasonsOf({
          provider: CloudProvider.AWS,
          type: ALB,
          readings: {
            "aws/applicationelb/requestcount": reading(200, at),
            "aws/applicationelb/httpcode_target_5xx_count": reading(6, at),
            "aws/applicationelb/httpcode_elb_5xx_count": reading(6, at),
          },
        }),
      ).toEqual(["6% of requests failed"]);
    });

    test("a quiet period's failures say nothing: fewer requests than the floor", () => {
      const at: Date = minutesAgo(5);

      expect(
        assess({
          provider: CloudProvider.AWS,
          type: ALB,
          readings: {
            "aws/applicationelb/requestcount": reading(
              CLOUD_HEALTH_MIN_REQUESTS - 1,
              at,
            ),
            "aws/applicationelb/httpcode_target_5xx_count": reading(10, at),
          },
        }).state,
      ).toBe("healthy");
    });

    test("failures of another period are not divided by this one's requests", () => {
      expect(
        assess({
          provider: CloudProvider.AWS,
          type: ALB,
          readings: {
            "aws/applicationelb/requestcount": reading(1000, minutesAgo(5)),
            "aws/applicationelb/httpcode_target_5xx_count": reading(
              900,
              minutesAgo(10),
            ),
          },
        }).state,
      ).toBe("healthy");
    });

    test("a classic load balancer counts its unhealthy hosts, in the right form", () => {
      expect(
        reasonsOf({
          provider: CloudProvider.AWS,
          type: "AWS::ElasticLoadBalancing::LoadBalancer",
          readings: { "aws/elb/unhealthyhostcount": reading(1) },
        }),
      ).toEqual(["1 unhealthy host"]);

      const two: CloudHealthAssessment = assess({
        provider: CloudProvider.AWS,
        type: "AWS::ElasticLoadBalancing::LoadBalancer",
        readings: { "aws/elb/unhealthyhostcount": reading(2) },
      });

      expect(two.reasons).toEqual([
        {
          text: REASON_UNHEALTHY_HOSTS.other,
          values: { count: "2" },
          plural: { one: REASON_UNHEALTHY_HOSTS.one, count: 2 },
        },
      ]);
      expect(two.severity).toBe(CloudHealthSeverity.Warning);
    });

    test("a database's storage, from what is free and what was allocated", () => {
      const storage: (freeGib: number) => CloudHealthAssessment = (
        freeGib: number,
      ): CloudHealthAssessment => {
        return assess({
          provider: CloudProvider.AWS,
          type: RDS,
          readings: { "aws/rds/freestoragespace": reading(freeGib * GIB) },
          properties: { AllocatedStorage: 100 },
        });
      };

      expect(storage(11).state).toBe("healthy");
      expect(storage(10).state).toBe("degraded");
      expect(storage(10).reasons.map(english)).toEqual(["90% full"]);
      expect(storage(5).state).toBe("unhealthy");
      expect(storage(5).reasons[0]!.text).toBe(REASON_STORAGE_FULL);
    });

    test("without its allocation a database's free storage judges nothing", () => {
      const unknown: CloudHealthAssessment = assess({
        provider: CloudProvider.AWS,
        type: RDS,
        readings: { "aws/rds/freestoragespace": reading(0) },
      });

      expect(unknown.severity).toBe(null);
      // It was read, so the database counts as checked.
      expect(unknown.state).toBe("healthy");
    });

    test("only a database's rules read an inventory property, and say which: a read loads no other type's properties (#12356)", () => {
      const reading: Set<string> = new Set<string>();

      for (const entry of CLOUD_HEALTH_RULES) {
        for (const type of entry.types) {
          if (getCloudHealthPropertyPaths(entry.provider, type).length > 0) {
            reading.add(`${entry.provider}|${type}`);
          }
        }
      }

      expect(Array.from(reading)).toEqual([`${CloudProvider.AWS}|${RDS}`]);
      expect(getCloudHealthPropertyPaths(CloudProvider.AWS, RDS)).toEqual([
        "AllocatedStorage",
      ]);
      // Its type and provider as any lookup reads them, case aside.
      expect(getCloudHealthPropertyPaths("AWS", RDS.toLowerCase())).toEqual([
        "AllocatedStorage",
      ]);
      expect(
        getCloudHealthPropertyPaths(CloudProvider.AWS, "AWS::EC2::Instance"),
      ).toEqual([]);
      expect(
        getCloudHealthPropertyPaths(CloudProvider.AWS, "AWS::S3::Bucket"),
      ).toEqual([]);
    });

    test("a function's failed invocations and its throttling", () => {
      const at: Date = minutesAgo(5);

      expect(
        reasonsOf({
          provider: CloudProvider.AWS,
          type: "AWS::Lambda::Function",
          readings: {
            "aws/lambda/invocations": reading(100, at),
            "aws/lambda/errors": reading(60, at),
            "aws/lambda/throttles": reading(3, at),
          },
        }),
      ).toEqual(["60% of invocations failed", "Throttled"]);

      const reasons: Array<CloudHealthText> = assess({
        provider: CloudProvider.AWS,
        type: "AWS::Lambda::Function",
        readings: {
          "aws/lambda/invocations": reading(100, at),
          "aws/lambda/errors": reading(60, at),
          "aws/lambda/throttles": reading(3, at),
        },
      }).reasons;

      expect(reasons[0]!.text).toBe(REASON_INVOCATIONS_FAILED);
      expect(reasons[1]!.text).toBe(REASON_THROTTLED);
    });

    test("a queue whose oldest message waits an hour, in hours, then in days", () => {
      const waiting: (seconds: number) => Array<string> = (
        seconds: number,
      ): Array<string> => {
        return reasonsOf({
          provider: CloudProvider.AWS,
          type: "AWS::SQS::Queue",
          readings: {
            "aws/sqs/approximateageofoldestmessage": reading(seconds),
          },
        });
      };

      expect(waiting(CLOUD_BACKLOG_AGE_SECONDS - 1)).toEqual([]);
      expect(waiting(CLOUD_BACKLOG_AGE_SECONDS)).toEqual([
        "Oldest message waiting 1 hour",
      ]);
      expect(waiting(5 * 3600 + 59)).toEqual([
        "Oldest message waiting 5 hours",
      ]);
      expect(waiting(47 * 3600)).toEqual(["Oldest message waiting 47 hours"]);
      expect(waiting(48 * 3600)).toEqual(["Oldest message waiting 2 days"]);
    });

    test("a stream's consumers read in milliseconds", () => {
      expect(
        reasonsOf({
          provider: CloudProvider.AWS,
          type: "AWS::Kinesis::Stream",
          readings: {
            "aws/kinesis/getrecords.iteratoragemilliseconds": reading(
              2 * 3600 * 1000,
            ),
          },
        }),
      ).toEqual(["Consumers 2 hours behind"]);
    });

    test("the backlog's words: each unit its own count-dependent sentence", () => {
      expect(
        getCloudBacklogText(REASON_OLDEST_MESSAGE_WAITING, 3 * 86400),
      ).toEqual({
        text: REASON_OLDEST_MESSAGE_WAITING.days.other,
        values: { count: "3" },
        plural: { one: REASON_OLDEST_MESSAGE_WAITING.days.one, count: 3 },
      });
      expect(getCloudBacklogText(REASON_CONSUMERS_BEHIND, 3600)).toEqual({
        text: REASON_CONSUMERS_BEHIND.hours.other,
        values: { count: "1" },
        plural: { one: REASON_CONSUMERS_BEHIND.hours.one, count: 1 },
      });
    });

    test("a VPN with its tunnels down, and a Route 53 health check failing", () => {
      expect(
        assess({
          provider: CloudProvider.AWS,
          type: "AWS::EC2::VPNConnection",
          readings: { "aws/vpn/tunnelstate": reading(0) },
        }).severity,
      ).toBe(CloudHealthSeverity.Critical);
      expect(
        assess({
          provider: CloudProvider.AWS,
          type: "AWS::EC2::VPNConnection",
          readings: { "aws/vpn/tunnelstate": reading(1) },
        }).state,
      ).toBe("healthy");
      expect(
        reasonsOf({
          provider: CloudProvider.AWS,
          type: "AWS::Route53::HealthCheck",
          readings: { "aws/route53/healthcheckstatus": reading(0) },
        }),
      ).toEqual(["Health check failing"]);
    });

    test("an Azure VM that is not available", () => {
      const down: CloudHealthAssessment = assess({
        provider: CloudProvider.Azure,
        type: "Microsoft.Compute/virtualMachines",
        readings: { vmavailabilitymetric: reading(0) },
      });

      expect(down.severity).toBe(CloudHealthSeverity.Critical);
      expect(down.reasons).toEqual([{ text: REASON_NOT_AVAILABLE }]);
      expect(
        assess({
          provider: CloudProvider.Azure,
          type: "microsoft.compute/VIRTUALMACHINES",
          readings: { vmavailabilitymetric: reading(1) },
        }).state,
      ).toBe("healthy");
    });

    test("an Azure storage account's availability: 99.9% is fine, under it a look, under 90% broken", () => {
      const availability: (percent: number) => CloudHealthAssessment = (
        percent: number,
      ): CloudHealthAssessment => {
        return assess({
          provider: CloudProvider.Azure,
          type: "Microsoft.Storage/storageAccounts",
          readings: { availability: reading(percent) },
        });
      };

      expect(availability(99.9).state).toBe("healthy");
      expect(availability(99.85).state).toBe("degraded");
      expect(availability(99.85).reasons.map(english)).toEqual([
        "Availability 99.8%",
      ]);
      expect(availability(89).severity).toBe(CloudHealthSeverity.Critical);
    });

    test("an Azure SQL database: storage before CPU, every reason said", () => {
      expect(
        reasonsOf({
          provider: CloudProvider.Azure,
          type: "Microsoft.Sql/servers/databases",
          readings: {
            storage_percent: reading(96),
            cpu_percent: reading(97),
            deadlock: reading(2),
            connection_failed: reading(1),
          },
        }),
      ).toEqual([
        "96% full",
        "CPU at 97%",
        "1 failed connection",
        "2 deadlocks",
      ]);
    });

    test("a Google Cloud SQL disk, from its 0-to-1 ratio", () => {
      expect(
        reasonsOf({
          provider: CloudProvider.GCP,
          type: "cloudsql_database",
          readings: {
            "cloudsql.googleapis.com/database/disk/utilization": reading(0.92),
          },
        }),
      ).toEqual(["92% full"]);
      expect(
        assess({
          provider: CloudProvider.GCP,
          type: "cloudsql_database",
          readings: {
            "cloudsql.googleapis.com/database/disk/utilization": reading(0.96),
          },
        }).severity,
      ).toBe(CloudHealthSeverity.Critical);
    });

    test("critical reasons come first, whatever order the rules are in", () => {
      const reasons: Array<CloudHealthText> = assess({
        provider: CloudProvider.AWS,
        type: "AWS::OpenSearchService::Domain",
        readings: {
          "aws/es/cpuutilization": reading(99),
          "aws/es/clusterstatus.red": reading(1),
        },
      }).reasons;

      expect(reasons.map(english)).toEqual([
        "Cluster status red",
        "CPU at 99%",
      ]);
    });
  });

  describe("what is judged", () => {
    test("a resource that stopped reporting is only that", () => {
      const silent: CloudHealthAssessment = assess({
        provider: CloudProvider.AWS,
        type: EC2,
        readings: { "aws/ec2/statuscheckfailed": reading(1) },
        status: "disconnected",
      });

      expect(silent.state).toBe("not-reporting");
      expect(silent.status.text).toBe(CLOUD_STATUS_NOT_REPORTING);
      expect(silent.severity).toBe(null);
      expect(silent.reasons).toEqual([]);
      expect(silent.tone).toBe("neutral");
    });

    test("readings an hour old are not judged: the resource is Reporting", () => {
      const stale: CloudHealthAssessment = assess({
        provider: CloudProvider.AWS,
        type: EC2,
        readings: { "aws/ec2/statuscheckfailed": reading(1) },
        writtenAt: new Date(NOW.getTime() - CLOUD_READINGS_STALE_MS - 1),
      });

      expect(stale.state).toBe("reporting");
      expect(stale.status.text).toBe(CLOUD_STATUS_REPORTING);
      expect(stale.severity).toBe(null);
      expect(stale.hasFreshReadings).toBe(false);

      expect(
        hasFreshCloudReadings(
          {
            cloudReadingsAt: new Date(NOW.getTime() - CLOUD_READINGS_STALE_MS),
          },
          NOW,
        ),
      ).toBe(true);
      expect(hasFreshCloudReadings({}, NOW)).toBe(false);
    });

    test("a type no rule speaks for is Reporting, never Healthy", () => {
      const bucket: CloudHealthAssessment = assess({
        provider: CloudProvider.AWS,
        type: "AWS::S3::Bucket",
        readings: { "aws/s3/bucketsizebytes": reading(1000) },
      });

      expect(bucket.state).toBe("reporting");
      expect(bucket.isChecked).toBe(false);
    });

    test("a resource whose rules had none of their readings is Reporting", () => {
      expect(
        assess({
          provider: CloudProvider.AWS,
          type: EC2,
          readings: { "aws/ec2/cpuutilization": reading(20) },
        }).state,
      ).toBe("reporting");
    });

    test("the stored severity is the worst the rules find", () => {
      expect(
        getCloudHealthSeverity({
          provider: "aws",
          type: EC2,
          readings: { "aws/ec2/statuscheckfailed": reading(1) },
        }),
      ).toBe(CloudHealthSeverity.Critical);
      expect(
        getCloudHealthSeverity({
          provider: "aws",
          type: "AWS::DynamoDB::Table",
          readings: { "aws/dynamodb/writethrottleevents": reading(4) },
        }),
      ).toBe(CloudHealthSeverity.Warning);
      expect(
        getCloudHealthSeverity({
          provider: "aws",
          type: EC2,
          readings: { "aws/ec2/statuscheckfailed": reading(0) },
        }),
      ).toBe(null);
      expect(
        findCloudHealthProblems({
          provider: "aws",
          type: "AWS::S3::Bucket",
          readings: {},
        }),
      ).toEqual({ findings: [], isChecked: false });
    });

    test("the status words are the ones every resource product uses", () => {
      expect([
        CLOUD_STATUS_HEALTHY,
        CLOUD_STATUS_DEGRADED,
        CLOUD_STATUS_UNHEALTHY,
        CLOUD_STATUS_REPORTING,
        CLOUD_STATUS_NOT_REPORTING,
      ]).toEqual([
        "Healthy",
        "Degraded",
        "Unhealthy",
        "Reporting",
        "Not reporting",
      ]);
    });
  });

  describe("reading what is stored", () => {
    test("a reading that is not a number, or not at a time, is left out", () => {
      expect(
        readCloudResourceReadings({
          "AWS/EC2/StatusCheckFailed": { value: 1, time: NOW.toISOString() },
          broken: { value: "x", time: NOW.toISOString() },
          empty: { value: "", time: NOW.toISOString() },
          missing: { value: null, time: NOW.toISOString() },
          timeless: { value: 3, time: "never" },
          list: [1, 2],
          text: "5",
        }),
      ).toEqual({
        "aws/ec2/statuscheckfailed": { value: 1, time: NOW.toISOString() },
      });
      expect(readCloudResourceReadings(null)).toEqual({});
      expect(readCloudResourceReadings([])).toEqual({});
      expect(readCloudResourceReadings("{}")).toEqual({});
    });

    test("a number written as text is read as the number", () => {
      expect(
        readCloudResourceReadings({ a: { value: "12.5", time: "2026-11-03" } }),
      ).toEqual({ a: { value: 12.5, time: "2026-11-03T00:00:00.000Z" } });
    });
  });

  describe("formats", () => {
    test("a percent is whole, and stays under 100 until it is", () => {
      expect(formatCloudPercent(96.4)).toBe("96%");
      expect(formatCloudPercent(99.95)).toBe("99.9%");
      expect(formatCloudPercent(99.5)).toBe("99.5%");
      expect(formatCloudPercent(100)).toBe("100%");
      expect(formatCloudPercent(5)).toBe("5%");
    });

    test("a reading's period: CloudWatch's own, a minute elsewhere", () => {
      expect(
        getCloudReadingPeriodSeconds("aws", "aws/applicationelb/requestcount"),
      ).toBe(AWS_DEFAULT_PERIOD_SECONDS);
      expect(
        getCloudReadingPeriodSeconds("aws", "aws/s3/bucketsizebytes"),
      ).toBe(DAILY_PERIOD_SECONDS);
      expect(getCloudReadingPeriodSeconds("aws", "aws/unknown/metric")).toBe(
        AWS_DEFAULT_PERIOD_SECONDS,
      );
      expect(getCloudReadingPeriodSeconds("azure", "requests")).toBe(60);
      expect(
        getCloudReadingPeriodSeconds("gcp", "run.googleapis.com/request_count"),
      ).toBe(60);
    });
  });
});

/*
 * A Compute Engine VM's memory and disks, from the Ops Agent on it
 * (#9568): judged when the agent reports them, said plainly when it does
 * not.
 */
describe("a Compute Engine VM's memory and disks", () => {
  const VM: string = "gce_instance";
  const CPU: string = "compute.googleapis.com/instance/cpu/utilization";

  test("memory 95% used or more is a warning; a disk 90% full a warning, 95% critical", () => {
    expect(
      reasonsOf({
        provider: CloudProvider.GCP,
        type: VM,
        readings: { [GCP_OPS_AGENT_MEMORY_KEY]: reading(96.2) },
      }),
    ).toEqual(["Memory 96% used"]);
    expect(
      assess({
        provider: CloudProvider.GCP,
        type: VM,
        readings: { [GCP_OPS_AGENT_MEMORY_KEY]: reading(94.9) },
      }).state,
    ).toBe("healthy");
    expect(
      assess({
        provider: CloudProvider.GCP,
        type: VM,
        readings: { [GCP_OPS_AGENT_DISK_KEY]: reading(92) },
      }).severity,
    ).toBe(CloudHealthSeverity.Warning);
    expect(
      reasonsOf({
        provider: CloudProvider.GCP,
        type: VM,
        readings: { [GCP_OPS_AGENT_DISK_KEY]: reading(96) },
      }),
    ).toEqual(["96% full"]);
    expect(
      assess({
        provider: CloudProvider.GCP,
        type: VM,
        readings: { [GCP_OPS_AGENT_DISK_KEY]: reading(96) },
      }).severity,
    ).toBe(CloudHealthSeverity.Critical);
  });

  test("a VM without the agent is not judged by them: it reads Reporting, never Healthy", () => {
    const assessment: CloudHealthAssessment = assess({
      provider: CloudProvider.GCP,
      type: VM,
      readings: { [CPU]: reading(0.99) },
    });

    expect(assessment.state).toBe("reporting");
    expect(assessment.isChecked).toBe(false);
    // A busy VM is doing its work.
    expect(assessment.reasons).toEqual([]);
  });

  test("its page leads with its CPU, memory and fullest disk, then its network, and keeps them", () => {
    expect(
      getCloudHeadlineReadings("gcp", VM).map(
        (headline: CloudHeadlineReading): string => {
          return headline.key;
        },
      ),
    ).toEqual([
      CPU,
      GCP_OPS_AGENT_MEMORY_KEY,
      GCP_OPS_AGENT_DISK_KEY,
      "compute.googleapis.com/instance/network/received_bytes_count",
      "compute.googleapis.com/instance/network/sent_bytes_count",
    ]);

    const keys: ReadonlySet<string> = getCloudReadingKeysForType("gcp", VM);

    expect(keys.has(GCP_OPS_AGENT_MEMORY_KEY)).toBe(true);
    expect(keys.has(GCP_OPS_AGENT_DISK_KEY)).toBe(true);
  });

  test("its memory and disk say they need the Ops Agent, with Google's install instructions", () => {
    for (const key of [GCP_OPS_AGENT_MEMORY_KEY, GCP_OPS_AGENT_DISK_KEY]) {
      const headline: CloudHeadlineReading = getCloudHeadlineReadings(
        "gcp",
        VM,
      ).find((candidate: CloudHeadlineReading): boolean => {
        return candidate.key === key;
      })!;

      expect(headline.format).toBe("percent");
      expect(headline.needs).toEqual({
        note: HEADLINE_NEEDS_OPS_AGENT,
        description: HEADLINE_NEEDS_OPS_AGENT_DESCRIPTION,
        link: {
          url: "https://docs.cloud.google.com/stackdriver/docs/solutions/agents/ops-agent/installation",
          label: HEADLINE_INSTALL_OPS_AGENT,
        },
      });
    }

    expect(HEADLINE_NEEDS_OPS_AGENT).toBe("Needs the Ops Agent");
    expect(HEADLINE_INSTALL_OPS_AGENT).toBe("Install the Ops Agent");
    // Nothing else needs anything installed.
    expect(
      CLOUD_HEADLINE_READINGS.flatMap(
        (entry: { readings: Array<CloudHeadlineReading> }) => {
          return entry.readings;
        },
      ).filter((headline: CloudHeadlineReading): boolean => {
        return Boolean(headline.needs);
      }),
    ).toHaveLength(2);
  });

  test("its disks read as the fullest of them; no other reading does", () => {
    expect(
      isCloudReadingTheHighestOfItsSeries("gcp", GCP_OPS_AGENT_DISK_KEY),
    ).toBe(true);
    expect(
      isCloudReadingTheHighestOfItsSeries(
        "GCP",
        GCP_OPS_AGENT_DISK_KEY.toUpperCase(),
      ),
    ).toBe(true);
    expect(
      isCloudReadingTheHighestOfItsSeries("gcp", GCP_OPS_AGENT_MEMORY_KEY),
    ).toBe(false);
    expect(
      isCloudReadingTheHighestOfItsSeries("aws", GCP_OPS_AGENT_DISK_KEY),
    ).toBe(false);
  });
});

/*
 * The headlines that read deprecated metrics read their replacements
 * (#9565): a Cosmos DB account's latency, and a Pub/Sub topic's messages.
 */
describe("headlines off deprecated metrics", () => {
  const COSMOS: string = "Microsoft.DocumentDB/databaseAccounts";

  function latency(): CloudHeadlineReading {
    return getCloudHeadlineReadings("azure", COSMOS).find(
      (headline: CloudHeadlineReading): boolean => {
        return headline.label === "Latency";
      },
    )!;
  }

  test("a Cosmos DB account's latency is its direct-mode requests', else its gateway-mode ones'", () => {
    expect(getCloudHeadlineReadingKeys(latency())).toEqual([
      "serversidelatencydirect",
      "serversidelatencygateway",
    ]);
    expect(
      getCloudHeadlineReadingOf(latency(), {
        serversidelatencydirect: reading(4),
        serversidelatencygateway: reading(30),
      }),
    ).toEqual({ key: "serversidelatencydirect", reading: reading(4) });
    // A MongoDB account connects through the gateway alone.
    expect(
      getCloudHeadlineReadingOf(latency(), {
        serversidelatencygateway: reading(12),
      }),
    ).toEqual({ key: "serversidelatencygateway", reading: reading(12) });
    expect(getCloudHeadlineReadingOf(latency(), {})).toBeNull();
    // Both are kept; the deprecated one is not.
    const keys: ReadonlySet<string> = getCloudReadingKeysForType(
      "azure",
      COSMOS,
    );

    expect(keys.has("serversidelatencydirect")).toBe(true);
    expect(keys.has("serversidelatencygateway")).toBe(true);
    expect(keys.has("serversidelatency")).toBe(false);
  });

  test("a Pub/Sub topic's messages in are the count of its message sizes, each minute", () => {
    expect(getCloudHeadlineReadings("gcp", "pubsub_topic")).toEqual([
      {
        key: "pubsub.googleapis.com/topic/message_sizes_count",
        label: "Messages in",
        format: "perPeriod",
      },
    ]);
    expect(
      getCloudReadingKeysForType("gcp", "pubsub_topic").has(
        "pubsub.googleapis.com/topic/send_message_operation_count",
      ),
    ).toBe(false);
  });

  test("a headline without fallbacks reads its own key alone", () => {
    const cpu: CloudHeadlineReading = getCloudHeadlineReadings(
      "aws",
      "AWS::EC2::Instance",
    )[0]!;

    expect(getCloudHeadlineReadingKeys(cpu)).toEqual([cpu.key]);
    expect(cpu.fallbackKeys).toBeUndefined();
    expect(cpu.needs).toBeUndefined();
  });
});

/*
 * #9692: the types read since #9567 lead their pages with numbers and are
 * judged by what their key metrics say of them being well, so their status
 * reads Healthy, Degraded or Unhealthy rather than Reporting.
 */
describe("the types read since #9567, judged", () => {
  const at: Date = minutesAgo(5);

  function judged(
    type: string,
    readings: CloudResourceReadings,
  ): { severity: CloudHealthSeverity | null; reasons: Array<string> } {
    const assessment: CloudHealthAssessment = assess({
      provider: CloudProvider.AWS,
      type,
      readings,
    });

    return {
      severity: assessment.severity,
      reasons: assessment.reasons.map(english),
    };
  }

  test("an App Runner service: the share of its requests answered 5xx", () => {
    expect(
      judged("AWS::AppRunner::Service", {
        "aws/apprunner/requests": reading(1000, at),
        "aws/apprunner/5xxstatusresponses": reading(60, at),
      }),
    ).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["6% of requests failed"],
    });
    expect(
      judged("AWS::AppRunner::Service", {
        "aws/apprunner/requests": reading(1000, at),
        "aws/apprunner/5xxstatusresponses": reading(600, at),
      }).severity,
    ).toBe(CloudHealthSeverity.Critical);
    // Too few requests to say: a quiet test service's two errors of three.
    expect(
      judged("AWS::AppRunner::Service", {
        "aws/apprunner/requests": reading(3, at),
        "aws/apprunner/5xxstatusresponses": reading(2, at),
      }).severity,
    ).toBeNull();
  });

  test("a Global Accelerator: unavailable with no healthy endpoint, a warning with unhealthy ones", () => {
    expect(
      judged("AWS::GlobalAccelerator::Accelerator", {
        "aws/globalaccelerator/healthyendpointcount": reading(0, at),
        "aws/globalaccelerator/unhealthyendpointcount": reading(2, at),
      }),
    ).toEqual({
      severity: CloudHealthSeverity.Critical,
      reasons: ["Not available", "2 unhealthy endpoints"],
    });
    expect(
      judged("AWS::GlobalAccelerator::Accelerator", {
        "aws/globalaccelerator/healthyendpointcount": reading(3, at),
        "aws/globalaccelerator/unhealthyendpointcount": reading(1, at),
      }),
    ).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["1 unhealthy endpoint"],
    });
    expect(
      judged("AWS::GlobalAccelerator::Accelerator", {
        "aws/globalaccelerator/healthyendpointcount": reading(3, at),
        "aws/globalaccelerator/unhealthyendpointcount": reading(0, at),
      }).severity,
    ).toBeNull();
  });

  test("an Elastic Beanstalk environment: Degraded a warning, Severe critical, Warning and below well", () => {
    const health: (value: number) => {
      severity: CloudHealthSeverity | null;
      reasons: Array<string>;
    } = (value: number) => {
      return judged("AWS::ElasticBeanstalk::Environment", {
        "aws/elasticbeanstalk/environmenthealth": reading(value, at),
      });
    };

    expect(health(25)).toEqual({
      severity: CloudHealthSeverity.Critical,
      reasons: ["Environment health severe"],
    });
    expect(health(20)).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["Environment health degraded"],
    });

    for (const value of [0, 1, 5, 10, 15]) {
      expect({ value, severity: health(value).severity }).toEqual({
        value,
        severity: null,
      });
    }
  });

  test("an Auto Scaling group: whole instances short of its desired capacity, in one period", () => {
    const group: (
      inService: number,
      desired: number,
    ) => {
      severity: CloudHealthSeverity | null;
      reasons: Array<string>;
    } = (inService: number, desired: number) => {
      return judged("AWS::AutoScaling::AutoScalingGroup", {
        "aws/autoscaling/groupinserviceinstances": reading(inService, at),
        "aws/autoscaling/groupdesiredcapacity": reading(desired, at),
      });
    };

    expect(group(2, 4)).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["2 instances short of desired capacity"],
    });
    expect(group(0, 1).reasons).toEqual([
      "1 instance short of desired capacity",
    ]);
    // A period half spent launching an instance is not one short.
    expect(group(3.5, 4).severity).toBeNull();
    expect(group(4, 4).severity).toBeNull();
    // Two periods' readings say nothing of each other.
    expect(
      judged("AWS::AutoScaling::AutoScalingGroup", {
        "aws/autoscaling/groupinserviceinstances": reading(2, minutesAgo(10)),
        "aws/autoscaling/groupdesiredcapacity": reading(4, at),
      }).severity,
    ).toBeNull();
  });

  test("a WAF web ACL: half its requests or more blocked, once 20 were", () => {
    expect(
      judged("AWS::WAFv2::WebACL", {
        "aws/wafv2/allowedrequests": reading(40, at),
        "aws/wafv2/blockedrequests": reading(60, at),
      }),
    ).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["60% of requests blocked"],
    });
    // Allowed is published only when it is not zero: none means all blocked.
    expect(
      judged("AWS::WAFv2::WebACL", {
        "aws/wafv2/blockedrequests": reading(30, at),
      }).reasons,
    ).toEqual(["100% of requests blocked"]);
    expect(
      judged("AWS::WAFv2::WebACL", {
        "aws/wafv2/allowedrequests": reading(900, at),
        "aws/wafv2/blockedrequests": reading(100, at),
      }).severity,
    ).toBeNull();
    expect(
      judged("AWS::WAFv2::WebACL", {
        "aws/wafv2/blockedrequests": reading(10, at),
      }).severity,
    ).toBeNull();
  });

  test("a SageMaker endpoint: the share of its invocations that failed", () => {
    expect(
      judged("AWS::SageMaker::Endpoint", {
        "aws/sagemaker/invocations": reading(400, at),
        "aws/sagemaker/invocation5xxerrors": reading(50, at),
      }),
    ).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["13% of invocations failed"],
    });
  });

  test("a Network Firewall dropping packets outside its rules", () => {
    expect(
      judged("AWS::NetworkFirewall::Firewall", {
        "aws/networkfirewall/otherdroppedpackets": reading(12, at),
        "aws/networkfirewall/droppedpackets": reading(500, at),
      }),
    ).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["12 packets dropped outside its rules"],
    });
    // Dropping what its rules say to is its work.
    expect(
      judged("AWS::NetworkFirewall::Firewall", {
        "aws/networkfirewall/droppedpackets": reading(500, at),
      }).severity,
    ).toBeNull();
  });

  test("a Cognito user pool throttled, and an AppSync API's server errors", () => {
    expect(
      judged("AWS::Cognito::UserPool", {
        "aws/cognito/signinsuccesses": reading(900, at),
        "aws/cognito/tokenrefreshthrottles": reading(3, at),
      }),
    ).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["Throttled"],
    });
    expect(
      judged("AWS::AppSync::GraphQLApi", {
        "aws/appsync/5xxerror": reading(4, at),
      }),
    ).toEqual({
      severity: CloudHealthSeverity.Warning,
      reasons: ["4 server errors"],
    });
  });

  test("each leads its page with numbers it reads, but an Elastic Beanstalk environment's health code", () => {
    const leads: (type: string) => Array<string> = (type: string) => {
      return getCloudHeadlineReadings("aws", type).map(
        (headline: { key: string }) => {
          return headline.key;
        },
      );
    };

    expect(leads("AWS::AppRunner::Service")).toEqual([
      "aws/apprunner/requests",
      "aws/apprunner/requestlatency",
      "aws/apprunner/5xxstatusresponses",
      "aws/apprunner/cpuutilization",
      "aws/apprunner/memoryutilization",
    ]);
    expect(leads("AWS::GlobalAccelerator::Accelerator")[0]).toBe(
      "aws/globalaccelerator/healthyendpointcount",
    );
    expect(leads("AWS::AutoScaling::AutoScalingGroup")).toEqual([
      "aws/autoscaling/groupinserviceinstances",
      "aws/autoscaling/groupdesiredcapacity",
    ]);
    expect(leads("AWS::WAFv2::WebACL")).toEqual([
      "aws/wafv2/allowedrequests",
      "aws/wafv2/blockedrequests",
    ]);
    expect(leads("AWS::SageMaker::Endpoint")).toEqual([
      "aws/sagemaker/invocations",
      "aws/sagemaker/invocation5xxerrors",
    ]);
    expect(leads("AWS::NetworkFirewall::Firewall")).toHaveLength(2);
    expect(leads("AWS::Cognito::UserPool")).toHaveLength(2);
    expect(leads("AWS::AppSync::GraphQLApi")).toHaveLength(2);
    expect(leads("AWS::ElasticBeanstalk::Environment")).toEqual([]);

    // Each is read as a reading of its type, so the read keeps it.
    for (const type of [
      "AWS::AppRunner::Service",
      "AWS::GlobalAccelerator::Accelerator",
      "AWS::ElasticBeanstalk::Environment",
      "AWS::AutoScaling::AutoScalingGroup",
      "AWS::WAFv2::WebACL",
      "AWS::SageMaker::Endpoint",
      "AWS::NetworkFirewall::Firewall",
      "AWS::Cognito::UserPool",
      "AWS::AppSync::GraphQLApi",
    ]) {
      expect({
        type,
        keys: getCloudReadingKeysForType("aws", type).size > 0,
      }).toEqual({ type, keys: true });
    }
  });
});
