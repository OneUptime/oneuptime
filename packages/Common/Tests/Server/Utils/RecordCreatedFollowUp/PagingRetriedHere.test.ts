import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import PagingRetriedHere, {
  PAGING_ATTEMPTS_HERE,
  PAGING_RETRY_BACKOFF_MS,
} from "../../../../Server/Utils/RecordCreatedFollowUp/PagingRetriedHere";
import { JSONObject } from "../../../../Types/JSON";

jest.mock("../../../../Server/Utils/Logger");

/*
 * A NEW RECORD'S PAGING STEP, RUN AGAIN WHERE IT WAS MADE WHEN THERE IS NO
 * FOLLOW-UP JOB TO LEAVE IT TO (#13628).
 */
const LEFT: JSONObject = { addedPolicyIds: [] };

async function runWith(
  left: JSONObject | null,
  attempt: (left: JSONObject) => Promise<void>,
): Promise<void> {
  const running: Promise<void> = PagingRetriedHere.run({
    left: left,
    name: "paging",
    logAttributes: {},
    attempt: attempt,
  });

  await jest.runAllTimersAsync();
  await running;
}

describe("PagingRetriedHere", () => {
  beforeEach(() => {
    jest.useFakeTimers();
  });

  afterEach(() => {
    jest.useRealTimers();
  });

  test("runs nothing when the paging step did not fail", async () => {
    const attempt: jest.Mock<() => Promise<void>> = jest.fn(async () => {});

    await runWith(null, attempt);

    expect(attempt).not.toHaveBeenCalled();
  });

  test("runs the step with what it was left with, and stops once it succeeds", async () => {
    const attempt: jest.Mock<(left: JSONObject) => Promise<void>> = jest.fn(
      async () => {},
    );

    await runWith(LEFT, attempt);

    expect(attempt).toHaveBeenCalledTimes(1);
    expect(attempt.mock.calls[0]![0]).toBe(LEFT);
  });

  test("waits the backoff before each run, and gives up after the attempts are used - never throwing", async () => {
    const attempt: jest.Mock<() => Promise<void>> = jest.fn(async () => {
      throw new Error("The database is gone");
    });

    await runWith(LEFT, attempt);

    // The first run was the chain's own: the others are these.
    expect(attempt).toHaveBeenCalledTimes(PAGING_ATTEMPTS_HERE - 1);
    expect(PAGING_RETRY_BACKOFF_MS.length).toBeGreaterThanOrEqual(
      PAGING_ATTEMPTS_HERE - 1,
    );
  });
});
