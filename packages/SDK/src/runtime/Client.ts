import { isPlainObject } from "./Codec";
import type {
  AnalyticsModelDescriptor,
  AnyDatabaseModelDescriptor,
  AnyModelDescriptor,
  DatabaseModelDescriptor,
} from "./Descriptor";
import { OneUptimeApiError, OneUptimeSdkError } from "./Errors";
import type { JSONObject } from "./Json";
import type { GroupBy, Query, Select, Sort } from "./Query";
import {
  createModelRegistry,
  decodeRecord,
  encodeQuery,
  encodeRecord,
  ModelRegistry,
} from "./Records";

/*
 * OneUptime's API, as the dashboard calls it (Common's ModelAPI and
 * AnalyticsModelAPI): every model's routes under /api<its path> - create,
 * get-list, count, get-item, update and delete - with its project in the
 * `tenantid` header and the caller's API key in `APIKey`.
 */

// The part of the Fetch API the client sends requests with.
export interface FetchRequest {
  readonly method: "GET" | "POST" | "PUT" | "DELETE";
  readonly headers: Record<string, string>;
  readonly body?: string;
}

export interface FetchResponse {
  readonly status: number;
  readonly statusText: string;
  text(): Promise<string>;
}

// The global fetch, or anything like it (a test's, a proxy's).
export type FetchFunction = (
  url: string,
  request: FetchRequest,
) => Promise<FetchResponse>;

export interface ClientOptions {
  // OneUptime's address: https://oneuptime.com, or your own installation's.
  readonly url: string;
  // An API key of the project (Project Settings, API Keys), sent as the APIKey header.
  readonly apiKey?: string;
  // The project to work in, sent as the tenantid header.
  readonly projectId?: string;
  // Headers to send with every request besides.
  readonly headers?: Readonly<Record<string, string>>;
  // The fetch to send requests with; the global one when not given.
  readonly fetch?: FetchFunction;
  /*
   * The models whose records a relation may hold (DATABASE_MODEL_DESCRIPTORS
   * for all of them), to read a related record field by field. A related
   * record of a model not given is read by the wire's own types.
   */
  readonly models?: ReadonlyArray<AnyDatabaseModelDescriptor>;
}

// What a request may say besides what it asks.
export interface RequestOptions {
  // The project to ask in, in place of the client's.
  readonly projectId?: string;
  /*
   * Ask in every project the key or session may read rather than in one
   * (the API's is-multi-tenant-query header), for a model that allows it.
   */
  readonly isMultiTenantRequest?: boolean;
  readonly headers?: Readonly<Record<string, string>>;
}

export interface RawRequest extends RequestOptions {
  readonly method: FetchRequest["method"];
  // From the address's root: "/api/incident/get-list".
  readonly path: string;
  readonly params?: Readonly<Record<string, string>>;
  readonly body?: unknown;
}

// A create's, an update's or a delete's choices that are not columns (the API's miscDataProps).
export interface WriteOptions extends RequestOptions {
  readonly miscDataProps?: JSONObject;
}

export interface ReadOptions<TSelect> extends RequestOptions {
  readonly select?: TSelect;
}

export interface CountOptions<TQuery> extends RequestOptions {
  readonly query?: TQuery;
}

export interface ListOptions<TQuery, TSelect, TSort, TGroupBy>
  extends RequestOptions {
  readonly query?: TQuery;
  // The fields to read. A record holds its id and the fields selected.
  readonly select?: TSelect;
  readonly sort?: TSort;
  readonly groupBy?: TGroupBy;
  // How many records: 10 when not given, at most 10,000.
  readonly limit?: number;
  readonly skip?: number;
  // Count no further than this (more match when isCountCapped is set); every record when not given.
  readonly countUpTo?: number;
}

export interface ListResult<TRecord> {
  readonly data: Array<TRecord>;
  readonly count: number;
  readonly skip: number;
  readonly limit: number;
  readonly hasMore?: boolean;
  readonly isCountCapped?: true;
}

// The API's own default page (Common's DEFAULT_LIMIT).
export const DEFAULT_LIMIT: number = 10;

const TRAILING_SLASHES: RegExp = /\/+$/;

function queryString(params: Readonly<Record<string, string>>): string {
  const pairs: Array<string> = Object.keys(params).map(
    (key: string): string => {
      return `${encodeURIComponent(key)}=${encodeURIComponent(params[key] as string)}`;
    },
  );

  return pairs.length > 0 ? `?${pairs.join("&")}` : "";
}

function numberOf(value: unknown, fallback: number): number {
  return typeof value === "number" ? value : fallback;
}

interface ParsedRuntimeUrl {
  readonly protocol: string;
  readonly origin: string;
}

type RuntimeUrlConstructor = new (input: string) => ParsedRuntimeUrl;

const HTTP_ORIGIN_PATTERN: RegExp = /^(https?):\/\/([^/?#@\s\\]+)(?:\/|$)/i;

function parseHttpOrigin(rawUrl: string, errorLabel: string): string {
  const GlobalUrl: RuntimeUrlConstructor | undefined = (
    globalThis as { URL?: RuntimeUrlConstructor | undefined }
  ).URL;
  if (GlobalUrl) {
    let parsed: ParsedRuntimeUrl;
    try {
      parsed = new GlobalUrl(rawUrl);
    } catch {
      throw new OneUptimeSdkError(`Invalid ${errorLabel}: ${rawUrl}`);
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new OneUptimeSdkError(
        `OneUptime client URL must use http: or https: (got ${parsed.protocol}).`,
      );
    }
    return parsed.origin;
  }

  const match: RegExpExecArray | null = HTTP_ORIGIN_PATTERN.exec(rawUrl);
  if (!match || !match[1] || !match[2]) {
    throw new OneUptimeSdkError(`Invalid ${errorLabel}: ${rawUrl}`);
  }
  return `${match[1].toLowerCase()}://${match[2].toLowerCase()}`;
}

export class OneUptimeClient {
  private readonly url: string;
  private readonly origin: string;
  private readonly options: ClientOptions;
  private readonly registry: ModelRegistry;

  public constructor(options: ClientOptions) {
    const trimmed: string = options.url.replace(TRAILING_SLASHES, "");
    this.origin = parseHttpOrigin(trimmed, "OneUptime client URL");
    this.url = trimmed;
    this.options = options;
    this.registry = createModelRegistry(options.models || []);
  }

  // The records of a Postgres model: `client.model(IncidentDescriptor)`.
  public model<
    TRecord,
    TColumn extends keyof TRecord & string,
    TRelation extends keyof TRecord & string,
  >(
    descriptor: DatabaseModelDescriptor<TRecord, TColumn, TRelation>,
  ): ModelClient<TRecord, TColumn, TRelation> {
    return new ModelClient<TRecord, TColumn, TRelation>(
      this,
      descriptor,
      this.registry,
    );
  }

  // The records of a ClickHouse model: `client.analyticsModel(LogDescriptor)`.
  public analyticsModel<TRecord, TColumn extends keyof TRecord & string>(
    descriptor: AnalyticsModelDescriptor<TRecord, TColumn>,
  ): ModelClient<TRecord, TColumn, never> {
    return new ModelClient<TRecord, TColumn, never>(
      this,
      descriptor,
      this.registry,
    );
  }

  /*
   * Sends a request to the API and answers with what it said, read as JSON
   * (an answer that is not JSON, as its text; none, as null). Throws
   * OneUptimeApiError when the API answers with an error.
   */
  public async request(request: RawRequest): Promise<unknown> {
    const fetchFunction: FetchFunction | undefined =
      this.options.fetch ||
      (globalThis as { fetch?: FetchFunction | undefined }).fetch;

    if (!fetchFunction) {
      throw new OneUptimeSdkError(
        "There is no fetch to send requests with: pass one in the client's options.",
      );
    }

    const headers: Record<string, string> = {
      Accept: "application/json",
    };

    if (request.body !== undefined) {
      headers["Content-Type"] = "application/json";
    }

    if (this.options.apiKey) {
      headers["APIKey"] = this.options.apiKey;
    }

    const projectId: string | undefined =
      request.projectId || this.options.projectId;

    if (request.isMultiTenantRequest) {
      headers["is-multi-tenant-query"] = "true";
    } else if (projectId) {
      headers["tenantid"] = projectId;
    }

    Object.assign(headers, this.options.headers, request.headers);

    if (
      !request.path.startsWith("/") ||
      request.path.startsWith("//") ||
      request.path.startsWith("/\\")
    ) {
      throw new OneUptimeSdkError(
        `Request path must start with a single '/': ${request.path}`,
      );
    }

    const targetUrl: string = `${this.url}${request.path}${queryString(request.params || {})}`;
    const targetOrigin: string = parseHttpOrigin(targetUrl, "request URL");
    if (targetOrigin !== this.origin) {
      throw new OneUptimeSdkError(
        `Request path resolved outside the configured OneUptime origin: ${request.path}`,
      );
    }

    const response: FetchResponse = await fetchFunction(
      targetUrl,
      request.body === undefined
        ? { method: request.method, headers: headers }
        : {
            method: request.method,
            headers: headers,
            body: JSON.stringify(request.body),
          },
    );

    const text: string = await response.text();
    let body: unknown = null;

    if (text !== "") {
      try {
        body = JSON.parse(text);
      } catch {
        body = text;
      }
    }

    if (response.status < 200 || response.status >= 300) {
      throw new OneUptimeApiError({
        status: response.status,
        statusText: response.statusText,
        body: body,
      });
    }

    return body;
  }
}

// One model's records, through its routes.
export class ModelClient<
  TRecord,
  TColumn extends keyof TRecord & string,
  TRelation extends keyof TRecord & string,
> {
  private readonly client: OneUptimeClient;
  private readonly descriptor: AnyModelDescriptor;
  private readonly registry: ModelRegistry;
  private readonly path: string;

  public constructor(
    client: OneUptimeClient,
    descriptor: AnyModelDescriptor,
    registry: ModelRegistry,
  ) {
    if (descriptor.crudApiPath === null) {
      throw new OneUptimeSdkError(
        `${descriptor.className} has no API of its own: its records are read and written through other models.`,
      );
    }

    this.client = client;
    this.descriptor = descriptor;
    this.registry = registry;
    this.path = `/api${descriptor.crudApiPath}`;
  }

  // Creates a record and answers with it, as the API stored it.
  public async create(data: TRecord, options?: WriteOptions): Promise<TRecord> {
    const answer: unknown = await this.client.request({
      ...options,
      method: "POST",
      path: this.path,
      body: {
        data: this.encode(data),
        miscDataProps: options?.miscDataProps || {},
      },
    });

    return this.decode(answer, "a create");
  }

  // A page of the records the query matches, and how many it matches.
  public async getList(
    options?: ListOptions<
      Query<TRecord, TColumn, TRelation>,
      Select<TRecord, TColumn, TRelation>,
      Sort<TColumn>,
      GroupBy<TColumn>
    >,
  ): Promise<ListResult<TRecord>> {
    const limit: number = options?.limit ?? DEFAULT_LIMIT;
    const skip: number = options?.skip ?? 0;
    const body: Record<string, unknown> = {
      query: encodeQuery(this.descriptor, options?.query || {}),
      select: options?.select || {},
      sort: options?.sort || {},
    };

    if (options?.groupBy) {
      body["groupBy"] = options.groupBy;
    }

    if (options?.countUpTo !== undefined) {
      body["countUpTo"] = options.countUpTo;
    }

    const answer: unknown = await this.client.request({
      ...options,
      method: "POST",
      path: `${this.path}/get-list`,
      params: { limit: String(limit), skip: String(skip) },
      body: body,
    });

    if (!isPlainObject(answer) || !Array.isArray(answer["data"])) {
      throw new OneUptimeSdkError(
        `OneUptime answered a list of ${this.descriptor.pluralName} without its records.`,
      );
    }

    const records: Array<TRecord> = answer["data"].map(
      (record: unknown): TRecord => {
        return this.decode(record, "a list");
      },
    );

    return {
      data: records,
      count: numberOf(answer["count"], records.length),
      skip: numberOf(answer["skip"], skip),
      limit: numberOf(answer["limit"], limit),
      ...(typeof answer["hasMore"] === "boolean"
        ? { hasMore: answer["hasMore"] }
        : {}),
      ...(answer["isCountCapped"] === true
        ? { isCountCapped: true as const }
        : {}),
    };
  }

  // How many records the query matches.
  public async count(
    options?: CountOptions<Query<TRecord, TColumn, TRelation>>,
  ): Promise<number> {
    const answer: unknown = await this.client.request({
      ...options,
      method: "POST",
      path: `${this.path}/count`,
      body: { query: encodeQuery(this.descriptor, options?.query || {}) },
    });

    if (!isPlainObject(answer) || typeof answer["count"] !== "number") {
      throw new OneUptimeSdkError(
        `OneUptime answered a count of ${this.descriptor.pluralName} without the count.`,
      );
    }

    return answer["count"];
  }

  private encodeId(id: string): string {
    const trimmed: string = id.trim();
    if (trimmed.length === 0 || trimmed === "." || trimmed === "..") {
      throw new OneUptimeSdkError(`Invalid record id: ${id}`);
    }

    return encodeURIComponent(id);
  }

  /*
   * The record with this id, its selected fields; null when there is none
   * the caller may read (the API answers both 404).
   */
  public async getItem(
    id: string,
    options?: ReadOptions<Select<TRecord, TColumn, TRelation>>,
  ): Promise<TRecord | null> {
    try {
      const answer: unknown = await this.client.request({
        ...options,
        method: "POST",
        path: `${this.path}/${this.encodeId(id)}/get-item`,
        body: { select: options?.select || {} },
      });

      return this.decode(answer, "a read");
    } catch (error) {
      if (error instanceof OneUptimeApiError && error.status === 404) {
        return null;
      }

      throw error;
    }
  }

  // Changes the fields given of the record with this id.
  public async update(
    id: string,
    data: TRecord,
    options?: WriteOptions,
  ): Promise<void> {
    await this.client.request({
      ...options,
      method: "PUT",
      path: `${this.path}/${this.encodeId(id)}`,
      body: {
        data: this.encode(data),
        miscDataProps: options?.miscDataProps || {},
      },
    });
  }

  // Deletes the record with this id.
  public async delete(id: string, options?: WriteOptions): Promise<void> {
    await this.client.request({
      ...options,
      method: "DELETE",
      path: `${this.path}/${this.encodeId(id)}`,
      ...(options?.miscDataProps
        ? { body: { miscDataProps: options.miscDataProps } }
        : {}),
    });
  }

  private encode(data: TRecord): JSONObject {
    return encodeRecord(
      this.descriptor,
      data as unknown as Readonly<Record<string, unknown>>,
      this.registry,
    );
  }

  private decode(answer: unknown, what: string): TRecord {
    if (!isPlainObject(answer)) {
      throw new OneUptimeSdkError(
        `OneUptime answered ${what} of ${this.descriptor.singularName} without the record.`,
      );
    }

    return decodeRecord(
      this.descriptor,
      answer,
      this.registry,
    ) as unknown as TRecord;
  }
}
