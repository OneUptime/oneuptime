import CloudResourceReadingsWriter, {
  CLOUD_READINGS_WRITE_BATCH_SIZE,
  CollectedCloudReadings,
  CloudReadingsWriteResult,
  collectCloudResourceReadings,
  getSplitSeriesSignature,
  readDatapointTimeMs,
} from "../../../../Server/Utils/CloudConnection/CloudResourceReadings";
import {
  CloudMetricGroup,
  OtlpAttribute,
  buildMetricsPayloads,
  connectionResourceAttributes,
  kvlistAttribute,
  resolveCloudResourceOf,
  stringAttribute,
} from "../../../../Server/Utils/CloudConnection/CloudMetricPayload";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import {
  getAwsStoredMetricName,
  getAzureStoredMetricName,
} from "../../../../Types/Cloud/CloudKeyMetrics";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  CLOUD_READINGS_STALE_MS,
  CloudHealthSeverity,
} from "../../../../Types/Cloud/CloudResourceHealth";
import {
  CloudMonitoredResource,
  buildCloudMonitoredResourceIdentifier,
} from "../../../../Types/Cloud/CloudMonitoredResource";
import { CloudResourceKind } from "../../../../Types/Cloud/CloudResourceKind";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * A resource's readings, from what a cloud connection's read brought in
 * (CloudResourceReadings): the newest value of each metric its type is
 * judged by or leads with, per resource, from the OTLP payloads the read
 * hands the ingest - nothing of a metric no rule reads, nothing of a
 * datapoint whose resource cannot be told - and written onto the
 * connection's rows with the severity its rules find, in batches, pinned
 * to the project; stale severities are cleared, and a failure is logged,
 * never thrown. `jest` is the global one.
 */

const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const CONNECTION: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const ACCOUNT: string = "123456789012";
const NOW: Date = new Date("2026-11-03T10:00:00.000Z");
const T1: number = Date.parse("2026-11-03T09:50:00.000Z");
const T2: number = Date.parse("2026-11-03T09:55:00.000Z");

function awsGroup(
  metrics: Array<{
    namespace: string;
    metricName: string;
    dimensions: Array<{ name: string; value: string }>;
    points: Array<{ timeMs: number; value: number }>;
  }>,
): CloudMetricGroup {
  const group: CloudMetricGroup = {
    resourceAttributes: [
      ...connectionResourceAttributes({
        serviceName: "aws-production",
        connectionId: CONNECTION.toString(),
        cloudProvider: CloudProvider.AWS,
      }),
      stringAttribute("cloud.account.id", ACCOUNT),
      stringAttribute("cloud.region", "us-east-1"),
    ],
    metrics: [],
  };

  for (const metric of metrics) {
    const name: string = getAwsStoredMetricName(
      metric.namespace,
      metric.metricName,
    );
    let entry: CloudMetricGroup["metrics"][number] | undefined =
      group.metrics.find((candidate: { name: string }): boolean => {
        return candidate.name === name;
      });

    if (!entry) {
      entry = { name, unit: "Count", datapointSets: [] };
      group.metrics.push(entry);
    }

    entry.datapointSets.push({
      attributes: [
        stringAttribute("Namespace", metric.namespace),
        stringAttribute("MetricName", metric.metricName),
        kvlistAttribute(
          "Dimensions",
          metric.dimensions.map(
            (dimension: { name: string; value: string }): OtlpAttribute => {
              return stringAttribute(dimension.name, dimension.value);
            },
          ),
        ),
      ],
      points: metric.points,
    });
  }

  return group;
}

function instance(id: string): Array<{ name: string; value: string }> {
  return [{ name: "InstanceId", value: id }];
}

// The resource the ingest files a datapoint of these attributes under.
function resourceOf(
  group: CloudMetricGroup,
  metricIndex: number = 0,
): CloudMonitoredResource {
  const metric: CloudMetricGroup["metrics"][number] =
    group.metrics[metricIndex]!;
  return resolveCloudResourceOf({
    metricName: metric.name,
    resourceAttributes: group.resourceAttributes,
    datapointAttributes: metric.datapointSets[0]!.attributes,
  }) as CloudMonitoredResource;
}

function identifierOf(resource: CloudMonitoredResource): string {
  return buildCloudMonitoredResourceIdentifier(resource).toLowerCase();
}

describe("collectCloudResourceReadings", () => {
  test("keeps, per resource, the newest value of each metric its type reads", () => {
    const group: CloudMetricGroup = awsGroup([
      {
        namespace: "AWS/EC2",
        metricName: "StatusCheckFailed",
        dimensions: instance("i-0abc"),
        points: [
          { timeMs: T1, value: 1 },
          { timeMs: T2, value: 0 },
        ],
      },
      {
        namespace: "AWS/EC2",
        metricName: "CPUUtilization",
        dimensions: instance("i-0abc"),
        points: [
          { timeMs: T2, value: 41.5 },
          { timeMs: T1, value: 12 },
        ],
      },
    ]);

    const collected: Map<string, CollectedCloudReadings> =
      collectCloudResourceReadings(buildMetricsPayloads([group]));
    const resource: CloudMonitoredResource = resourceOf(group);

    expect(resource.resourceType).toBe("AWS::EC2::Instance");
    expect(Array.from(collected.keys())).toEqual([identifierOf(resource)]);
    expect(collected.get(identifierOf(resource))).toEqual({
      provider: CloudProvider.AWS,
      resourceType: "AWS::EC2::Instance",
      readings: {
        "aws/ec2/statuscheckfailed": {
          value: 0,
          time: new Date(T2).toISOString(),
        },
        "aws/ec2/cpuutilization": {
          value: 41.5,
          time: new Date(T2).toISOString(),
        },
      },
    });
  });

  /*
   * #9692: SageMaker publishes an endpoint's invocations per production
   * variant, never for the endpoint alone, and the read reads every
   * variant's series. A count's series add up to the endpoint's: its rule
   * divides the endpoint's errors by its invocations.
   */
  test("an AWS count published only per part of its resource reads the sum of its parts", () => {
    const variant: (
      metricName: string,
      name: string,
      value: number,
    ) => {
      namespace: string;
      metricName: string;
      dimensions: Array<{ name: string; value: string }>;
      points: Array<{ timeMs: number; value: number }>;
    } = (metricName: string, name: string, value: number) => {
      return {
        namespace: "AWS/SageMaker",
        metricName,
        dimensions: [
          { name: "EndpointName", value: "recommender" },
          { name: "VariantName", value: name },
        ],
        points: [
          { timeMs: T1, value: 1 },
          { timeMs: T2, value },
        ],
      };
    };
    const group: CloudMetricGroup = awsGroup([
      variant("Invocations", "blue", 300),
      variant("Invocations", "green", 100),
      variant("Invocation5XXErrors", "blue", 20),
      variant("Invocation5XXErrors", "green", 30),
    ]);

    const collected: Map<string, CollectedCloudReadings> =
      collectCloudResourceReadings(buildMetricsPayloads([group]));
    const readings: CollectedCloudReadings = collected.get(
      identifierOf(resourceOf(group)),
    )!;

    expect(readings.resourceType).toBe("AWS::SageMaker::Endpoint");
    expect(readings.readings["aws/sagemaker/invocations"]).toEqual({
      value: 400,
      time: new Date(T2).toISOString(),
    });
    expect(readings.readings["aws/sagemaker/invocation5xxerrors"]?.value).toBe(
      50,
    );
  });

  test("an AWS level's series of one time do not add up: each is one part's level", () => {
    // An Auto Scaling group's own series, twice in one payload: never 6.
    const series: {
      namespace: string;
      metricName: string;
      dimensions: Array<{ name: string; value: string }>;
      points: Array<{ timeMs: number; value: number }>;
    } = {
      namespace: "AWS/AutoScaling",
      metricName: "GroupDesiredCapacity",
      dimensions: [{ name: "AutoScalingGroupName", value: "web" }],
      points: [{ timeMs: T2, value: 3 }],
    };
    const group: CloudMetricGroup = awsGroup([series, series]);

    expect(
      collectCloudResourceReadings(buildMetricsPayloads([group])).get(
        identifierOf(resourceOf(group)),
      )!.readings["aws/autoscaling/groupdesiredcapacity"]?.value,
    ).toBe(3);
  });

  test("an AWS count's one series repeated is counted once", () => {
    const series: {
      namespace: string;
      metricName: string;
      dimensions: Array<{ name: string; value: string }>;
      points: Array<{ timeMs: number; value: number }>;
    } = {
      namespace: "AWS/Cognito",
      metricName: "SignInThrottles",
      dimensions: [
        { name: "UserPool", value: "us-east-1_AbCdEf" },
        { name: "UserPoolClient", value: "web" },
      ],
      points: [{ timeMs: T2, value: 4 }],
    };
    const group: CloudMetricGroup = awsGroup([series, series]);

    expect(
      collectCloudResourceReadings(buildMetricsPayloads([group])).get(
        identifierOf(resourceOf(group)),
      )!.readings["aws/cognito/signinthrottles"]?.value,
    ).toBe(4);
  });

  test("leaves out a metric no rule reads and no page leads with", () => {
    /*
     * A stream's incoming records: read for its charts, while its rules
     * judge how far behind its consumers are and its page leads with none.
     */
    const collected: Map<string, CollectedCloudReadings> =
      collectCloudResourceReadings(
        buildMetricsPayloads([
          awsGroup([
            {
              namespace: "AWS/Kinesis",
              metricName: "IncomingRecords",
              dimensions: [{ name: "StreamName", value: "orders" }],
              points: [{ timeMs: T2, value: 9000 }],
            },
          ]),
        ]),
      );

    expect(collected.size).toBe(0);
  });

  test("keeps what a page leads with as well as what its rules read", () => {
    // An instance's network traffic: no rule reads it, its page leads with it.
    const collected: Map<string, CollectedCloudReadings> =
      collectCloudResourceReadings(
        buildMetricsPayloads([
          awsGroup([
            {
              namespace: "AWS/EC2",
              metricName: "NetworkIn",
              dimensions: instance("i-0abc"),
              points: [{ timeMs: T2, value: 9000 }],
            },
          ]),
        ]),
      );

    expect(collected.size).toBe(1);
    expect(
      Array.from(collected.values())[0]!.readings["aws/ec2/networkin"]?.value,
    ).toBe(9000);
  });

  test("keeps two resources apart, and the metrics of each", () => {
    const group: CloudMetricGroup = awsGroup([
      {
        namespace: "AWS/EC2",
        metricName: "StatusCheckFailed",
        dimensions: instance("i-0abc"),
        points: [{ timeMs: T2, value: 1 }],
      },
      {
        namespace: "AWS/EC2",
        metricName: "StatusCheckFailed",
        dimensions: instance("i-0def"),
        points: [{ timeMs: T2, value: 0 }],
      },
    ]);

    const collected: Map<string, CollectedCloudReadings> =
      collectCloudResourceReadings(buildMetricsPayloads([group]));

    expect(collected.size).toBe(2);

    const values: Array<number> = Array.from(collected.values()).map(
      (entry: CollectedCloudReadings): number => {
        return entry.readings["aws/ec2/statuscheckfailed"]!.value;
      },
    );

    expect(values.sort()).toEqual([0, 1]);
  });

  test("reads Azure's stored names, whichever aggregation, by their key", () => {
    const armId: string =
      "/subscriptions/aaaaaaaa-0000-4000-8000-000000000001/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/web-01";
    const group: CloudMetricGroup = {
      resourceAttributes: [
        ...connectionResourceAttributes({
          serviceName: "azure-production",
          connectionId: CONNECTION.toString(),
          cloudProvider: CloudProvider.Azure,
        }),
        stringAttribute(
          "azuremonitor.subscription_id",
          "aaaaaaaa-0000-4000-8000-000000000001",
        ),
      ],
      metrics: [
        {
          name: getAzureStoredMetricName("VmAvailabilityMetric", "Average"),
          unit: "Count",
          datapointSets: [
            {
              attributes: [
                stringAttribute("azuremonitor.resource_id", armId),
                stringAttribute("name", "web-01"),
                stringAttribute("type", "Microsoft.Compute/virtualMachines"),
                stringAttribute("resource_group", "rg"),
                stringAttribute("location", "westeurope"),
              ],
              points: [{ timeMs: T2, value: 0 }],
            },
          ],
        },
      ],
    };

    const collected: Map<string, CollectedCloudReadings> =
      collectCloudResourceReadings(buildMetricsPayloads([group]));
    const entry: CollectedCloudReadings | undefined = Array.from(
      collected.values(),
    )[0];

    expect(entry?.provider).toBe(CloudProvider.Azure);
    /*
     * With the name it is stored under, which ends with the aggregation the
     * read used: a recommended monitor reads that name, and is offered only
     * once a reading names it (CloudAlertTemplates).
     */
    expect(entry?.readings).toEqual({
      vmavailabilitymetric: {
        value: 0,
        time: new Date(T2).toISOString(),
        metric: getAzureStoredMetricName("VmAvailabilityMetric", "Average"),
      },
    });
  });

  test("skips what cannot be read, and never throws on a malformed payload", () => {
    const collected: Map<string, CollectedCloudReadings> =
      collectCloudResourceReadings([
        {},
        { resourceMetrics: "nope" } as unknown as JSONObject,
        {
          resourceMetrics: [
            {
              resource: { attributes: [] },
              scopeMetrics: [
                {
                  metrics: [
                    {
                      name: "amazonaws.com/AWS/EC2/StatusCheckFailed",
                      gauge: {
                        dataPoints: [
                          // No resource: no Namespace or Dimensions.
                          { timeUnixNano: "1762163700000000000", asDouble: 1 },
                          // No time.
                          { asDouble: 1, attributes: [] },
                          // No value.
                          { timeUnixNano: "1762163700000000000" },
                        ],
                      },
                    },
                    { gauge: { dataPoints: [{}] } },
                  ],
                },
              ],
            },
          ],
        } as unknown as JSONObject,
      ]);

    expect(collected.size).toBe(0);
  });

  test("a datapoint's time is its nanoseconds in milliseconds", () => {
    expect(readDatapointTimeMs("1762163700000000000")).toBe(1762163700000);
    expect(readDatapointTimeMs(1762163700000000000)).toBe(1762163700000);
    expect(readDatapointTimeMs("12:00")).toBe(null);
    expect(readDatapointTimeMs("")).toBe(null);
    expect(readDatapointTimeMs(undefined)).toBe(null);
  });
});

describe("CloudResourceReadingsWriter", () => {
  let rows: Array<CloudResource>;
  let query: jest.Mock;
  let findBy: jest.SpiedFunction<typeof CloudResourceService.findBy>;

  function rowFor(
    id: string,
    identifier: string,
    type: string,
    properties?: JSONObject,
  ): CloudResource {
    const model: CloudResource = new CloudResource();
    model.id = new ObjectID(id);
    model.resourceIdentifier = identifier;
    model.cloudProvider = "aws";
    model.cloudResourceType = type;
    if (properties) {
      model.cloudProperties = properties;
    }
    return model;
  }

  function writes(): Array<{ sql: string; parameters: Array<unknown> }> {
    return query.mock.calls
      .map((call: Array<unknown>) => {
        return {
          sql: call[0] as string,
          parameters: call[1] as Array<unknown>,
        };
      })
      .filter((item: { sql: string }): boolean => {
        return item.sql.includes(`SET "cloudReadings"`);
      });
  }

  function clears(): Array<{ sql: string; parameters: Array<unknown> }> {
    return query.mock.calls
      .map((call: Array<unknown>) => {
        return {
          sql: call[0] as string,
          parameters: call[1] as Array<unknown>,
        };
      })
      .filter((item: { sql: string }): boolean => {
        return item.sql.includes(`SET "healthSeverity" = NULL`);
      });
  }

  beforeEach(() => {
    rows = [];
    findBy = jest
      .spyOn(CloudResourceService, "findBy")
      .mockImplementation((async () => {
        return rows;
      }) as never);
    query = jest.fn(async (_sql: string, parameters: Array<unknown>) => {
      const ids: Array<string> = (parameters.find(Array.isArray) ||
        []) as Array<string>;
      return [
        ids.map((id: string) => {
          return { _id: id };
        }),
        ids.length,
      ];
    });
    jest
      .spyOn(CloudResourceService, "getRepository")
      .mockReturnValue({ manager: { query } } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function collectedOf(
    entries: Array<[string, CollectedCloudReadings]>,
  ): Map<string, CollectedCloudReadings> {
    return new Map(entries);
  }

  test("writes each linked resource's readings with the severity its rules find", async () => {
    rows = [
      rowFor(
        "00000000-0000-4000-8000-000000000001",
        "AWS:Abc",
        "AWS::EC2::Instance",
      ),
      rowFor(
        "00000000-0000-4000-8000-000000000002",
        "aws:def",
        "AWS::EC2::Instance",
      ),
      // Linked to the connection, but this read brought nothing of it.
      rowFor(
        "00000000-0000-4000-8000-000000000003",
        "aws:quiet",
        "AWS::EC2::Instance",
      ),
    ];

    const result: CloudReadingsWriteResult =
      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: collectedOf([
          [
            "aws:abc",
            {
              provider: "aws",
              resourceType: "AWS::EC2::Instance",
              readings: {
                "aws/ec2/statuscheckfailed": {
                  value: 1,
                  time: new Date(T2).toISOString(),
                },
              },
            },
          ],
          [
            "aws:def",
            {
              provider: "aws",
              resourceType: "AWS::EC2::Instance",
              readings: {
                "aws/ec2/statuscheckfailed": {
                  value: 0,
                  time: new Date(T2).toISOString(),
                },
              },
            },
          ],
          // Not linked to this connection: another one writes it.
          [
            "aws:elsewhere",
            {
              provider: "aws",
              resourceType: "AWS::EC2::Instance",
              readings: {
                "aws/ec2/statuscheckfailed": {
                  value: 1,
                  time: new Date(T2).toISOString(),
                },
              },
            },
          ],
        ]),
      });

    // Only the connection's own resources are read.
    expect(findBy.mock.calls[0]![0].query).toEqual({
      projectId: PROJECT,
      cloudConnectionId: CONNECTION,
      cloudResourceKind: CloudResourceKind.Resource,
    });

    expect(writes()).toHaveLength(1);
    const write: { sql: string; parameters: Array<unknown> } = writes()[0]!;
    expect(write.sql).toContain(`resource."projectId" = $1`);
    expect(write.sql).toContain(`resource."deletedAt" IS NULL`);
    expect(write.parameters[0]).toBe(PROJECT.toString());
    expect(write.parameters[1]).toBe(NOW);
    expect(write.parameters[2]).toEqual([
      "00000000-0000-4000-8000-000000000001",
      "00000000-0000-4000-8000-000000000002",
    ]);
    expect(
      (write.parameters[3] as Array<string>).map((text: string) => {
        return JSON.parse(text);
      }),
    ).toEqual([
      {
        "aws/ec2/statuscheckfailed": {
          value: 1,
          time: new Date(T2).toISOString(),
        },
      },
      {
        "aws/ec2/statuscheckfailed": {
          value: 0,
          time: new Date(T2).toISOString(),
        },
      },
    ]);
    expect(write.parameters[4]).toEqual([CloudHealthSeverity.Critical, null]);

    expect(result.written).toBe(2);
    expect(result.needingAttention).toBe(1);
  });

  test("judges a database's storage by the allocation its row holds", async () => {
    rows = [
      rowFor(
        "00000000-0000-4000-8000-000000000001",
        "aws:db",
        "AWS::RDS::DBInstance",
        { AllocatedStorage: 100 },
      ),
    ];

    await CloudResourceReadingsWriter.write({
      projectId: PROJECT,
      connectionId: CONNECTION,
      writtenAt: NOW,
      collected: collectedOf([
        [
          "aws:db",
          {
            provider: "aws",
            resourceType: "AWS::RDS::DBInstance",
            readings: {
              "aws/rds/freestoragespace": {
                value: 4 * 1024 * 1024 * 1024,
                time: new Date(T2).toISOString(),
              },
            },
          },
        ],
      ]),
    });

    expect(writes()[0]!.parameters[4]).toEqual([CloudHealthSeverity.Critical]);
  });

  test("writes in batches of CLOUD_READINGS_WRITE_BATCH_SIZE", async () => {
    const entries: Array<[string, CollectedCloudReadings]> = [];

    for (
      let index: number = 0;
      index < CLOUD_READINGS_WRITE_BATCH_SIZE + 3;
      index++
    ) {
      const identifier: string = `aws:r${index}`;
      rows.push(
        rowFor(
          `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
          identifier,
          "AWS::EC2::Instance",
        ),
      );
      entries.push([
        identifier,
        {
          provider: "aws",
          resourceType: "AWS::EC2::Instance",
          readings: {
            "aws/ec2/statuscheckfailed": {
              value: 0,
              time: new Date(T2).toISOString(),
            },
          },
        },
      ]);
    }

    const result: CloudReadingsWriteResult =
      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: collectedOf(entries),
      });

    expect(
      writes().map((write: { parameters: Array<unknown> }): number => {
        return (write.parameters[2] as Array<string>).length;
      }),
    ).toEqual([CLOUD_READINGS_WRITE_BATCH_SIZE, 3]);
    expect(result.written).toBe(CLOUD_READINGS_WRITE_BATCH_SIZE + 3);
  });

  test("clears the severity of the connection's resources whose readings went stale", async () => {
    const result: CloudReadingsWriteResult =
      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: new Map(),
      });

    // Nothing collected: no row is read or written, but stale ones are cleared.
    expect(findBy).not.toHaveBeenCalled();
    expect(writes()).toHaveLength(0);
    expect(clears()).toHaveLength(1);

    const clear: { sql: string; parameters: Array<unknown> } = clears()[0]!;
    expect(clear.sql).toContain(`"cloudConnectionId" = $2`);
    expect(clear.sql).toContain(`"healthSeverity" IS NOT NULL`);
    expect(clear.parameters).toEqual([
      PROJECT.toString(),
      CONNECTION.toString(),
      new Date(NOW.getTime() - CLOUD_READINGS_STALE_MS),
    ]);
    expect(result.cleared).toBe(0);
  });

  test("a failure is logged and answered with what was done, never thrown", async () => {
    query.mockImplementation(async () => {
      throw new Error("database is down");
    });
    rows = [
      rowFor(
        "00000000-0000-4000-8000-000000000001",
        "aws:abc",
        "AWS::EC2::Instance",
      ),
    ];

    const result: CloudReadingsWriteResult =
      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: collectedOf([
          [
            "aws:abc",
            {
              provider: "aws",
              resourceType: "AWS::EC2::Instance",
              readings: {
                "aws/ec2/statuscheckfailed": {
                  value: 1,
                  time: new Date(T2).toISOString(),
                },
              },
            },
          ],
        ]),
      });

    expect(result.written).toBe(0);
  });

  test("from a read's payloads, end to end: a failing instance is written critical", async () => {
    const group: CloudMetricGroup = awsGroup([
      {
        namespace: "AWS/EC2",
        metricName: "StatusCheckFailed",
        dimensions: instance("i-0abc"),
        points: [{ timeMs: T2, value: 1 }],
      },
    ]);
    const resource: CloudMonitoredResource = resourceOf(group);

    rows = [
      rowFor(
        "00000000-0000-4000-8000-000000000001",
        buildCloudMonitoredResourceIdentifier(resource),
        "AWS::EC2::Instance",
      ),
    ];

    const result: CloudReadingsWriteResult =
      await CloudResourceReadingsWriter.writeFromPayloads({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        payloads: buildMetricsPayloads([group]),
      });

    expect(result).toEqual({
      written: 1,
      unchanged: 0,
      needingAttention: 1,
      cleared: 0,
    });
    expect(writes()[0]!.parameters[4]).toEqual([CloudHealthSeverity.Critical]);
  });

  /*
   * #9740: a reading read less often than every read - an Azure key metric
   * kept at five minutes, read every 15 - is kept from what the row held
   * while its datapoint is younger than its hold, so its rule and its tile
   * read it between its reads.
   */
  describe("a five-minute reading, kept between its reads", () => {
    const APP_ID: string = "00000000-0000-4000-8000-0000000000a1";
    const MINUTE_MS: number = 60 * 1000;

    function appRow(cloudReadings: JSONObject | undefined): CloudResource {
      const model: CloudResource = new CloudResource();
      model.id = new ObjectID(APP_ID);
      model.resourceIdentifier = "azure:app";
      model.cloudProvider = "azure";
      model.cloudResourceType = "Microsoft.Web/sites";

      if (cloudReadings) {
        model.cloudReadings = cloudReadings;
      }

      return model;
    }

    function at(minutesBeforeNow: number): string {
      return new Date(
        NOW.getTime() - minutesBeforeNow * MINUTE_MS,
      ).toISOString();
    }

    function appEntry(
      readings: JSONObject,
    ): Map<string, CollectedCloudReadings> {
      return collectedOf([
        [
          "azure:app",
          {
            provider: "azure",
            resourceType: "Microsoft.Web/sites",
            readings: readings as unknown as CollectedCloudReadings["readings"],
          },
        ],
      ]);
    }

    function writtenReadings(): JSONObject {
      return JSON.parse(
        (writes()[0]!.parameters[3] as Array<string>)[0]!,
      ) as JSONObject;
    }

    test("what the row held is read with the rest of it", async () => {
      rows = [appRow(undefined)];

      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: appEntry({ requests: { value: 10, time: at(4) } }),
      });

      expect(findBy.mock.calls[0]![0].select).toMatchObject({
        cloudReadings: true,
      });
    });

    test("a read without the health check keeps the one the row held, and judges it", async () => {
      rows = [
        appRow({
          healthcheckstatus: {
            value: 0,
            time: at(14),
            metric: "azure_healthcheckstatus_average",
          },
          requests: { value: 900, time: at(9) },
        }),
      ];

      const result: CloudReadingsWriteResult =
        await CloudResourceReadingsWriter.write({
          projectId: PROJECT,
          connectionId: CONNECTION,
          writtenAt: NOW,
          collected: appEntry({ requests: { value: 1200, time: at(4) } }),
        });

      expect(writtenReadings()).toEqual({
        requests: { value: 1200, time: at(4) },
        // Kept with its own time and its stored name.
        healthcheckstatus: {
          value: 0,
          time: at(14),
          metric: "azure_healthcheckstatus_average",
        },
      });
      // Every instance failing its health check: critical, between its reads too.
      expect(writes()[0]!.parameters[4]).toEqual([
        CloudHealthSeverity.Critical,
      ]);
      expect(result.needingAttention).toBe(1);
    });

    test("one as old as its hold is dropped, and judged no more", async () => {
      rows = [
        appRow({
          healthcheckstatus: { value: 0, time: at(40) },
        }),
      ];

      const result: CloudReadingsWriteResult =
        await CloudResourceReadingsWriter.write({
          projectId: PROJECT,
          connectionId: CONNECTION,
          writtenAt: NOW,
          collected: appEntry({ requests: { value: 1200, time: at(4) } }),
        });

      expect(writtenReadings()).toEqual({
        requests: { value: 1200, time: at(4) },
      });
      expect(writes()[0]!.parameters[4]).toEqual([null]);
      expect(result.needingAttention).toBe(0);
    });

    test("a reading every read brings is not kept from the row", async () => {
      rows = [
        appRow({
          http5xx: { value: 300, time: at(9) },
          requests: { value: 400, time: at(9) },
        }),
      ];

      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: appEntry({ requests: { value: 1200, time: at(4) } }),
      });

      // The failed share of an old period never meets a new one's requests.
      expect(writtenReadings()).toEqual({
        requests: { value: 1200, time: at(4) },
      });
      expect(writes()[0]!.parameters[4]).toEqual([null]);
    });

    test("a read that brings it writes its own", async () => {
      rows = [appRow({ healthcheckstatus: { value: 0, time: at(24) } })];

      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: appEntry({
          healthcheckstatus: { value: 100, time: at(9) },
        }),
      });

      expect(writtenReadings()).toEqual({
        healthcheckstatus: { value: 100, time: at(9) },
      });
      expect(writes()[0]!.parameters[4]).toEqual([null]);
    });

    test("a row whose readings are no readings keeps nothing, and writes the read's", async () => {
      rows = [appRow({ healthcheckstatus: "broken" } as unknown as JSONObject)];

      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: appEntry({ requests: { value: 1, time: at(4) } }),
      });

      expect(writtenReadings()).toEqual({
        requests: { value: 1, time: at(4) },
      });
    });

    test("a resource this read brought nothing of is not written: its row keeps all it had", async () => {
      rows = [appRow({ healthcheckstatus: { value: 0, time: at(14) } })];

      await CloudResourceReadingsWriter.write({
        projectId: PROJECT,
        connectionId: CONNECTION,
        writtenAt: NOW,
        collected: collectedOf([
          [
            "azure:another",
            {
              provider: "azure",
              resourceType: "Microsoft.Web/sites",
              readings: { requests: { value: 1, time: at(4) } },
            },
          ],
        ]),
      });

      expect(writes()).toHaveLength(0);
    });
  });
});

describe("a Service Bus namespace's readings, read split per queue", () => {
  const SUBSCRIPTION: string = "aaaaaaaa-0000-4000-8000-000000000001";
  const NAMESPACE_ID: string = `/subscriptions/${SUBSCRIPTION}/resourceGroups/rg/providers/Microsoft.ServiceBus/namespaces/sb-orders`;
  const DEAD_LETTERED: string = getAzureStoredMetricName(
    "DeadletteredMessages",
    "Average",
  );

  function queueSet(
    entity: string | null,
    points: Array<{ timeMs: number; value: number }>,
  ): CloudMetricGroup["metrics"][number]["datapointSets"][number] {
    const attributes: Array<OtlpAttribute> = [
      stringAttribute("azuremonitor.resource_id", NAMESPACE_ID),
      stringAttribute("name", "sb-orders"),
      stringAttribute("type", "Microsoft.ServiceBus/namespaces"),
      stringAttribute("resource_group", "rg"),
      stringAttribute("location", "westeurope"),
      stringAttribute("timegrain", "PT1M"),
    ];

    if (entity !== null) {
      attributes.push(stringAttribute("metadata_entityname", entity));
    }

    return { attributes, points };
  }

  function readingOf(
    sets: Array<CloudMetricGroup["metrics"][number]["datapointSets"][number]>,
  ): { value: number; time: string } | undefined {
    const group: CloudMetricGroup = {
      resourceAttributes: [
        ...connectionResourceAttributes({
          serviceName: "azure-production",
          connectionId: CONNECTION.toString(),
          cloudProvider: CloudProvider.Azure,
        }),
        stringAttribute("azuremonitor.subscription_id", SUBSCRIPTION),
      ],
      metrics: [{ name: DEAD_LETTERED, unit: "Count", datapointSets: sets }],
    };

    const entry: CollectedCloudReadings | undefined = Array.from(
      collectCloudResourceReadings(buildMetricsPayloads([group])).values(),
    )[0];

    return entry?.readings["deadletteredmessages"] as
      | { value: number; time: string }
      | undefined;
  }

  test("is the sum of its queues at the newest minute: the namespace's whole count", () => {
    expect(
      readingOf([
        queueSet("orders", [
          { timeMs: T1, value: 1 },
          { timeMs: T2, value: 4 },
        ]),
        queueSet("invoices", [
          { timeMs: T1, value: 2 },
          { timeMs: T2, value: 5 },
        ]),
        queueSet("-NamespaceOnlyMetric-", [{ timeMs: T2, value: 1 }]),
      ]),
    ).toEqual({
      value: 10,
      time: new Date(T2).toISOString(),
      metric: DEAD_LETTERED,
    });
  });

  test("a queue whose newest point is older is not part of the newest minute's sum", () => {
    expect(
      readingOf([
        queueSet("invoices", [{ timeMs: T1, value: 7 }]),
        queueSet("orders", [{ timeMs: T2, value: 4 }]),
      ]),
    ).toEqual(
      expect.objectContaining({ value: 4, time: new Date(T2).toISOString() }),
    );
    // In either order.
    expect(
      readingOf([
        queueSet("orders", [{ timeMs: T2, value: 4 }]),
        queueSet("invoices", [{ timeMs: T1, value: 7 }]),
      ]),
    ).toEqual(expect.objectContaining({ value: 4 }));
  });

  test("a queue's series sent twice is counted once, whatever the case of its name", () => {
    expect(
      readingOf([
        queueSet("orders", [{ timeMs: T2, value: 4 }]),
        queueSet("Orders", [{ timeMs: T2, value: 4 }]),
        queueSet("invoices", [{ timeMs: T2, value: 5 }]),
      ]),
    ).toEqual(expect.objectContaining({ value: 9 }));
  });

  test("an unsplit total beside split series is never added to them: the first read at a time wins", () => {
    // The namespace's total first: its queues are already in it.
    expect(
      readingOf([
        queueSet(null, [{ timeMs: T2, value: 20 }]),
        queueSet("orders", [{ timeMs: T2, value: 4 }]),
        queueSet("invoices", [{ timeMs: T2, value: 5 }]),
      ]),
    ).toEqual(expect.objectContaining({ value: 20 }));
    // The queues first: the total does not add to their sum.
    expect(
      readingOf([
        queueSet("orders", [{ timeMs: T2, value: 4 }]),
        queueSet("invoices", [{ timeMs: T2, value: 5 }]),
        queueSet(null, [{ timeMs: T2, value: 20 }]),
      ]),
    ).toEqual(expect.objectContaining({ value: 9 }));
  });

  test("a series' split signature is its dimension values, sorted and lowercased; none for an unsplit one", () => {
    expect(
      getSplitSeriesSignature([
        stringAttribute("name", "sb-orders"),
        stringAttribute("metadata_operationresult", "Success"),
        stringAttribute("metadata_entityname", "Orders"),
      ]),
    ).toBe("metadata_entityname=orders\nmetadata_operationresult=success");
    expect(
      getSplitSeriesSignature([
        stringAttribute("name", "sb-orders"),
        stringAttribute("type", "Microsoft.ServiceBus/namespaces"),
      ]),
    ).toBe("");
    expect(getSplitSeriesSignature([])).toBe("");
  });
});

/*
 * A Compute Engine VM's disks, as the Ops Agent on it reports them: a
 * series per disk (#9568). Its reading is the fullest, the one its "disk
 * nearly full" rule judges and its page shows.
 */
describe("a VM's disks, read as the Ops Agent reports each", () => {
  const DISK: string = "agent.googleapis.com/disk/percent_used";
  const MEMORY: string = "agent.googleapis.com/memory/percent_used";

  function vmGroup(metrics: CloudMetricGroup["metrics"]): CloudMetricGroup {
    return {
      resourceAttributes: [
        ...connectionResourceAttributes({
          serviceName: "Google Cloud",
          connectionId: CONNECTION.toString(),
          cloudProvider: CloudProvider.GCP,
        }),
        stringAttribute("gcp.resource_type", "gce_instance"),
        stringAttribute("instance_id", "1001"),
        stringAttribute("project_id", "acme-prod"),
        stringAttribute("zone", "us-central1-a"),
      ],
      metrics,
    };
  }

  function diskSet(
    device: string,
    points: Array<{ timeMs: number; value: number }>,
  ): CloudMetricGroup["metrics"][number]["datapointSets"][number] {
    return {
      attributes: [
        stringAttribute("device", device),
        stringAttribute("state", "used"),
      ],
      points,
    };
  }

  function readingsOf(
    metrics: CloudMetricGroup["metrics"],
  ): CollectedCloudReadings | undefined {
    return Array.from(
      collectCloudResourceReadings(
        buildMetricsPayloads([vmGroup(metrics)]),
      ).values(),
    )[0];
  }

  test("is the fullest disk at the newest time, whichever comes first", () => {
    for (const order of [
      ["/dev/sda1", "/dev/sdb"],
      ["/dev/sdb", "/dev/sda1"],
    ]) {
      const values: Record<string, number> = {
        "/dev/sda1": 62,
        "/dev/sdb": 91.5,
      };
      const entry: CollectedCloudReadings | undefined = readingsOf([
        {
          name: DISK,
          unit: "%",
          datapointSets: order.map((device: string) => {
            return diskSet(device, [
              { timeMs: T1, value: 99 },
              { timeMs: T2, value: values[device]! },
            ]);
          }),
        },
      ]);

      expect(entry?.provider).toBe(CloudProvider.GCP);
      expect(entry?.resourceType).toBe("gce_instance");
      // An older point, however full, is not now.
      expect(entry?.readings[DISK]).toEqual({
        value: 91.5,
        time: new Date(T2).toISOString(),
      });
    }
  });

  test("a disk whose newest point is older is left out of the newest time's", () => {
    expect(
      readingsOf([
        {
          name: DISK,
          unit: "%",
          datapointSets: [
            diskSet("/dev/sdb", [{ timeMs: T1, value: 97 }]),
            diskSet("/dev/sda1", [{ timeMs: T2, value: 40 }]),
          ],
        },
      ])?.readings[DISK],
    ).toEqual({ value: 40, time: new Date(T2).toISOString() });
  });

  test("its memory, one series, is read as it is; both are kept for its rules and its page", () => {
    const entry: CollectedCloudReadings | undefined = readingsOf([
      {
        name: MEMORY,
        unit: "%",
        datapointSets: [
          {
            attributes: [stringAttribute("state", "used")],
            points: [{ timeMs: T2, value: 96.2 }],
          },
        ],
      },
      {
        name: DISK,
        unit: "%",
        datapointSets: [diskSet("/dev/sda1", [{ timeMs: T2, value: 50 }])],
      },
    ]);

    expect(entry?.readings).toEqual({
      [MEMORY]: { value: 96.2, time: new Date(T2).toISOString() },
      [DISK]: { value: 50, time: new Date(T2).toISOString() },
    });
  });
});
