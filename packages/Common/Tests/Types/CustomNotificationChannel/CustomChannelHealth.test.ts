import CustomChannelHealthUtil, {
  CustomChannelFailure,
  CustomChannelHealthEntry,
  CustomChannelHealthFact,
  CustomChannelHealthState,
  CustomChannelOutcome,
} from "../../../Types/CustomNotificationChannel/CustomChannelHealth";
import { JSONObject } from "../../../Types/JSON";
import { SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS } from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * HOW A CUSTOM CHANNEL'S PAGES GO (#12943), as the channel keeps it:
 *
 *   - by the server's channels' rules: news is written at once - the first
 *     page through, the first failure, a new reason - and the same news at
 *     most once an hour;
 *   - a page that ran out of retries says since when it fails and why: the
 *     status the service answered ("HTTP 503"), or how it did not answer,
 *     with how many attempts it took;
 *   - a page that gets through clears it;
 *   - nothing kept is the service's answer or what the request threw: both
 *     can carry the URL.
 */

const NOW: Date = new Date("2026-12-04T09:00:00.000Z");

const later: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() + minutes * 60 * 1000);
};

const DELIVERED: CustomChannelOutcome = { isDelivered: true };

const answered503: CustomChannelOutcome = {
  isDelivered: false,
  failure: CustomChannelFailure.HttpStatus,
  statusCode: 503,
  attempts: 3,
};

const EMPTY: CustomChannelHealthEntry = CustomChannelHealthUtil.readEntry(null);

describe("a page that ran out of retries", () => {
  test("says since when the channel fails, with the status its service answered and the attempts it took", () => {
    expect(CustomChannelHealthUtil.isNews(EMPTY, answered503, NOW)).toBe(true);

    const entry: CustomChannelHealthEntry = CustomChannelHealthUtil.withOutcome(
      EMPTY,
      answered503,
      NOW,
    );

    expect(entry).toMatchObject({
      failingSince: NOW.toISOString(),
      lastFailedAt: NOW.toISOString(),
      lastFailure: "HTTP 503",
      failure: CustomChannelFailure.HttpStatus,
      statusCode: 503,
      attempts: 3,
    });
    expect(CustomChannelHealthUtil.getState(entry)).toBe(
      CustomChannelHealthState.Failing,
    );
  });

  test("keeps the time it first failed while it goes on failing, and writes the same failure at most once an hour", () => {
    const first: CustomChannelHealthEntry = CustomChannelHealthUtil.withOutcome(
      EMPTY,
      answered503,
      NOW,
    );

    expect(CustomChannelHealthUtil.isNews(first, answered503, later(5))).toBe(
      false,
    );
    expect(
      CustomChannelHealthUtil.isNews(
        first,
        answered503,
        new Date(NOW.getTime() + SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS),
      ),
    ).toBe(true);

    // Another status is news at once, and keeps when it started failing.
    const unauthorized: CustomChannelOutcome = {
      isDelivered: false,
      failure: CustomChannelFailure.HttpStatus,
      statusCode: 401,
      attempts: 1,
    };

    expect(CustomChannelHealthUtil.isNews(first, unauthorized, later(5))).toBe(
      true,
    );

    const second: CustomChannelHealthEntry =
      CustomChannelHealthUtil.withOutcome(first, unauthorized, later(5));

    expect(second.failingSince).toBe(NOW.toISOString());
    expect(second.statusCode).toBe(401);
    expect(second.attempts).toBe(1);
    expect(second.lastFailure).toBe("HTTP 401");
  });

  test("a page no service answered says how, and keeps no status", () => {
    const withStatus: CustomChannelHealthEntry =
      CustomChannelHealthUtil.withOutcome(EMPTY, answered503, NOW);

    const timedOut: CustomChannelHealthEntry =
      CustomChannelHealthUtil.withOutcome(
        withStatus,
        {
          isDelivered: false,
          failure: CustomChannelFailure.Timeout,
          attempts: 3,
        },
        later(1),
      );

    expect(timedOut.failure).toBe(CustomChannelFailure.Timeout);
    expect(timedOut.statusCode).toBeUndefined();
    expect(timedOut.lastFailure).toBe("no answer in time");
  });
});

describe("a page that gets through", () => {
  test("clears the failure, and is written at once after failures", () => {
    const failing: CustomChannelHealthEntry =
      CustomChannelHealthUtil.withOutcome(EMPTY, answered503, NOW);

    expect(CustomChannelHealthUtil.isNews(failing, DELIVERED, later(1))).toBe(
      true,
    );

    const working: CustomChannelHealthEntry =
      CustomChannelHealthUtil.withOutcome(failing, DELIVERED, later(1));

    expect(working.failingSince).toBeNull();
    expect(working.lastSucceededAt).toBe(later(1).toISOString());
    expect(CustomChannelHealthUtil.getState(working)).toBe(
      CustomChannelHealthState.Working,
    );
  });

  test("while it works, is written once an hour, not for every page", () => {
    const working: CustomChannelHealthEntry =
      CustomChannelHealthUtil.withOutcome(EMPTY, DELIVERED, NOW);

    expect(CustomChannelHealthUtil.isNews(working, DELIVERED, later(30))).toBe(
      false,
    );
    expect(
      CustomChannelHealthUtil.isNews(
        working,
        DELIVERED,
        new Date(NOW.getTime() + SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS),
      ),
    ).toBe(true);
  });

  test("a channel nothing has gone through is untested", () => {
    expect(CustomChannelHealthUtil.getState(EMPTY)).toBe(
      CustomChannelHealthState.Untested,
    );
    expect(CustomChannelHealthUtil.isNews(EMPTY, DELIVERED, NOW)).toBe(true);
  });
});

describe("how a request that got no answer failed", () => {
  test.each([
    ["timeout of 10000ms exceeded", CustomChannelFailure.Timeout],
    ["connect ETIMEDOUT 10.1.2.3:443", CustomChannelFailure.Timeout],
    [
      "connect ECONNREFUSED 10.1.2.3:443",
      CustomChannelFailure.ConnectionRefused,
    ],
    [
      "getaddrinfo ENOTFOUND push.internal.example.com",
      CustomChannelFailure.HostNotFound,
    ],
    [
      "Webhook URL hostname could not be resolved via DNS.",
      CustomChannelFailure.HostNotFound,
    ],
    ["certificate has expired", CustomChannelFailure.Certificate],
    [
      "self-signed certificate in certificate chain",
      CustomChannelFailure.Certificate,
    ],
    ["socket hang up", CustomChannelFailure.NoAnswer],
    [undefined, CustomChannelFailure.NoAnswer],
  ])("%s", (error: string | undefined, failure: CustomChannelFailure) => {
    expect(CustomChannelHealthUtil.getNoAnswerFailure(error)).toBe(failure);
  });

  test("what the request threw is never kept: it can name the URL", () => {
    const thrown: string =
      "getaddrinfo ENOTFOUND push.internal.example.com https://push.internal.example.com/hook?token=s3cret";

    const entry: CustomChannelHealthEntry = CustomChannelHealthUtil.withOutcome(
      EMPTY,
      {
        isDelivered: false,
        failure: CustomChannelHealthUtil.getNoAnswerFailure(thrown),
        attempts: 3,
      },
      NOW,
    );

    const stored: string = JSON.stringify(
      CustomChannelHealthUtil.toJSON(entry),
    );

    expect(stored).not.toContain("push.internal.example.com");
    expect(stored).not.toContain("s3cret");
    expect(entry.lastFailure).toBe("host name not found");
  });
});

describe("what is read back", () => {
  test("reads a stored entry whole, and leaves out what is not one", () => {
    const entry: CustomChannelHealthEntry = CustomChannelHealthUtil.withOutcome(
      EMPTY,
      answered503,
      NOW,
    );

    expect(
      CustomChannelHealthUtil.readEntry(
        JSON.parse(JSON.stringify(CustomChannelHealthUtil.toJSON(entry))),
      ),
    ).toEqual(entry);

    expect(
      CustomChannelHealthUtil.readEntry({
        failingSince: "not a date",
        failure: "melted",
        statusCode: 9000,
        attempts: -1,
      }),
    ).toEqual(EMPTY);
  });

  test("a channel's fact names it, says whether it pages everyone, and why it fails in OneUptime's words", () => {
    const failing: CustomChannelHealthFact = CustomChannelHealthUtil.getFact({
      id: "c4a10000-0000-4000-8000-000000000001",
      name: " CorpoApp ",
      pagesEveryone: true,
      deliveryHealth: CustomChannelHealthUtil.toJSON(
        CustomChannelHealthUtil.withOutcome(EMPTY, answered503, NOW),
      ),
    });

    expect(failing).toEqual({
      id: "c4a10000-0000-4000-8000-000000000001",
      name: "CorpoApp",
      pagesEveryone: true,
      state: CustomChannelHealthState.Failing,
      lastDeliveredAt: null,
      failingSince: NOW.toISOString(),
      failure: CustomChannelFailure.HttpStatus,
      statusCode: 503,
      reason: "HTTP 503",
    });

    const working: CustomChannelHealthFact = CustomChannelHealthUtil.getFact({
      id: "c4a10000-0000-4000-8000-000000000002",
      name: "Pager",
      pagesEveryone: false,
      deliveryHealth: CustomChannelHealthUtil.toJSON(
        CustomChannelHealthUtil.withOutcome(EMPTY, DELIVERED, NOW),
      ),
    });

    expect(working).toMatchObject({
      state: CustomChannelHealthState.Working,
      lastDeliveredAt: NOW.toISOString(),
      failingSince: null,
      failure: null,
      statusCode: null,
      reason: null,
    });
  });

  test("the failing channels, those that page everyone first", () => {
    const fact: (
      name: string,
      pagesEveryone: boolean,
      health: unknown,
    ) => CustomChannelHealthFact = (
      name: string,
      pagesEveryone: boolean,
      health: unknown,
    ): CustomChannelHealthFact => {
      return CustomChannelHealthUtil.getFact({
        id: name,
        name: name,
        pagesEveryone: pagesEveryone,
        deliveryHealth: health,
      });
    };

    const failingHealth: JSONObject = CustomChannelHealthUtil.toJSON(
      CustomChannelHealthUtil.withOutcome(EMPTY, answered503, NOW),
    );

    expect(
      CustomChannelHealthUtil.getFailing([
        fact("Opt-in", false, failingHealth),
        fact("Untested", true, null),
        fact("Everyone", true, failingHealth),
      ]).map((channel: CustomChannelHealthFact): string => {
        return channel.name;
      }),
    ).toEqual(["Everyone", "Opt-in"]);

    expect(CustomChannelHealthUtil.getFailing(null)).toEqual([]);
  });
});
