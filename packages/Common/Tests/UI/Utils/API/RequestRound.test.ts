import CoreAPI, { APIFetchOptions } from "../../../../Utils/API";
import BaseAPI from "../../../../UI/Utils/API/API";
import RequestsInFlight from "../../../../UI/Utils/API/RequestsInFlight";
import RequestRound from "../../../../UI/Utils/API/RequestRound";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import { JSONObject } from "../../../../Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE REQUESTS A PAGE IS WAITING ON, AND A ROUND OF THEM (#12438).
 *
 * Every request the browser's client sends (the UI's API.fetch, which get,
 * post, ModelAPI and AnalyticsModelAPI all send through) is handed to
 * RequestsInFlight's watchers as it leaves. A RequestRound counts every
 * request sent from its start, and is over once it was told everything has
 * been asked to send (allStarted), every request it counted has answered,
 * and nothing has been sent for a quiet period - or at its longest wait.
 * A dashboard's auto-refresh waits for its last round before it starts the
 * next (UseDashboardRefresh).
 */

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (error: Error) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve: (value: T) => void = (): void => {
    // Replaced below.
  };
  let reject: (error: Error) => void = (): void => {
    // Replaced below.
  };

  const promise: Promise<T> = new Promise<T>(
    (
      resolvePromise: (value: T) => void,
      rejectPromise: (error: Error) => void,
    ) => {
      resolve = resolvePromise;
      reject = rejectPromise;
    },
  );

  return { promise, resolve, reject };
}

async function flushPromises(): Promise<void> {
  for (let turn: number = 0; turn < 20; turn++) {
    await Promise.resolve();
  }
}

// Fake time on in steps, with the promises each step settles run before the next.
async function advance(ms: number, stepMs: number = 10): Promise<void> {
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));
    await flushPromises();
  }
}

const QUIET_MS: number = 100;
const MAX_WAIT_MS: number = 120000;

function startRound(): RequestRound {
  return new RequestRound({
    quietPeriodInMs: QUIET_MS,
    maxWaitInMs: MAX_WAIT_MS,
  });
}

// A request in flight until the test answers it.
function sendRequest(): Deferred<unknown> {
  const request: Deferred<unknown> = deferred<unknown>();
  RequestsInFlight.add(request.promise);
  return request;
}

let baselineWatcherCount: number = 0;

beforeEach(() => {
  baselineWatcherCount = RequestsInFlight.getWatcherCount();
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("RequestsInFlight", () => {
  test("hands each request to every watcher, until it stops watching", () => {
    const seenByFirst: Array<Promise<unknown>> = [];
    const seenBySecond: Array<Promise<unknown>> = [];

    const stopFirst: () => void = RequestsInFlight.watch(
      (request: Promise<unknown>) => {
        seenByFirst.push(request);
      },
    );
    const stopSecond: () => void = RequestsInFlight.watch(
      (request: Promise<unknown>) => {
        seenBySecond.push(request);
      },
    );

    const one: Promise<unknown> = Promise.resolve("one");
    RequestsInFlight.add(one);
    stopFirst();

    const two: Promise<unknown> = Promise.resolve("two");
    RequestsInFlight.add(two);
    stopSecond();

    RequestsInFlight.add(Promise.resolve("three"));

    expect(seenByFirst).toStrictEqual([one]);
    expect(seenBySecond).toStrictEqual([one, two]);
    expect(RequestsInFlight.getWatcherCount()).toBe(baselineWatcherCount);
  });

  test("a watcher that throws changes nothing for the request or the other watchers", () => {
    const seen: Array<Promise<unknown>> = [];

    const stopThrowing: () => void = RequestsInFlight.watch(() => {
      throw new Error("A watcher that breaks");
    });
    const stopSeeing: () => void = RequestsInFlight.watch(
      (request: Promise<unknown>) => {
        seen.push(request);
      },
    );

    const request: Promise<unknown> = Promise.resolve("answer");

    expect(() => {
      RequestsInFlight.add(request);
    }).not.toThrow();
    expect(seen).toStrictEqual([request]);

    stopThrowing();
    stopSeeing();
  });

  test("a watcher may stop watching while it is told", () => {
    const seen: Array<string> = [];
    let stopFirst: () => void = (): void => {
      // Replaced below.
    };

    stopFirst = RequestsInFlight.watch(() => {
      seen.push("first");
      stopFirst();
    });
    const stopSecond: () => void = RequestsInFlight.watch(() => {
      seen.push("second");
    });

    RequestsInFlight.add(Promise.resolve());
    RequestsInFlight.add(Promise.resolve());

    expect(seen).toStrictEqual(["first", "second", "second"]);
    stopSecond();
  });
});

describe("the browser's API client hands over every request it sends", () => {
  const URL_SENT: URL = URL.fromString("https://oneuptime.test/api/probe");

  let answers: Array<Deferred<HTTPResponse<JSONObject> | HTTPErrorResponse>>;
  let sentOptions: Array<APIFetchOptions>;

  beforeEach(() => {
    answers = [];
    sentOptions = [];

    // Where the request would go out: the answer is the test's to give.
    jest.spyOn(CoreAPI, "fetch").mockImplementation(((
      options: APIFetchOptions,
    ) => {
      const answer: Deferred<HTTPResponse<JSONObject> | HTTPErrorResponse> =
        deferred<HTTPResponse<JSONObject> | HTTPErrorResponse>();
      answers.push(answer);
      sentOptions.push(options);
      return answer.promise;
    }) as never);
  });

  test("get, post, put and delete: each once, as it leaves, and its caller gets the answer", async () => {
    const watched: Array<Promise<unknown>> = [];
    const stop: () => void = RequestsInFlight.watch(
      (request: Promise<unknown>) => {
        watched.push(request);
      },
    );

    const calls: Array<Promise<HTTPResponse<JSONObject> | HTTPErrorResponse>> =
      [
        BaseAPI.get<JSONObject>({ url: URL_SENT }),
        BaseAPI.post<JSONObject>({ url: URL_SENT, data: { a: 1 } }),
        BaseAPI.put<JSONObject>({ url: URL_SENT, data: { b: 2 } }),
        BaseAPI.delete<JSONObject>({ url: URL_SENT }),
      ];

    await flushPromises();

    // Handed over while still in flight: nothing has answered yet.
    expect(watched).toHaveLength(4);
    expect(sentOptions).toHaveLength(4);
    expect(
      sentOptions.map((options: APIFetchOptions) => {
        return options.method;
      }),
    ).toStrictEqual([
      HTTPMethod.GET,
      HTTPMethod.POST,
      HTTPMethod.PUT,
      HTTPMethod.DELETE,
    ]);

    const responses: Array<HTTPResponse<JSONObject>> = answers.map(
      (
        answer: Deferred<HTTPResponse<JSONObject> | HTTPErrorResponse>,
        index: number,
      ) => {
        const response: HTTPResponse<JSONObject> = new HTTPResponse<JSONObject>(
          200,
          { index: index },
          {},
        );
        answer.resolve(response);
        return response;
      },
    );

    for (let index: number = 0; index < calls.length; index++) {
      // The caller's answer, and what the watcher waits on, are the request's.
      expect(await calls[index]).toBe(responses[index]);
      expect(await watched[index]).toBe(responses[index]);
    }

    stop();
  });

  test("a request that fails is handed over too, and its caller still sees the failure", async () => {
    const watched: Array<Promise<unknown>> = [];
    const stop: () => void = RequestsInFlight.watch(
      (request: Promise<unknown>) => {
        watched.push(request);
      },
    );

    const call: Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> =
      BaseAPI.post<JSONObject>({ url: URL_SENT });
    await flushPromises();

    const failure: Error = new Error("No answer from the server");
    answers[0]!.reject(failure);

    await expect(call).rejects.toBe(failure);
    await expect(watched[0]).rejects.toBe(failure);

    stop();
  });

  test("a client made from it - the public dashboard's - hands its requests over too", async () => {
    class PublicClient extends BaseAPI {}

    const watched: Array<Promise<unknown>> = [];
    const stop: () => void = RequestsInFlight.watch(
      (request: Promise<unknown>) => {
        watched.push(request);
      },
    );

    const call: Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> =
      PublicClient.post<JSONObject>({ url: URL_SENT });
    await flushPromises();

    expect(watched).toHaveLength(1);

    answers[0]!.resolve(new HTTPResponse<JSONObject>(200, {}, {}));
    await call;

    stop();
  });

  test("with nobody watching, a request goes out and answers as before", async () => {
    expect(RequestsInFlight.getWatcherCount()).toBe(baselineWatcherCount);

    const call: Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> =
      BaseAPI.get<JSONObject>({ url: URL_SENT });
    await flushPromises();

    const response: HTTPResponse<JSONObject> = new HTTPResponse<JSONObject>(
      200,
      { ok: true },
      {},
    );
    answers[0]!.resolve(response);

    expect(await call).toBe(response);
  });
});

describe("a RequestRound", () => {
  beforeEach(() => {
    jest.useFakeTimers();
  });

  test("is not over before it is told everything has been asked to send, even with nothing in flight", async () => {
    const round: RequestRound = startRound();

    await advance(5000, 100);
    expect(round.getIsOver()).toBe(false);

    round.allStarted();

    await advance(QUIET_MS - 10);
    expect(round.getIsOver()).toBe(false);

    await advance(20);
    expect(round.getIsOver()).toBe(true);
    await expect(round.settled).resolves.toBeUndefined();
    expect(RequestsInFlight.getWatcherCount()).toBe(baselineWatcherCount);
  });

  test("waits for every request sent after it started, and for no request sent before", async () => {
    const before: Deferred<unknown> = sendRequest();

    const round: RequestRound = startRound();
    const first: Deferred<unknown> = sendRequest();
    const second: Deferred<unknown> = sendRequest();
    round.allStarted();

    expect(round.getSentRequestCount()).toBe(2);
    expect(round.getPendingRequestCount()).toBe(2);

    first.resolve("first");
    await advance(1000);
    expect(round.getIsOver()).toBe(false);
    expect(round.getPendingRequestCount()).toBe(1);

    second.resolve("second");
    await advance(QUIET_MS + 10);

    // Over, with the request sent before it still in flight.
    expect(round.getIsOver()).toBe(true);
    expect(round.getPendingRequestCount()).toBe(0);

    before.resolve("before");
  });

  test("a read sent once an earlier one has answered - a chart's fallback query - is part of the round", async () => {
    const round: RequestRound = startRound();
    const query: Deferred<unknown> = sendRequest();
    let fallback: Deferred<unknown> | null = null;

    // The widget asks again, off the back of the first answer.
    query.promise.then(() => {
      fallback = sendRequest();
    });

    round.allStarted();

    query.resolve("empty");
    await advance(QUIET_MS * 5);

    expect(fallback).not.toBeNull();
    expect(round.getSentRequestCount()).toBe(2);
    expect(round.getIsOver()).toBe(false);

    fallback!.resolve("data");
    await advance(QUIET_MS + 10);

    expect(round.getIsOver()).toBe(true);
  });

  test("a request sent in the quiet period is waited for as well", async () => {
    const round: RequestRound = startRound();
    const first: Deferred<unknown> = sendRequest();
    round.allStarted();

    first.resolve("first");
    await advance(QUIET_MS / 2);

    const late: Deferred<unknown> = sendRequest();
    await advance(QUIET_MS * 3);
    expect(round.getIsOver()).toBe(false);

    late.resolve("late");
    await advance(QUIET_MS + 10);
    expect(round.getIsOver()).toBe(true);
  });

  test("a request that fails counts as answered", async () => {
    const round: RequestRound = startRound();
    const failing: Deferred<unknown> = sendRequest();
    round.allStarted();

    failing.reject(new Error("Gateway timeout"));
    // The caller handles its own failure; the round only waits for it.
    failing.promise.catch(() => {
      return undefined;
    });

    await advance(QUIET_MS + 10);
    expect(round.getIsOver()).toBe(true);
  });

  test("a request that never answers ends the round at its longest wait, not before", async () => {
    const round: RequestRound = startRound();
    sendRequest();
    round.allStarted();

    await advance(MAX_WAIT_MS - 1000, 1000);
    expect(round.getIsOver()).toBe(false);

    await advance(2000, 1000);
    expect(round.getIsOver()).toBe(true);
    expect(round.getPendingRequestCount()).toBe(1);
    expect(RequestsInFlight.getWatcherCount()).toBe(baselineWatcherCount);
  });

  test("end(): over at once, stops watching, and counts nothing sent after", async () => {
    const round: RequestRound = startRound();
    sendRequest();

    round.end();
    expect(round.getIsOver()).toBe(true);
    await expect(round.settled).resolves.toBeUndefined();
    expect(RequestsInFlight.getWatcherCount()).toBe(baselineWatcherCount);

    sendRequest();
    expect(round.getSentRequestCount()).toBe(1);

    // Over once: a second end, or allStarted after it, changes nothing.
    round.end();
    round.allStarted();
    expect(jest.getTimerCount()).toBe(0);
  });

  test("leaves no timer behind once it is over", async () => {
    const round: RequestRound = startRound();
    const request: Deferred<unknown> = sendRequest();
    round.allStarted();

    request.resolve("answer");
    await advance(QUIET_MS + 10);

    expect(round.getIsOver()).toBe(true);
    expect(jest.getTimerCount()).toBe(0);
  });
});
