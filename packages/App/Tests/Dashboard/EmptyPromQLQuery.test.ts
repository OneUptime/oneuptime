import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import fs from "fs";
import path from "path";

/*
 * Issue #22007: asking the server why a PromQL query came back empty - what is
 * sent, how often, and what is read of the answer. The browser-bound modules
 * are mocked: Common/UI/Config reads `window` at import time.
 */
jest.mock("Common/UI/Config", () => {
  const { default: MockURL } = jest.requireActual("Common/Types/API/URL") as {
    default: { fromString: (value: string) => unknown };
  };
  return {
    __esModule: true,
    APP_API_URL: MockURL.fromString("http://localhost/api"),
  };
});

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: { getCommonHeaders: jest.fn() },
  };
});

jest.mock("Common/UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: { post: jest.fn() },
  };
});

jest.mock("Common/UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: { getCurrentProjectId: jest.fn() },
  };
});

import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import EmptyPromQLQueryUtil, {
  EmptyPromQLQuery,
  EmptyPromQLReason,
  EmptyPromQLReasonKind,
} from "../../FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery";

const postMock: jest.Mock = API.post as unknown as jest.Mock;
const getCommonHeadersMock: jest.Mock =
  ModelAPI.getCommonHeaders as unknown as jest.Mock;
const getProjectIdMock: jest.Mock =
  ProjectUtil.getCurrentProjectId as unknown as jest.Mock;

const TENANT_HEADERS: Dictionary<string> = {
  tenantid: "3f1b6b0e-0000-4000-8000-0000000000aa",
};

const PROJECT_ID: string = "3f1b6b0e-0000-4000-8000-0000000000aa";
const OTHER_PROJECT_ID: string = "3f1b6b0e-0000-4000-8000-0000000000bb";

const SECOND_MS: number = 1000;
const MINUTE_MS: number = 60 * SECOND_MS;

// Every reason, as the server's own test tells it.
const TOLD: JSONObject = JSON.parse(
  fs.readFileSync(
    path.join(
      __dirname,
      "../../../../rust/crates/ou-analytics-api/tests/fixtures/empty_promql_reasons.json",
    ),
    "utf8",
  ),
) as JSONObject;

let nowMs: number = 0;

// The last quarter of an hour, as a board that refreshes asks about it.
const lastQuarter: (
  query: string,
  more?: Partial<EmptyPromQLQuery>,
) => EmptyPromQLQuery = (
  query: string,
  more?: Partial<EmptyPromQLQuery>,
): EmptyPromQLQuery => {
  return {
    query,
    startDate: new Date(nowMs - 15 * MINUTE_MS),
    endDate: new Date(nowMs),
    ...more,
  };
};

interface CallOptions {
  url: URL;
  data: JSONObject;
  headers: Dictionary<string>;
}

const askedOf: () => Array<string> = (): Array<string> => {
  return postMock.mock.calls.map((call: Array<unknown>): string => {
    return (call[0] as CallOptions).data["query"] as string;
  });
};

const answer: (body: JSONObject) => void = (body: JSONObject): void => {
  postMock.mockImplementation((): Promise<HTTPResponse<JSONObject>> => {
    return Promise.resolve(new HTTPResponse<JSONObject>(200, body, {}));
  });
};

const passTime: (timeMs: number) => void = (timeMs: number): void => {
  nowMs += timeMs;
  jest.setSystemTime(nowMs);
};

/*
 * What was asked is kept for the page's life, so each test asks an hour
 * after the one before.
 */
let testNumber: number = 0;

beforeEach(() => {
  testNumber += 1;
  nowMs = new Date("2026-12-29T10:00:00.000Z").getTime() + testNumber * 3600000;
  jest.useFakeTimers();
  jest.setSystemTime(nowMs);
  postMock.mockReset();
  getCommonHeadersMock.mockReset();
  getCommonHeadersMock.mockReturnValue(TENANT_HEADERS);
  getProjectIdMock.mockReset();
  getProjectIdMock.mockReturnValue(PROJECT_ID);
  answer({ reasons: [] });
});

afterEach(() => {
  jest.useRealTimers();
});

describe("what is asked", () => {
  test("the query as it was run, over its time range, as the person looking", async () => {
    await EmptyPromQLQueryUtil.getReasons(lastQuarter("rate(up[5m])"));

    expect(postMock).toHaveBeenCalledTimes(1);

    const call: CallOptions = postMock.mock.calls[0]![0] as CallOptions;

    expect(call.url.toString()).toBe(
      "http://localhost/api/telemetry/metrics/explain-empty-query",
    );
    expect(call.headers).toBe(TENANT_HEADERS);
    // Nothing of what was not chosen: the server takes a chart's step then.
    expect(call.data).toEqual({
      query: "rate(up[5m])",
      startTime: new Date(nowMs - 15 * MINUTE_MS).toISOString(),
      endTime: new Date(nowMs).toISOString(),
    });
  });

  test("with the step that was chosen for it, or at the end of the range alone", async () => {
    await EmptyPromQLQueryUtil.getReasons(
      lastQuarter("up", { stepInSeconds: 4, run: 1 }),
    );
    await EmptyPromQLQueryUtil.getReasons(
      lastQuarter("up", { isInstant: true, stepInSeconds: undefined }),
    );
    await EmptyPromQLQueryUtil.getReasons(
      lastQuarter("up", { isInstant: false }),
    );

    const sent: Array<JSONObject> = postMock.mock.calls.map(
      (call: Array<unknown>): JSONObject => {
        return (call[0] as CallOptions).data;
      },
    );

    expect(sent[0]).toMatchObject({ stepInSeconds: 4 });
    // The run is the page's to count, and no word of it is sent.
    expect(sent[0]).not.toHaveProperty("run");
    expect(sent[0]).not.toHaveProperty("isInstant");
    expect(sent[1]).toMatchObject({ isInstant: true });
    expect(sent[1]).not.toHaveProperty("stepInSeconds");
    expect(sent[2]).not.toHaveProperty("isInstant");
  });
});

describe("how often it is asked", () => {
  test("two widgets with one query ask once, and both are told", async () => {
    answer({ reasons: [{ kind: "NothingMatched" }] });

    const [first, second] = await Promise.all([
      EmptyPromQLQueryUtil.getReasons(lastQuarter("up == 2")),
      EmptyPromQLQueryUtil.getReasons(lastQuarter("up == 2")),
    ]);

    expect(postMock).toHaveBeenCalledTimes(1);
    expect(first).toEqual([{ kind: EmptyPromQLReasonKind.NothingMatched }]);
    expect(second).toEqual(first);
  });

  test("a board that refreshes every ten seconds for an hour asks once in five minutes", async () => {
    for (let refresh: number = 0; refresh < 360; refresh++) {
      await EmptyPromQLQueryUtil.getReasons(lastQuarter("up == 2"));
      passTime(10 * SECOND_MS);
    }

    expect(postMock).toHaveBeenCalledTimes(12);
  });

  test("a range that stays where it is is asked about again after five minutes too", async () => {
    const range: EmptyPromQLQuery = lastQuarter("up == 2");

    await EmptyPromQLQueryUtil.getReasons(range);
    passTime(5 * MINUTE_MS - 1);
    await EmptyPromQLQueryUtil.getReasons(range);
    expect(postMock).toHaveBeenCalledTimes(1);

    passTime(1);
    await EmptyPromQLQueryUtil.getReasons(range);
    expect(postMock).toHaveBeenCalledTimes(2);
  });

  test("another query, range, project or kind of answer is another question", async () => {
    const asked: Array<() => EmptyPromQLQuery> = [
      (): EmptyPromQLQuery => {
        return lastQuarter("up");
      },
      (): EmptyPromQLQuery => {
        return lastQuarter("up ");
      },
      (): EmptyPromQLQuery => {
        return lastQuarter("up", { isInstant: true });
      },
      (): EmptyPromQLQuery => {
        return lastQuarter("up", { stepInSeconds: 60 });
      },
      (): EmptyPromQLQuery => {
        return lastQuarter("up", {
          startDate: new Date(nowMs - 60 * MINUTE_MS),
        });
      },
    ];

    for (let round: number = 0; round < 2; round++) {
      for (const ask of asked) {
        await EmptyPromQLQueryUtil.getReasons(ask());
      }
    }

    expect(postMock).toHaveBeenCalledTimes(asked.length);

    getProjectIdMock.mockReturnValue(OTHER_PROJECT_ID);
    await EmptyPromQLQueryUtil.getReasons(asked[0]!());
    expect(postMock).toHaveBeenCalledTimes(asked.length + 1);
  });

  test("each press of Run asks anew", async () => {
    for (const run of [1, 2, 2, 3]) {
      await EmptyPromQLQueryUtil.getReasons(lastQuarter("up", { run }));
    }

    expect(askedOf()).toEqual(["up", "up", "up"]);
  });

  test("a server that does not answer is no reason, and is left alone for a while", async () => {
    postMock.mockRejectedValue(new Error("Network Error") as never);
    expect(await EmptyPromQLQueryUtil.getReasons(lastQuarter("up"))).toEqual(
      [],
    );

    postMock.mockResolvedValue(
      new HTTPErrorResponse(503, { message: "Try again." }, {}) as never,
    );
    expect(await EmptyPromQLQueryUtil.getReasons(lastQuarter("down"))).toEqual(
      [],
    );

    answer({ reasons: [{ kind: "NothingMatched" }] });
    expect(await EmptyPromQLQueryUtil.getReasons(lastQuarter("up"))).toEqual(
      [],
    );
    expect(postMock).toHaveBeenCalledTimes(2);

    passTime(5 * MINUTE_MS);
    expect(await EmptyPromQLQueryUtil.getReasons(lastQuarter("up"))).toEqual([
      { kind: EmptyPromQLReasonKind.NothingMatched },
    ]);
  });
});

describe("what is read of the answer", () => {
  test("every reason the server tells, in its order", async () => {
    answer(TOLD);

    const reasons: Array<EmptyPromQLReason> =
      await EmptyPromQLQueryUtil.getReasons(lastQuarter("up"));

    expect(reasons).toEqual([
      {
        kind: EmptyPromQLReasonKind.UnknownMetric,
        metric: "http_requsts_total",
        suggestions: ["http_requests_total", "http_request_size_bytes"],
      },
      {
        kind: EmptyPromQLReasonKind.UnknownMetric,
        metric: "up",
        suggestions: [],
      },
      {
        kind: EmptyPromQLReasonKind.NoData,
        metric: "http_requests_total",
        earlierBy: null,
      },
      {
        kind: EmptyPromQLReasonKind.NoData,
        metric: "http_requests_total",
        earlierBy: "1w",
      },
      {
        kind: EmptyPromQLReasonKind.MissingLabels,
        metric: "http_requests_total",
        missing: ["staus_code"],
        labels: ["status_code", "http_route", "instance", "job", "method"],
        moreLabels: 3,
      },
      {
        kind: EmptyPromQLReasonKind.MissingLabels,
        metric: "http_requests_total",
        missing: ["zone", "region"],
        labels: ["job"],
        moreLabels: 0,
      },
      {
        kind: EmptyPromQLReasonKind.MissingLabels,
        metric: "queue_size",
        missing: ["job"],
        labels: [],
        moreLabels: 0,
      },
      {
        kind: EmptyPromQLReasonKind.NoMatch,
        metric: "http_requests_total",
        matchers: ['job="chekout"', 'method=~"GET|POST"'],
      },
      { kind: EmptyPromQLReasonKind.NoBucketLabel },
      {
        kind: EmptyPromQLReasonKind.ShortRange,
        metric: "http_requests_total",
        functionName: "rate",
        range: "1m",
        enough: "5m",
      },
      {
        kind: EmptyPromQLReasonKind.ShortRange,
        metric: "backups_total",
        functionName: "increase",
        range: "1h",
        enough: null,
      },
      { kind: EmptyPromQLReasonKind.NothingMatched },
    ]);
  });

  test("nothing of one that this page has no words for, or that lacks what it is about", async () => {
    answer({
      reasons: [
        { kind: "SomethingNew", metric: "up" },
        { kind: "UnknownMetric" },
        { kind: "NoData", metric: "" },
        { kind: "MissingLabels", metric: "up", missing: [], labels: ["job"] },
        { kind: "NoMatch", metric: "up" },
        { kind: "ShortRange", metric: "up", function: "rate" },
        null,
        "NothingMatched",
        { kind: "NoData", metric: "up" },
      ],
    });

    expect(await EmptyPromQLQueryUtil.getReasons(lastQuarter("up"))).toEqual([
      { kind: EmptyPromQLReasonKind.NoData, metric: "up", earlierBy: null },
    ]);
  });

  test("none where the answer holds none", async () => {
    for (const [run, body] of [
      {},
      { reasons: null },
      { reasons: "none" },
    ].entries()) {
      answer(body as JSONObject);

      expect(
        await EmptyPromQLQueryUtil.getReasons(lastQuarter("up", { run })),
      ).toEqual([]);
    }
  });
});
