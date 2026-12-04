import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import ChangeEvent from "../../../../Models/AnalyticsModels/ChangeEvent";
import CloudAccount from "../../../../Models/DatabaseModels/CloudAccount";
import DataSecurityScan from "../../../../Models/DatabaseModels/DataSecurityScan";
import ClickhouseDatabase from "../../../../Server/Infrastructure/ClickhouseDatabase";
import ChangeEventService from "../../../../Server/Services/ChangeEventService";
import CloudAccountService from "../../../../Server/Services/CloudAccountService";
import CloudConnectionService from "../../../../Server/Services/CloudConnectionService";
import DataSecurityScanService from "../../../../Server/Services/DataSecurityScanService";
import { getClickhouseDatabaseName } from "../../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { readAwsTrailEvent } from "../../../../Server/Utils/CloudConnection/Aws/AwsChanges";
import { buildCloudChangeEntry } from "../../../../Server/Utils/CloudConnection/CloudChangeRecorder";
import { CloudChange } from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import DataSecurityRunner, {
  buildDataSecurityConnectionsStatement,
  LAST_CONFIGURATION_READS_STATEMENT,
} from "../../../../Server/Utils/DataSecurity/DataSecurityRunner";
import { DataSecurityConnectionRead } from "../../../../Server/Utils/DataSecurity/DataSecurityJobs";
import logger from "../../../../Server/Utils/Logger";
import {
  buildChangeEventDbRow,
  DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
} from "../../../../Server/Utils/Telemetry/ChangeEventRow";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * A DAY OF CLOUD CHANGES, AND THE DATA-SECURITY READS THEY MAKE DUE, IN A
 * REAL CLICKHOUSE (#12357).
 *
 * A data-security read of a cloud connection reads every store of every
 * account it reaches. It was due once a day, and again within the hour of
 * any change of a project's stores - every connection of the project, for
 * a change in any of its accounts, and for the throughput DynamoDB auto
 * scaling moves all day: an account under auto scaling was read in full
 * every hour.
 *
 * Here a day runs hour by hour, as the Workers' hourly job does: each hour
 * the day's CloudTrail records so far are in the change table - written as
 * the change lane writes them, from the record (readAwsTrailEvent) through
 * the change (buildCloudChangeEntry) to the row (buildChangeEventDbRow) -
 * and the reads due are read, which the next hour's look sees:
 *
 *   - auto scaling's UpdateTable every hour makes nothing due: its account
 *     is read once, when its day is up;
 *   - a bucket policy changed five times in a morning is read three times:
 *     once its read is 3 hours old, then 3 hours after each read, as long
 *     as a change came after it;
 *   - a refused call changes nothing, and makes nothing due;
 *   - a change is its own account's connection's: the project's other
 *     connections, and its Azure one, are read once, when their day is up;
 *   - a table's new encryption key makes its connection due within the
 *     hour, in another project;
 *   - in an AWS organization, a change in one member account is read in
 *     that account alone, each account waiting on its own last read, and
 *     every account is read once its day is up (#12625).
 *
 * The change log's statement runs as the product sends it; the reads,
 * connections and accounts Postgres holds are kept in memory.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `data_security_due_${process.pid}_${Date.now()}`;
// The database the product's statements name, swapped for this suite's own.
const defaultDatabase: string = getClickhouseDatabaseName();

const HOUR: number = 60 * 60 * 1000;
const MINUTE: number = 60 * 1000;
// How long after a call the change lane has written it.
const DELIVERY_DELAY_IN_MS: number = 10 * MINUTE;

/*
 * The day: from a whole hour a day and a half ago, so every change in it
 * is past, and kept (retentionDate >= now()).
 */
const DAY_START: Date = new Date(
  Math.floor(Date.now() / HOUR) * HOUR - 36 * HOUR,
);

function at(hours: number, minutes: number = 0): Date {
  return new Date(DAY_START.getTime() + hours * HOUR + minutes * MINUTE);
}

// A time of the day as "hh:mm", for reading the expectations.
function clock(date: Date): string {
  const minutes: number = Math.round(
    (date.getTime() - DAY_START.getTime()) / MINUTE,
  );
  const sign: string = minutes < 0 ? "-" : "";
  const whole: number = Math.abs(minutes);

  return `${sign}${String(Math.floor(whole / 60)).padStart(2, "0")}:${String(
    whole % 60,
  ).padStart(2, "0")}`;
}

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012357",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012358",
);

type ConnectionName =
  | "scaled"
  | "policies"
  | "refused"
  | "azure"
  | "keyed"
  | "organization";

interface ConnectionSetup {
  id: ObjectID;
  projectId: ObjectID;
  provider: CloudProvider;
  account: string;
  // An organization's member accounts, which it reads beside its own.
  members?: Array<string> | undefined;
  level: string;
}

// The organization's two member accounts.
const PAYMENTS: string = "666666666666";
const SANDBOX: string = "777777777777";

const CONNECTIONS: Readonly<Record<ConnectionName, ConnectionSetup>> = {
  // An account whose DynamoDB tables auto scaling resizes all day.
  scaled: {
    id: new ObjectID("0192f1a0-0000-7000-8000-0000000c0001"),
    projectId: PROJECT_ID,
    provider: CloudProvider.AWS,
    account: "111111111111",
    level: "configuration",
  },
  // An account whose pipelines change a bucket's policy through a morning.
  policies: {
    id: new ObjectID("0192f1a0-0000-7000-8000-0000000c0002"),
    projectId: PROJECT_ID,
    provider: CloudProvider.AWS,
    account: "222222222222",
    level: "content",
  },
  // An account where someone tried to change a bucket's policy, and was refused.
  refused: {
    id: new ObjectID("0192f1a0-0000-7000-8000-0000000c0003"),
    projectId: PROJECT_ID,
    provider: CloudProvider.AWS,
    account: "333333333333",
    level: "configuration",
  },
  // The project's Azure subscription, where nothing changes.
  azure: {
    id: new ObjectID("0192f1a0-0000-7000-8000-0000000c0004"),
    projectId: PROJECT_ID,
    provider: CloudProvider.Azure,
    account: "9f6c3b1e-2d4a-4c8b-9e7f-1a2b3c4d5e6f",
    level: "configuration",
  },
  // Another project's account, whose table gets a new encryption key.
  keyed: {
    id: new ObjectID("0192f1a0-0000-7000-8000-0000000c0005"),
    projectId: OTHER_PROJECT_ID,
    provider: CloudProvider.AWS,
    account: "444444444444",
    level: "configuration",
  },
  // An AWS organization, read through its management account's role, whose members' buckets change.
  organization: {
    id: new ObjectID("0192f1a0-0000-7000-8000-0000000c0006"),
    projectId: PROJECT_ID,
    provider: CloudProvider.AWS,
    account: "555555555555",
    members: [PAYMENTS, SANDBOX],
    level: "configuration",
  },
};

const NAMES: Array<ConnectionName> = Object.keys(
  CONNECTIONS,
) as Array<ConnectionName>;

function nameOf(connectionId: ObjectID): ConnectionName {
  return NAMES.find((name: ConnectionName): boolean => {
    return (
      CONNECTIONS[name].id.toString() === connectionId.toString().toLowerCase()
    );
  })!;
}

let client: ClickHouseClient;
let eventNumber: number = 0;

// A CloudTrail record of a call in one of the connections' accounts: its own, or a member's.
function trailRecord(data: {
  connection: ConnectionName;
  account?: string | undefined;
  time: Date;
  eventSource: string;
  eventName: string;
  requestParameters: JSONObject;
  resource: { type: string; name: string };
  byAutoScaling?: boolean | undefined;
  errorCode?: string | undefined;
}): { record: JSONObject; resource: { type: string; name: string } } {
  const account: string = data.account || CONNECTIONS[data.connection].account;

  eventNumber++;

  return {
    record: {
      eventVersion: "1.09",
      userIdentity: data.byAutoScaling
        ? {
            type: "AssumedRole",
            arn: `arn:aws:sts::${account}:assumed-role/AWSServiceRoleForApplicationAutoScaling_DynamoDBTable/AutoScaling`,
            invokedBy: "dynamodb.application-autoscaling.amazonaws.com",
          }
        : {
            type: "AssumedRole",
            arn: `arn:aws:sts::${account}:assumed-role/deploy-pipeline/build-${eventNumber}`,
          },
      eventTime: data.time.toISOString().replace(/\.\d{3}Z$/, "Z"),
      eventSource: data.eventSource,
      eventName: data.eventName,
      awsRegion: "eu-west-1",
      eventID: `0192f1a0-0000-7000-8000-${String(eventNumber).padStart(12, "0")}`,
      readOnly: false,
      eventType: "AwsApiCall",
      managementEvent: true,
      recipientAccountId: account,
      requestParameters: data.requestParameters,
      ...(data.errorCode
        ? {
            errorCode: data.errorCode,
            errorMessage: "User is not authorized to perform this operation",
          }
        : {}),
    },
    resource: data.resource,
  };
}

/*
 * The record as the change lane writes it: listed by LookupEvents, read
 * as a change, written as a row when the lane reads it, ten minutes on.
 */
function rowOf(data: {
  connection: ConnectionName;
  record: JSONObject;
  resource: { type: string; name: string };
}): { time: Date; row: JSONObject; change: CloudChange } {
  const time: Date = new Date(String(data.record["eventTime"]));
  const change: CloudChange = readAwsTrailEvent({
    event: {
      EventId: data.record["eventID"],
      EventName: data.record["eventName"],
      ReadOnly: "false",
      EventTime: time.getTime() / 1000,
      EventSource: data.record["eventSource"],
      Username: "pipeline",
      Resources: [
        {
          ResourceType: data.resource.type,
          ResourceName: data.resource.name,
        },
      ],
      CloudTrailEvent: JSON.stringify(data.record),
    },
    accountId: String(data.record["recipientAccountId"]),
    region: "eu-west-1",
  })!;
  const readAt: jest.SpiedFunction<typeof OneUptimeDate.getCurrentDate> = jest
    .spyOn(OneUptimeDate, "getCurrentDate")
    .mockImplementation(() => {
      return new Date(time.getTime() + DELIVERY_DELAY_IN_MS);
    });

  try {
    return {
      time,
      change,
      row: buildChangeEventDbRow({
        parsed: buildCloudChangeEntry({
          change,
          resource: null,
          accountRecordId: null,
        }),
        projectId: CONNECTIONS[data.connection].projectId,
        serviceMetadata: null,
        retentionDays: DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
      }),
    };
  } finally {
    readAt.mockRestore();
  }
}

// The day's records, each with the connection whose account it is in.
function theDay(): Array<{ time: Date; row: JSONObject; change: CloudChange }> {
  const records: Array<{
    connection: ConnectionName;
    record: JSONObject;
    resource: { type: string; name: string };
  }> = [];

  // Auto scaling resizes the orders table at twenty past every hour.
  for (let hour: number = 0; hour < 24; hour++) {
    records.push({
      connection: "scaled",
      ...trailRecord({
        connection: "scaled",
        time: at(hour, 20),
        eventSource: "dynamodb.amazonaws.com",
        eventName: "UpdateTable",
        byAutoScaling: true,
        requestParameters: {
          tableName: "orders",
          provisionedThroughput: {
            readCapacityUnits: 100 + hour * 10,
            writeCapacityUnits: 40,
          },
        },
        resource: { type: "AWS::DynamoDB::Table", name: "orders" },
      }),
    });
  }

  // A pipeline changes the exports bucket's policy five times in a morning.
  for (const time of [at(1, 10), at(1, 40), at(2, 15), at(5, 30), at(5, 45)]) {
    records.push({
      connection: "policies",
      ...trailRecord({
        connection: "policies",
        time,
        eventSource: "s3.amazonaws.com",
        eventName: "PutBucketPolicy",
        requestParameters: { bucketName: "exports", policy: "{}" },
        resource: { type: "AWS::S3::Bucket", name: "exports" },
      }),
    });
  }

  // Someone tries to open a bucket to the world, and is refused.
  records.push({
    connection: "refused",
    ...trailRecord({
      connection: "refused",
      time: at(3, 0),
      eventSource: "s3.amazonaws.com",
      eventName: "PutBucketPolicy",
      errorCode: "AccessDenied",
      requestParameters: { bucketName: "invoices", policy: "{}" },
      resource: { type: "AWS::S3::Bucket", name: "invoices" },
    }),
  });

  // The other project's ledger table gets a key of its own.
  records.push({
    connection: "keyed",
    ...trailRecord({
      connection: "keyed",
      time: at(7, 0),
      eventSource: "dynamodb.amazonaws.com",
      eventName: "UpdateTable",
      requestParameters: {
        tableName: "ledger",
        sSESpecification: {
          enabled: true,
          sSEType: "KMS",
          kMSMasterKeyId: "alias/ledger",
        },
      },
      resource: { type: "AWS::DynamoDB::Table", name: "ledger" },
    }),
  });

  // In the organization, the payments account's bucket policy changes three times, the sandbox's once.
  for (const [account, time] of [
    [PAYMENTS, at(9, 0)],
    [PAYMENTS, at(13, 0)],
    [SANDBOX, at(13, 30)],
    [PAYMENTS, at(15, 0)],
  ] as Array<[string, Date]>) {
    records.push({
      connection: "organization",
      ...trailRecord({
        connection: "organization",
        account,
        time,
        eventSource: "s3.amazonaws.com",
        eventName: "PutBucketPolicy",
        requestParameters: { bucketName: `exports-${account}`, policy: "{}" },
        resource: { type: "AWS::S3::Bucket", name: `exports-${account}` },
      }),
    });
  }

  return records.map(rowOf);
}

async function run(statement: Statement): Promise<Array<JSONObject>> {
  const result: { json: () => Promise<unknown> } = await client.query({
    query: statement.query.split(`${defaultDatabase}.`).join(`${database}.`),
    query_params: Object.fromEntries(
      Object.entries(statement.query_params).map(
        ([key, value]: [string, unknown]): [string, unknown] => {
          return [key, value === defaultDatabase ? database : value];
        },
      ),
    ),
    format: "JSON",
  });

  return ((await result.json()) as { data: Array<JSONObject> }).data;
}

interface RawOperator {
  objectLiteralParameters: Record<string, unknown>;
}

integration(
  "a day of cloud changes, and the data-security reads they make due, in a real ClickHouse",
  () => {
    const day: Array<{ time: Date; row: JSONObject; change: CloudChange }> = [];
    // Each connection's reads: when each started, as the day's clock.
    const reads: Record<ConnectionName, Array<string>> = {
      scaled: [],
      policies: [],
      refused: [],
      azure: [],
      keyed: [],
      organization: [],
    };
    // The reads the Workers recorded, as Postgres holds them.
    const scans: Array<DataSecurityScan> = [];
    // What the change log answered each hour.
    const answers: Array<Array<JSONObject>> = [];
    let errorSpy: jest.SpiedFunction<typeof logger.error>;

    beforeAll(async (): Promise<void> => {
      // The real ClickHouse HTTP client needs Node timers with unref().
      jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
      jest
        .spyOn(globalThis, "clearTimeout")
        .mockImplementation(nodeClearTimeout);

      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      // The credentials the URL names, as CI writes it; else config.env's.
      client = createClient({
        url: `${url.protocol}//${url.host}`,
        username:
          decodeURIComponent(url.username) ||
          process.env["CLICKHOUSE_USER"] ||
          "default",
        password: url.username
          ? decodeURIComponent(url.password)
          : process.env["CLICKHOUSE_PASSWORD"] || "",
        request_timeout: 300000,
      });

      await client.command({ query: `CREATE DATABASE ${database}` });

      // The change table with the model's own columns and keys.
      const model: ChangeEvent = new ChangeEvent();
      const columns: Statement = new StatementGenerator<ChangeEvent>({
        modelType: ChangeEvent,
        database: {
          getDatasourceOptions: (): { database: string } => {
            return { database };
          },
        } as unknown as ClickhouseDatabase,
      }).toColumnsCreateStatement(model.tableColumns);

      await client.command({
        query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
        query_params: columns.query_params,
      });

      day.push(...theDay());

      /*
       * Postgres's side: the connections Data Security is on for, as the
       * due read pages them (#12626), their accounts, their reads.
       */
      jest.spyOn(CloudConnectionService, "getRepository").mockReturnValue({
        manager: {
          query: async (
            sql: string,
            parameters: [string, number, string, Array<string>],
          ): Promise<Array<JSONObject>> => {
            expect(sql).toBe(
              buildDataSecurityConnectionsStatement({
                afterConnectionId: parameters[0],
                limit: parameters[1],
              }).sql,
            );

            return NAMES.map((name: ConnectionName): ConnectionSetup => {
              return CONNECTIONS[name];
            })
              .filter((setup: ConnectionSetup): boolean => {
                return (
                  parameters[3].includes(setup.level) &&
                  setup.id.toString() > parameters[0]
                );
              })
              .sort((a: ConnectionSetup, b: ConnectionSetup): number => {
                return a.id.toString() < b.id.toString() ? -1 : 1;
              })
              .slice(0, parameters[1])
              .map((setup: ConnectionSetup): JSONObject => {
                return {
                  cloudConnectionId: setup.id.toString(),
                  projectId: setup.projectId.toString(),
                  provider: setup.provider,
                };
              });
          },
        },
      } as never);
      jest
        .spyOn(CloudAccountService, "findBy")
        .mockImplementation((async (findBy: {
          query: Record<string, RawOperator>;
        }): Promise<Array<CloudAccount>> => {
          const named: Array<string> = Object.values(
            findBy.query["accountId"]!.objectLiteralParameters,
          )[0] as Array<string>;

          return NAMES.flatMap((name: ConnectionName): Array<CloudAccount> => {
            const setup: ConnectionSetup = CONNECTIONS[name];

            return [setup.account, ...(setup.members || [])]
              .filter((accountId: string): boolean => {
                return named.includes(accountId);
              })
              .map((accountId: string): CloudAccount => {
                const account: CloudAccount = new CloudAccount();
                account.projectId = setup.projectId;
                account.provider = setup.provider;
                account.accountId = accountId;
                account.cloudConnectionId = setup.id;
                return account;
              });
          });
        }) as never);
      /*
       * Each connection's last read since the statement's time, as Postgres
       * groups them: a row with no account for its reads of every account,
       * a row per account for its reads of only some (#12625).
       */
      jest.spyOn(DataSecurityScanService, "getRepository").mockReturnValue({
        manager: {
          query: async (
            sql: string,
            parameters: [string, Date],
          ): Promise<Array<JSONObject>> => {
            expect(sql).toBe(LAST_CONFIGURATION_READS_STATEMENT);

            const last: Map<
              string,
              {
                cloudConnectionId: string;
                accountId: string | null;
                lastReadAt: Date;
              }
            > = new Map();

            for (const scan of scans) {
              if (scan.startedAt!.getTime() < parameters[1].getTime()) {
                continue;
              }

              for (const accountId of scan.accountScope || [null]) {
                const cloudConnectionId: string =
                  scan.cloudConnectionId!.toString();
                const key: string = `${cloudConnectionId}|${accountId}`;
                const known: { lastReadAt: Date } | undefined = last.get(key);

                if (
                  !known ||
                  scan.startedAt!.getTime() > known.lastReadAt.getTime()
                ) {
                  last.set(key, {
                    cloudConnectionId,
                    accountId,
                    lastReadAt: scan.startedAt!,
                  });
                }
              }
            }

            return [...last.values()];
          },
        },
      } as never);
      // The change log's statement, sent to the real server.
      jest.spyOn(ChangeEventService, "executeQuery").mockImplementation((async (
        statement: Statement | string,
      ): Promise<unknown> => {
        const data: Array<JSONObject> = await run(statement as Statement);

        answers.push(data);

        return {
          json: async (): Promise<{ data: Array<JSONObject> }> => {
            return { data };
          },
        };
      }) as never);
      errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
        return undefined as never;
      });

      // Every connection was last read an hour before the day began.
      for (const name of NAMES) {
        const scan: DataSecurityScan = new DataSecurityScan();
        scan.cloudConnectionId = CONNECTIONS[name].id;
        scan.startedAt = at(-1);
        scans.push(scan);
      }

      const written: Set<JSONObject> = new Set();

      // The Workers' hourly job, five past each hour.
      for (let hour: number = 0; hour < 24; hour++) {
        const now: Date = at(hour, 5);
        const arrived: Array<JSONObject> = day
          .filter((entry: { time: Date; row: JSONObject }): boolean => {
            return (
              !written.has(entry.row) &&
              entry.time.getTime() + DELIVERY_DELAY_IN_MS <= now.getTime()
            );
          })
          .map((entry: { row: JSONObject }): JSONObject => {
            return entry.row;
          });

        if (arrived.length > 0) {
          await client.insert({
            table: `${database}.${model.tableName}`,
            format: "JSONEachRow",
            values: arrived,
          });
          arrived.forEach((row: JSONObject): void => {
            written.add(row);
          });
        }

        const clockSpy: jest.SpiedFunction<
          typeof OneUptimeDate.getCurrentDate
        > = jest
          .spyOn(OneUptimeDate, "getCurrentDate")
          .mockImplementation(() => {
            return new Date(now.getTime());
          });

        try {
          const due: Array<DataSecurityConnectionRead> =
            await DataSecurityRunner.dueConnections();

          for (const item of due) {
            const name: ConnectionName = nameOf(item.cloudConnectionId);
            const scan: DataSecurityScan = new DataSecurityScan();
            scan.cloudConnectionId = item.cloudConnectionId;
            scan.startedAt = now;

            /*
             * As readConnection records it: an organization's read of the
             * accounts named says which; a connection of one account is
             * read whole, whatever is named.
             */
            if (CONNECTIONS[name].members) {
              if (item.accountIds) {
                scan.accountScope = item.accountIds;
              }

              reads[name].push(
                `${clock(now)} ${item.accountIds?.join(" ") || "every account"}`,
              );
            } else {
              reads[name].push(clock(now));
            }

            scans.push(scan);
          }
        } finally {
          clockSpy.mockRestore();
        }
      }
    });

    afterAll(async (): Promise<void> => {
      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
        await client.close();
      }

      jest.restoreAllMocks();
    });

    test("the change lane wrote auto scaling's UpdateTable as one that changed no posture, and the new key's as one that did", () => {
      const said: Array<string> = day.map(
        (entry: { change: CloudChange; row: JSONObject }): string => {
          return `${entry.change.operation} ${String(
            (entry.row["attributes"] as JSONObject)[
              "oneuptime.cloud.changes_posture"
            ] ?? "-",
          )}`;
        },
      );

      expect(
        said.filter((line: string): boolean => {
          return line === "dynamodb:UpdateTable false";
        }),
      ).toHaveLength(24);
      expect(said).toContain("dynamodb:UpdateTable true");
      // The pipeline's five, the refused one, and the organization's four.
      expect(
        said.filter((line: string): boolean => {
          return line === "s3:PutBucketPolicy -";
        }),
      ).toHaveLength(10);
    });

    test("the change log was read once an hour, and never failed", () => {
      expect(answers).toHaveLength(24);
      expect(errorSpy).not.toHaveBeenCalled();
    });

    test("auto scaling's UpdateTable every hour makes nothing due: its account is read once, when its day is up", () => {
      expect(reads.scaled).toEqual(["23:05"]);
    });

    test("five policy changes in a morning are read three times: 3 hours after each read, while a change came after it", () => {
      expect(reads.policies).toEqual(["02:05", "05:05", "08:05"]);
    });

    test("a refused call makes nothing due", () => {
      expect(reads.refused).toEqual(["23:05"]);
    });

    test("a change is its own account's connection's: the project's Azure connection is read when its day is up", () => {
      expect(reads.azure).toEqual(["23:05"]);
    });

    test("a table's new encryption key, in another project, makes its own connection due within the hour", () => {
      expect(reads.keyed).toEqual(["08:05"]);
    });

    test("in an organization, a change in one member account is read in that account alone, each account waits on its own last read, and every account is read when its day is up (#12625)", () => {
      expect(reads.organization).toEqual([
        // The payments account's 09:00 change: that account alone.
        `10:05 ${PAYMENTS}`,
        // Its 13:00 change, its last read 4 hours old, with the sandbox's 13:30 one.
        `14:05 ${PAYMENTS} ${SANDBOX}`,
        // Its 15:00 change waits for its 14:05 read to be 3 hours old.
        `17:05 ${PAYMENTS}`,
        // A read of some accounts is never the day's: every account, once a day.
        "23:05 every account",
      ]);
    });

    test("the change log names each account once, with its newest change that counts, to the millisecond", () => {
      // At 06:05 the policies account's newest is 05:45; the refused call and auto scaling are not there.
      const atSix: Array<JSONObject> = answers[6]!;

      expect(
        atSix.map((row: JSONObject): string => {
          return `${String(row["cloudProvider"])} ${String(
            row["cloudAccountId"],
          )} ${clock(new Date(Number(row["changedAtInMs"])))}`;
        }),
      ).toEqual(["aws 222222222222 05:45"]);
      expect(atSix[0]!["projectId"]).toBe(PROJECT_ID.toString());

      // At 08:05 the other project's key change is there too.
      expect(
        answers[8]!
          .map((row: JSONObject): string => {
            return `${String(row["cloudAccountId"])} ${clock(
              new Date(Number(row["changedAtInMs"])),
            )}`;
          })
          .sort(),
      ).toEqual(["222222222222 05:45", "444444444444 07:00"]);
    });

    test("the whole day takes eleven reads of the six connections", () => {
      expect(
        NAMES.reduce((total: number, name: ConnectionName): number => {
          return total + reads[name].length;
        }, 0),
      ).toBe(11);
    });
  },
);
