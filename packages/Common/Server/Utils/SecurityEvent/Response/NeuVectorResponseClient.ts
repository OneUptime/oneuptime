import { X509Certificate } from "crypto";
import APIException from "../../../../Types/Exception/ApiException";
import BadDataException from "../../../../Types/Exception/BadDataException";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import {
  CaCertificatePemProblem,
  CaCertificateProblem,
  DATED_CERTIFICATE_CODES,
  UNTRUSTED_CERTIFICATE_CODES,
  UNVERIFIED_CERTIFICATE_CODES,
  getCaCertificateBlocks,
  getCaCertificatePemShapeProblem,
} from "../../../../Types/Runbook/HttpStepCertificates";
import {
  getRequestErrorCode,
  withRequestErrorCause,
} from "../../../../Utils/RequestErrorCode";
import { TargetTlsOptions } from "../../OutboundProxyAgents";
import { ConnectorTransport } from "../Connectors/Types";
import ResponseHttp, { ResponseHttpResult } from "./ResponseHttp";

/*
 * NEUVECTOR CONTROLLER REST API CLIENT (#11811).
 *
 * Built against NeuVector v5.7.0 (controller/api/apis.yaml,
 * controller/rest/auth.go, controller/rest/workload.go,
 * controller/rest/system.go):
 *
 *   - Auth: prefers NeuVector API keys via `X-Auth-Apikey: <name>:<secret>`
 *     (stateless, role-scoped, no login session to leak). Also supports
 *     username/password via `POST /v1/auth` -> `X-Auth-Token`, with
 *     `DELETE /v1/auth` called in close() so sessions are never leaked.
 *   - TLS: over https, verifies against system roots or the connection's
 *     optional CA certificate (PEM). Never disables TLS verification.
 *   - System check: `GET /v1/system/summary` confirms connectivity, auth and
 *     cluster metadata.
 *   - Workload resolution:
 *       * Container ID (12-64 hex chars): `GET /v1/workload/{id}`, following
 *         `share_ns_with` to the parent pod container because NeuVector
 *         refuses to quarantine child containers ("Only the pod container can
 *         be quarantined").
 *       * `<namespace>/<name>` or `<name>`: `GET /v1/workload?brief=true&view=pod`
 *         (plus `f_domain=<namespace>` when a namespace is given). Matches
 *         pod or child container names; refuses ambiguous bare names matching
 *         multiple pods across namespaces so the wrong workload is never
 *         quarantined.
 *   - Quarantine / Unquarantine: `PATCH /v1/workload/{podId}` with
 *     `{ "config": { "quarantine": true | false } }`. Checks `cap_quarantine`
 *     and current `state === "quarantined"` for clean idempotency.
 */

const CONTAINER_ID_PATTERN: RegExp = /^[0-9a-f]{12,64}$/i;

export interface NeuVectorSystemSummary {
  hosts: number;
  enforcers: number;
  runningWorkloads: number;
  runningPods: number;
  platform: string;
  kubeVersion: string;
}

export interface NeuVectorWorkload {
  id: string;
  name: string;
  displayName: string;
  podName: string;
  domain: string;
  hostName: string;
  state: string;
  capQuarantine: boolean;
  shareNsWith: string;
  quarantineReason: string;
  children: Array<{
    id: string;
    name: string;
    displayName: string;
    state: string;
  }>;
}

export type NeuVectorWorkloadLookupResult =
  | { status: "found"; workload: NeuVectorWorkload }
  | { status: "not-found" }
  | { status: "exited"; workload: NeuVectorWorkload }
  | { status: "ambiguous"; matchCount: number; namespaces: Array<string> };

export enum NeuVectorContainmentOutcome {
  Done = "Done",
  AlreadyDone = "AlreadyDone",
}

export function normalizeNeuVectorControllerUrl(raw: string): string {
  const trimmed: string = (raw || "").trim();

  if (!trimmed) {
    throw new BadDataException("Controller URL is required.");
  }

  let parsed: URL;

  try {
    parsed = new URL(trimmed);
  } catch {
    throw new BadDataException(
      "Controller URL must be a valid https:// (or http://) URL, such as https://neuvector-controller.example.com:10443.",
    );
  }

  if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
    throw new BadDataException(
      "Controller URL must start with https:// or http://.",
    );
  }

  if (parsed.username || parsed.password) {
    throw new BadDataException(
      "Keep credentials out of the Controller URL; enter your API key or username and password in their own fields.",
    );
  }

  // Strip trailing slashes and a trailing /v1 if the user pasted the versioned prefix.
  let pathname: string = parsed.pathname.replace(/\/+$/, "");

  if (pathname === "/v1") {
    pathname = "";
  }

  return `${parsed.protocol}//${parsed.host}${pathname}`;
}

const WHITESPACE_PATTERN: RegExp = /\s/;

export function validateNeuVectorApiKey(raw: string): string {
  const trimmed: string = (raw || "").trim();
  const colon: number = trimmed.indexOf(":");

  if (
    !trimmed ||
    colon <= 0 ||
    colon === trimmed.length - 1 ||
    trimmed.indexOf(":", colon + 1) !== -1 ||
    WHITESPACE_PATTERN.test(trimmed)
  ) {
    throw new BadDataException(
      "API key must be in NeuVector's name:secret format (with no spaces), copied when creating the API key in NeuVector.",
    );
  }

  return trimmed;
}

export function validateNeuVectorCaCertificate(data: {
  caCertificate: string;
  isHttps: boolean;
  fieldTitle: string;
}): string | undefined {
  const trimmed: string = (data.caCertificate || "").trim();

  if (!trimmed) {
    return undefined;
  }

  if (!data.isHttps) {
    throw new BadDataException(
      `${data.fieldTitle} is used only over https, and the Controller URL is http. Use https or leave ${data.fieldTitle} empty.`,
    );
  }

  const problem: CaCertificatePemProblem | null =
    getCaCertificatePemShapeProblem(trimmed);

  if (problem) {
    switch (problem) {
      case CaCertificateProblem.PrivateKey:
        throw new BadDataException(
          `${data.fieldTitle} holds a private key. Paste only your CA certificate.`,
        );
      case CaCertificateProblem.TooLong:
        throw new BadDataException(
          `${data.fieldTitle} is longer than 64 KB. Paste only your CA certificate.`,
        );
      default:
        throw new BadDataException(
          `${data.fieldTitle} is not a certificate in PEM. Paste your CA certificate from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.`,
        );
    }
  }

  for (const block of getCaCertificateBlocks(trimmed)) {
    try {
      new X509Certificate(block);
    } catch {
      throw new BadDataException(
        `${data.fieldTitle} is not a valid X.509 certificate in PEM.`,
      );
    }
  }

  return trimmed;
}

function readStringField(record: JSONObject, key: string): string {
  const value: unknown = record[key];

  return typeof value === "string" ? value.trim() : "";
}

function readNumberField(record: JSONObject, key: string): number {
  const value: unknown = record[key];

  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function parseWorkload(raw: unknown): NeuVectorWorkload | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }

  const record: JSONObject = raw as JSONObject;
  const id: string = readStringField(record, "id");

  if (!id) {
    return null;
  }

  const rawChildren: unknown = record["children"];
  const children: NeuVectorWorkload["children"] = [];

  if (Array.isArray(rawChildren)) {
    for (const child of rawChildren) {
      if (!child || typeof child !== "object" || Array.isArray(child)) {
        continue;
      }

      const childRecord: JSONObject = child as JSONObject;
      const childId: string = readStringField(childRecord, "id");

      if (!childId) {
        continue;
      }

      children.push({
        id: childId,
        name: readStringField(childRecord, "name"),
        displayName: readStringField(childRecord, "display_name"),
        state: readStringField(childRecord, "state").toLowerCase(),
      });
    }
  }

  return {
    id,
    name: readStringField(record, "name"),
    displayName: readStringField(record, "display_name"),
    podName: readStringField(record, "pod_name"),
    domain: readStringField(record, "domain"),
    hostName: readStringField(record, "host_name"),
    state: readStringField(record, "state").toLowerCase(),
    capQuarantine: record["cap_quarantine"] !== false,
    shareNsWith: readStringField(record, "share_ns_with"),
    quarantineReason: readStringField(record, "quarantine_reason"),
    children,
  };
}

function parseTargetSpec(raw: string): {
  namespace: string;
  name: string;
  isContainerId: boolean;
} {
  const trimmed: string = (raw || "").trim();
  const slash: number = trimmed.indexOf("/");

  if (slash > 0 && slash < trimmed.length - 1) {
    return {
      namespace: trimmed.slice(0, slash).trim(),
      name: trimmed.slice(slash + 1).trim(),
      isContainerId: false,
    };
  }

  return {
    namespace: "",
    name: trimmed,
    isContainerId: CONTAINER_ID_PATTERN.test(trimmed),
  };
}

function workloadMatchesName(
  workload: NeuVectorWorkload,
  wantedLower: string,
): boolean {
  if (
    workload.id.toLowerCase() === wantedLower ||
    workload.podName.toLowerCase() === wantedLower ||
    workload.displayName.toLowerCase() === wantedLower ||
    workload.name.toLowerCase() === wantedLower
  ) {
    return true;
  }

  for (const child of workload.children) {
    if (
      child.id.toLowerCase() === wantedLower ||
      child.displayName.toLowerCase() === wantedLower ||
      child.name.toLowerCase() === wantedLower
    ) {
      return true;
    }
  }

  return false;
}

export default class NeuVectorResponseClient {
  private controllerUrl: string;
  private apiKey: string;
  private username: string;
  private password: string;
  private tls: TargetTlsOptions | undefined;
  private transport: ConnectorTransport;
  private sessionToken: string | null = null;

  public constructor(options: {
    controllerUrl: string;
    apiKey?: string | undefined;
    username?: string | undefined;
    password?: string | undefined;
    caCertificate?: string | undefined;
    transport: ConnectorTransport;
  }) {
    this.controllerUrl = normalizeNeuVectorControllerUrl(options.controllerUrl);
    this.apiKey = (options.apiKey || "").trim();
    this.username = (options.username || "").trim();
    this.password = (options.password || "").trim();
    this.tls = options.caCertificate?.trim()
      ? { ca: options.caCertificate.trim() }
      : undefined;
    this.transport = options.transport;

    if (!this.apiKey && (!this.username || !this.password)) {
      throw new BadDataException(
        "NeuVector controller requires an API key or a username and password.",
      );
    }
  }

  private secrets(): Array<string> {
    const apiKeySecret: string = this.apiKey.includes(":")
      ? this.apiKey.slice(this.apiKey.indexOf(":") + 1)
      : this.apiKey;

    return [
      this.apiKey,
      apiKeySecret,
      this.password,
      this.sessionToken || "",
    ].filter(Boolean);
  }

  private describeTransportError(error: unknown, step: string): APIException {
    const code: string | undefined = getRequestErrorCode(error);

    if (code && UNTRUSTED_CERTIFICATE_CODES.includes(code)) {
      return withRequestErrorCause(
        new APIException(
          `${step} failed because the NeuVector controller's TLS certificate is not trusted. Paste your cluster or private CA certificate under CA certificate.`,
        ),
        error,
      );
    }

    if (code && DATED_CERTIFICATE_CODES.includes(code)) {
      return withRequestErrorCause(
        new APIException(
          `${step} failed because the NeuVector controller's TLS certificate is expired or not yet valid.`,
        ),
        error,
      );
    }

    if (
      code === "ERR_TLS_CERT_ALTNAME_INVALID" ||
      code === "ERR_TLS_CERT_ALTNAME_FORMAT"
    ) {
      return withRequestErrorCause(
        new APIException(
          `${step} failed because the NeuVector controller's TLS certificate does not match the Controller URL hostname.`,
        ),
        error,
      );
    }

    if (code && UNVERIFIED_CERTIFICATE_CODES.includes(code)) {
      return withRequestErrorCause(
        new APIException(
          `${step} failed because the NeuVector controller's TLS certificate could not be verified (${code}).`,
        ),
        error,
      );
    }

    if (error instanceof APIException) {
      return error;
    }

    return withRequestErrorCause(
      new APIException(
        `${step} failed because the NeuVector controller could not be reached (${ResponseHttp.scrub(error instanceof Error ? error.message : String(error), this.secrets())}). Check the Controller URL and network connectivity, then try again.`,
      ),
      error,
    );
  }

  private async send(data: {
    method: "GET" | "POST" | "PATCH" | "DELETE";
    path: string;
    headers?: Dictionary<string> | undefined;
    body?: Dictionary<string> | string | undefined;
    step: string;
  }): Promise<ResponseHttpResult> {
    try {
      return await ResponseHttp.send({
        transport: this.transport,
        request: {
          method: data.method,
          url: `${this.controllerUrl}${data.path}`,
          headers: {
            Accept: "application/json",
            ...(data.body !== undefined
              ? { "Content-Type": "application/json" }
              : {}),
            ...(data.headers || {}),
          },
          ...(data.body !== undefined ? { body: data.body } : {}),
          ...(this.tls ? { tls: this.tls } : {}),
        },
        step: data.step,
        secrets: this.secrets(),
      });
    } catch (error) {
      throw this.describeTransportError(error, data.step);
    }
  }

  private async getAuthHeaders(): Promise<Dictionary<string>> {
    if (this.apiKey) {
      return { "X-Auth-Apikey": this.apiKey };
    }

    if (this.sessionToken) {
      return { "X-Auth-Token": this.sessionToken };
    }

    const step: string = "NeuVector authentication";
    const result: ResponseHttpResult = await this.send({
      method: "POST",
      path: "/v1/auth",
      body: JSON.stringify({
        password: {
          username: this.username,
          password: this.password,
        },
      }),
      step,
    });

    if (!ResponseHttp.isSuccess(result)) {
      const hint: string | undefined =
        result.statusCode === 401
          ? "Check the NeuVector Username and Password."
          : undefined;

      throw ResponseHttp.failure({
        step,
        result,
        secrets: this.secrets(),
        hint,
      });
    }

    const body: JSONObject | undefined =
      result.bodyJson && typeof result.bodyJson === "object"
        ? (result.bodyJson as JSONObject)
        : undefined;
    const tokenObj: JSONObject | undefined =
      body && body["token"] && typeof body["token"] === "object"
        ? (body["token"] as JSONObject)
        : undefined;
    const token: string = tokenObj ? readStringField(tokenObj, "token") : "";

    if (!token) {
      throw new APIException(
        "NeuVector authentication succeeded but returned no session token.",
      );
    }

    this.sessionToken = token;

    return { "X-Auth-Token": token };
  }

  /*
   * Log out of the temporary /v1/auth session when using username/password
   * auth so OneUptime never leaks NeuVector controller sessions.
   */
  public async close(): Promise<void> {
    if (!this.sessionToken) {
      return;
    }

    const token: string = this.sessionToken;
    this.sessionToken = null;

    try {
      await this.send({
        method: "DELETE",
        path: "/v1/auth",
        headers: { "X-Auth-Token": token },
        step: "NeuVector sign out",
      });
    } catch {
      // Best-effort session cleanup.
    }
  }

  private authHintForStatus(
    statusCode: number,
    needsWrite: boolean,
  ): string | undefined {
    if (statusCode === 401) {
      return this.apiKey
        ? "Check that the NeuVector API key (name:secret) is valid and has not expired."
        : "Check the NeuVector Username and Password.";
    }

    if (statusCode === 403) {
      return needsWrite
        ? "The NeuVector credential needs permission to quarantine workloads (for example the admin role or a custom role with runtime policy/workload write access)."
        : "The NeuVector credential does not have permission to read this endpoint.";
    }

    return undefined;
  }

  public async readSystemSummary(): Promise<NeuVectorSystemSummary> {
    const step: string = "NeuVector system summary";
    const headers: Dictionary<string> = await this.getAuthHeaders();
    const result: ResponseHttpResult = await this.send({
      method: "GET",
      path: "/v1/system/summary",
      headers,
      step,
    });

    if (!ResponseHttp.isSuccess(result)) {
      throw ResponseHttp.failure({
        step,
        result,
        secrets: this.secrets(),
        hint: this.authHintForStatus(result.statusCode, false),
      });
    }

    const body: JSONObject =
      result.bodyJson && typeof result.bodyJson === "object"
        ? (result.bodyJson as JSONObject)
        : {};
    const summary: JSONObject =
      body["summary"] && typeof body["summary"] === "object"
        ? (body["summary"] as JSONObject)
        : body;

    return {
      hosts: readNumberField(summary, "hosts"),
      enforcers: readNumberField(summary, "enforcers"),
      runningWorkloads: readNumberField(summary, "running_workloads"),
      runningPods: readNumberField(summary, "running_pods"),
      platform: readStringField(summary, "platform"),
      kubeVersion: readStringField(summary, "kube_version"),
    };
  }

  public async listWorkloadsBrief(options?: {
    domain?: string | undefined;
    limit?: number | undefined;
  }): Promise<Array<NeuVectorWorkload>> {
    const step: string = "NeuVector workload list";
    const headers: Dictionary<string> = await this.getAuthHeaders();
    const params: Array<string> = ["brief=true", "view=pod"];

    if (options?.domain) {
      params.push(`f_domain=${encodeURIComponent(options.domain)}`);
    }

    if (options?.limit && options.limit > 0) {
      params.push(`limit=${Math.trunc(options.limit)}`);
    }

    const result: ResponseHttpResult = await this.send({
      method: "GET",
      path: `/v1/workload?${params.join("&")}`,
      headers,
      step,
    });

    if (!ResponseHttp.isSuccess(result)) {
      throw ResponseHttp.failure({
        step,
        result,
        secrets: this.secrets(),
        hint: this.authHintForStatus(result.statusCode, false),
      });
    }

    const body: JSONObject =
      result.bodyJson && typeof result.bodyJson === "object"
        ? (result.bodyJson as JSONObject)
        : {};
    const rawList: unknown = body["workloads"];

    if (!Array.isArray(rawList)) {
      return [];
    }

    const workloads: Array<NeuVectorWorkload> = [];

    for (const item of rawList) {
      const parsed: NeuVectorWorkload | null = parseWorkload(item);

      if (parsed) {
        workloads.push(parsed);
      }
    }

    return workloads;
  }

  public async getWorkloadById(id: string): Promise<NeuVectorWorkload | null> {
    const step: string = "NeuVector workload lookup";
    const headers: Dictionary<string> = await this.getAuthHeaders();
    const result: ResponseHttpResult = await this.send({
      method: "GET",
      path: `/v1/workload/${encodeURIComponent(id)}`,
      headers,
      step,
    });

    if (result.statusCode === 404) {
      return null;
    }

    if (!ResponseHttp.isSuccess(result)) {
      throw ResponseHttp.failure({
        step,
        result,
        secrets: this.secrets(),
        hint: this.authHintForStatus(result.statusCode, false),
      });
    }

    const body: JSONObject =
      result.bodyJson && typeof result.bodyJson === "object"
        ? (result.bodyJson as JSONObject)
        : {};

    return parseWorkload(body["workload"] || body);
  }

  /*
   * Resolve a container entity value ("namespace/pod", "container-name", or
   * container ID) to the pod container that NeuVector can quarantine.
   */
  public async findWorkload(
    target: string,
  ): Promise<NeuVectorWorkloadLookupResult> {
    const spec: { namespace: string; name: string; isContainerId: boolean } =
      parseTargetSpec(target);

    if (!spec.name) {
      return { status: "not-found" };
    }

    if (spec.isContainerId) {
      const direct: NeuVectorWorkload | null = await this.getWorkloadById(
        spec.name,
      );

      if (direct) {
        /*
         * In Kubernetes, NeuVector only quarantines the pod container
         * (share_ns_with === ""). Follow share_ns_with if an event named a
         * child application container.
         */
        const pod: NeuVectorWorkload = direct.shareNsWith
          ? (await this.getWorkloadById(direct.shareNsWith)) || direct
          : direct;

        if (pod.state === "exit") {
          return { status: "exited", workload: pod };
        }

        return { status: "found", workload: pod };
      }
    }

    const workloads: Array<NeuVectorWorkload> = await this.listWorkloadsBrief({
      domain: spec.namespace || undefined,
    });
    const wantedLower: string = spec.name.toLowerCase();
    const matches: Array<NeuVectorWorkload> = workloads.filter(
      (workload: NeuVectorWorkload): boolean => {
        if (
          spec.namespace &&
          workload.domain.toLowerCase() !== spec.namespace.toLowerCase()
        ) {
          return false;
        }

        return workloadMatchesName(workload, wantedLower);
      },
    );

    if (matches.length === 0) {
      return { status: "not-found" };
    }

    const active: Array<NeuVectorWorkload> = matches.filter(
      (workload: NeuVectorWorkload): boolean => {
        return workload.state !== "exit";
      },
    );

    if (active.length === 0) {
      return { status: "exited", workload: matches[0]! };
    }

    if (active.length > 1) {
      const namespaces: Array<string> = Array.from(
        new Set(
          active
            .map((workload: NeuVectorWorkload): string => {
              return workload.domain;
            })
            .filter(Boolean),
        ),
      );

      return {
        status: "ambiguous",
        matchCount: active.length,
        namespaces,
      };
    }

    return { status: "found", workload: active[0]! };
  }

  public async quarantineWorkload(
    workload: NeuVectorWorkload,
  ): Promise<NeuVectorContainmentOutcome> {
    if (workload.state === "quarantined") {
      return NeuVectorContainmentOutcome.AlreadyDone;
    }

    if (workload.state === "exit") {
      throw new APIException("The container has already exited in NeuVector.");
    }

    if (!workload.capQuarantine) {
      throw new APIException(
        "NeuVector cannot quarantine this workload (host-network pod or system container).",
      );
    }

    const step: string = "NeuVector container quarantine";
    const headers: Dictionary<string> = await this.getAuthHeaders();
    const result: ResponseHttpResult = await this.send({
      method: "PATCH",
      path: `/v1/workload/${encodeURIComponent(workload.id)}`,
      headers,
      body: JSON.stringify({
        config: {
          quarantine: true,
        },
      }),
      step,
    });

    if (!ResponseHttp.isSuccess(result)) {
      throw ResponseHttp.failure({
        step,
        result,
        secrets: this.secrets(),
        hint: this.authHintForStatus(result.statusCode, true),
      });
    }

    return NeuVectorContainmentOutcome.Done;
  }

  public async unquarantineWorkload(
    workload: NeuVectorWorkload,
  ): Promise<NeuVectorContainmentOutcome> {
    if (workload.state !== "quarantined") {
      return NeuVectorContainmentOutcome.AlreadyDone;
    }

    const step: string = "NeuVector container release";
    const headers: Dictionary<string> = await this.getAuthHeaders();
    const result: ResponseHttpResult = await this.send({
      method: "PATCH",
      path: `/v1/workload/${encodeURIComponent(workload.id)}`,
      headers,
      body: JSON.stringify({
        config: {
          quarantine: false,
        },
      }),
      step,
    });

    if (!ResponseHttp.isSuccess(result)) {
      throw ResponseHttp.failure({
        step,
        result,
        secrets: this.secrets(),
        hint: this.authHintForStatus(result.statusCode, true),
      });
    }

    return NeuVectorContainmentOutcome.Done;
  }
}
