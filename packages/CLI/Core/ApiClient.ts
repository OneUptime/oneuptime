import API from "Common/Utils/API";
import URL from "Common/Types/API/URL";
import Route from "Common/Types/API/Route";
import Headers from "Common/Types/API/Headers";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import Protocol from "Common/Types/API/Protocol";
import Hostname from "Common/Types/API/Hostname";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import { COUNT_BY_GROUP_ROUTE } from "Common/Types/Database/CountByGroup";
import type { InstallationHealthAnswer } from "Common/Types/InstallationHealth/InstallationHealth";

export type ApiOperation =
  | "create"
  | "read"
  | "list"
  | "update"
  | "delete"
  | "count"
  | "count-by-group";

export interface ApiRequestOptions {
  apiUrl: string;
  apiKey: string;
  apiPath: string;
  operation: ApiOperation;
  id?: string | undefined;
  data?: JSONObject | undefined;
  query?: JSONObject | undefined;
  select?: JSONObject | undefined;
  skip?: number | undefined;
  limit?: number | undefined;
  sort?: JSONObject | undefined;
  // A grouped count's fields: from one to three (Types/Database/CountByGroup).
  groupBy?: Array<string> | undefined;
  /*
   * What a create sends beside its data: a team member named by an
   * address nobody in the project has is invited by it (`email`), as the
   * dashboard's Invite does. And what a delete says besides the record:
   * what the workflows that run as a deleted custom role run as instead
   * (Utils/DeleteChoiceFlags, #9949).
   */
  miscDataProps?: JSONObject | undefined;
  /*
   * Handed the headers of a successful answer, as the server sent them: a
   * create says in X-OneUptime-Fields-Left-Out which fields it left out
   * because only OneUptime writes them (Common/Types/API/FieldsLeftOut,
   * #10136).
   */
  onAnswerHeaders?: ((headers: Headers) => void) | undefined;
}

/*
 * An answer the server refused: its status, and the Retry-After it sent, for
 * a caller that waits and asks again (`oneuptime logs --follow` on a 429,
 * #12464). Its message is the one every command has always printed.
 */
export class ApiRequestError extends Error {
  public readonly statusCode: number;
  public readonly retryAfter: string | undefined;

  public constructor(data: {
    statusCode: number;
    message: string;
    retryAfter?: string | undefined;
  }) {
    super(`API error (${data.statusCode}): ${data.message || "Unknown error"}`);
    this.statusCode = data.statusCode;
    this.retryAfter = data.retryAfter;
  }
}

/*
 * A header's value, whatever the case of its name (the first, of a header
 * the answer repeats).
 */
export function readAnswerHeader(
  headers: Record<string, unknown> | undefined,
  name: string,
): string | undefined {
  const wanted: string = name.toLowerCase();

  for (const key of Object.keys(headers || {})) {
    if (key.toLowerCase() === wanted) {
      const value: unknown = (headers as Record<string, unknown>)[key];

      if (typeof value === "string") {
        return value;
      }

      return Array.isArray(value) && typeof value[0] === "string"
        ? value[0]
        : undefined;
    }
  }

  return undefined;
}

function buildApiRoute(
  apiPath: string,
  operation: ApiOperation,
  id?: string,
): Route {
  let fullPath: string = `/api${apiPath}`;

  switch (operation) {
    case "read":
      if (id) {
        fullPath = `/api${apiPath}/${id}/get-item`;
      }
      break;
    case "update":
    case "delete":
      if (id) {
        fullPath = `/api${apiPath}/${id}/`;
      }
      break;
    case "count":
      fullPath = `/api${apiPath}/count`;
      break;
    case "count-by-group":
      fullPath = `/api${apiPath}${COUNT_BY_GROUP_ROUTE}`;
      break;
    case "list":
      fullPath = `/api${apiPath}/get-list`;
      break;
    case "create":
    default:
      fullPath = `/api${apiPath}`;
      break;
  }

  return new Route(fullPath);
}

function buildHeaders(apiKey: string): Headers {
  return {
    "Content-Type": "application/json",
    Accept: "application/json",
    APIKey: apiKey,
  };
}

function buildRequestData(options: ApiRequestOptions): JSONObject | undefined {
  switch (options.operation) {
    case "create":
      return {
        data: options.data || {},
        ...(options.miscDataProps &&
        Object.keys(options.miscDataProps).length > 0
          ? { miscDataProps: options.miscDataProps }
          : {}),
      } as JSONObject;
    case "update":
      return { data: options.data || {} } as JSONObject;
    case "list":
    case "count":
      return {
        query: options.query || {},
        select: options.select || {},
        skip: options.skip || 0,
        limit: options.limit || 10,
        sort: options.sort || {},
      } as JSONObject;
    case "read":
      return {
        select: options.select || {},
      } as JSONObject;
    case "count-by-group":
      return {
        query: options.query || {},
        groupBy: options.groupBy || [],
      } as JSONObject;
    /*
     * A delete sends a body only when it says something besides the
     * record; one that says nothing is the delete it always was.
     */
    case "delete":
      return options.miscDataProps &&
        Object.keys(options.miscDataProps).length > 0
        ? ({ miscDataProps: options.miscDataProps } as JSONObject)
        : undefined;
    default:
      return undefined;
  }
}

// Where OneUptime says which release it is, for anyone: no key needed.
export const SERVER_VERSION_PATH: string = "/api/version";
// Admin installation health endpoint (requires a master-admin API key).
export const ADMIN_DOCTOR_PATH: string = "/api/admin/health/doctor";

/*
 * A release's version: three numbers. A OneUptime built without one (from
 * source, or an image built without APP_VERSION) answers "unknown", which
 * names no release: install.sh's is_release_version reads it the same way.
 */
const RELEASE_VERSION: RegExp = /^\d+\.\d+\.\d+$/;

/*
 * The release of the OneUptime at this address - "14.0.101" - or null when
 * it does not say (an address that is not OneUptime, one too old to answer,
 * one built without a release). The CLI is released with OneUptime under
 * the same version, so a difference means the CLI may not know the
 * server's newest resources.
 */
export async function getServerVersion(apiUrl: string): Promise<string | null> {
  const url: URL = URL.fromString(apiUrl);
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.get<JSONObject>({
      url: new URL(url.protocol, url.hostname, new Route(SERVER_VERSION_PATH)),
      headers: { Accept: "application/json" },
      options: { sameServerRedirectsOnly: true },
    });

  if (response instanceof HTTPErrorResponse) {
    return null;
  }

  const version: unknown = response.data?.["version"];

  return typeof version === "string" && RELEASE_VERSION.test(version.trim())
    ? version.trim()
    : null;
}

export interface AdminDoctorResult {
  status: "ok" | "skipped" | "error";
  statusCode: number;
  /*
   * The server's answer when it answered 200: what OneUptime Health lists
   * (#12810). It came over the network, from a server of any version or a
   * proxy in front of it: read it with readInstallationHealthAnswer
   * (Utils/ServerHealth) rather than trusting its shape.
   */
  data?: InstallationHealthAnswer | undefined;
  message?: string | undefined;
}

/*
 * Query the installation health doctor endpoint when authenticated with an
 * admin key. Regular project API keys receive 401/403/422 (or 404 on older
 * instances), which callers treat as skipped rather than a failure.
 */
export async function getAdminDoctorHealth(options: {
  apiUrl: string;
  apiKey: string;
}): Promise<AdminDoctorResult> {
  const url: URL = URL.fromString(options.apiUrl);
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.get<JSONObject>({
      /*
       * live=true: checked now, as npm run doctor does, rather than the
       * answer the Workers stored up to 5 minutes ago (#12786). A server
       * older than that ignores it.
       */
      url: new URL(
        url.protocol,
        url.hostname,
        new Route(ADMIN_DOCTOR_PATH),
      ).addQueryParam("live", "true"),
      headers: buildHeaders(options.apiKey),
      options: { sameServerRedirectsOnly: true },
    });

  if (response instanceof HTTPErrorResponse) {
    if (
      response.statusCode === 401 ||
      response.statusCode === 403 ||
      response.statusCode === 404 ||
      response.statusCode === 422
    ) {
      return {
        status: "skipped",
        statusCode: response.statusCode,
        message: response.message || "Admin access required",
      };
    }

    return {
      status: "error",
      statusCode: response.statusCode,
      message: response.message || `HTTP ${response.statusCode}`,
    };
  }

  return {
    status: "ok",
    statusCode: response.statusCode,
    data: response.data as unknown as InstallationHealthAnswer,
  };
}

export async function executeApiRequest(
  options: ApiRequestOptions,
): Promise<JSONValue> {
  const url: URL = URL.fromString(options.apiUrl);
  const protocol: Protocol = url.protocol;
  const hostname: Hostname = url.hostname;

  const api: API = new API(protocol, hostname, new Route("/"));
  const route: Route = buildApiRoute(
    options.apiPath,
    options.operation,
    options.id,
  );
  const headers: Headers = buildHeaders(options.apiKey);
  const data: JSONObject | undefined = buildRequestData(options);

  const requestUrl: URL = new URL(api.protocol, api.hostname, route);
  const baseOptions: {
    url: URL;
    headers: Headers;
    options: { sameServerRedirectsOnly: boolean };
  } = {
    url: requestUrl,
    headers,
    options: { sameServerRedirectsOnly: true },
  };

  let response: HTTPResponse<JSONObject> | HTTPErrorResponse;

  switch (options.operation) {
    case "create":
    case "count":
    case "list":
    case "read":
    case "count-by-group":
      response = await API.post(data ? { ...baseOptions, data } : baseOptions);
      break;
    case "update":
      response = await API.put(data ? { ...baseOptions, data } : baseOptions);
      break;
    case "delete":
      response = await API.delete(
        data ? { ...baseOptions, data } : baseOptions,
      );
      break;
    default:
      throw new Error(`Unsupported operation: ${options.operation}`);
  }

  if (response instanceof HTTPErrorResponse) {
    throw new ApiRequestError({
      statusCode: response.statusCode,
      message: response.message,
      retryAfter: readAnswerHeader(response.headers, "retry-after"),
    });
  }

  options.onAnswerHeaders?.(response.headers || {});

  return response.data;
}
