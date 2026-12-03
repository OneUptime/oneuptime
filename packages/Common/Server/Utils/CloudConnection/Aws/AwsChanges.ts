import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { CloudConnectionFailureKind } from "../../../../Types/CloudConnection/CloudConnectionTest";
import { JSONObject } from "../../../../Types/JSON";
import {
  readArray,
  readObject,
  readText,
} from "../../LlmObservability/LlmProviderHttp";
import LlmProviderError from "../../LlmObservability/LlmProviderError";
import {
  AwsCallerSession,
  CloudAuditRecord,
  CloudChange,
  CloudConnectorCallOptions,
  CloudReadBudget,
} from "../CloudConnectorTypes";
import { AwsCredentials, awsErrorCodeOf, sendAwsRequest } from "./AwsApi";
import {
  couldBeOneUptimeAwsSession,
  readAwsCallerSessionOfRecord,
} from "./OneUptimeAwsSessions";
import { describeAwsHealthEventType } from "../../../../Utils/Telemetry/CloudChangeTitle";

/*
 * WHAT CHANGED IN AN AWS ACCOUNT, AND WHAT AWS SAYS ABOUT ITS HEALTH.
 *
 *   CloudTrail LookupEvents (AWS JSON 1.1, target
 *   com.amazonaws.cloudtrail.v20131101.CloudTrail_20131101.LookupEvents):
 *     { LookupAttributes: [{ AttributeKey: "ReadOnly", AttributeValue:
 *       "false" }], StartTime, EndTime, MaxResults: 50, NextToken }
 *     -> { Events: [{ EventId, EventName, EventSource, EventTime, Username,
 *          Resources: [{ ResourceType, ResourceName }], CloudTrailEvent }],
 *          NextToken }
 *   The account's management events of the last 90 days, per Region, free.
 *   Only events that change something are asked for, and the ones that are
 *   machinery rather than a change - signing in, assuming a role, an ECS
 *   agent reporting a task's state - are left out (isAwsChangeNoise). Of
 *   CloudTrailEvent only the error code, the Region and who called
 *   (userIdentity.arn) are read - and, when the caller could be
 *   OneUptime's own session, the key it signed with and where its session
 *   came from (OneUptimeAwsSessions), for a change of who may restore a
 *   snapshot, whether it added anyone (readSnapshotSharingGrant), and for a
 *   DynamoDB UpdateTable, whether it changed the table's key, deletion
 *   protection, replicas or stream (readTableUpdatePosture): each a yes or
 *   no, never which accounts or settings. Its request parameters can carry
 *   anything, and are never kept - unless the project's Security Events
 *   read the account's audit log (Cloud audit logs, keepAuditRecords): then
 *   each event's CloudTrailEvent is handed back whole, sign-ins too, for
 *   the CloudTrail parser to judge.
 *
 *   AWS Health DescribeEvents (AWS JSON 1.1, target
 *   AWSHealth_20160804.DescribeEvents, in the partition's home Region), and
 *   DescribeEventDetails for each event's own words. It answers only an
 *   account on a Business, Enterprise On-Ramp or Enterprise Support plan;
 *   any other answers SubscriptionRequiredException, and the connection
 *   asks again a day later.
 */

const PROVIDER_TITLE: string = "AWS";
const CLOUDTRAIL_TARGET: string =
  "com.amazonaws.cloudtrail.v20131101.CloudTrail_20131101.LookupEvents";
const HEALTH_EVENTS_TARGET: string = "AWSHealth_20160804.DescribeEvents";
const HEALTH_DETAILS_TARGET: string = "AWSHealth_20160804.DescribeEventDetails";
// Pages of one Region's events per read at most: 250 changes.
export const AWS_CHANGE_MAX_PAGES: number = 5;
const HEALTH_MAX_PAGES: number = 3;

/*
 * Events that are machinery, not a change worth naming next to an
 * incident: by service, or by service and operation.
 */
const NOISY_SOURCES: ReadonlyArray<string> = [
  "sts.amazonaws.com",
  "signin.amazonaws.com",
  "sso.amazonaws.com",
  "kms.amazonaws.com",
  "notifications.amazonaws.com",
  "health.amazonaws.com",
  "cloudshell.amazonaws.com",
];

const NOISY_OPERATIONS: ReadonlyArray<string> = [
  "ecs:SubmitTaskStateChange",
  "ecs:SubmitContainerStateChange",
  "ecs:SubmitAttachmentStateChanges",
  "ecs:RegisterContainerInstance",
  "ssm:UpdateInstanceInformation",
  "ssm:UpdateInstanceAssociationStatus",
  "logs:CreateLogStream",
  "logs:CreateLogGroup",
  "logs:PutRetentionPolicy",
  "ec2:CreateNetworkInterface",
  "ec2:DeleteNetworkInterface",
  "ec2:AttachNetworkInterface",
  "ec2:DetachNetworkInterface",
  "ec2:CreateTags",
  "ec2:DeleteTags",
  "cloudtrail:LookupEvents",
];

// "ec2.amazonaws.com" + "RunInstances" -> "ec2:RunInstances".
export function awsOperationOf(eventSource: string, eventName: string): string {
  const service: string = eventSource.split(".")[0] || eventSource;
  return `${service}:${eventName}`;
}

export function isAwsChangeNoise(
  eventSource: string,
  eventName: string,
): boolean {
  return (
    NOISY_SOURCES.includes(eventSource.toLowerCase()) ||
    NOISY_OPERATIONS.includes(awsOperationOf(eventSource, eventName))
  );
}

// A CloudTrailEvent document, for its error code; {} when unreadable.
export function parseTrailEvent(value: unknown): JSONObject {
  if (typeof value !== "string" || !value.trim().startsWith("{")) {
    return {};
  }

  try {
    const parsed: unknown = JSON.parse(value);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as JSONObject)
      : {};
  } catch {
    return {};
  }
}

// The CloudTrail events that change who may restore a snapshot: a DB snapshot's, an Aurora cluster snapshot's.
export const AWS_SNAPSHOT_SHARING_EVENTS: ReadonlyArray<string> = [
  "ModifyDBSnapshotAttribute",
  "ModifyDBClusterSnapshotAttribute",
];

// A field of the request's parameters, whatever the case of its name.
function parameterOf(parameters: JSONObject, name: string): unknown {
  const wanted: string = name.toLowerCase();
  const key: string | undefined = Object.keys(parameters).find(
    (candidate: string): boolean => {
      return candidate.toLowerCase() === wanted;
    },
  );

  return key === undefined ? undefined : parameters[key];
}

// How many values a list of the request names; null when it names none at all.
function countValues(value: unknown): number | null {
  if (value === undefined || value === null) {
    return null;
  }

  const values: Array<unknown> = Array.isArray(value) ? value : [value];

  return values.filter((item: unknown): boolean => {
    return typeof item === "string" && item.trim().length > 0;
  }).length;
}

/*
 * WHICH WAY A SNAPSHOT'S SHARING WENT (#10428). Sharing a snapshot and
 * stopping sharing it are one call, ModifyDBSnapshotAttribute (or its
 * Aurora cluster twin), naming accounts to add (valuesToAdd) or to remove
 * (valuesToRemove) - and closing an exposure, as Data Security's Revoke
 * sharing does, read like opening one. Read from the request: true when it
 * named any account to add ("all" makes the snapshot public), false when
 * it named accounts to remove and none to add, undefined when the record
 * does not say - no parameters, neither list, or an attribute other than
 * restore. A yes or no: the accounts themselves are never kept.
 */
export function readSnapshotSharingGrant(data: {
  eventSource: string;
  eventName: string;
  trail: JSONObject;
}): boolean | undefined {
  if (
    data.eventSource.toLowerCase() !== "rds.amazonaws.com" ||
    !AWS_SNAPSHOT_SHARING_EVENTS.includes(data.eventName)
  ) {
    return undefined;
  }

  const parameters: JSONObject = readObject(data.trail["requestParameters"]);
  const attributeName: string = readText(
    parameterOf(parameters, "attributeName"),
  );

  if (attributeName && attributeName.toLowerCase() !== "restore") {
    return undefined;
  }

  const added: number | null = countValues(
    parameterOf(parameters, "valuesToAdd"),
  );
  const removed: number | null = countValues(
    parameterOf(parameters, "valuesToRemove"),
  );

  if ((added || 0) > 0) {
    return true;
  }

  return (removed || 0) > 0 ? false : undefined;
}

// The DynamoDB call that changes a table, whatever of it it changes.
export const AWS_TABLE_UPDATE_EVENT: string = "UpdateTable";

/*
 * The parameters of an UpdateTable that change what Data Security reads of
 * the table: whose key encrypts it, its deletion protection and the Regions
 * it is copied to - and its stream, which hands every write to whoever
 * reads it.
 */
export const AWS_TABLE_POSTURE_PARAMETERS: ReadonlyArray<string> = [
  "SSESpecification",
  "DeletionProtectionEnabled",
  "ReplicaUpdates",
  "StreamSpecification",
];

/*
 * WHETHER AN UPDATETABLE CHANGED A TABLE'S POSTURE (#12357). DynamoDB auto
 * scaling calls UpdateTable all day to move a table's or an index's
 * provisioned throughput, and a pipeline calls it to change a billing mode
 * or an index: none of which Data Security reads, though each made every
 * data-security connection of the project due for a read of the whole
 * connection. Read from the request: true when it names any of
 * AWS_TABLE_POSTURE_PARAMETERS (CloudTrail writes them with a lower-case
 * first letter, sSESpecification), false when it names none of them,
 * undefined when the record has no parameters to say - and a change that
 * does not say is read as one that may have. A yes or no: the settings
 * themselves are never kept.
 */
export function readTableUpdatePosture(data: {
  eventSource: string;
  eventName: string;
  trail: JSONObject;
}): boolean | undefined {
  if (
    data.eventSource.toLowerCase() !== "dynamodb.amazonaws.com" ||
    data.eventName !== AWS_TABLE_UPDATE_EVENT
  ) {
    return undefined;
  }

  const parameters: JSONObject = readObject(data.trail["requestParameters"]);

  if (Object.keys(parameters).length === 0) {
    return undefined;
  }

  return AWS_TABLE_POSTURE_PARAMETERS.some((name: string): boolean => {
    const value: unknown = parameterOf(parameters, name);

    return value !== undefined && value !== null;
  });
}

// One CloudTrail event as a change, or null for machinery.
export function readAwsTrailEvent(data: {
  event: JSONObject;
  accountId: string;
  region: string;
}): CloudChange | null {
  const eventId: string = readText(data.event["EventId"]);
  const eventName: string = readText(data.event["EventName"]);
  const eventSource: string = readText(data.event["EventSource"]);
  const seconds: unknown = data.event["EventTime"];
  const time: Date =
    typeof seconds === "number"
      ? new Date(seconds * 1000)
      : new Date(readText(seconds));

  if (
    !eventId ||
    !eventName ||
    Number.isNaN(time.getTime()) ||
    isAwsChangeNoise(eventSource, eventName)
  ) {
    return null;
  }

  const trail: JSONObject = parseTrailEvent(data.event["CloudTrailEvent"]);
  // Who signed the call, kept only when it could be OneUptime's own session.
  const session: AwsCallerSession = readAwsCallerSessionOfRecord(trail);
  const grantsAccess: boolean | undefined = readSnapshotSharingGrant({
    eventSource,
    eventName,
    trail,
  });
  const changesPosture: boolean | undefined = readTableUpdatePosture({
    eventSource,
    eventName,
    trail,
  });

  return {
    kind: "change",
    provider: CloudProvider.AWS,
    accountId: data.accountId,
    region: readText(trail["awsRegion"]) || data.region,
    time,
    eventId,
    operation: awsOperationOf(eventSource, eventName),
    actor: readText(data.event["Username"]),
    actorIdentity:
      readText(readObject(trail["userIdentity"])["arn"]) || undefined,
    ...(couldBeOneUptimeAwsSession(session) ? { actorSession: session } : {}),
    ...(grantsAccess !== undefined ? { grantsAccess } : {}),
    ...(changesPosture !== undefined ? { changesPosture } : {}),
    resources: readArray(data.event["Resources"])
      .map((raw: unknown) => {
        const resource: JSONObject = readObject(raw);
        return {
          id: readText(resource["ResourceName"]),
          type: readText(resource["ResourceType"]) || undefined,
        };
      })
      .filter((resource: { id: string }): boolean => {
        return resource.id.length > 0;
      }),
    failed: Boolean(readText(trail["errorCode"])),
  };
}

// One Region's write events in [start, end), newest first as AWS lists them.
export async function lookupAwsChanges(data: {
  credentials: AwsCredentials;
  accountId: string;
  region: string;
  start: Date;
  end: Date;
  options: CloudConnectorCallOptions;
  budget: CloudReadBudget;
  // Also hand back each event's CloudTrail record (CloudAuditRecord).
  keepAuditRecords?: boolean | undefined;
}): Promise<{
  changes: Array<CloudChange>;
  complete: boolean;
  auditRecords: Array<CloudAuditRecord>;
}> {
  const changes: Array<CloudChange> = [];
  const auditRecords: Array<CloudAuditRecord> = [];
  let token: string = "";

  for (let page: number = 0; page < AWS_CHANGE_MAX_PAGES; page++) {
    const body: JSONObject = {
      LookupAttributes: [{ AttributeKey: "ReadOnly", AttributeValue: "false" }],
      StartTime: Math.floor(data.start.getTime() / 1000),
      EndTime: Math.ceil(data.end.getTime() / 1000),
      MaxResults: 50,
    };

    if (token) {
      body["NextToken"] = token;
    }

    const answer: { json: JSONObject } = await sendAwsRequest({
      transport: data.options.transport,
      credentials: data.credentials,
      service: "cloudtrail",
      region: data.region,
      target: CLOUDTRAIL_TARGET,
      jsonVersion: "1.1",
      body,
      step: `activity request in ${data.region}`,
      providerTitle: PROVIDER_TITLE,
      now: data.options.now,
      timeoutInMs: data.options.requestTimeoutInMs,
      sleep: data.options.sleep,
      budget: data.budget,
    });

    for (const raw of readArray(answer.json["Events"])) {
      const event: JSONObject = readObject(raw);
      const change: CloudChange | null = readAwsTrailEvent({
        event,
        accountId: data.accountId,
        region: data.region,
      });

      if (change) {
        changes.push(change);
      }

      if (data.keepAuditRecords) {
        const record: JSONObject = parseTrailEvent(event["CloudTrailEvent"]);

        if (readText(record["eventID"])) {
          auditRecords.push({ accountId: data.accountId, record });
        }
      }
    }

    const next: string = readText(answer.json["NextToken"]);

    if (!next || next === token) {
      return { changes, complete: true, auditRecords };
    }

    token = next;
  }

  return { changes, complete: false, auditRecords };
}

/*
 * AWS Health's event codes read as words: "AWS_EC2_OPERATIONAL_ISSUE" ->
 * "EC2 operational issue". The words are written beside the title's reader
 * (Utils/Telemetry/CloudChangeTitle), which words the kind of event in a
 * reader's language from the code kept as the operation.
 */
export { describeAwsHealthEventType };

/*
 * The account's health events updated since `start`: issues, scheduled
 * changes and investigations - not the billing and account notices AWS
 * sends the same way. Each status an event reaches is a change of its own.
 * Null when the account's support plan does not include the Health API.
 */
export async function readAwsHealthEvents(data: {
  credentials: AwsCredentials;
  accountId: string;
  // The partition's home Region, where AWS Health answers: us-east-1 when absent.
  region?: string | undefined;
  start: Date;
  options: CloudConnectorCallOptions;
  budget: CloudReadBudget;
}): Promise<Array<CloudChange> | null> {
  const healthRegion: string = data.region || "us-east-1";
  const events: Array<JSONObject> = [];
  let token: string = "";

  try {
    for (let page: number = 0; page < HEALTH_MAX_PAGES; page++) {
      const body: JSONObject = {
        filter: {
          lastUpdatedTimes: [{ from: Math.floor(data.start.getTime() / 1000) }],
          eventTypeCategories: ["issue", "scheduledChange", "investigation"],
        },
        maxResults: 100,
      };

      if (token) {
        body["nextToken"] = token;
      }

      const answer: { json: JSONObject } = await sendAwsRequest({
        transport: data.options.transport,
        credentials: data.credentials,
        service: "health",
        region: healthRegion,
        target: HEALTH_EVENTS_TARGET,
        jsonVersion: "1.1",
        body,
        step: "health events request",
        providerTitle: PROVIDER_TITLE,
        now: data.options.now,
        timeoutInMs: data.options.requestTimeoutInMs,
        sleep: data.options.sleep,
        budget: data.budget,
      });

      for (const raw of readArray(answer.json["events"])) {
        events.push(readObject(raw));
      }

      const next: string = readText(answer.json["nextToken"]);

      if (!next || next === token) {
        break;
      }

      token = next;
    }
  } catch (error) {
    if (
      error instanceof LlmProviderError &&
      awsErrorCodeOf(error.responseBody || "") ===
        "SubscriptionRequiredException"
    ) {
      return null;
    }

    throw error;
  }

  // Each event's own words, ten at a time.
  const descriptions: Map<string, string> = new Map();

  for (let start: number = 0; start < events.length; start += 10) {
    const arns: Array<string> = events
      .slice(start, start + 10)
      .map((event: JSONObject): string => {
        return readText(event["arn"]);
      })
      .filter((arn: string): boolean => {
        return arn.length > 0;
      });

    if (arns.length === 0 || data.budget.isSpent()) {
      continue;
    }

    try {
      const answer: { json: JSONObject } = await sendAwsRequest({
        transport: data.options.transport,
        credentials: data.credentials,
        service: "health",
        region: healthRegion,
        target: HEALTH_DETAILS_TARGET,
        jsonVersion: "1.1",
        body: { eventArns: arns },
        step: "health event details request",
        providerTitle: PROVIDER_TITLE,
        now: data.options.now,
        timeoutInMs: data.options.requestTimeoutInMs,
        sleep: data.options.sleep,
        budget: data.budget,
      });

      for (const raw of readArray(answer.json["successfulSet"])) {
        const detail: JSONObject = readObject(raw);
        const arn: string = readText(readObject(detail["event"])["arn"]);
        const description: string = readText(
          readObject(detail["eventDescription"])["latestDescription"],
        );

        if (arn && description) {
          descriptions.set(arn, description);
        }
      }
    } catch (error) {
      if (
        error instanceof LlmProviderError &&
        error.kind === CloudConnectionFailureKind.Authentication
      ) {
        throw error;
      }
    }
  }

  return events
    .map((event: JSONObject): CloudChange | null => {
      const arn: string = readText(event["arn"]);
      const status: string = readText(event["statusCode"]);
      const updated: unknown = event["lastUpdatedTime"];
      const time: Date =
        typeof updated === "number"
          ? new Date(updated * 1000)
          : new Date(readText(updated));
      const code: string = readText(event["eventTypeCode"]);

      if (!arn || Number.isNaN(time.getTime())) {
        return null;
      }

      return {
        kind: "health",
        provider: CloudProvider.AWS,
        accountId: data.accountId,
        region:
          readText(event["region"]) === "global"
            ? ""
            : readText(event["region"]),
        time,
        eventId: `${arn}|${status}|${time.toISOString()}`,
        operation: code,
        actor: "",
        resources: [],
        failed: false,
        title: `AWS Health: ${describeAwsHealthEventType(code)}${
          status ? ` (${status})` : ""
        }`,
        description: descriptions.get(arn),
      };
    })
    .filter((change: CloudChange | null): boolean => {
      return change !== null;
    }) as Array<CloudChange>;
}
