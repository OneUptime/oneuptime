import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import MetricService from "Common/Server/Services/MetricService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import CloudHostLinks, {
  CloudLinkedHost,
} from "Common/Server/Utils/CloudConnection/CloudHostLinks";
import CloudRightSizingWriter, {
  CLOUD_RIGHT_SIZING_HOSTS_PER_READ,
  CloudRightSizingCandidate,
  CloudRightSizingReadGroup,
} from "Common/Server/Utils/CloudConnection/CloudRightSizingWriter";
import logger from "Common/Server/Utils/Logger";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import { addUtcDays } from "Common/Types/Cloud/CloudCost";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  CLOUD_HOST_MEMORY_METRIC,
  CLOUD_HOST_MEMORY_STATE_ATTRIBUTE,
  CLOUD_HOST_MEMORY_STATE_USED,
  CLOUD_HOST_NAME_ATTRIBUTE,
  CLOUD_RIGHT_SIZING_WINDOW_DAYS,
  CloudMemoryReading,
  CloudRightSizingProfile,
  CloudUsageObservation,
  getCloudRightSizingProfile,
  isCloudHostVmProfile,
} from "Common/Types/Cloud/CloudRightSizing";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { keyForHost } from "Common/Utils/Telemetry/EntityKey";
import { SeededRandom, seededRandom } from "Common/Tests/Helpers/SeededRandom";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * Right-sizing's reads of the metrics, one scan a metric (#12257), against
 * a real ClickHouse server.
 *
 * Once a day per connection, every resource OneUptime can size is read
 * over the last 14 days: its CPU's 95th percentile, its highest reading and
 * how many there are, and its memory's peak (with, for a VM, how many). Each
 * was a grouped read of its own - three scans of the same 14 days of raw
 * rows for the CPU, up to two for the memory, two for each batch of hosts'
 * memory. MetricService.aggregateWindowByAttributes now works out every
 * aggregation of a metric in one scan.
 *
 * What it must not change is any figure. So this suite loads 14 days of
 * readings into a table built from the real Metric model - instances of
 * each profile, readings stored as gauges, histograms, exponential
 * histograms and summaries, stale markers, rows of another project, of
 * another metric, outside the window - and reads them both ways: as the
 * writer read them before (aggregateBy, one aggregation a read, copied
 * below from the writer as it was) and as it reads them now. Every
 * observation, every host's memory and every aggregated row must be the
 * same, from at most two statements a group and one a batch of hosts.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/Jobs/Cloud/CloudRightSizingReadsClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `right_sizing_reads_test_${process.pid}_${Date.now()}`;

const HOUR: number = 60 * 60 * 1000;

// The run: on an hour, an hour ago. The window is the 14 days before it.
const NOW: Date = new Date(Math.floor(Date.now() / HOUR) * HOUR - HOUR);
const START: Date = addUtcDays(NOW, -CLOUD_RIGHT_SIZING_WINDOW_DAYS);
const WINDOW_HOURS: number = CLOUD_RIGHT_SIZING_WINDOW_DAYS * 24;

const projectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000012257",
);
const otherProjectId: ObjectID = new ObjectID(
  "6a1d2c3b-0000-4000-8000-000000022257",
);

const inThirtyDays: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
);

function profileOf(
  provider: CloudProvider,
  type: string,
): CloudRightSizingProfile {
  const profile: CloudRightSizingProfile | null = getCloudRightSizingProfile(
    provider,
    type,
  );

  if (!profile) {
    throw new Error(`No right-sizing profile for ${provider} ${type}`);
  }

  return profile;
}

const EC2: CloudRightSizingProfile = profileOf(
  CloudProvider.AWS,
  "AWS::EC2::Instance",
);
const AZURE_POSTGRES: CloudRightSizingProfile = profileOf(
  CloudProvider.Azure,
  "Microsoft.DBforPostgreSQL/flexibleServers",
);
const GCE: CloudRightSizingProfile = profileOf(
  CloudProvider.GCP,
  "gce_instance",
);
const CLOUD_SQL: CloudRightSizingProfile = profileOf(
  CloudProvider.GCP,
  "cloudsql_database",
);

// Instances whose CPU is stored as distributions, not gauges.
const HISTOGRAM_INSTANCE: number = 7;
const SUMMARY_INSTANCE: number = 8;
const EXPONENTIAL_INSTANCE: number = 9;
// Readings with stale markers among them (no value, no count).
const STALE_MARKED_INSTANCE: number = 10;
// Readings only before the window.
const OLD_INSTANCE: number = 11;

const EC2_INSTANCES: number = 30;
const AZURE_SERVERS: number = 6;
const GCE_VMS: number = 210;
// Of the VMs, those whose CPU and memory the cloud reads.
const GCE_READ_VMS: number = 20;
// Of the VMs, those with a host whose memory OneUptime's collector reads.
const HOSTS_WITH_READINGS: number = 205;
const CLOUD_SQL_DATABASES: number = 5;

interface Reading {
  name: string;
  timeMs: number;
  attributes: Record<string, string>;
  projectId?: ObjectID | undefined;
  pointType?: string | undefined;
  value?: number | null | undefined;
  count?: number | undefined;
  sum?: number | undefined;
  min?: number | undefined;
  max?: number | undefined;
  bucketCounts?: Array<number> | undefined;
  explicitBounds?: Array<number> | undefined;
  scale?: number | undefined;
  positiveOffset?: number | undefined;
  positiveBucketCounts?: Array<number> | undefined;
  summaryQuantiles?: Array<number> | undefined;
  summaryValues?: Array<number> | undefined;
  hostEntityKey?: string | undefined;
}

let rowIndex: number = 0;

function metricRow(reading: Reading): JSONObject {
  rowIndex++;

  return {
    _id: ObjectID.generate().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: (reading.projectId || projectId).toString(),
    primaryEntityId: "6a1d2c3b-0000-4000-8000-0000000000ff",
    primaryEntityType: "Service",
    name: reading.name,
    aggregationTemporality: "Delta",
    metricPointType: reading.pointType || "Gauge",
    time: OneUptimeDate.toClickhouseDateTime64(new Date(reading.timeMs)),
    timeUnixNano: String(reading.timeMs * 1000000 + (rowIndex % 1000000)),
    attributes: reading.attributes,
    attributeKeys: Object.keys(reading.attributes).sort(),
    entityKeys: [],
    hostEntityKey: reading.hostEntityKey || "",
    value: reading.value === undefined ? null : reading.value,
    count: reading.count ?? null,
    sum: reading.sum ?? null,
    min: reading.min ?? null,
    max: reading.max ?? null,
    bucketCounts: reading.bucketCounts || [],
    explicitBounds: reading.explicitBounds || [],
    scale: reading.scale ?? null,
    positiveOffset: reading.positiveOffset ?? null,
    positiveBucketCounts: reading.positiveBucketCounts || [],
    summaryQuantiles: reading.summaryQuantiles || [],
    summaryValues: reading.summaryValues || [],
    retentionDate: inThirtyDays,
  };
}

function candidate(data: {
  profile: CloudRightSizingProfile;
  name: string;
  telemetryAttributes: Record<string, string>;
}): CloudRightSizingCandidate {
  const id: ObjectID = ObjectID.generate();

  return {
    id,
    name: data.name,
    provider: data.profile.provider,
    type: data.profile.type,
    profile: data.profile,
    size: "large",
    accountId: "111122223333",
    region: "us-east-1",
    providerResourceId: data.name,
    telemetryAttributes: data.telemetryAttributes,
    vm: {
      id: id.toString(),
      provider: data.profile.provider,
      type: data.profile.type,
      accountId: "111122223333",
      region: "us-east-1",
      providerResourceId: data.name,
    },
  };
}

function ec2Attributes(index: number): Record<string, string> {
  return {
    "cloud.account.id": "111122223333",
    "cloud.resource_id": `i-${String(index).padStart(8, "0")}`,
  };
}

function azureAttributes(index: number): Record<string, string> {
  return {
    "azure.resource_id": `/subscriptions/0000/resourceGroups/shop/providers/Microsoft.DBforPostgreSQL/flexibleServers/pg-${index}`,
  };
}

function gceAttributes(index: number): Record<string, string> {
  return {
    "gcp.project_id": "shop-prod",
    "gcp.instance_id": `${7000000000 + index}`,
  };
}

function cloudSqlAttributes(index: number): Record<string, string> {
  return {
    "gcp.project_id": "shop-prod",
    "gcp.database_id": `shop-prod:orders-${index}`,
  };
}

function hostName(index: number): string {
  return `vm-${String(index).padStart(4, "0")}.shop.internal`;
}

/*
 * Every 2 hours across the window from an instance's own first hour - so no
 * two instances begin together, and the newest-first order of a read's
 * groups is the same however it is read - with one reading a little past
 * each end of the window, which no read may count.
 */
function hoursOf(firstHour: number, everyHours: number = 2): Array<number> {
  const hours: Array<number> = [];

  for (let hour: number = firstHour; hour < WINDOW_HOURS; hour += everyHours) {
    hours.push(hour);
  }

  return hours;
}

function atHour(hour: number, minute: number = 0): number {
  return START.getTime() + hour * HOUR + minute * 60 * 1000;
}

function ec2Readings(random: SeededRandom): Array<Reading> {
  const readings: Array<Reading> = [];
  const name: string = EC2.cpu.names[0]!;

  for (let instance: number = 0; instance < EC2_INSTANCES; instance++) {
    const attributes: Record<string, string> = ec2Attributes(instance);

    if (instance === OLD_INSTANCE) {
      for (let hour: number = 1; hour < 20; hour++) {
        readings.push({
          name,
          timeMs: START.getTime() - hour * HOUR,
          attributes,
          value: random(10000) / 100,
        });
      }
      continue;
    }

    for (const hour of hoursOf(instance % 17)) {
      const timeMs: number = atHour(hour, instance);
      const value: number = random(10000) / 100;

      if (instance === HISTOGRAM_INSTANCE) {
        const bucketCounts: Array<number> = [
          random(5),
          random(20),
          random(40),
          random(10),
          random(3),
        ];
        const count: number = bucketCounts.reduce((a: number, b: number) => {
          return a + b;
        }, 0);

        readings.push({
          name,
          timeMs,
          attributes,
          pointType: "Histogram",
          value: count * 21.5,
          sum: count * 21.5,
          count,
          // Some rows leave the optional min and max out.
          ...(hour % 3 === 0 ? {} : { min: 1.5, max: 60 + random(30) }),
          bucketCounts,
          explicitBounds: [5, 10, 25, 50],
        });
        continue;
      }

      if (instance === SUMMARY_INSTANCE) {
        const count: number = 10 + random(50);

        readings.push({
          name,
          timeMs,
          attributes,
          pointType: "Summary",
          value: count * 30,
          sum: count * 30,
          count,
          summaryQuantiles: [0.5, 0.9, 0.99],
          summaryValues: [20 + random(10), 40 + random(20), 70 + random(25)],
        });
        continue;
      }

      if (instance === EXPONENTIAL_INSTANCE) {
        const positiveBucketCounts: Array<number> = [
          random(10),
          random(30),
          random(15),
          random(4),
        ];
        const count: number = positiveBucketCounts.reduce(
          (a: number, b: number) => {
            return a + b;
          },
          0,
        );

        readings.push({
          name,
          timeMs,
          attributes,
          pointType: "ExponentialHistogram",
          value: count * 12,
          sum: count * 12,
          count,
          max: 40 + random(40),
          scale: 1,
          positiveOffset: 6,
          positiveBucketCounts,
        });
        continue;
      }

      readings.push({ name, timeMs, attributes, value });

      if (instance === STALE_MARKED_INSTANCE) {
        // A stale marker beside each reading: no value and no count.
        readings.push({
          name,
          timeMs: timeMs + 60 * 1000,
          attributes,
          value: null,
        });
      }
    }

    // A reading of another metric, another project, and past each end: none counted.
    readings.push({
      name: "aws/ec2/networkin",
      timeMs: atHour(40),
      attributes,
      value: 99999,
    });
    readings.push({
      name,
      timeMs: atHour(41),
      attributes,
      value: 999,
      projectId: otherProjectId,
    });
    readings.push({
      name,
      timeMs: START.getTime() - 30 * 60 * 1000,
      attributes,
      value: 998,
    });
    readings.push({
      name,
      timeMs: NOW.getTime() + 30 * 60 * 1000,
      attributes,
      value: 997,
    });
  }

  // An instance no candidate is: read, and matched to nothing.
  for (const hour of hoursOf(5, 6)) {
    readings.push({
      name,
      timeMs: atHour(hour),
      attributes: ec2Attributes(500),
      value: random(10000) / 100,
    });
  }

  return readings;
}

function azureReadings(random: SeededRandom): Array<Reading> {
  const readings: Array<Reading> = [];

  for (let server: number = 0; server < AZURE_SERVERS; server++) {
    const attributes: Record<string, string> = azureAttributes(server);

    for (const hour of hoursOf(server + 1)) {
      // Stored under its Average and its Maximum: both are read.
      readings.push({
        name: AZURE_POSTGRES.cpu.names[0]!,
        timeMs: atHour(hour, server),
        attributes,
        value: random(8000) / 100,
      });
      readings.push({
        name: AZURE_POSTGRES.cpu.names[1]!,
        timeMs: atHour(hour, server),
        attributes,
        value: random(10000) / 100,
      });

      // One server's memory is not read.
      if (server !== 3) {
        readings.push({
          name: AZURE_POSTGRES.memory!.names[0]!,
          timeMs: atHour(hour, server + 1),
          attributes,
          value: random(9000) / 100,
        });
      }
    }
  }

  return readings;
}

function gceReadings(random: SeededRandom): Array<Reading> {
  const readings: Array<Reading> = [];

  for (let vm: number = 0; vm < GCE_READ_VMS; vm++) {
    const attributes: Record<string, string> = gceAttributes(vm);

    for (const hour of hoursOf(vm % 13)) {
      readings.push({
        name: GCE.cpu.names[0]!,
        timeMs: atHour(hour, vm),
        attributes,
        value: random(1000) / 1000,
      });

      // The Ops Agent's memory, on some VMs only.
      if (vm % 2 === 0) {
        readings.push({
          name: GCE.memory!.names[0]!,
          timeMs: atHour(hour, vm + 1),
          attributes,
          value: random(9000) / 100,
        });
      }
    }
  }

  return readings;
}

function cloudSqlReadings(random: SeededRandom): Array<Reading> {
  const readings: Array<Reading> = [];

  for (let index: number = 0; index < CLOUD_SQL_DATABASES; index++) {
    const attributes: Record<string, string> = cloudSqlAttributes(index);

    for (const hour of hoursOf(index + 2)) {
      readings.push({
        name: CLOUD_SQL.cpu.names[0]!,
        timeMs: atHour(hour, index),
        attributes,
        value: random(1000) / 1000,
      });
      readings.push({
        name: CLOUD_SQL.memory!.names[0]!,
        timeMs: atHour(hour, index + 1),
        attributes,
        value: random(1000) / 1000,
      });
    }
  }

  return readings;
}

// The hosts' own memory: used and free, every 4 hours; half the rows keyed to their host.
function hostReadings(random: SeededRandom): Array<Reading> {
  const readings: Array<Reading> = [];

  for (let host: number = 0; host < HOSTS_WITH_READINGS; host++) {
    for (const hour of hoursOf(host % 11, 4)) {
      const used: number = random(1000) / 1000;
      const key: string =
        hour % 8 === 0 ? keyForHost(projectId.toString(), hostName(host)) : "";

      readings.push({
        name: CLOUD_HOST_MEMORY_METRIC,
        timeMs: atHour(hour, host % 60),
        attributes: {
          [CLOUD_HOST_NAME_ATTRIBUTE]: hostName(host),
          [CLOUD_HOST_MEMORY_STATE_ATTRIBUTE]: CLOUD_HOST_MEMORY_STATE_USED,
        },
        value: used,
        hostEntityKey: key,
      });
      readings.push({
        name: CLOUD_HOST_MEMORY_METRIC,
        timeMs: atHour(hour, host % 60),
        attributes: {
          [CLOUD_HOST_NAME_ATTRIBUTE]: hostName(host),
          [CLOUD_HOST_MEMORY_STATE_ATTRIBUTE]: "free",
        },
        value: 1 - used,
        hostEntityKey: key,
      });
    }
  }

  return readings;
}

const candidates: Array<CloudRightSizingCandidate> = [
  ...Array.from({ length: EC2_INSTANCES }, (_value: unknown, index: number) => {
    return candidate({
      profile: EC2,
      name: `ec2-${index}`,
      telemetryAttributes: ec2Attributes(index),
    });
  }),
  ...Array.from({ length: AZURE_SERVERS }, (_value: unknown, index: number) => {
    return candidate({
      profile: AZURE_POSTGRES,
      name: `pg-${index}`,
      telemetryAttributes: azureAttributes(index),
    });
  }),
  ...Array.from({ length: GCE_VMS }, (_value: unknown, index: number) => {
    return candidate({
      profile: GCE,
      name: `vm-${index}`,
      telemetryAttributes: gceAttributes(index),
    });
  }),
  ...Array.from(
    { length: CLOUD_SQL_DATABASES },
    (_value: unknown, index: number) => {
      return candidate({
        profile: CLOUD_SQL,
        name: `orders-${index}`,
        telemetryAttributes: cloudSqlAttributes(index),
      });
    },
  ),
];

/*
 * ------------------------------------------------------------------
 * The reads as the writer made them before #12257: one aggregateBy an
 * aggregation, copied from CloudRightSizingWriter as it was.
 * ------------------------------------------------------------------
 */

async function readGroupBefore(data: {
  group: CloudRightSizingReadGroup;
  names: Array<string>;
  aggregationType: AggregationType;
}): Promise<Array<AggregatedModel>> {
  if (data.names.length === 0) {
    return [];
  }

  const result: AggregatedResult = await MetricService.aggregateBy({
    query: {
      projectId: projectId,
      name: data.names.length === 1 ? data.names[0]! : new Includes(data.names),
      time: new InBetween<Date>(START, NOW),
      attributes: data.group.filter,
    } as never,
    aggregationType: data.aggregationType,
    aggregateColumnName: "value",
    aggregationTimestampColumnName: "time",
    aggregationInterval: AggregationInterval.Total,
    startTimestamp: START,
    endTimestamp: NOW,
    groupByAttributeKeys: data.group.keys,
    limit: LIMIT_MAX,
    skip: 0,
    props: { isRoot: true },
  });

  return (result.data || []) as Array<AggregatedModel>;
}

async function readObservationsBefore(
  of: Array<CloudRightSizingCandidate>,
): Promise<Map<string, CloudUsageObservation>> {
  const observations: Map<string, CloudUsageObservation> = new Map();

  for (const group of CloudRightSizingWriter.groupForReads(of)) {
    const read: (
      names: Array<string>,
      aggregationType: AggregationType,
    ) => Promise<Array<AggregatedModel>> = (
      names: Array<string>,
      aggregationType: AggregationType,
    ): Promise<Array<AggregatedModel>> => {
      return readGroupBefore({ group, names, aggregationType });
    };

    const cpuP95: Array<AggregatedModel> = await read(
      group.profile.cpu.names,
      AggregationType.P95,
    );

    if (cpuP95.length === 0) {
      continue;
    }

    const cpuMax: Array<AggregatedModel> = await read(
      group.profile.cpu.names,
      AggregationType.Max,
    );
    const cpuCount: Array<AggregatedModel> = await read(
      group.profile.cpu.names,
      AggregationType.Count,
    );
    const memoryMax: Array<AggregatedModel> = group.profile.memory
      ? await read(group.profile.memory.names, AggregationType.Max)
      : [];
    const memoryCount: Array<AggregatedModel> =
      group.profile.memory &&
      memoryMax.length > 0 &&
      isCloudHostVmProfile(group.profile)
        ? await read(group.profile.memory.names, AggregationType.Count)
        : [];

    for (const [id, observation] of CloudRightSizingWriter.toObservations({
      group,
      cpuP95,
      cpuMax,
      cpuCount,
      memoryMax,
      memoryCount,
      end: NOW,
    })) {
      observations.set(id, observation);
    }
  }

  return observations;
}

async function readHostMemoryRowsBefore(
  hostNames: Array<string>,
  aggregationType: AggregationType,
): Promise<Array<AggregatedModel>> {
  const result: AggregatedResult = await MetricService.aggregateBy({
    query: {
      projectId: projectId,
      name: CLOUD_HOST_MEMORY_METRIC,
      time: new InBetween<Date>(START, NOW),
      attributes: {
        [CLOUD_HOST_MEMORY_STATE_ATTRIBUTE]: CLOUD_HOST_MEMORY_STATE_USED,
        [CLOUD_HOST_NAME_ATTRIBUTE]:
          hostNames.length === 1 ? hostNames[0]! : new Includes(hostNames),
      },
    } as never,
    aggregationType,
    aggregateColumnName: "value",
    aggregationTimestampColumnName: "time",
    aggregationInterval: AggregationInterval.Total,
    startTimestamp: START,
    endTimestamp: NOW,
    groupByAttributeKeys: [CLOUD_HOST_NAME_ATTRIBUTE],
    limit: LIMIT_MAX,
    skip: 0,
    props: { isRoot: true },
  });

  return (result.data || []) as Array<AggregatedModel>;
}

async function readHostMemoryBefore(
  hosts: Map<string, CloudLinkedHost>,
): Promise<Map<string, CloudMemoryReading>> {
  const linked: Array<CloudLinkedHost> = Array.from(hosts.values());
  const readings: Map<string, CloudMemoryReading> = new Map();

  for (
    let first: number = 0;
    first < linked.length;
    first += CLOUD_RIGHT_SIZING_HOSTS_PER_READ
  ) {
    const batch: Array<CloudLinkedHost> = linked.slice(
      first,
      first + CLOUD_RIGHT_SIZING_HOSTS_PER_READ,
    );
    const hostNames: Array<string> = batch.map(
      (host: CloudLinkedHost): string => {
        return host.hostIdentifier;
      },
    );
    const max: Array<AggregatedModel> = await readHostMemoryRowsBefore(
      hostNames,
      AggregationType.Max,
    );

    if (max.length === 0) {
      continue;
    }

    const count: Array<AggregatedModel> = await readHostMemoryRowsBefore(
      hostNames,
      AggregationType.Count,
    );

    for (const [hostId, reading] of CloudRightSizingWriter.toHostMemoryReadings(
      { hosts: batch, max, count, end: NOW },
    )) {
      readings.set(hostId, reading);
    }
  }

  const result: Map<string, CloudMemoryReading> = new Map();

  for (const [vmId, host] of hosts) {
    const reading: CloudMemoryReading | undefined = readings.get(
      host.id.toString(),
    );

    if (reading) {
      result.set(vmId, reading);
    }
  }

  return result;
}

// ------------------------------------------------------------------

// A read's rows, by the group each is of: the order among groups that began together is ClickHouse's.
function byGroup(rows: Array<AggregatedModel>): Map<string, JSONObject> {
  const found: Map<string, JSONObject> = new Map();

  for (const row of rows) {
    found.set(JSON.stringify(row["attributes"]), {
      timestamp: new Date(row.timestamp).toISOString(),
      value: row.value as number,
    });
  }

  return found;
}

// The GCE VMs as the hosts OneUptime's collector runs on, as CloudHostLinks finds them.
function linkedHosts(): Map<string, CloudLinkedHost> {
  const hosts: Map<string, CloudLinkedHost> = new Map();

  candidates
    .filter((entry: CloudRightSizingCandidate): boolean => {
      return entry.profile === GCE;
    })
    .forEach((entry: CloudRightSizingCandidate, index: number) => {
      hosts.set(entry.id.toString(), {
        id: new ObjectID(
          `6a1d2c3b-0000-4000-8000-${String(100000000000 + index)}`,
        ),
        name: `Host ${index}`,
        hostIdentifier: hostName(index),
      });
    });

  return hosts;
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    });

  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = ${model.tableEngine} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

integration("Right-sizing's reads of the metrics, one scan a metric", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: ServiceConnection | undefined;

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    // Connecting creates the database.
    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 120000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    await createTable(client, clickhouse, Metric);

    original = {
      database: MetricService.database,
      databaseClient: MetricService.databaseClient,
      ingestDatabase: MetricService.ingestDatabase,
      ingestDatabaseClient: MetricService.ingestDatabaseClient,
    };
    MetricService.database = clickhouse;
    MetricService.databaseClient = client;
    MetricService.ingestDatabase = clickhouse;
    MetricService.ingestDatabaseClient = client;

    const random: SeededRandom = seededRandom(12257);
    const rows: Array<JSONObject> = [
      ...ec2Readings(random),
      ...azureReadings(random),
      ...gceReadings(random),
      ...cloudSqlReadings(random),
      ...hostReadings(random),
    ].map(metricRow);

    // In slices: one insert of every row is a request of tens of megabytes.
    for (let start: number = 0; start < rows.length; start += 20000) {
      await MetricService.insertJsonRows(rows.slice(start, start + 20000), {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
    }
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(MetricService, original);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // The statements a read sends, counted as they go: grouped reads are read as their rows arrive.
  function countStatements(): () => number {
    const executeQuery: SpyInstance<typeof MetricService.executeQuery> =
      jest.spyOn(MetricService, "executeQuery");
    const readRows: SpyInstance<typeof MetricService.readRowsAsTheyArrive> =
      jest.spyOn(MetricService, "readRowsAsTheyArrive");

    return (): number => {
      return executeQuery.mock.calls.length + readRows.mock.calls.length;
    };
  }

  test("every observation is what the reads before made of the same readings", async () => {
    const errors: SpyInstance<typeof logger.error> = jest.spyOn(
      logger,
      "error",
    );
    const before: Map<string, CloudUsageObservation> =
      await readObservationsBefore(candidates);

    const after: Map<string, CloudUsageObservation> =
      await CloudRightSizingWriter.readObservations({
        projectId,
        candidates,
        now: NOW,
      });

    expect(errors).not.toHaveBeenCalled();
    expect(after).toEqual(before);

    // Every instance read: those of the window, none of the instance read only before it.
    const read: (index: number) => CloudUsageObservation | undefined = (
      index: number,
    ): CloudUsageObservation | undefined => {
      return after.get(candidates[index]!.id.toString());
    };

    expect(after.size).toBe(
      EC2_INSTANCES - 1 + AZURE_SERVERS + GCE_READ_VMS + CLOUD_SQL_DATABASES,
    );
    expect(read(OLD_INSTANCE)).toBeUndefined();

    // A histogram's, a summary's and an exponential histogram's CPU, as their samples say.
    for (const index of [
      HISTOGRAM_INSTANCE,
      SUMMARY_INSTANCE,
      EXPONENTIAL_INSTANCE,
    ]) {
      expect(read(index)!.cpuP95Percent).toBeGreaterThan(0);
      expect(read(index)!.samples).toBeGreaterThan(WINDOW_HOURS / 2);
    }

    // Stale markers are no readings.
    expect(read(STALE_MARKED_INSTANCE)!.samples).toBe(
      hoursOf(STALE_MARKED_INSTANCE % 17).length,
    );
    expect(read(0)!.samples).toBe(hoursOf(0).length);

    // Azure's readings under its Average and its Maximum both count.
    const azure: CloudUsageObservation = read(EC2_INSTANCES)!;
    expect(azure.samples).toBe(2 * hoursOf(1).length);
    expect(azure.memoryPeakPercent).toBeGreaterThan(0);
    expect(azure.memorySamples).toBe(0);
    expect(read(EC2_INSTANCES + 3)!.memoryPeakPercent).toBeNull();

    // A Compute Engine VM's memory, with how many readings: it may be its host's too.
    const vm: CloudUsageObservation = read(EC2_INSTANCES + AZURE_SERVERS)!;
    expect(vm.memorySamples).toBe(hoursOf(0).length);
    expect(
      read(EC2_INSTANCES + AZURE_SERVERS + 1)!.memoryPeakPercent,
    ).toBeNull();
  });

  test("two statements a group at most: the CPU's three aggregations in one, the memory's in another", async () => {
    const statements: () => number = countStatements();

    await CloudRightSizingWriter.readObservations({
      projectId,
      candidates,
      now: NOW,
    });

    // EC2: CPU only. Azure, Compute Engine and Cloud SQL: CPU and memory.
    expect(CloudRightSizingWriter.groupForReads(candidates)).toHaveLength(4);
    expect(statements()).toBe(1 + 2 + 2 + 2);

    jest.restoreAllMocks();

    const before: () => number = countStatements();
    await readObservationsBefore(candidates);
    // As they were: three for each CPU, a peak each memory, and a VM's memory count.
    expect(before()).toBe(3 + 4 + 5 + 4);
  });

  test("each aggregation's rows are aggregateBy's, group by group", async () => {
    for (const group of CloudRightSizingWriter.groupForReads(candidates)) {
      const reads: Array<{
        names: Array<string>;
        types: Array<AggregationType>;
      }> = [
        {
          names: group.profile.cpu.names,
          types: [
            AggregationType.P95,
            AggregationType.Max,
            AggregationType.Count,
          ],
        },
      ];

      if (group.profile.memory) {
        reads.push({
          names: group.profile.memory.names,
          types: [
            AggregationType.Max,
            AggregationType.Count,
            AggregationType.P95,
          ],
        });
      }

      for (const entry of reads) {
        const together: Array<Array<AggregatedModel>> =
          await MetricService.aggregateWindowByAttributes({
            query: {
              projectId: projectId,
              name:
                entry.names.length === 1
                  ? entry.names[0]!
                  : new Includes(entry.names),
              time: new InBetween<Date>(START, NOW),
              attributes: group.filter,
            } as never,
            aggregationTypes: entry.types,
            groupByAttributeKeys: group.keys,
            limit: LIMIT_MAX,
            props: { isRoot: true },
          });

        expect(together).toHaveLength(entry.types.length);

        for (let index: number = 0; index < entry.types.length; index++) {
          const alone: Array<AggregatedModel> = await readGroupBefore({
            group,
            names: entry.names,
            aggregationType: entry.types[index]!,
          });

          expect(alone.length).toBeGreaterThan(0);
          expect(together[index]!).toHaveLength(alone.length);
          expect(byGroup(together[index]!)).toEqual(byGroup(alone));
        }
      }
    }
  });

  test("past its limit, a read keeps the groups aggregateBy keeps, in its order", async () => {
    const group: CloudRightSizingReadGroup =
      CloudRightSizingWriter.groupForReads(candidates).find(
        (entry: CloudRightSizingReadGroup): boolean => {
          return entry.profile === EC2;
        },
      )!;
    const limit: number = 5;
    const types: Array<AggregationType> = [
      AggregationType.P95,
      AggregationType.Max,
      AggregationType.Count,
    ];

    const together: Array<Array<AggregatedModel>> =
      await MetricService.aggregateWindowByAttributes({
        query: {
          projectId: projectId,
          name: EC2.cpu.names[0]!,
          time: new InBetween<Date>(START, NOW),
          attributes: group.filter,
        } as never,
        aggregationTypes: types,
        groupByAttributeKeys: group.keys,
        limit,
        props: { isRoot: true },
      });

    for (let index: number = 0; index < types.length; index++) {
      const alone: AggregatedResult = await MetricService.aggregateBy({
        query: {
          projectId: projectId,
          name: EC2.cpu.names[0]!,
          time: new InBetween<Date>(START, NOW),
          attributes: group.filter,
        } as never,
        aggregationType: types[index]!,
        aggregateColumnName: "value",
        aggregationTimestampColumnName: "time",
        aggregationInterval: AggregationInterval.Total,
        startTimestamp: START,
        endTimestamp: NOW,
        groupByAttributeKeys: group.keys,
        limit,
        skip: 0,
        props: { isRoot: true },
      });

      // The groups whose first reading is newest, newest first.
      expect(together[index]!).toEqual(alone.data);
      expect(together[index]!).toHaveLength(limit);
    }
  });

  test("the hosts' memory is what the reads before made of it, one statement a batch of hosts", async () => {
    const hosts: Map<string, CloudLinkedHost> = linkedHosts();

    jest.spyOn(CloudHostLinks, "hostsOfVms").mockResolvedValue(hosts);

    const before: Map<string, CloudMemoryReading> =
      await readHostMemoryBefore(hosts);

    const statements: () => number = countStatements();
    const after: Map<string, CloudMemoryReading> =
      await CloudRightSizingWriter.readHostMemory({
        projectId,
        candidates,
        now: NOW,
      });

    expect(after).toEqual(before);
    // Every host with readings.
    expect(after.size).toBe(HOSTS_WITH_READINGS);
    // 210 hosts: two batches, a statement each - four before.
    expect(Math.ceil(GCE_VMS / CLOUD_RIGHT_SIZING_HOSTS_PER_READ)).toBe(2);
    expect(statements()).toBe(2);
  });
});

describe("Right-sizing reads ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
