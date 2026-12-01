import {
  STORAGE_ARRAY_USER_AGENT,
  StorageArrayHttpResponse,
  StorageArrayTransport,
} from "../../StorageArrayTransport";
import { JSONArray, JSONObject, JSONValue } from "Common/Types/JSON";

/*
 * THE HPE ALLETRA 6000 / 5000 & HPE NIMBLE STORAGE REST API v1 (PORT 5392),
 * AS A PROBE READS IT (#11856).
 *
 * Read-only beyond session token creation and teardown:
 *
 *   POST   /v1/tokens                           session login (X-Auth-Token)
 *   DELETE /v1/tokens/{id}                      session logout
 *   GET    /v1/groups/detail                    group identity, capacity, efficiency
 *   GET    /v1/arrays/detail                    member arrays (serial, model, version, capacity)
 *   GET    /v1/pools/detail                     storage pools
 *   GET    /v1/volumes/detail                   volumes + avg_stats_last_5mins + ACLs
 *   GET    /v1/initiator_groups/detail          FC/iSCSI initiator groups (hosts)
 *   GET    /v1/controllers/detail               controllers, power, fan, temp, NVDIMM health
 *   GET    /v1/disks/detail                     physical SSD/HDD drives & RAID status
 *   GET    /v1/shelves/detail                   head & expansion drive shelves
 *   GET    /v1/network_interfaces/detail        Ethernet management/data/replication NICs
 *   GET    /v1/fibre_channel_ports/detail       Fibre Channel ports (FC arrays only)
 *   GET    /v1/replication_partners/detail      replication partners & sync health
 *   GET    /v1/alarms/detail                    active open alarms
 *
 * Every authenticated request sends `X-Auth-Token`. The token and password
 * are kept in memory only and never included in errors.
 */

export const HPE_NIMBLE_BASE: string = "/v1";
export const HPE_NIMBLE_AUTH_HEADER: string = "X-Auth-Token";

const DEFAULT_PAGE_SIZE: number = 500;
const MAX_PAGES: number = 20;

export class HpeNimbleHttpError extends Error {
  public readonly status: number;
  public readonly path: string;
  public readonly nimbleCode: string | null;
  public readonly serverMessage: string;

  public constructor(data: {
    status: number;
    path: string;
    nimbleCode: string | null;
    serverMessage: string;
  }) {
    super(
      `HPE Nimble OS REST API answered ${data.path.split("?")[0]} with HTTP ${data.status}${
        data.serverMessage ? `: ${data.serverMessage}` : ""
      }`,
    );
    this.name = "HpeNimbleHttpError";
    this.status = data.status;
    this.path = data.path;
    this.nimbleCode = data.nimbleCode;
    this.serverMessage = data.serverMessage;
  }
}

export class HpeNimbleNotRestApiError extends Error {
  public constructor(path: string, detail: string) {
    super(
      `${path.split("?")[0]} did not answer as HPE Nimble OS REST API: ${detail}`,
    );
    this.name = "HpeNimbleNotRestApiError";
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

export function toBool(value: unknown): boolean | null {
  if (typeof value === "boolean") {
    return value;
  }
  if (typeof value === "string") {
    const lower: string = value.trim().toLowerCase();
    if (lower === "true") {
      return true;
    }
    if (lower === "false") {
      return false;
    }
  }
  return null;
}

export default class HpeNimbleClient {
  private readonly transport: StorageArrayTransport;
  private sessionToken: string | null = null;
  private tokenId: string | null = null;

  public constructor(data: { transport: StorageArrayTransport }) {
    this.transport = data.transport;
  }

  public hasSession(): boolean {
    return this.sessionToken !== null;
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
    if (options.includeSession && this.sessionToken) {
      headers[HPE_NIMBLE_AUTH_HEADER] = this.sessionToken;
    }
    return headers;
  }

  private parse(path: string, response: StorageArrayHttpResponse): unknown {
    const body: string = response.body || "";

    if (response.status < 200 || response.status > 299) {
      let serverMessage: string = "";
      let nimbleCode: string | null = null;
      try {
        const parsed: unknown = JSON.parse(body);
        if (isJsonObject(parsed)) {
          const messages: unknown = parsed["messages"];
          if (Array.isArray(messages) && messages.length > 0) {
            const first: unknown = messages[0];
            if (isJsonObject(first)) {
              nimbleCode = toText(first["code"]);
              serverMessage = toText(first["text"]) || "";
            }
          }
          if (!serverMessage) {
            serverMessage =
              toText(parsed["message"]) || toText(parsed["error"]) || "";
          }
        }
      } catch {
        // Non-JSON error body: HTTP status suffices.
      }
      throw new HpeNimbleHttpError({
        status: response.status,
        path: path,
        nimbleCode: nimbleCode,
        serverMessage: serverMessage.slice(0, 300),
      });
    }

    if (!body.trim()) {
      return null;
    }

    try {
      return JSON.parse(body);
    } catch {
      throw new HpeNimbleNotRestApiError(path, "response was not JSON");
    }
  }

  private async request(data: {
    method: "GET" | "POST" | "DELETE";
    path: string;
    body?: string | undefined;
    includeSession: boolean;
  }): Promise<unknown> {
    const response: StorageArrayHttpResponse = await this.transport({
      method: data.method,
      path: data.path,
      headers: this.headers({
        hasBody: data.body !== undefined,
        includeSession: data.includeSession,
      }),
      body: data.body,
    });
    return this.parse(data.path, response);
  }

  public async login(username: string, password: string): Promise<void> {
    const payload: unknown = await this.request({
      method: "POST",
      path: `${HPE_NIMBLE_BASE}/tokens`,
      body: JSON.stringify({
        data: {
          username: username,
          password: password,
          app_name: "OneUptime",
        },
      }),
      includeSession: false,
    });

    if (!isJsonObject(payload) || !isJsonObject(payload["data"])) {
      throw new HpeNimbleNotRestApiError(
        `${HPE_NIMBLE_BASE}/tokens`,
        "login response lacked a data envelope",
      );
    }

    const tokenData: JSONObject = payload["data"] as JSONObject;
    const sessionToken: string | null = toText(tokenData["session_token"]);
    if (!sessionToken) {
      throw new HpeNimbleNotRestApiError(
        `${HPE_NIMBLE_BASE}/tokens`,
        "login response lacked session_token",
      );
    }

    this.sessionToken = sessionToken;
    this.tokenId = toText(tokenData["id"]);
  }

  public async logout(): Promise<void> {
    const token: string | null = this.sessionToken;
    const id: string | null = this.tokenId;
    if (!token) {
      return;
    }
    try {
      if (id) {
        await this.request({
          method: "DELETE",
          path: `${HPE_NIMBLE_BASE}/tokens/${encodeURIComponent(id)}`,
          includeSession: true,
        });
      }
    } catch {
      // Logout is best-effort; never fail a completed read or mask an earlier error.
    } finally {
      this.sessionToken = null;
      this.tokenId = null;
    }
  }

  public async getDetailList(
    resource: string,
    pageSize: number = DEFAULT_PAGE_SIZE,
  ): Promise<Array<JSONObject>> {
    const results: Array<JSONObject> = [];
    let startRow: number = 0;

    for (let page: number = 0; page < MAX_PAGES; page++) {
      const path: string = `${HPE_NIMBLE_BASE}/${resource}/detail?startRow=${startRow}&pageSize=${pageSize}`;
      const payload: unknown = await this.request({
        method: "GET",
        path: path,
        includeSession: true,
      });

      if (!isJsonObject(payload)) {
        throw new HpeNimbleNotRestApiError(path, "response was not an object");
      }

      const rawData: unknown = payload["data"];
      if (!Array.isArray(rawData)) {
        throw new HpeNimbleNotRestApiError(
          path,
          "response lacked a data array",
        );
      }

      const items: Array<JSONObject> = (rawData as JSONArray).filter(
        (item: JSONValue): item is JSONObject => {
          return isJsonObject(item);
        },
      );
      results.push(...items);

      const totalRows: number | null = toNumber(payload["totalRows"]);
      if (items.length === 0) {
        break;
      }
      startRow += items.length;
      if (totalRows !== null) {
        if (startRow >= totalRows) {
          break;
        }
      } else if (items.length < pageSize) {
        break;
      }
    }

    return results;
  }

  public getGroups(): Promise<Array<JSONObject>> {
    return this.getDetailList("groups");
  }

  public getArrays(): Promise<Array<JSONObject>> {
    return this.getDetailList("arrays");
  }

  public getPools(): Promise<Array<JSONObject>> {
    return this.getDetailList("pools");
  }

  public getVolumes(): Promise<Array<JSONObject>> {
    return this.getDetailList("volumes");
  }

  public getInitiatorGroups(): Promise<Array<JSONObject>> {
    return this.getDetailList("initiator_groups");
  }

  public getControllers(): Promise<Array<JSONObject>> {
    return this.getDetailList("controllers");
  }

  public getDisks(): Promise<Array<JSONObject>> {
    return this.getDetailList("disks");
  }

  public getShelves(): Promise<Array<JSONObject>> {
    return this.getDetailList("shelves");
  }

  public getNetworkInterfaces(): Promise<Array<JSONObject>> {
    return this.getDetailList("network_interfaces");
  }

  public getFibreChannelPorts(): Promise<Array<JSONObject>> {
    return this.getDetailList("fibre_channel_ports");
  }

  public getReplicationPartners(): Promise<Array<JSONObject>> {
    return this.getDetailList("replication_partners");
  }

  public getAlarms(): Promise<Array<JSONObject>> {
    return this.getDetailList("alarms");
  }
}
