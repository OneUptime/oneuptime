import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { CloudConnectionAwsRoleSetup } from "Common/Types/CloudConnection/CloudConnectionSetupCommands";
import {
  CloudConnectionFailureKind,
  CloudConnectionRegionCount,
  CloudConnectionTestResult,
  CloudConnectionTestStatus,
  CloudConnectionTypeCount,
} from "Common/Types/CloudConnection/CloudConnectionTest";
import { canCloudStream } from "Common/Types/CloudConnection/CloudStream";
import { readAzureCloudStreamState } from "Common/Types/CloudConnection/CloudStreamAzure";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL, DOCS_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * The calls Cloud > Connect makes besides the connections' CRUD: "Test
 * connection" (signs in and counts a little of what a read would find -
 * nothing is stored), "Read now" (queues a read of a saved connection) and
 * the AWS role setup (what the IAM role command is written from).
 *
 * The server answers a test with a CloudConnectionTestResult, a failed one
 * included: a refused credential is the test's answer, not a failed
 * request.
 */

export const CLOUD_CONNECTION_API_PATH: string = "/cloud-connection";

export function cloudConnectionDocsUrl(docsPath: string): URL {
  const relativePath: string = docsPath.startsWith("/docs")
    ? docsPath.slice("/docs".length)
    : docsPath;
  return URL.fromString(`${DOCS_URL.toString()}${relativePath}`);
}

const TEST_STATUSES: Array<CloudConnectionTestStatus> = [
  "pass",
  "warn",
  "fail",
];

function readCounts<T>(
  value: JSONValue | undefined,
  key: "type" | "region",
): Array<T> {
  if (!Array.isArray(value)) {
    return [];
  }

  const counts: Array<T> = [];

  for (const item of value) {
    if (!item || typeof item !== "object" || Array.isArray(item)) {
      continue;
    }

    const entry: JSONObject = item as JSONObject;
    const name: JSONValue | undefined = entry[key];
    const count: JSONValue | undefined = entry["count"];

    if (typeof name === "string" && typeof count === "number" && count > 0) {
      counts.push({ [key]: name, count } as unknown as T);
    }
  }

  return counts;
}

// The server's answer, read as the result it is - or a failure saying so.
export function readCloudConnectionTestResult(
  data: JSONObject | undefined,
): CloudConnectionTestResult {
  const status: unknown = data?.["status"];

  if (!data || !TEST_STATUSES.includes(status as CloudConnectionTestStatus)) {
    return {
      provider: "",
      status: "fail",
      message:
        "The server did not return a test result. Check the API logs and try again.",
      failureKind: CloudConnectionFailureKind.Other,
      durationMs: 0,
    };
  }

  const rawAccounts: JSONValue | undefined = data["accounts"];
  let accounts: Array<string> | undefined = undefined;

  if (Array.isArray(rawAccounts)) {
    accounts = [];

    for (const account of rawAccounts) {
      if (typeof account === "string") {
        accounts.push(account);
      }
    }
  }

  return {
    provider: typeof data["provider"] === "string" ? data["provider"] : "",
    status: status as CloudConnectionTestStatus,
    message: typeof data["message"] === "string" ? data["message"] : "",
    failureKind:
      typeof data["failureKind"] === "string"
        ? (data["failureKind"] as CloudConnectionFailureKind)
        : undefined,
    accounts,
    resourceCount:
      typeof data["resourceCount"] === "number"
        ? data["resourceCount"]
        : undefined,
    resourceTypes: readCounts<CloudConnectionTypeCount>(
      data["resourceTypes"],
      "type",
    ),
    regions: readCounts<CloudConnectionRegionCount>(data["regions"], "region"),
    isSample: data["isSample"] === true,
    durationMs: typeof data["durationMs"] === "number" ? data["durationMs"] : 0,
  };
}

/*
 * Tests a connection: { provider, config, secrets } for settings never
 * saved, or { connectionId, config?, secrets? } for a saved one (a secret
 * left empty keeps the stored one).
 */
export async function runCloudConnectionTest(
  body: JSONObject,
): Promise<CloudConnectionTestResult> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        `${CLOUD_CONNECTION_API_PATH}/test`,
      ),
      headers: ModelAPI.getCommonHeaders(),
      data: body,
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return readCloudConnectionTestResult(response.data);
}

// Queues a read of a saved, enabled connection now.
export async function readCloudConnectionNow(
  connectionId: ObjectID,
): Promise<void> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        `${CLOUD_CONNECTION_API_PATH}/${connectionId.toString()}/read-now`,
      ),
      headers: ModelAPI.getCommonHeaders(),
      data: {},
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }
}

/*
 * After Read now, the list watches the read itself: it asks every
 * READ_NOW_POLL_MS whether the connection's last read time has moved, and
 * gives up after READ_NOW_GIVE_UP_MS - a read stops at 6 minutes.
 */
export const READ_NOW_POLL_MS: number = 5 * 1000;
export const READ_NOW_GIVE_UP_MS: number = 7 * 60 * 1000;

// When a connection was last read, as a key that changes when a read ends.
export function getLastReadKey(
  value: Date | string | undefined | null,
): string {
  if (!value) {
    return "";
  }

  const time: number = new Date(value).getTime();

  return Number.isFinite(time) ? String(time) : String(value);
}

/*
 * Whether a read started when the connection's last read was `before`
 * (getLastReadKey) has ended. A connection that is gone has nothing left
 * to read.
 */
export async function hasCloudConnectionReadEnded(data: {
  connectionId: ObjectID;
  before: string;
}): Promise<boolean> {
  const connection: CloudConnection | null =
    await ModelAPI.getItem<CloudConnection>({
      modelType: CloudConnection,
      id: data.connectionId,
      select: { lastPulledAt: true },
    });

  if (!connection) {
    return true;
  }

  const now: string = getLastReadKey(connection.lastPulledAt);

  return Boolean(now) && now !== data.before;
}

/*
 * A new stream key for an AWS connection's Firehose streams, or a Google
 * Cloud connection's push subscription: the server answers it this once
 * and keeps only its SHA-256. The key it replaces keeps working until
 * previousKeyWorksUntil. A Google Cloud key comes with the service account
 * Pub/Sub must sign its pushes as.
 */
export interface CloudStreamKeyMade {
  streamKey: string;
  createdAt: Date;
  previousKeyWorksUntil: Date | null;
  pushServiceAccount: string | null;
}

// The answer read as the key it is; a failure when it holds none.
export function readCloudStreamKeyMade(
  data: JSONObject | undefined,
): CloudStreamKeyMade {
  const streamKey: unknown = data?.["streamKey"];
  const createdAt: Date = new Date(String(data?.["createdAt"] || ""));
  const until: unknown = data?.["previousKeyWorksUntil"];
  const pusher: unknown = data?.["pushServiceAccount"];

  if (typeof streamKey !== "string" || !streamKey) {
    throw new Error("The server did not return a stream key. Try again.");
  }

  return {
    streamKey,
    createdAt: Number.isFinite(createdAt.getTime()) ? createdAt : new Date(),
    previousKeyWorksUntil:
      typeof until === "string" && Number.isFinite(new Date(until).getTime())
        ? new Date(until)
        : null,
    pushServiceAccount: typeof pusher === "string" && pusher ? pusher : null,
  };
}

export async function makeCloudStreamKey(
  connectionId: ObjectID,
): Promise<CloudStreamKeyMade> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        `${CLOUD_CONNECTION_API_PATH}/${connectionId.toString()}/stream-key`,
      ),
      headers: ModelAPI.getCommonHeaders(),
      data: {},
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return readCloudStreamKeyMade(response.data);
}

/*
 * An Azure connection's event hubs, in the subscription given, are read
 * every minute from now on: when that started.
 */
export async function startCloudStreaming(data: {
  connectionId: ObjectID;
  hostSubscriptionId: string;
}): Promise<{ startedAt: Date }> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        `${CLOUD_CONNECTION_API_PATH}/${data.connectionId.toString()}/start-streaming`,
      ),
      headers: ModelAPI.getCommonHeaders(),
      data: { hostSubscriptionId: data.hostSubscriptionId },
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  const startedAt: Date = new Date(String(response.data?.["startedAt"] || ""));

  return {
    startedAt: Number.isFinite(startedAt.getTime()) ? startedAt : new Date(),
  };
}

// Every stream key of the connection stops working; no event hub of it is read.
export async function stopCloudStreaming(
  connectionId: ObjectID,
): Promise<void> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        `${CLOUD_CONNECTION_API_PATH}/${connectionId.toString()}/stop-streaming`,
      ),
      headers: ModelAPI.getCommonHeaders(),
      data: {},
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }
}

// While the streaming dialog is open, how often it asks what arrived.
export const CLOUD_STREAM_POLL_MS: number = 5 * 1000;

/*
 * When the connection's stream key was made - for Azure, when reading its
 * event hubs started - what its streams delivered, and for Azure the
 * subscription whose event hubs are read.
 */
export interface CloudStreamStatus {
  streamKeyCreatedAt: Date | null;
  streamSummary: JSONObject | null;
  hostSubscriptionId: string | null;
}

// The subscription an Azure connection's event hubs are read in, as stored.
export function readCloudStreamHostSubscription(
  streamState: unknown,
): string | null {
  return readAzureCloudStreamState(streamState)?.hostSubscriptionId || null;
}

// What a connection's streams delivered, read again while the dialog waits.
export async function readCloudStreamStatus(
  connectionId: ObjectID,
): Promise<CloudStreamStatus | null> {
  const connection: CloudConnection | null =
    await ModelAPI.getItem<CloudConnection>({
      modelType: CloudConnection,
      id: connectionId,
      select: {
        streamKeyCreatedAt: true,
        streamSummary: true,
        streamState: true,
      },
    });

  if (!connection) {
    return null;
  }

  return {
    streamKeyCreatedAt: connection.streamKeyCreatedAt
      ? new Date(connection.streamKeyCreatedAt)
      : null,
    streamSummary: connection.streamSummary || null,
    hostSubscriptionId: readCloudStreamHostSubscription(connection.streamState),
  };
}

/*
 * A connection as its streaming dialog reads it - what it reads, what its
 * last read found, and what its streams brought, never its credentials -
 * for a dialog opened outside the connections list: once an account is
 * connected, and from a link to Cloud > Connect?logs=<id>. Null when it is
 * none of the project's clouds' (gone, or not readable).
 */
export async function readCloudConnectionForStream(
  connectionId: ObjectID,
): Promise<CloudConnection | null> {
  const connection: CloudConnection | null =
    await ModelAPI.getItem<CloudConnection>({
      modelType: CloudConnection,
      id: connectionId,
      select: {
        _id: true,
        name: true,
        provider: true,
        config: true,
        isEnabled: true,
        lastPullResult: true,
        streamKeyCreatedAt: true,
        streamSummary: true,
        streamState: true,
      },
    });

  return connection && canCloudStream(connection.provider) ? connection : null;
}

// The answer read as the setup it is; unavailable when it says nothing.
export function readCloudConnectionAwsRoleSetup(
  data: JSONObject | undefined,
): CloudConnectionAwsRoleSetup {
  const externalId: unknown = data?.["externalId"];
  const principal: unknown = data?.["trustedPrincipalArn"];

  return {
    isAvailable:
      data?.["isAvailable"] === true &&
      typeof principal === "string" &&
      typeof externalId === "string",
    trustedPrincipalArn: typeof principal === "string" ? principal : undefined,
    externalId: typeof externalId === "string" ? externalId : "",
  };
}

// Whether this OneUptime can sign in to an AWS role, and what it trusts.
export async function getCloudConnectionAwsRoleSetup(): Promise<CloudConnectionAwsRoleSetup> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.get<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        `${CLOUD_CONNECTION_API_PATH}/aws-role-setup`,
      ),
      headers: ModelAPI.getCommonHeaders(),
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }

  return readCloudConnectionAwsRoleSetup(response.data);
}
