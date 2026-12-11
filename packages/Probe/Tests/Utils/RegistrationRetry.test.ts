import RegistrationRetry, {
  ProbeRegistrationAnswerError,
  ProbeRegistrationRefusedError,
  REGISTRATION_FIRST_RETRY_WAIT_MS,
  REGISTRATION_MAX_RETRY_AFTER_MS,
  REGISTRATION_MAX_RETRY_WAIT_MS,
  REGISTRATION_STARTUP_WARN_ATTEMPTS,
} from "../../Utils/RegistrationRetry";
import APIException from "Common/Types/Exception/ApiException";
import { describe, expect, test } from "@jest/globals";

/*
 * How a probe that cannot register keeps trying, and when it stops
 * (#12959): a refusal no retry changes stops it with OneUptime's words;
 * anything else is tried again, 30 seconds after the first failure, twice as
 * long after each failure after that, and every 5 minutes from then on.
 */

function answer(
  statusCode: number,
  serverMessage: string = "",
  headers: Record<string, string> = {},
): ProbeRegistrationAnswerError {
  return new ProbeRegistrationAnswerError({
    statusCode: statusCode,
    headers: headers,
    serverMessage: serverMessage,
    message: `Probe validation failed: ${serverMessage}`,
  });
}

const WRONG_KEY: string =
  "No probe has this ID and key. Open the probe under Monitors > Settings > Probes, copy its Probe ID and Probe Key, and set them as PROBE_ID and PROBE_KEY where the probe runs, then restart it.";

describe("a refusal no retry changes", () => {
  test.each([400, 401, 403])(
    "HTTP %i stops the probe, with OneUptime's words",
    (statusCode: number) => {
      const refusal: ProbeRegistrationRefusedError | null =
        RegistrationRetry.getRefusal(answer(statusCode, WRONG_KEY));

      expect(refusal).toBeInstanceOf(ProbeRegistrationRefusedError);
      expect(refusal?.statusCode).toBe(statusCode);
      expect(refusal?.message).toBe(
        `This probe stops: OneUptime refused its registration, and trying again would not change that. OneUptime answered (HTTP ${statusCode}): ${WRONG_KEY}`,
      );
    },
  );

  test("an answer with no words says so, and who may have answered", () => {
    expect(RegistrationRetry.getRefusal(answer(403, "  "))?.message).toBe(
      "This probe stops: OneUptime refused its registration, and trying again would not change that. OneUptime answered HTTP 403 without saying why; a proxy between this probe and OneUptime may have answered instead",
    );
  });

  test.each([404, 408, 429, 500, 502, 503, 504])(
    "HTTP %i is no refusal: OneUptime may answer differently later",
    (statusCode: number) => {
      expect(RegistrationRetry.getRefusal(answer(statusCode))).toBeNull();
    },
  );

  test("no answer at all is no refusal", () => {
    expect(
      RegistrationRetry.getRefusal(new APIException("Connection refused")),
    ).toBeNull();
    expect(
      RegistrationRetry.getRefusal(new Error("socket hang up")),
    ).toBeNull();
    expect(RegistrationRetry.getRefusal("timeout")).toBeNull();
  });
});

describe("the wait before the next attempt", () => {
  test("starts at 30 seconds and doubles to every 5 minutes", () => {
    const waits: Array<number> = [1, 2, 3, 4, 5, 6, 7, 50, 5000].map(
      (failedAttempts: number): number => {
        return RegistrationRetry.getWaitMs({
          failedAttempts: failedAttempts,
          error: new APIException("Connection refused"),
        });
      },
    );

    expect(REGISTRATION_FIRST_RETRY_WAIT_MS).toBe(30 * 1000);
    expect(REGISTRATION_MAX_RETRY_WAIT_MS).toBe(5 * 60 * 1000);
    expect(waits).toEqual([
      30_000, 60_000, 120_000, 240_000, 300_000, 300_000, 300_000, 300_000,
      300_000,
    ]);
  });

  test("a busy answer waits its Retry-After when that is longer", () => {
    expect(
      RegistrationRetry.getWaitMs({
        failedAttempts: 1,
        error: answer(429, "Too many requests", { "Retry-After": "420" }),
      }),
    ).toBe(420_000);
  });

  test("a busy answer asking for less waits the probe's own time", () => {
    expect(
      RegistrationRetry.getWaitMs({
        failedAttempts: 2,
        error: answer(429, "Too many requests", { "retry-after": "5" }),
      }),
    ).toBe(60_000);
  });

  test("a Retry-After is waited out for 15 minutes at most", () => {
    expect(REGISTRATION_MAX_RETRY_AFTER_MS).toBe(15 * 60 * 1000);
    expect(
      RegistrationRetry.getWaitMs({
        failedAttempts: 1,
        error: answer(429, "", { "Retry-After": "3600" }),
      }),
    ).toBe(REGISTRATION_MAX_RETRY_AFTER_MS);
  });

  test("a Retry-After on any other answer changes nothing", () => {
    expect(
      RegistrationRetry.getWaitMs({
        failedAttempts: 1,
        error: answer(503, "", { "Retry-After": "600" }),
      }),
    ).toBe(30_000);
  });
});

describe("the line a failed attempt is logged with", () => {
  test("names the attempt, what went wrong, and when the next one is", () => {
    expect(
      RegistrationRetry.describeRetry({
        failedAttempts: 3,
        error: answer(502, "Bad Gateway"),
        waitMs: 120_000,
        url: "https://oneuptime.example.com/probe-ingest",
      }),
    ).toBe(
      "Failed to register probe with OneUptime at https://oneuptime.example.com/probe-ingest (attempt 3): OneUptime answered HTTP 502: Bad Gateway. Trying again in 2 minutes: the probe keeps trying until OneUptime answers, and /status/ready says it is not registered until then.",
    );
  });

  test("says the cause of a request that got no answer", () => {
    expect(
      RegistrationRetry.describeFailure(
        new APIException("connect ECONNREFUSED 10.0.0.5:443"),
      ),
    ).toBe("connect ECONNREFUSED 10.0.0.5:443");
    expect(RegistrationRetry.describeFailure(answer(500))).toBe(
      "OneUptime answered HTTP 500",
    );
  });

  test("says a wait in seconds or in whole minutes", () => {
    expect(RegistrationRetry.describeWait(30_000)).toBe("30 seconds");
    expect(RegistrationRetry.describeWait(60_000)).toBe("1 minute");
    expect(RegistrationRetry.describeWait(300_000)).toBe("5 minutes");
    expect(RegistrationRetry.describeWait(437_000)).toBe("437 seconds");
    expect(RegistrationRetry.describeWait(1)).toBe("1 second");
  });

  test("escalates startup registration retries from warn to error after the initial grace attempts", () => {
    expect(REGISTRATION_STARTUP_WARN_ATTEMPTS).toBe(2);
    expect(RegistrationRetry.shouldLogAsError(1)).toBe(false);
    expect(RegistrationRetry.shouldLogAsError(2)).toBe(false);
    expect(RegistrationRetry.shouldLogAsError(3)).toBe(true);
    expect(RegistrationRetry.shouldLogAsError(10)).toBe(true);
  });
});
