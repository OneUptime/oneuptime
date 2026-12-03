import CloudResourceReadingsWriter, {
  CLOUD_READING_MOVED_SHARE,
  CLOUD_READINGS_REFRESH_MS,
  CloudReadingsWriteReason,
  CloudReadingsWriteResult,
  CollectedCloudReadings,
  getCloudReadingsWriteReason,
} from "../../../../Server/Utils/CloudConnection/CloudResourceReadings";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import { getAzureStoredMetricName } from "../../../../Types/Cloud/CloudKeyMetrics";
import {
  AZURE_FIVE_MINUTE_READING_HOLD_MS,
  CLOUD_READINGS_STALE_MS,
  CloudHealthSeverity,
  CloudResourceReading,
  CloudResourceReadings,
  getCloudReadingHoldMs,
  getCloudReadingKey,
} from "../../../../Types/Cloud/CloudResourceHealth";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * A RESOURCE'S READINGS ARE WRITTEN WHEN WHAT THEY SAY CHANGES (#12356).
 *
 * Every read - every 5 to 10 minutes per connection - wrote every resource
 * it brought readings for, changed or not: 144 to 288 versions a day of a
 * row of one of the widest tables, per resource, though its severity
 * rarely moves. A read now leaves a row be when it already says what the
 * read brings (getCloudReadingsWriteReason): written within
 * CLOUD_READINGS_REFRESH_MS, the same severity, what its rules find the
 * same, the same readings of the same metrics, none read less often than
 * every read newer, none moved CLOUD_READING_MOVED_SHARE. Here against a
 * table kept in memory, which the writer's statements update as Postgres
 * would (CloudResourceReadingsPostgres runs them on Postgres):
 *
 *   - two reads that bring the same, or within the band, write the rows
 *     once: the second writes none, and says so;
 *   - a severity change is written on the read that sees it, and so is
 *     what its rules find, a reading that comes or goes, a metric's new
 *     name, a slow reading's newer datapoint and a value that doubles;
 *   - a resource whose readings stop is still cleared an hour after they
 *     were last written;
 *   - in steady state a resource read every five minutes is written three
 *     times an hour, not twelve, and never goes stale;
 *   - a row's inventory properties are read only where its type's rules
 *     read one: a database's allocation, not every resource's properties.
 *
 * `jest` is the global one.
 */

const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const CONNECTION: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const T0: Date = new Date("2026-12-03T10:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;

const EC2: string = "AWS::EC2::Instance";
const RDS: string = "AWS::RDS::DBInstance";
const APP: string = "Microsoft.Web/sites";
const GIB: number = 1024 * 1024 * 1024;

function minutes(count: number): Date {
  return new Date(T0.getTime() + count * MINUTE_MS);
}

function reading(
  value: number,
  at: Date,
  metric?: string | undefined,
): CloudResourceReading {
  return {
    value,
    time: at.toISOString(),
    ...(metric ? { metric } : {}),
  };
}

// An instance as each read brings it: its status checks, its CPU and its network.
function instanceReadings(
  at: Date,
  values: { failed?: number; cpu?: number; networkIn?: number } = {},
): CloudResourceReadings {
  const time: Date = new Date(at.getTime() - 5 * MINUTE_MS);
  return {
    "aws/ec2/statuscheckfailed": reading(values.failed ?? 0, time),
    "aws/ec2/cpuutilization": reading(values.cpu ?? 30, time),
    "aws/ec2/networkin": reading(values.networkIn ?? 1_000_000, time),
  };
}

describe("why a read writes a resource's row (getCloudReadingsWriteReason)", () => {
  const READ_AT: Date = minutes(10);

  function reasonFor(data: {
    held?: CloudResourceReadings | undefined;
    heldAt?: Date | null | undefined;
    heldSeverity?: CloudHealthSeverity | null | undefined;
    readings: CloudResourceReadings;
    severity?: CloudHealthSeverity | null | undefined;
    type?: string | undefined;
    provider?: string | undefined;
    properties?: JSONObject | undefined;
  }): CloudReadingsWriteReason | null {
    return getCloudReadingsWriteReason({
      provider: data.provider || "aws",
      type: data.type || EC2,
      held: {
        readings: data.held || instanceReadings(minutes(5)),
        readingsAt: data.heldAt === undefined ? minutes(5) : data.heldAt,
        severity: data.heldSeverity || null,
      },
      readings: data.readings,
      severity: data.severity || null,
      properties: data.properties,
      now: READ_AT,
    });
  }

  test("a row that says what the read brings is left be", () => {
    // The newer datapoints of an instance as it was: the same values.
    expect(reasonFor({ readings: instanceReadings(READ_AT) })).toBeNull();
  });

  test("a row never written, or written at no known time, is written", () => {
    expect(
      reasonFor({ heldAt: null, readings: instanceReadings(READ_AT) }),
    ).toBe("unwritten");
  });

  test(`readings written ${CLOUD_READINGS_REFRESH_MS / MINUTE_MS} minutes ago are written again, a moment sooner they are not`, () => {
    expect(CLOUD_READINGS_REFRESH_MS).toBe(20 * MINUTE_MS);
    // A third of the hour after which readings are no longer judged.
    expect(CLOUD_READINGS_REFRESH_MS * 3).toBe(CLOUD_READINGS_STALE_MS);

    expect(
      reasonFor({
        heldAt: new Date(READ_AT.getTime() - CLOUD_READINGS_REFRESH_MS),
        readings: instanceReadings(READ_AT),
      }),
    ).toBe("refresh");
    expect(
      reasonFor({
        heldAt: new Date(READ_AT.getTime() - CLOUD_READINGS_REFRESH_MS + 1),
        readings: instanceReadings(READ_AT),
      }),
    ).toBeNull();
  });

  test("a severity that changes is written, either way", () => {
    expect(
      reasonFor({
        readings: instanceReadings(READ_AT, { failed: 1 }),
        severity: CloudHealthSeverity.Critical,
      }),
    ).toBe("severity");
    expect(
      reasonFor({
        held: instanceReadings(minutes(5), { failed: 1 }),
        heldSeverity: CloudHealthSeverity.Critical,
        readings: instanceReadings(READ_AT),
      }),
    ).toBe("severity");
  });

  test("what the rules find is written when it changes, though the severity does not: the figure a reason says", () => {
    const held: CloudResourceReadings = {
      "aws/rds/cpuutilization": reading(96, minutes(0)),
    };

    expect(
      reasonFor({
        type: RDS,
        held,
        heldSeverity: CloudHealthSeverity.Warning,
        readings: { "aws/rds/cpuutilization": reading(98, minutes(5)) },
        severity: CloudHealthSeverity.Warning,
      }),
    ).toBe("findings");
    // The same reason, said the same way: within the band, left be.
    expect(
      reasonFor({
        type: RDS,
        held,
        heldSeverity: CloudHealthSeverity.Warning,
        readings: { "aws/rds/cpuutilization": reading(96.2, minutes(5)) },
        severity: CloudHealthSeverity.Warning,
      }),
    ).toBeNull();
  });

  test("a database's storage is judged with the allocation its row holds, on both sides", () => {
    const free: (gib: number, at: Date) => CloudResourceReadings = (
      gib: number,
      at: Date,
    ): CloudResourceReadings => {
      return { "aws/rds/freestoragespace": reading(gib * GIB, at) };
    };

    // 91% full and then 92%: the same severity, another figure.
    expect(
      reasonFor({
        type: RDS,
        held: free(9, minutes(0)),
        heldSeverity: CloudHealthSeverity.Warning,
        readings: free(8, minutes(5)),
        severity: CloudHealthSeverity.Warning,
        properties: { AllocatedStorage: 100 },
      }),
    ).toBe("findings");
  });

  test("a reading that comes or goes is written", () => {
    const readings: CloudResourceReadings = instanceReadings(READ_AT);
    const fewer: CloudResourceReadings = { ...readings };
    delete fewer["aws/ec2/networkin"];

    expect(reasonFor({ readings: fewer })).toBe("readings");
    expect(
      reasonFor({
        readings: {
          ...readings,
          "aws/ec2/networkout": reading(5, minutes(5)),
        },
      }),
    ).toBe("readings");
  });

  test("a metric stored under another name is written: a monitor reads that name", () => {
    const key: string = getCloudReadingKey(
      "azure",
      getAzureStoredMetricName("Requests", "total"),
    )!;

    expect(
      reasonFor({
        provider: "azure",
        type: APP,
        held: {
          [key]: reading(10, minutes(0), "azure_requests_total"),
        },
        readings: {
          [key]: reading(10, minutes(5), "azure_requests_count"),
        },
      }),
    ).toBe("metric");
  });

  test("a reading kept between its reads is written from its newest datapoint, or its hold would end before the next one comes", () => {
    const key: string = getCloudReadingKey(
      "azure",
      getAzureStoredMetricName("HealthCheckStatus", "average"),
    )!;

    expect(getCloudReadingHoldMs({ provider: "azure", type: APP, key })).toBe(
      AZURE_FIVE_MINUTE_READING_HOLD_MS,
    );

    const held: CloudResourceReadings = {
      [key]: reading(100, minutes(-9), "azure_healthcheckstatus_average"),
    };

    // Its next call brought a newer point, of the same value.
    expect(
      reasonFor({
        provider: "azure",
        type: APP,
        held,
        readings: {
          [key]: reading(100, minutes(6), "azure_healthcheckstatus_average"),
        },
      }),
    ).toBe("held");
    // A read between its calls keeps the one the row holds: nothing new.
    expect(
      reasonFor({
        provider: "azure",
        type: APP,
        held,
        readings: held,
      }),
    ).toBeNull();
  });

  test(`a value that moves to half or twice the one held, or from or to zero, is written; noise waits for the refresh`, () => {
    expect(CLOUD_READING_MOVED_SHARE).toBe(0.5);

    const moved: (
      from: number,
      to: number,
    ) => CloudReadingsWriteReason | null = (
      from: number,
      to: number,
    ): CloudReadingsWriteReason | null => {
      return reasonFor({
        held: instanceReadings(minutes(5), { networkIn: from }),
        readings: instanceReadings(READ_AT, { networkIn: to }),
      });
    };

    expect(moved(1_000_000, 2_000_000)).toBe("moved");
    expect(moved(1_000_000, 500_000)).toBe("moved");
    expect(moved(0, 1)).toBe("moved");
    expect(moved(1, 0)).toBe("moved");
    expect(moved(1_000_000, 1_990_000)).toBeNull();
    expect(moved(1_000_000, 1_300_000)).toBeNull();
    expect(moved(1_000_000, 700_000)).toBeNull();
    expect(moved(0, 0)).toBeNull();

    // A CPU a few points either way.
    expect(
      reasonFor({
        held: instanceReadings(minutes(5), { cpu: 30 }),
        readings: instanceReadings(READ_AT, { cpu: 34 }),
      }),
    ).toBeNull();
    expect(
      reasonFor({
        held: instanceReadings(minutes(5), { cpu: 10 }),
        readings: instanceReadings(READ_AT, { cpu: 60 }),
      }),
    ).toBe("moved");
  });

  test("of several reasons the first in order is said: a metric's new name before a value's move", () => {
    const key: string = getCloudReadingKey(
      "azure",
      getAzureStoredMetricName("Requests", "total"),
    )!;

    expect(
      reasonFor({
        provider: "azure",
        type: APP,
        held: { [key]: reading(10, minutes(0), "azure_requests_total") },
        readings: { [key]: reading(1000, minutes(5), "azure_requests_count") },
      }),
    ).toBe("metric");
  });
});

/*
 * The writer against a table kept in memory: findBy answers its rows as
 * the model reads them, and each statement updates them as Postgres would,
 * counting the versions it writes.
 */
describe("CloudResourceReadingsWriter writes only what changed", () => {
  interface StoredRow {
    id: string;
    identifier: string;
    provider: string;
    type: string;
    properties?: JSONObject | undefined;
    readings?: JSONObject | undefined;
    readingsAt?: Date | undefined;
    severity?: string | null | undefined;
    // Row versions the writer's statements wrote.
    versions: number;
  }

  let table: Array<StoredRow>;
  let findBy: jest.SpiedFunction<typeof CloudResourceService.findBy>;
  let query: jest.Mock;

  function add(
    index: number,
    type: string,
    properties?: JSONObject | undefined,
  ): StoredRow {
    const row: StoredRow = {
      id: `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
      identifier: `aws:resource-${index}`,
      provider: "aws",
      type,
      properties,
      versions: 0,
    };
    table.push(row);
    return row;
  }

  function modelOf(row: StoredRow): CloudResource {
    const model: CloudResource = new CloudResource();
    model.id = new ObjectID(row.id);
    model.resourceIdentifier = row.identifier;
    model.cloudProvider = row.provider;
    model.cloudResourceType = row.type;
    if (row.properties) {
      model.cloudProperties = row.properties;
    }
    if (row.readings) {
      model.cloudReadings = row.readings;
    }
    if (row.readingsAt) {
      model.cloudReadingsAt = row.readingsAt;
    }
    if (row.severity) {
      model.healthSeverity = row.severity;
    }
    return model;
  }

  // The ids a findBy by id asked for (QueryHelper.any: a Raw operator).
  function idsAsked(call: unknown): Array<string> {
    const operator: {
      objectLiteralParameters?: Record<string, unknown>;
      _objectLiteralParameters?: Record<string, unknown>;
    } = (call as { query: { _id: unknown } }).query._id as {
      objectLiteralParameters?: Record<string, unknown>;
      _objectLiteralParameters?: Record<string, unknown>;
    };
    return (Object.values(
      operator.objectLiteralParameters ||
        operator._objectLiteralParameters ||
        {},
    )[0] || []) as Array<string>;
  }

  beforeEach(() => {
    table = [];
    findBy = jest
      .spyOn(CloudResourceService, "findBy")
      .mockImplementation((async (args: { query: JSONObject }) => {
        if (args.query["_id"]) {
          const asked: Array<string> = idsAsked(args);
          return table
            .filter((row: StoredRow): boolean => {
              return asked.includes(row.id);
            })
            .map(modelOf);
        }
        return table.map(modelOf);
      }) as never);
    query = jest.fn(async (sql: string, parameters: Array<unknown>) => {
      if (sql.includes(`SET "cloudReadings"`)) {
        const writtenAt: Date = parameters[1] as Date;
        const ids: Array<string> = parameters[2] as Array<string>;
        const readings: Array<string> = parameters[3] as Array<string>;
        const severities: Array<string | null> = parameters[4] as Array<
          string | null
        >;
        const updated: Array<{ _id: string }> = [];

        ids.forEach((id: string, index: number) => {
          const row: StoredRow | undefined = table.find(
            (candidate: StoredRow): boolean => {
              return candidate.id === id;
            },
          );
          if (!row) {
            return;
          }
          row.readings = JSON.parse(readings[index]!) as JSONObject;
          row.readingsAt = writtenAt;
          row.severity = severities[index] ?? null;
          row.versions++;
          updated.push({ _id: id });
        });

        return [updated, updated.length];
      }

      if (sql.includes(`SET "healthSeverity" = NULL`)) {
        const before: Date = parameters[2] as Date;
        const cleared: Array<StoredRow> = table.filter(
          (row: StoredRow): boolean => {
            return (
              Boolean(row.severity) &&
              (!row.readingsAt || row.readingsAt.getTime() < before.getTime())
            );
          },
        );

        for (const row of cleared) {
          row.severity = null;
          row.versions++;
        }

        return [
          cleared.map((row: StoredRow) => {
            return { _id: row.id };
          }),
          cleared.length,
        ];
      }

      return [[], 0];
    });
    jest
      .spyOn(CloudResourceService, "getRepository")
      .mockReturnValue({ manager: { query } } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function read(
    at: Date,
    brought: Array<[StoredRow, CloudResourceReadings]>,
  ): Promise<CloudReadingsWriteResult> {
    return await CloudResourceReadingsWriter.write({
      projectId: PROJECT,
      connectionId: CONNECTION,
      writtenAt: at,
      collected: new Map<string, CollectedCloudReadings>(
        brought.map(
          ([row, readings]: [StoredRow, CloudResourceReadings]): [
            string,
            CollectedCloudReadings,
          ] => {
            return [
              row.identifier,
              { provider: row.provider, resourceType: row.type, readings },
            ];
          },
        ),
      ),
    });
  }

  function writesOf(at: number): number {
    return query.mock.calls.filter((call: Array<unknown>): boolean => {
      return (
        String(call[0]).includes(`SET "cloudReadings"`) &&
        (call[1] as Array<unknown>)[1] instanceof Date &&
        ((call[1] as Array<unknown>)[1] as Date).getTime() ===
          minutes(at).getTime()
      );
    }).length;
  }

  test("two reads that bring the same write the rows once: the second writes none, and says so", async () => {
    const instances: Array<StoredRow> = [1, 2, 3].map(
      (index: number): StoredRow => {
        return add(index, EC2);
      },
    );

    const first: CloudReadingsWriteResult = await read(
      minutes(0),
      instances.map((row: StoredRow): [StoredRow, CloudResourceReadings] => {
        return [row, instanceReadings(minutes(0))];
      }),
    );
    const second: CloudReadingsWriteResult = await read(
      minutes(5),
      instances.map((row: StoredRow): [StoredRow, CloudResourceReadings] => {
        return [row, instanceReadings(minutes(5), { cpu: 31 })];
      }),
    );

    expect(first).toEqual({
      written: 3,
      unchanged: 0,
      needingAttention: 0,
      cleared: 0,
    });
    expect(second).toEqual({
      written: 0,
      unchanged: 3,
      needingAttention: 0,
      cleared: 0,
    });
    // No statement of the second read wrote a row's readings.
    expect(writesOf(5)).toBe(0);
    expect(
      instances.map((row: StoredRow): number => {
        return row.versions;
      }),
    ).toEqual([1, 1, 1]);
    // Each row still holds what the first read wrote, and when.
    expect(instances[0]!.readingsAt).toEqual(minutes(0));
  });

  test("a severity change is written on the read that sees it, and only that row is", async () => {
    const failing: StoredRow = add(1, EC2);
    const steady: StoredRow = add(2, EC2);

    await read(minutes(0), [
      [failing, instanceReadings(minutes(0))],
      [steady, instanceReadings(minutes(0))],
    ]);
    const seen: CloudReadingsWriteResult = await read(minutes(5), [
      [failing, instanceReadings(minutes(5), { failed: 1 })],
      [steady, instanceReadings(minutes(5))],
    ]);

    expect(seen.written).toBe(1);
    expect(seen.unchanged).toBe(1);
    expect(seen.needingAttention).toBe(1);
    expect(failing.severity).toBe(CloudHealthSeverity.Critical);
    expect(failing.readingsAt).toEqual(minutes(5));
    expect(steady.versions).toBe(1);

    // Still failing a read later: counted as needing attention, not written.
    const still: CloudReadingsWriteResult = await read(minutes(10), [
      [failing, instanceReadings(minutes(10), { failed: 1 })],
      [steady, instanceReadings(minutes(10))],
    ]);

    expect(still).toEqual({
      written: 0,
      unchanged: 2,
      needingAttention: 1,
      cleared: 0,
    });

    // Recovered: written the read it recovers.
    const recovered: CloudReadingsWriteResult = await read(minutes(15), [
      [failing, instanceReadings(minutes(15))],
      [steady, instanceReadings(minutes(15))],
    ]);

    expect(recovered.written).toBe(1);
    expect(failing.severity).toBeNull();
  });

  test("a resource whose readings stop is cleared an hour after they were last written", async () => {
    const failing: StoredRow = add(1, EC2);
    const other: StoredRow = add(2, EC2);

    await read(minutes(0), [
      [failing, instanceReadings(minutes(0), { failed: 1 })],
      [other, instanceReadings(minutes(0))],
    ]);

    let cleared: number = 0;
    for (let at: number = 5; at <= 65; at += 5) {
      // It is no longer read; the other resource still is.
      const result: CloudReadingsWriteResult = await read(minutes(at), [
        [other, instanceReadings(minutes(at))],
      ]);
      cleared += result.cleared;

      if (at <= 60) {
        expect({ at, severity: failing.severity }).toEqual({
          at,
          severity: CloudHealthSeverity.Critical,
        });
      }
    }

    expect(cleared).toBe(1);
    expect(failing.severity).toBeNull();
    // The other was written at its refreshes, and never went stale.
    expect(other.severity ?? null).toBeNull();
    expect(other.readingsAt!.getTime()).toBeGreaterThan(
      minutes(65).getTime() - CLOUD_READINGS_REFRESH_MS - 5 * MINUTE_MS,
    );
  });

  test("in steady state a resource read every five minutes is written three times an hour, not twelve, and never goes stale", async () => {
    const instances: Array<StoredRow> = [1, 2, 3, 4, 5].map(
      (index: number): StoredRow => {
        return add(index, EC2);
      },
    );

    // Noise every read: a CPU within a few points, a network a third either way.
    const noise: Array<number> = [0, 0.3, -0.25, 0.1, -0.3, 0.2, -0.1];
    const versionsAt: Map<number, number> = new Map<number, number>();

    for (let step: number = 0; step <= 24; step++) {
      const at: number = step * 5;
      await read(
        minutes(at),
        instances.map(
          (
            row: StoredRow,
            index: number,
          ): [StoredRow, CloudResourceReadings] => {
            const jitter: number = noise[(step + index) % noise.length]!;
            return [
              row,
              instanceReadings(minutes(at), {
                cpu: 30 + jitter * 10,
                networkIn: 1_000_000 * (1 + jitter),
              }),
            ];
          },
        ),
      );
      versionsAt.set(
        at,
        instances.reduce((sum: number, row: StoredRow): number => {
          return sum + row.versions;
        }, 0),
      );

      // Never older than a refresh and a read: never stale.
      for (const row of instances) {
        expect(minutes(at).getTime() - row.readingsAt!.getTime()).toBeLessThan(
          CLOUD_READINGS_REFRESH_MS,
        );
      }
    }

    // The second hour: 12 reads of 5 resources, each written 3 times.
    const secondHour: number = versionsAt.get(115)! - versionsAt.get(55)!;
    expect(secondHour).toBe(5 * 3);
    // Before #12356: every resource at every read.
    expect(secondHour).toBeLessThan(5 * 12);
    // The first hour, from rows never written: the first read and two refreshes.
    expect(versionsAt.get(55)).toBe(5 * 3);
  });

  test("a value that doubles is written ahead of its refresh", async () => {
    const instance: StoredRow = add(1, EC2);

    await read(minutes(0), [[instance, instanceReadings(minutes(0))]]);
    const spike: CloudReadingsWriteResult = await read(minutes(5), [
      [instance, instanceReadings(minutes(5), { networkIn: 2_500_000 })],
    ]);

    expect(spike.written).toBe(1);
    expect(
      (
        instance.readings![
          "aws/ec2/networkin"
        ] as unknown as CloudResourceReading
      ).value,
    ).toBe(2_500_000);
  });

  test("a reading kept between its reads: written at each call that brings a newer datapoint, kept from the row between them", async () => {
    const key: string = getCloudReadingKey(
      "azure",
      getAzureStoredMetricName("HealthCheckStatus", "average"),
    )!;
    const requestsKey: string = getCloudReadingKey(
      "azure",
      getAzureStoredMetricName("Requests", "total"),
    )!;
    const app: StoredRow = {
      id: "00000000-0000-4000-8000-0000000000a1",
      identifier: "azure:app",
      provider: "azure",
      type: APP,
      versions: 0,
    };
    table.push(app);

    const written: Array<number> = [];

    for (let at: number = 0; at <= 55; at += 5) {
      // Its own call every 15 minutes, a point 9 minutes old.
      const readings: CloudResourceReadings = {
        [requestsKey]: reading(1000, minutes(at - 4), "azure_requests_total"),
        ...(at % 15 === 0
          ? {
              [key]: reading(
                100,
                minutes(at - 9),
                "azure_healthcheckstatus_average",
              ),
            }
          : {}),
      };
      const result: CloudReadingsWriteResult = await read(minutes(at), [
        [app, readings],
      ]);

      if (result.written > 0) {
        written.push(at);
      }

      // Held between its calls, from its newest point.
      const held: CloudResourceReading = app.readings![
        key
      ] as unknown as CloudResourceReading;
      expect(held.time).toBe(
        minutes(Math.floor(at / 15) * 15 - 9).toISOString(),
      );
    }

    expect(written).toEqual([0, 15, 30, 45]);
  });

  test("a row's inventory properties are read only where its type's rules read one: a database's allocation", async () => {
    const database: StoredRow = add(1, RDS, { AllocatedStorage: 100 });
    const instance: StoredRow = add(2, EC2, { InstanceType: "m5.large" });

    const result: CloudReadingsWriteResult = await read(minutes(0), [
      [database, { "aws/rds/freestoragespace": reading(4 * GIB, minutes(-5)) }],
      [instance, instanceReadings(minutes(0))],
    ]);

    // The connection's rows, without anyone's properties.
    expect(findBy.mock.calls[0]![0].select).not.toHaveProperty(
      "cloudProperties",
    );
    expect(findBy.mock.calls[0]![0].select).toMatchObject({
      cloudReadings: true,
      cloudReadingsAt: true,
      healthSeverity: true,
    });
    // Then the database's alone.
    expect(findBy).toHaveBeenCalledTimes(2);
    expect(findBy.mock.calls[1]![0].select).toEqual({
      _id: true,
      cloudProperties: true,
    });
    expect(idsAsked(findBy.mock.calls[1]![0])).toEqual([database.id]);
    // Judged with its allocation: 96% full.
    expect(database.severity).toBe(CloudHealthSeverity.Critical);
    expect(result.needingAttention).toBe(1);
  });

  test("a read of no type whose rules read a property reads no properties at all", async () => {
    const instance: StoredRow = add(1, EC2);

    await read(minutes(0), [[instance, instanceReadings(minutes(0))]]);

    expect(findBy).toHaveBeenCalledTimes(1);
  });
});
