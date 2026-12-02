import {
  STORAGE_ARRAY_USER_AGENT,
  StorageArrayHttpResponse,
  StorageArrayTransport,
} from "../../StorageArrayTransport";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";

/*
 * THE HPE 3PAR / PRIMERA / ALLETRA 9000 WEB SERVICES API (WSAPI v1),
 * AS A PROBE READS IT (#11842).
 *
 * Read-only beyond session creation and teardown:
 *
 *   GET    /api/v1                                         WSAPI version
 *   POST   /api/v1/credentials                             session login
 *   DELETE /api/v1/credentials/{sessionKey}                session logout
 *   GET    /api/v1/system                                  system identity, nodes, capacity
 *   GET    /api/v1/capacity                                overall & tier capacity
 *   GET    /api/v1/cpgs                                    Common Provisioning Groups
 *   GET    /api/v1/volumes                                 virtual volumes
 *   GET    /api/v1/hosts                                   hosts & initiator paths
 *   GET    /api/v1/vluns                                   exported VLUN mappings
 *   GET    /api/v1/ports                                   controller ports (FC/iSCSI/NVMe/RC)
 *   GET    /api/v1/nodes                                   controller nodes (Primera/Alletra/3.3+)
 *   GET    /api/v1/physicaldisks                           physical drives (Primera/Alletra/3.3+)
 *   GET    /api/v1/remotecopygroups                        Remote Copy replication groups
 *   GET    /api/v1/alerts                                  system alerts (Primera/Alletra/3.3+)
 *   GET    /api/v1/systemreporter/attime/vlunstatistics/hires;groupby:VV_NAME
 *   GET    /api/v1/systemreporter/attime/portstatistics/hires
 *   GET    /api/v1/systemreporter/attime/cpustatistics/hires
 *
 * Every authenticated request sends `X-HP3PAR-WSAPI-SessionKey`. The session
 * key and password are kept in memory only and never included in errors.
 */

export const HPE_WSAPI_BASE: string = "/api/v1";
export const HPE_WSAPI_SESSION_HEADER: string = "X-HP3PAR-WSAPI-SessionKey";

export interface HpeWsapiVersion {
  version: string;
  major: number;
  minor: number;
  revision: number;
}

export class HpeWsapiHttpError extends Error {
  public readonly status: number;
  public readonly path: string;
  public readonly wsapiCode: number | null;
  public readonly serverMessage: string;

  public constructor(data: {
    status: number;
    path: string;
    wsapiCode: number | null;
    serverMessage: string;
  }) {
    super(
      `HPE WSAPI answered ${data.path.split("?")[0]} with HTTP ${data.status}${
        data.serverMessage ? `: ${data.serverMessage}` : ""
      }`,
    );
    this.name = "HpeWsapiHttpError";
    this.status = data.status;
    this.path = data.path;
    this.wsapiCode = data.wsapiCode;
    this.serverMessage = data.serverMessage;
  }
}

export class HpeWsapiNotRestApiError extends Error {
  public constructor(path: string, detail: string) {
    super(`${path.split("?")[0]} did not answer as HPE WSAPI: ${detail}`);
    this.name = "HpeWsapiNotRestApiError";
  }
}

export function isJsonObject(value: JSONValue | unknown): value is JSONObject {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

export function toNumber(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }
  if (typeof value === "string" && value.trim() !== "") {
    const parsed: number = Number(value);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

export function toText(value: unknown): string | null {
  if (typeof value === "string") {
    const trimmed: string = value.trim();
    return trimmed ? trimmed : null;
  }
  if (typeof value === "number" && Number.isFinite(value)) {
    return String(value);
  }
  return null;
}

export default class HpeWsapiClient {
  private readonly transport: StorageArrayTransport;
  private sessionKey: string | null = null;

  public constructor(data: { transport: StorageArrayTransport }) {
    this.transport = data.transport;
  }

  public hasSession(): boolean {
    return this.sessionKey !== null;
  }

  private headers(options: {
    hasBody: boolean;
    includeSession: boolean;
  }): Record<string, string> {
    const headers: Record<string, string> = {
      Accept: "application/json",
      "User-Agent": STORAGE_ARRAY_USER_AGENT,
    };
    if (options.hasBody) {
      headers["Content-Type"] = "application/json";
    }
    if (options.includeSession && this.sessionKey) {
      headers[HPE_WSAPI_SESSION_HEADER] = this.sessionKey;
    }
    return headers;
  }

  private parse(path: string, response: StorageArrayHttpResponse): unknown {
    const body: string = response.body || "";

    if (response.status < 200 || response.status > 299) {
      let serverMessage: string = "";
      let wsapiCode: number | null = null;
      try {
        const parsed: unknown = JSON.parse(body);
        if (isJsonObject(parsed)) {
          wsapiCode = toNumber(parsed["code"]);
          serverMessage =
            toText(parsed["desc"]) ||
            toText(parsed["message"]) ||
            toText(parsed["ref"]) ||
            "";
        }
      } catch {
        // Non-JSON error body: HTTP status suffices.
      }
      throw new HpeWsapiHttpError({
        status: response.status,
        path: path,
        wsapiCode: wsapiCode,
        serverMessage: serverMessage.slice(0, 300),
      });
    }

    if (!body.trim()) {
      return {};
    }

    try {
      return JSON.parse(body);
    } catch {
      throw new HpeWsapiNotRestApiError(
        path,
        `expected JSON, got ${body.trim().slice(0, 80)}`,
      );
    }
  }

  private async request(data: {
    method: "GET" | "POST" | "DELETE";
    path: string;
    body?: JSONObject | undefined;
    includeSession?: boolean | undefined;
  }): Promise<unknown> {
    const serialized: string | undefined =
      data.body === undefined ? undefined : JSON.stringify(data.body);
    const response: StorageArrayHttpResponse = await this.transport({
      method: data.method,
      path: data.path,
      headers: this.headers({
        hasBody: serialized !== undefined,
        includeSession: data.includeSession !== false,
      }),
      body: serialized,
    });
    return this.parse(data.path, response);
  }

  private async getObject(
    path: string,
    includeSession: boolean = true,
  ): Promise<JSONObject> {
    const parsed: unknown = await this.request({
      method: "GET",
      path: path,
      includeSession: includeSession,
    });
    if (!isJsonObject(parsed)) {
      throw new HpeWsapiNotRestApiError(path, "expected a JSON object");
    }
    return parsed;
  }

  private async getMembers(path: string): Promise<Array<JSONObject>> {
    const body: JSONObject = await this.getObject(path);
    const rawMembers: JSONValue | undefined = body["members"];
    if (!Array.isArray(rawMembers)) {
      return [];
    }
    return (rawMembers as JSONArray).filter(isJsonObject);
  }

  /*
   * Unauthenticated version probe at GET /api/v1: returns major/minor/revision
   * or apiVersion on HPE 3PAR, Primera and Alletra 9000 WSAPI servers.
   */
  public async getVersion(): Promise<HpeWsapiVersion> {
    const body: JSONObject = await this.getObject(HPE_WSAPI_BASE, false);

    const majorNum: number | null = toNumber(body["major"]);
    const minorNum: number | null = toNumber(body["minor"]);
    const revisionNum: number | null =
      toNumber(body["revision"]) ?? toNumber(body["build"]) ?? 0;

    if (majorNum !== null && minorNum !== null) {
      return {
        version: `${majorNum}.${minorNum}.${revisionNum}`,
        major: majorNum,
        minor: minorNum,
        revision: revisionNum,
      };
    }

    const versionString: string | null =
      toText(body["apiVersion"]) ||
      toText(body["wsapiVersion"]) ||
      toText(body["version"]);
    if (versionString) {
      const match: RegExpMatchArray | null = versionString.match(
        /(\d+)\.(\d+)(?:\.(\d+))?/,
      );
      if (match) {
        return {
          version: versionString,
          major: Number(match[1]),
          minor: Number(match[2]),
          revision: Number(match[3] || 0),
        };
      }
      return {
        version: versionString,
        major: 1,
        minor: 0,
        revision: 0,
      };
    }

    throw new HpeWsapiNotRestApiError(
      HPE_WSAPI_BASE,
      "missing WSAPI version fields (major/minor or apiVersion)",
    );
  }

  public async login(username: string, password: string): Promise<void> {
    const path: string = `${HPE_WSAPI_BASE}/credentials`;
    const parsed: unknown = await this.request({
      method: "POST",
      path: path,
      body: {
        user: username,
        password: password,
      },
      includeSession: false,
    });
    if (!isJsonObject(parsed)) {
      throw new HpeWsapiNotRestApiError(
        path,
        "credentials response was not a JSON object",
      );
    }
    const key: string | null = toText(parsed["key"]);
    if (!key) {
      throw new HpeWsapiNotRestApiError(
        path,
        "credentials response contained no session key",
      );
    }
    this.sessionKey = key;
  }

  public async logout(): Promise<void> {
    const key: string | null = this.sessionKey;
    if (!key) {
      return;
    }
    try {
      await this.request({
        method: "DELETE",
        path: `${HPE_WSAPI_BASE}/credentials/${encodeURIComponent(key)}`,
        includeSession: true,
      });
    } catch {
      // Logout failure never invalidates an already-finished collection or test.
    } finally {
      this.sessionKey = null;
    }
  }

  public async getSystem(): Promise<JSONObject> {
    return await this.getObject(`${HPE_WSAPI_BASE}/system`);
  }

  public async getCapacity(): Promise<JSONObject> {
    return await this.getObject(`${HPE_WSAPI_BASE}/capacity`);
  }

  public async getCpgs(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/cpgs`);
  }

  public async getVolumes(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/volumes`);
  }

  public async getHosts(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/hosts`);
  }

  public async getVluns(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/vluns`);
  }

  public async getPorts(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/ports`);
  }

  public async getNodes(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/nodes`);
  }

  public async getPhysicalDisks(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/physicaldisks`);
  }

  public async getRemoteCopyGroups(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/remotecopygroups`);
  }

  public async getAlerts(): Promise<Array<JSONObject>> {
    return await this.getMembers(`${HPE_WSAPI_BASE}/alerts`);
  }

  public async getVlunStatistics(): Promise<JSONObject> {
    try {
      return await this.getObject(
        `${HPE_WSAPI_BASE}/systemreporter/attime/vlunstatistics/hires;groupby:VV_NAME`,
      );
    } catch (error: unknown) {
      if (
        error instanceof HpeWsapiHttpError &&
        (error.status === 400 || error.status === 404)
      ) {
        return await this.getObject(
          `${HPE_WSAPI_BASE}/systemreporter/attime/vlunstatistics/hires`,
        );
      }
      throw error;
    }
  }

  public async getPortStatistics(): Promise<JSONObject> {
    return await this.getObject(
      `${HPE_WSAPI_BASE}/systemreporter/attime/portstatistics/hires`,
    );
  }

  public async getCpuStatistics(): Promise<JSONObject> {
    return await this.getObject(
      `${HPE_WSAPI_BASE}/systemreporter/attime/cpustatistics/hires`,
    );
  }
}
