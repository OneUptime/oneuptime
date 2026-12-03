import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import ChangeEvent from "../../../../Models/AnalyticsModels/ChangeEvent";
import ClickhouseDatabase from "../../../../Server/Infrastructure/ClickhouseDatabase";
import { getClickhouseDatabaseName } from "../../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { readAwsTrailEvent } from "../../../../Server/Utils/CloudConnection/Aws/AwsChanges";
import { buildCloudChangeEntry } from "../../../../Server/Utils/CloudConnection/CloudChangeRecorder";
import { CloudChange } from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import {
  buildPostureChangeStatement,
  PostureChange,
  readPostureChange,
} from "../../../../Server/Utils/DataSecurity/DataSecurityChangeSignals";
import {
  buildChangeEventDbRow,
  DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
} from "../../../../Server/Utils/Telemetry/ChangeEventRow";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * THE CLOUD CHANGES DATA SECURITY WRITES SECURITY EVENTS ABOUT, READ FROM
 * A REAL CLICKHOUSE (#12597).
 *
 * DynamoDB auto scaling calls UpdateTable all day to move a table's
 * throughput, and the change signals lane read each call: a sensitive
 * table under auto scaling had a Security Event written about it for
 * every one, counted toward its risk, and the calls took the run's limit
 * ahead of real changes. The change lane says whether an UpdateTable
 * changed what Data Security reads of the table
 * (oneuptime.cloud.changes_posture, #12357), and the lane's statement now
 * leaves out the ones that say they did not.
 *
 * Here the rows are written as the change lane writes them - from the
 * CloudTrail record (readAwsTrailEvent) through the change
 * (buildCloudChangeEntry) to the row (buildChangeEventDbRow) - and the
 * lane's own statement (buildPostureChangeStatement) is sent to the
 * server:
 *
 *   - auto scaling's UpdateTable is not read;
 *   - an UpdateTable that gave the table a key, or turned its deletion
 *     protection off, is; so is one whose record has no parameters to say;
 *   - a bucket policy change, which says nothing of it, is read as before;
 *   - another project's change, and a change of another operation, are
 *     not, as before.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `data_security_signals_${process.pid}_${Date.now()}`;
// The database the product's statements name, swapped for this suite's own.
const defaultDatabase: string = getClickhouseDatabaseName();

const MINUTE: number = 60 * 1000;
const ACCOUNT_ID: string = "123456789012";

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012597",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012598",
);

// The run reads what arrived in the last hour; the changes came in its middle.
const NOW: Date = new Date(Math.floor(Date.now() / MINUTE) * MINUTE);
const SINCE: Date = new Date(NOW.getTime() - 60 * MINUTE);

type ChangeName =
  | "autoScaling"
  | "newKey"
  | "protectionOff"
  | "noParameters"
  | "bucketPolicy"
  | "otherProject"
  | "otherOperation";

let client: ClickHouseClient;

// The change lane's row of one CloudTrail record, written a few minutes after the call.
function rowOf(data: {
  name: ChangeName;
  projectId?: ObjectID | undefined;
  minutesAgo: number;
  eventSource: string;
  eventName: string;
  requestParameters?: JSONObject | undefined;
  resource: { type: string; name: string };
  byAutoScaling?: boolean | undefined;
}): JSONObject {
  const time: Date = new Date(NOW.getTime() - data.minutesAgo * MINUTE);

  const record: JSONObject = {
    eventVersion: "1.09",
    userIdentity: data.byAutoScaling
      ? {
          type: "AssumedRole",
          arn: `arn:aws:sts::${ACCOUNT_ID}:assumed-role/AWSServiceRoleForApplicationAutoScaling_DynamoDBTable/AutoScaling`,
          invokedBy: "dynamodb.application-autoscaling.amazonaws.com",
        }
      : {
          type: "IAMUser",
          arn: `arn:aws:iam::${ACCOUNT_ID}:user/alice`,
          userName: "alice",
        },
    eventTime: time.toISOString().replace(/\.\d{3}Z$/, "Z"),
    eventSource: data.eventSource,
    eventName: data.eventName,
    awsRegion: "eu-west-1",
    eventID: data.name,
    readOnly: false,
    eventType: "AwsApiCall",
    managementEvent: true,
    recipientAccountId: ACCOUNT_ID,
    ...(data.requestParameters
      ? { requestParameters: data.requestParameters }
      : {}),
  };
  const change: CloudChange = readAwsTrailEvent({
    event: {
      EventId: data.name,
      EventName: data.eventName,
      ReadOnly: "false",
      EventTime: time.getTime() / 1000,
      EventSource: data.eventSource,
      Username: data.byAutoScaling ? "AutoScaling" : "alice",
      Resources: [
        { ResourceType: data.resource.type, ResourceName: data.resource.name },
      ],
      CloudTrailEvent: JSON.stringify(record),
    },
    accountId: ACCOUNT_ID,
    region: "eu-west-1",
  })!;
  const clock: jest.SpyInstance = jest
    .spyOn(OneUptimeDate, "getCurrentDate")
    .mockImplementation(() => {
      return new Date(time.getTime() + 5 * MINUTE);
    });

  try {
    return buildChangeEventDbRow({
      parsed: buildCloudChangeEntry({
        change,
        resource: null,
        accountRecordId: null,
      }),
      projectId: data.projectId || PROJECT_ID,
      serviceMetadata: null,
      retentionDays: DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
    });
  } finally {
    clock.mockRestore();
  }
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

integration(
  "the cloud changes Data Security writes Security Events about, in a real ClickHouse",
  () => {
    let read: Array<PostureChange> = [];
    let rows: Array<JSONObject> = [];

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

      const table: { type: string; name: string } = {
        type: "AWS::DynamoDB::Table",
        name: "cards",
      };
      const bucket: { type: string; name: string } = {
        type: "AWS::S3::Bucket",
        name: "card-exports",
      };

      rows = [
        rowOf({
          name: "autoScaling",
          minutesAgo: 40,
          eventSource: "dynamodb.amazonaws.com",
          eventName: "UpdateTable",
          byAutoScaling: true,
          requestParameters: {
            tableName: "cards",
            provisionedThroughput: {
              readCapacityUnits: 220,
              writeCapacityUnits: 40,
            },
          },
          resource: table,
        }),
        rowOf({
          name: "newKey",
          minutesAgo: 35,
          eventSource: "dynamodb.amazonaws.com",
          eventName: "UpdateTable",
          requestParameters: {
            tableName: "cards",
            sSESpecification: { enabled: true, sSEType: "KMS" },
          },
          resource: table,
        }),
        rowOf({
          name: "protectionOff",
          minutesAgo: 30,
          eventSource: "dynamodb.amazonaws.com",
          eventName: "UpdateTable",
          requestParameters: {
            tableName: "cards",
            deletionProtectionEnabled: false,
          },
          resource: table,
        }),
        rowOf({
          name: "noParameters",
          minutesAgo: 25,
          eventSource: "dynamodb.amazonaws.com",
          eventName: "UpdateTable",
          resource: table,
        }),
        rowOf({
          name: "bucketPolicy",
          minutesAgo: 20,
          eventSource: "s3.amazonaws.com",
          eventName: "PutBucketPolicy",
          requestParameters: { bucketName: "card-exports", policy: "{}" },
          resource: bucket,
        }),
        rowOf({
          name: "otherProject",
          projectId: OTHER_PROJECT_ID,
          minutesAgo: 20,
          eventSource: "s3.amazonaws.com",
          eventName: "PutBucketPolicy",
          requestParameters: { bucketName: "card-exports", policy: "{}" },
          resource: bucket,
        }),
        rowOf({
          name: "otherOperation",
          minutesAgo: 15,
          eventSource: "ec2.amazonaws.com",
          eventName: "RunInstances",
          requestParameters: { instanceType: "m7g.large" },
          resource: { type: "AWS::EC2::Instance", name: "i-0abc" },
        }),
      ];

      await client.insert({
        table: `${database}.${model.tableName}`,
        format: "JSONEachRow",
        values: rows,
      });

      read = (
        await run(
          buildPostureChangeStatement({ projectId: PROJECT_ID, since: SINCE }),
        )
      )
        .map(readPostureChange)
        .filter((change: PostureChange | null): change is PostureChange => {
          return change !== null;
        });
    });

    afterAll(async (): Promise<void> => {
      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
        await client.close();
      }

      jest.restoreAllMocks();
    });

    test("the change lane wrote each UpdateTable's answer, and none for the bucket policy", () => {
      expect(
        rows.map((row: JSONObject): string => {
          return String(
            (row["attributes"] as JSONObject)[
              "oneuptime.cloud.changes_posture"
            ] ?? "-",
          );
        }),
      ).toEqual(["false", "true", "true", "-", "-", "-", "-"]);
    });

    test("auto scaling's UpdateTable is not read; every change that may have changed the table, and the bucket's, is, in the order they arrived", () => {
      expect(
        read.map((change: PostureChange): string => {
          return change.eventId;
        }),
      ).toEqual(["newKey", "protectionOff", "noParameters", "bucketPolicy"]);
    });

    test("what is read is read whole", () => {
      const key: PostureChange = read[0]!;

      expect(key.operation).toBe("dynamodb:UpdateTable");
      expect(key.accountId).toBe(ACCOUNT_ID);
      expect(key.providerResourceId).toBe("cards");
      expect(key.actor).toBe("alice");
      expect(key.failed).toBe(false);
      expect(read[3]!.operation).toBe("s3:PutBucketPolicy");
    });
  },
);
