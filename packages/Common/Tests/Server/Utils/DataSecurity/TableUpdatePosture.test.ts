import { describe, expect, test } from "@jest/globals";
import {
  AWS_TABLE_POSTURE_PARAMETERS,
  readAwsTrailEvent,
  readTableUpdatePosture,
} from "../../../../Server/Utils/CloudConnection/Aws/AwsChanges";
import { buildCloudChangeEntry } from "../../../../Server/Utils/CloudConnection/CloudChangeRecorder";
import { CloudChange } from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import { POSTURE_CHANGING_OPERATIONS } from "../../../../Server/Utils/DataSecurity/DataSecurityRunner";
import { JSONObject } from "../../../../Types/JSON";
import { ChangeEventAttribute } from "../../../../Utils/Telemetry/ChangeEventFields";

/*
 * A DYNAMODB UPDATETABLE SAYS WHETHER IT CHANGED WHAT DATA SECURITY READS
 * (#12357). Auto scaling calls UpdateTable all day to move a table's or an
 * index's provisioned throughput, and each call made every data-security
 * connection of the project due for a read of the whole connection: an
 * account under auto scaling was read every hour. The change lane now reads
 * from the call's request whether it named the table's key, deletion
 * protection, replicas or stream, and keeps a yes or no on the change
 * event (oneuptime.cloud.changes_posture), which the read's schedule leaves
 * the noes out by. Here:
 *
 *   - each kind of request, as CloudTrail records it, and the answer;
 *   - only a DynamoDB UpdateTable is read for it;
 *   - the change event keeps "true", "false" or nothing, and never a
 *     setting the request named.
 */

const ACCOUNT_ID: string = "123456789012";
const TABLE: string = "orders";
const TABLE_ARN: string = `arn:aws:dynamodb:eu-west-1:${ACCOUNT_ID}:table/${TABLE}`;
const KEY_ARN: string = `arn:aws:kms:eu-west-1:${ACCOUNT_ID}:key/2f1c6a52-7d7e-4c43-9a83-1b2b0d1f9d10`;

/*
 * A CloudTrail record of an UpdateTable, as its CloudTrailEvent holds it:
 * request parameters with a lower-case first letter, as CloudTrail writes
 * DynamoDB's.
 */
function updateTableRecord(data: {
  requestParameters?: JSONObject | null | undefined;
  eventName?: string | undefined;
  eventSource?: string | undefined;
  errorCode?: string | undefined;
  byAutoScaling?: boolean | undefined;
}): JSONObject {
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
    eventTime: "2026-11-20T10:20:00Z",
    eventSource: data.eventSource || "dynamodb.amazonaws.com",
    eventName: data.eventName || "UpdateTable",
    awsRegion: "eu-west-1",
    eventID: "7c4d2a10-4b0e-4f7e-9d6e-2b9f0c1d8e01",
    readOnly: false,
    eventType: "AwsApiCall",
    managementEvent: true,
    recipientAccountId: ACCOUNT_ID,
  };

  if (data.requestParameters !== undefined) {
    record["requestParameters"] = data.requestParameters;
  }

  if (data.errorCode) {
    record["errorCode"] = data.errorCode;
  }

  return record;
}

// The record as LookupEvents lists it, the record itself inside.
function lookupEventOf(record: JSONObject): JSONObject {
  return {
    EventId: record["eventID"],
    EventName: record["eventName"],
    ReadOnly: "false",
    EventTime: new Date(String(record["eventTime"])).getTime() / 1000,
    EventSource: record["eventSource"],
    Username: "alice",
    Resources: [{ ResourceType: "AWS::DynamoDB::Table", ResourceName: TABLE }],
    CloudTrailEvent: JSON.stringify(record),
  };
}

function changeOf(record: JSONObject): CloudChange {
  return readAwsTrailEvent({
    event: lookupEventOf(record),
    accountId: ACCOUNT_ID,
    region: "eu-west-1",
  })!;
}

function postureOf(requestParameters: JSONObject | null | undefined): unknown {
  return readTableUpdatePosture({
    eventSource: "dynamodb.amazonaws.com",
    eventName: "UpdateTable",
    trail: updateTableRecord({ requestParameters }),
  });
}

// What the change event keeps under oneuptime.cloud.changes_posture.
function keptOf(change: CloudChange): unknown {
  return (
    buildCloudChangeEntry({ change, resource: null, accountRecordId: null })
      .attributes as unknown as JSONObject
  )[ChangeEventAttribute.CloudChangesPosture];
}

describe("whether an UpdateTable changed what Data Security reads of the table", () => {
  test.each<[string, JSONObject, boolean]>([
    [
      "auto scaling moving the table's throughput",
      {
        tableName: TABLE,
        provisionedThroughput: {
          readCapacityUnits: 120,
          writeCapacityUnits: 40,
        },
      },
      false,
    ],
    [
      "auto scaling moving an index's throughput",
      {
        tableName: TABLE,
        globalSecondaryIndexUpdates: [
          {
            update: {
              indexName: "by-customer",
              provisionedThroughput: {
                readCapacityUnits: 80,
                writeCapacityUnits: 20,
              },
            },
          },
        ],
      },
      false,
    ],
    [
      "a pipeline switching to on-demand",
      { tableName: TABLE, billingMode: "PAY_PER_REQUEST" },
      false,
    ],
    [
      "a pipeline adding an index",
      {
        tableName: TABLE,
        attributeDefinitions: [
          { attributeName: "customerId", attributeType: "S" },
        ],
        globalSecondaryIndexUpdates: [
          {
            create: {
              indexName: "by-customer",
              keySchema: [{ attributeName: "customerId", keyType: "HASH" }],
              projection: { projectionType: "ALL" },
            },
          },
        ],
      },
      false,
    ],
    [
      "a table class and warm throughput",
      {
        tableName: TABLE,
        tableClass: "STANDARD_INFREQUENT_ACCESS",
        warmThroughput: { readUnitsPerSecond: 12000 },
      },
      false,
    ],
    [
      "a new encryption key",
      {
        tableName: TABLE,
        sSESpecification: {
          enabled: true,
          sSEType: "KMS",
          kMSMasterKeyId: KEY_ARN,
        },
      },
      true,
    ],
    [
      "the key in the API's own letters",
      { TableName: TABLE, SSESpecification: { Enabled: false } },
      true,
    ],
    [
      "deletion protection turned off",
      { tableName: TABLE, deletionProtectionEnabled: false },
      true,
    ],
    [
      "deletion protection turned on",
      { tableName: TABLE, deletionProtectionEnabled: true },
      true,
    ],
    [
      "a replica in another Region",
      {
        tableName: TABLE,
        replicaUpdates: [{ create: { regionName: "us-east-1" } }],
      },
      true,
    ],
    [
      "a stream turned on",
      {
        tableName: TABLE,
        streamSpecification: {
          streamEnabled: true,
          streamViewType: "NEW_AND_OLD_IMAGES",
        },
      },
      true,
    ],
    [
      "throughput and a key together",
      {
        tableName: TABLE,
        provisionedThroughput: { readCapacityUnits: 5, writeCapacityUnits: 5 },
        sSESpecification: { enabled: true },
      },
      true,
    ],
    ["the table's name alone", { tableName: TABLE }, false],
    [
      "a posture setting the log wrote as null",
      { tableName: TABLE, streamSpecification: null },
      false,
    ],
  ])("%s", (_case: string, parameters: JSONObject, expected: boolean): void => {
    expect(postureOf(parameters)).toBe(expected);
  });

  test("a record with no parameters to say is undefined, and read as one that may have changed it", () => {
    expect(postureOf(undefined)).toBeUndefined();
    expect(postureOf(null)).toBeUndefined();
    expect(postureOf({})).toBeUndefined();
  });

  test("names the parameters a read reads: the key, deletion protection, replicas and the stream", () => {
    expect([...AWS_TABLE_POSTURE_PARAMETERS].sort()).toEqual([
      "DeletionProtectionEnabled",
      "ReplicaUpdates",
      "SSESpecification",
      "StreamSpecification",
    ]);
  });

  test("only DynamoDB's UpdateTable is read for it", () => {
    const parameters: JSONObject = {
      tableName: TABLE,
      provisionedThroughput: { readCapacityUnits: 1, writeCapacityUnits: 1 },
    };

    expect(
      readTableUpdatePosture({
        eventSource: "dynamodb.amazonaws.com",
        eventName: "CreateTable",
        trail: updateTableRecord({ requestParameters: parameters }),
      }),
    ).toBeUndefined();
    expect(
      readTableUpdatePosture({
        eventSource: "dynamodb.amazonaws.com",
        eventName: "UpdateContinuousBackups",
        trail: updateTableRecord({ requestParameters: parameters }),
      }),
    ).toBeUndefined();
    expect(
      readTableUpdatePosture({
        eventSource: "rds.amazonaws.com",
        eventName: "UpdateTable",
        trail: updateTableRecord({ requestParameters: parameters }),
      }),
    ).toBeUndefined();
    // The operation the read's schedule watches is the one read here.
    expect(POSTURE_CHANGING_OPERATIONS).toContain("dynamodb:UpdateTable");
  });
});

describe("the change a CloudTrail record of an UpdateTable makes", () => {
  test("auto scaling's says it changed nothing a read reads; a new key's says it did", () => {
    const scaled: CloudChange = changeOf(
      updateTableRecord({
        byAutoScaling: true,
        requestParameters: {
          tableName: TABLE,
          provisionedThroughput: {
            readCapacityUnits: 120,
            writeCapacityUnits: 40,
          },
        },
      }),
    );
    const keyed: CloudChange = changeOf(
      updateTableRecord({
        requestParameters: {
          tableName: TABLE,
          sSESpecification: { enabled: true, kMSMasterKeyId: KEY_ARN },
        },
      }),
    );

    expect(scaled.operation).toBe("dynamodb:UpdateTable");
    expect(scaled.changesPosture).toBe(false);
    expect(keyed.changesPosture).toBe(true);
    expect(keyed.failed).toBe(false);
  });

  test("a record without parameters, and every other call, says nothing", () => {
    expect("changesPosture" in changeOf(updateTableRecord({}))).toBe(false);
    expect(
      "changesPosture" in
        changeOf(
          updateTableRecord({
            eventSource: "s3.amazonaws.com",
            eventName: "PutBucketPolicy",
            requestParameters: { bucketName: "exports" },
          }),
        ),
    ).toBe(false);
  });

  test("the change keeps a yes or no, never a setting the request named", () => {
    const change: CloudChange = changeOf(
      updateTableRecord({
        requestParameters: {
          tableName: TABLE,
          sSESpecification: { enabled: true, kMSMasterKeyId: KEY_ARN },
          replicaUpdates: [{ create: { regionName: "us-east-1" } }],
        },
      }),
    );
    const kept: string = JSON.stringify({
      change,
      entry: buildCloudChangeEntry({
        change,
        resource: null,
        accountRecordId: null,
      }),
    });

    expect(kept).not.toContain(KEY_ARN);
    expect(kept).not.toContain("us-east-1");
    expect(kept).not.toContain("sSESpecification");
  });

  test('the change event keeps "true", "false" or nothing under oneuptime.cloud.changes_posture', () => {
    expect(
      keptOf(
        changeOf(
          updateTableRecord({
            byAutoScaling: true,
            requestParameters: {
              tableName: TABLE,
              provisionedThroughput: {
                readCapacityUnits: 3,
                writeCapacityUnits: 3,
              },
            },
          }),
        ),
      ),
    ).toBe("false");
    expect(
      keptOf(
        changeOf(
          updateTableRecord({
            requestParameters: {
              tableName: TABLE,
              deletionProtectionEnabled: false,
            },
          }),
        ),
      ),
    ).toBe("true");
    expect(keptOf(changeOf(updateTableRecord({})))).toBeUndefined();
    expect(ChangeEventAttribute.CloudChangesPosture).toBe(
      "oneuptime.cloud.changes_posture",
    );
  });

  test("a refused UpdateTable is still read for it, and says it failed", () => {
    const refused: CloudChange = changeOf(
      updateTableRecord({
        errorCode: "AccessDenied",
        requestParameters: {
          tableName: TABLE,
          deletionProtectionEnabled: false,
        },
      }),
    );

    expect(refused.failed).toBe(true);
    expect(refused.changesPosture).toBe(true);
  });

  test("the record is held to the table the change names", () => {
    expect(
      changeOf(updateTableRecord({ requestParameters: { tableName: TABLE } }))
        .resources,
    ).toEqual([{ id: TABLE, type: "AWS::DynamoDB::Table" }]);
    expect(TABLE_ARN).toContain(`table/${TABLE}`);
  });
});
