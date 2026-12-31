import { afterEach, describe, expect, test } from "@jest/globals";
import { LogDescriptor } from "../src/generated/AnalyticsModels/Log";
import {
  Incident,
  IncidentDescriptor,
} from "../src/generated/DatabaseModels/Incident";
import { IncidentStateDescriptor } from "../src/generated/DatabaseModels/IncidentState";
import { ResourceAiAgentDescriptor } from "../src/generated/DatabaseModels/ResourceAiAgent";
import { RumSessionDescriptor } from "../src/generated/AnalyticsModels/RumSession";
import {
  DEFAULT_LIMIT,
  FetchFunction,
  FetchRequest,
  FetchResponse,
  ListResult,
  ModelClient,
  OneUptimeClient,
} from "../src/runtime/Client";
import { encodeDateTime, encodeObjectId } from "../src/runtime/Codec";
import type { AnyDatabaseModelDescriptor } from "../src/runtime/Descriptor";
import { OneUptimeApiError, OneUptimeSdkError } from "../src/runtime/Errors";
import { Filter } from "../src/runtime/Query";

const URL: string = "https://oneuptime.example.com";
const API_KEY: string = "9b6d1f70-3f6c-4c3e-8a32-9f1d2c3b4a50";
const PROJECT_ID: string = "6ee0a2a2-0b1f-4a8e-9b51-36c4a2d1e0a1";
const INCIDENT_ID: string = "c0ffee00-0000-4000-8000-000000000001";
const STATE_ID: string = "1c9f3a3e-7f43-4a5d-a9b7-7d35a1f0b2c4";
const DECLARED_AT: Date = new Date("2026-05-04T03:02:01.000Z");

interface Answer {
  status?: number;
  statusText?: string;
  body?: unknown;
  text?: string;
}

interface Sent {
  url: string;
  request: FetchRequest;
}

// A fetch that answers each request with the next answer, and keeps what was sent.
function fakeFetch(answers: Array<Answer>): {
  fetch: FetchFunction;
  sent: Array<Sent>;
} {
  const sent: Array<Sent> = [];

  const fetch: FetchFunction = async (
    url: string,
    request: FetchRequest,
  ): Promise<FetchResponse> => {
    sent.push({ url: url, request: request });

    const answer: Answer = answers.shift() || {};

    return {
      status: answer.status ?? 200,
      statusText: answer.statusText ?? "OK",
      text: async (): Promise<string> => {
        if (answer.text !== undefined) {
          return answer.text;
        }

        return answer.body === undefined ? "" : JSON.stringify(answer.body);
      },
    };
  };

  return { fetch: fetch, sent: sent };
}

function bodyOf(sent: Sent | undefined): unknown {
  return JSON.parse(sent?.request.body || "null");
}

function incidents(
  answers: Array<Answer>,
  models?: ReadonlyArray<AnyDatabaseModelDescriptor>,
): {
  client: ModelClient<
    Incident,
    keyof typeof IncidentDescriptor.columns & string,
    keyof typeof IncidentDescriptor.relations & string
  >;
  sent: Array<Sent>;
} {
  const { fetch, sent } = fakeFetch(answers);
  const client: OneUptimeClient = new OneUptimeClient({
    url: `${URL}//`,
    apiKey: API_KEY,
    projectId: PROJECT_ID,
    fetch: fetch,
    ...(models ? { models: models } : {}),
  });

  return { client: client.model(IncidentDescriptor), sent: sent };
}

describe("a model's routes, as the dashboard calls them", () => {
  test("create: POST /api<path> with the record as data, read back as the API stored it", async () => {
    const { client, sent } = incidents([
      {
        body: {
          _id: INCIDENT_ID,
          title: "Database down",
          declaredAt: encodeDateTime(DECLARED_AT),
          projectId: encodeObjectId(PROJECT_ID),
          currentIncidentState: {
            _id: STATE_ID,
            createdAt: encodeDateTime(DECLARED_AT),
          },
        },
      },
    ]);

    const created: Incident = await client.create({
      title: "Database down",
      declaredAt: DECLARED_AT,
      projectId: PROJECT_ID,
    });

    expect(sent).toHaveLength(1);
    expect(sent[0]?.url).toBe(`${URL}/api/incident`);
    expect(sent[0]?.request.method).toBe("POST");
    expect(sent[0]?.request.headers).toEqual({
      Accept: "application/json",
      "Content-Type": "application/json",
      APIKey: API_KEY,
      tenantid: PROJECT_ID,
    });
    expect(bodyOf(sent[0])).toEqual({
      data: {
        title: "Database down",
        declaredAt: encodeDateTime(DECLARED_AT),
        projectId: encodeObjectId(PROJECT_ID),
      },
      miscDataProps: {},
    });
    expect(created).toEqual({
      _id: INCIDENT_ID,
      title: "Database down",
      declaredAt: DECLARED_AT,
      projectId: PROJECT_ID,
      // IncidentState's descriptor was not given: read by the wire's own types.
      currentIncidentState: { _id: STATE_ID, createdAt: DECLARED_AT },
    });
  });

  test("create: sends the choices that are not columns, and refuses an answer without the record", async () => {
    const { client, sent } = incidents([{ body: [] }]);

    await expect(
      client.create(
        { title: "x" },
        { miscDataProps: { notifySubscribers: false } },
      ),
    ).rejects.toThrow(
      new OneUptimeSdkError(
        "OneUptime answered a create of Incident without the record.",
      ),
    );
    expect(bodyOf(sent[0])).toEqual({
      data: { title: "x" },
      miscDataProps: { notifySubscribers: false },
    });
  });

  test("getList: POST /api<path>/get-list?limit&skip with the query, the fields and the order", async () => {
    const { client, sent } = incidents(
      [
        {
          body: {
            data: [
              {
                _id: INCIDENT_ID,
                declaredAt: encodeDateTime(DECLARED_AT),
                currentIncidentState: {
                  _id: STATE_ID,
                  createdAt: encodeDateTime(DECLARED_AT),
                },
              },
            ],
            count: 31,
            skip: 20,
            limit: 5,
            hasMore: true,
            isCountCapped: true,
          },
        },
      ],
      [IncidentStateDescriptor],
    );

    const list: ListResult<Incident> = await client.getList({
      query: {
        projectId: PROJECT_ID,
        declaredAt: Filter.greaterThan(DECLARED_AT),
        title: Filter.search("database"),
      },
      select: {
        title: true,
        declaredAt: true,
        currentIncidentState: { name: true, color: true },
      },
      sort: { declaredAt: "DESC" },
      groupBy: { projectId: true },
      limit: 5,
      skip: 20,
      countUpTo: 1000,
    });

    expect(sent[0]?.url).toBe(`${URL}/api/incident/get-list?limit=5&skip=20`);
    expect(sent[0]?.request.method).toBe("POST");
    expect(bodyOf(sent[0])).toEqual({
      query: {
        projectId: encodeObjectId(PROJECT_ID),
        declaredAt: {
          _type: "GreaterThan",
          value: encodeDateTime(DECLARED_AT),
        },
        title: { _type: "Search", value: "database" },
      },
      select: {
        title: true,
        declaredAt: true,
        currentIncidentState: { name: true, color: true },
      },
      sort: { declaredAt: "DESC" },
      groupBy: { projectId: true },
      countUpTo: 1000,
    });
    expect(list).toEqual({
      data: [
        {
          _id: INCIDENT_ID,
          declaredAt: DECLARED_AT,
          currentIncidentState: { _id: STATE_ID, createdAt: DECLARED_AT },
        },
      ],
      count: 31,
      skip: 20,
      limit: 5,
      hasMore: true,
      isCountCapped: true,
    });
  });

  test("getList: the API's first page by default, and what an answer leaves out from the request", async () => {
    const { client, sent } = incidents([{ body: { data: [{}, {}] } }]);

    const list: ListResult<Incident> = await client.getList();

    expect(sent[0]?.url).toBe(
      `${URL}/api/incident/get-list?limit=${DEFAULT_LIMIT}&skip=0`,
    );
    expect(bodyOf(sent[0])).toEqual({ query: {}, select: {}, sort: {} });
    expect(list).toEqual({ data: [{}, {}], count: 2, skip: 0, limit: 10 });
  });

  test("getList: refuses an answer without its records", async () => {
    const { client } = incidents([{ body: { count: 1 } }, { text: "<html>" }]);

    await expect(client.getList()).rejects.toThrow(
      "OneUptime answered a list of Incidents without its records.",
    );
    await expect(client.getList()).rejects.toThrow(OneUptimeSdkError);
  });

  test("count: POST /api<path>/count with the query", async () => {
    const { client, sent } = incidents([
      { body: { count: 12 } },
      { body: { total: 12 } },
    ]);

    await expect(
      client.count({ query: { currentIncidentStateId: STATE_ID } }),
    ).resolves.toBe(12);
    expect(sent[0]?.url).toBe(`${URL}/api/incident/count`);
    expect(bodyOf(sent[0])).toEqual({
      query: { currentIncidentStateId: encodeObjectId(STATE_ID) },
    });

    await expect(client.count()).rejects.toThrow(
      "OneUptime answered a count of Incidents without the count.",
    );
    expect(bodyOf(sent[1])).toEqual({ query: {} });
  });

  test("getItem: POST /api<path>/<id>/get-item with the fields; none to read is null", async () => {
    const { client, sent } = incidents([
      { body: { _id: INCIDENT_ID, declaredAt: encodeDateTime(DECLARED_AT) } },
      {
        status: 404,
        statusText: "Not Found",
        body: { message: "Incident not found." },
      },
      {
        status: 500,
        statusText: "Internal Server Error",
        body: { message: "Boom." },
      },
      { body: "a record" },
    ]);

    await expect(
      client.getItem(INCIDENT_ID, { select: { declaredAt: true } }),
    ).resolves.toEqual({ _id: INCIDENT_ID, declaredAt: DECLARED_AT });
    expect(sent[0]?.url).toBe(`${URL}/api/incident/${INCIDENT_ID}/get-item`);
    expect(bodyOf(sent[0])).toEqual({ select: { declaredAt: true } });

    await expect(client.getItem("a/b")).resolves.toBeNull();
    expect(sent[1]?.url).toBe(`${URL}/api/incident/a%2Fb/get-item`);
    expect(bodyOf(sent[1])).toEqual({ select: {} });

    await expect(client.getItem(INCIDENT_ID)).rejects.toThrow(
      new OneUptimeApiError({
        status: 500,
        statusText: "Internal Server Error",
        body: { message: "Boom." },
      }),
    );
    await expect(client.getItem(INCIDENT_ID)).rejects.toThrow(
      "OneUptime answered a read of Incident without the record.",
    );
  });

  test("update: PUT /api<path>/<id> with the fields to change", async () => {
    const { client, sent } = incidents([{ body: {} }, { body: {} }]);

    await client.update(INCIDENT_ID, {
      title: "Database back",
      rootCause: null,
    });
    await client.update(
      INCIDENT_ID,
      { currentIncidentStateId: STATE_ID },
      { miscDataProps: { notify: true } },
    );

    expect(sent[0]?.url).toBe(`${URL}/api/incident/${INCIDENT_ID}`);
    expect(sent[0]?.request.method).toBe("PUT");
    expect(bodyOf(sent[0])).toEqual({
      data: { title: "Database back", rootCause: null },
      miscDataProps: {},
    });
    expect(bodyOf(sent[1])).toEqual({
      data: { currentIncidentStateId: encodeObjectId(STATE_ID) },
      miscDataProps: { notify: true },
    });
  });

  test("delete: DELETE /api<path>/<id>, with a body only for choices besides the record", async () => {
    const { client, sent } = incidents([{ body: {} }, { body: {} }]);

    await client.delete(INCIDENT_ID);
    await client.delete(INCIDENT_ID, {
      miscDataProps: { reason: "duplicate" },
    });

    expect(sent[0]?.url).toBe(`${URL}/api/incident/${INCIDENT_ID}`);
    expect(sent[0]?.request.method).toBe("DELETE");
    expect(sent[0]?.request.body).toBeUndefined();
    expect(sent[0]?.request.headers["Content-Type"]).toBeUndefined();
    expect(bodyOf(sent[1])).toEqual({ miscDataProps: { reason: "duplicate" } });
    expect(sent[1]?.request.headers["Content-Type"]).toBe("application/json");
  });

  test("a model without an API of its own has no client", () => {
    const client: OneUptimeClient = new OneUptimeClient({ url: URL });

    expect(() => {
      return client.model(ResourceAiAgentDescriptor);
    }).toThrow(
      new OneUptimeSdkError(
        "ResourceAiAgent has no API of its own: its records are read and written through other models.",
      ),
    );
    expect(() => {
      return client.analyticsModel(RumSessionDescriptor);
    }).toThrow(
      "RumSession has no API of its own: its records are read and written through other models.",
    );
  });
});

describe("a ClickHouse model's routes", () => {
  test("its data takes dates as text and ids as they are; its queries the wire's form", async () => {
    const { fetch, sent } = fakeFetch([
      {
        body: {
          _id: INCIDENT_ID,
          time: "2026-05-04T03:02:01.000Z",
          timeUnixNano: "1777863721000000000",
        },
      },
      { body: { data: [], count: 0, skip: 0, limit: 10 } },
    ]);
    const logs: ModelClient<
      import("../src/generated/AnalyticsModels/Log").Log,
      keyof typeof LogDescriptor.columns & string,
      never
    > = new OneUptimeClient({
      url: URL,
      projectId: PROJECT_ID,
      fetch: fetch,
    }).analyticsModel(LogDescriptor);

    await expect(
      logs.create({
        time: DECLARED_AT,
        projectId: PROJECT_ID,
        body: "started",
      }),
    ).resolves.toEqual({
      _id: INCIDENT_ID,
      time: DECLARED_AT,
      timeUnixNano: 1777863721000000000,
    });
    expect(sent[0]?.url).toBe(`${URL}/api/logs`);
    expect(bodyOf(sent[0])).toEqual({
      data: {
        time: "2026-05-04T03:02:01.000Z",
        projectId: PROJECT_ID,
        body: "started",
      },
      miscDataProps: {},
    });

    await logs.getList({
      query: { time: Filter.greaterThan(DECLARED_AT), projectId: PROJECT_ID },
      sort: { time: "DESC" },
    });
    expect(sent[1]?.url).toBe(`${URL}/api/logs/get-list?limit=10&skip=0`);
    expect(bodyOf(sent[1])).toEqual({
      query: {
        time: { _type: "GreaterThan", value: encodeDateTime(DECLARED_AT) },
        projectId: encodeObjectId(PROJECT_ID),
      },
      select: {},
      sort: { time: "DESC" },
    });
  });
});

describe("OneUptimeClient.request", () => {
  const globalFetch: unknown = (globalThis as Record<string, unknown>)["fetch"];

  afterEach(() => {
    (globalThis as Record<string, unknown>)["fetch"] = globalFetch;
  });

  test("asks in every project, or in another, as the request says; headers of the client's and the request's own", async () => {
    const { fetch, sent } = fakeFetch([{}, {}]);
    const client: OneUptimeClient = new OneUptimeClient({
      url: URL,
      projectId: PROJECT_ID,
      headers: { "X-Client": "sdk", Authorization: "Bearer session" },
      fetch: fetch,
    });

    await expect(
      client.request({
        method: "GET",
        path: "/api/incident/get-list",
        isMultiTenantRequest: true,
        params: { "a b": "c&d" },
      }),
    ).resolves.toBeNull();
    expect(sent[0]?.url).toBe(`${URL}/api/incident/get-list?a%20b=c%26d`);
    expect(sent[0]?.request).toEqual({
      method: "GET",
      headers: {
        Accept: "application/json",
        "is-multi-tenant-query": "true",
        "X-Client": "sdk",
        Authorization: "Bearer session",
      },
    });

    await client.request({
      method: "POST",
      path: "/api/incident/count",
      projectId: "another-project",
      headers: { "X-Client": "test" },
      body: { query: {} },
    });
    expect(sent[1]?.request.headers).toEqual({
      Accept: "application/json",
      "Content-Type": "application/json",
      tenantid: "another-project",
      "X-Client": "test",
      Authorization: "Bearer session",
    });
  });

  test("sends no project and no key the client was not given", async () => {
    const { fetch, sent } = fakeFetch([{ text: "plain words" }]);

    await expect(
      new OneUptimeClient({ url: URL, fetch: fetch }).request({
        method: "GET",
        path: "/api/version",
      }),
    ).resolves.toBe("plain words");
    expect(sent[0]?.request.headers).toEqual({ Accept: "application/json" });
  });

  test("uses the global fetch when given none, and says so when there is none", async () => {
    const { fetch, sent } = fakeFetch([{ body: { version: "18.8.0" } }]);
    const client: OneUptimeClient = new OneUptimeClient({ url: URL });

    (globalThis as Record<string, unknown>)["fetch"] = fetch;
    await expect(
      client.request({ method: "GET", path: "/api/version" }),
    ).resolves.toEqual({ version: "18.8.0" });
    expect(sent[0]?.url).toBe(`${URL}/api/version`);

    (globalThis as Record<string, unknown>)["fetch"] = undefined;
    await expect(
      client.request({ method: "GET", path: "/api/version" }),
    ).rejects.toThrow(
      new OneUptimeSdkError(
        "There is no fetch to send requests with: pass one in the client's options.",
      ),
    );
  });

  test("an error answer throws OneUptimeApiError with the API's words, or its status", async () => {
    const { fetch } = fakeFetch([
      {
        status: 400,
        statusText: "Bad Request",
        body: { message: "Limit should be less than 10000" },
      },
      {
        status: 503,
        statusText: "Service Unavailable",
        text: "<html>down</html>",
      },
      { status: 502, statusText: "", body: { error: 1 } },
      { status: 302, statusText: "Found", body: null },
    ]);
    const client: OneUptimeClient = new OneUptimeClient({
      url: URL,
      fetch: fetch,
    });

    const refused: unknown = await client
      .request({ method: "POST", path: "/api/incident/get-list" })
      .catch((error: unknown): unknown => {
        return error;
      });

    expect(refused).toBeInstanceOf(OneUptimeApiError);
    expect((refused as OneUptimeApiError).name).toBe("OneUptimeApiError");
    expect((refused as OneUptimeApiError).message).toBe(
      "Limit should be less than 10000",
    );
    expect((refused as OneUptimeApiError).status).toBe(400);
    expect((refused as OneUptimeApiError).body).toEqual({
      message: "Limit should be less than 10000",
    });

    await expect(client.request({ method: "GET", path: "/" })).rejects.toThrow(
      "OneUptime answered 503 Service Unavailable.",
    );
    await expect(client.request({ method: "GET", path: "/" })).rejects.toThrow(
      "OneUptime answered 502.",
    );
    await expect(client.request({ method: "GET", path: "/" })).rejects.toThrow(
      "OneUptime answered 302 Found.",
    );
  });

  test("OneUptimeSdkError says what it is", () => {
    const error: OneUptimeSdkError = new OneUptimeSdkError("No fetch.");

    expect(error).toBeInstanceOf(Error);
    expect(error.name).toBe("OneUptimeSdkError");
    expect(error.message).toBe("No fetch.");
  });

  test("rejects non-http(s) base URLs, origin-escaping request paths, and path-traversal IDs", async () => {
    const { fetch, sent } = fakeFetch([]);

    expect(() => {
      return new OneUptimeClient({ url: "javascript:alert(1)", fetch: fetch });
    }).toThrow(OneUptimeSdkError);

    expect(() => {
      return new OneUptimeClient({ url: "not a url", fetch: fetch });
    }).toThrow(OneUptimeSdkError);

    const client: OneUptimeClient = new OneUptimeClient({
      url: URL,
      apiKey: API_KEY,
      projectId: PROJECT_ID,
      fetch: fetch,
    });

    await expect(
      client.request({ method: "GET", path: "@attacker.example/steal" }),
    ).rejects.toThrow(OneUptimeSdkError);

    await expect(
      client.request({ method: "GET", path: "//attacker.example/steal" }),
    ).rejects.toThrow(OneUptimeSdkError);

    await expect(
      client.request({ method: "GET", path: "/\\attacker.example/steal" }),
    ).rejects.toThrow(OneUptimeSdkError);

    await expect(
      client.request({ method: "GET", path: "/\t/attacker.example/steal" }),
    ).rejects.toThrow(OneUptimeSdkError);

    await expect(
      client.request({ method: "GET", path: "/api/\u007f" }),
    ).rejects.toThrow(OneUptimeSdkError);

    const savedUrl: unknown = (globalThis as { URL?: unknown }).URL;
    try {
      (globalThis as { URL?: unknown }).URL = undefined;
      expect(() => {
        return new OneUptimeClient({ url: URL, fetch: fetch });
      }).not.toThrow();
      expect(() => {
        return new OneUptimeClient({
          url: "javascript:alert(1)",
          fetch: fetch,
        });
      }).toThrow(OneUptimeSdkError);
    } finally {
      (globalThis as { URL?: unknown }).URL = savedUrl;
    }

    const model: ModelClient<
      Incident,
      keyof typeof IncidentDescriptor.columns & string,
      keyof typeof IncidentDescriptor.relations & string
    > = client.model(IncidentDescriptor);

    await expect(model.getItem(".")).rejects.toThrow(OneUptimeSdkError);
    await expect(model.update("..", { title: "x" })).rejects.toThrow(
      OneUptimeSdkError,
    );
    await expect(model.delete("")).rejects.toThrow(OneUptimeSdkError);
    await expect(model.delete("   ")).rejects.toThrow(OneUptimeSdkError);

    expect(sent).toHaveLength(0);
  });
});
