import SlackUserNames from "../../../../../Server/Utils/Workspace/Slack/SlackUserNames";
import ObjectID from "../../../../../Types/ObjectID";
import FakeGlobalCacheStrings from "../../../TestingUtils/Redis/FakeGlobalCacheStrings";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * The Slack names messages lead with, remembered for every server rather
 * than asked of Slack before every message (#12477). Two messages by one
 * person within a few minutes ask Slack once. A lookup that failed, or that
 * Slack answered without a name, is not tried again for a minute, and the
 * messages in the meantime lead with the OneUptime name at once. Redis here
 * is FakeGlobalCacheStrings, read against the moving clock.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "a1000000-0000-4000-8000-000000000002",
);

let redis: FakeGlobalCacheStrings;
let clock: number;

function moveClock(ms: number): void {
  clock += ms;
  jest.spyOn(Date, "now").mockReturnValue(clock);
}

// A lookup that gives these answers, in turn - a name, none, or a failure.
function slackAnswering(
  ...answers: Array<string | null | Error>
): Mock<() => Promise<string | null>> {
  const lookUp: Mock<() => Promise<string | null>> = jest.fn(
    async (): Promise<string | null> => {
      throw new Error("Slack was asked more often than the test expects");
    },
  );

  for (const answer of answers) {
    lookUp.mockImplementationOnce(async (): Promise<string | null> => {
      if (answer instanceof Error) {
        throw answer;
      }

      return answer;
    });
  }

  return lookUp;
}

async function nameOf(data: {
  lookUp: () => Promise<string | null>;
  projectId?: ObjectID | undefined;
  slackUserId?: string | undefined;
}): Promise<string | null> {
  return await SlackUserNames.get({
    projectId: data.projectId || PROJECT_ID,
    slackUserId: data.slackUserId || "U123",
    lookUp: data.lookUp,
  });
}

beforeEach(() => {
  clock = Date.UTC(2026, 11, 3, 12, 0, 0);
  jest.spyOn(Date, "now").mockReturnValue(clock);
  redis = new FakeGlobalCacheStrings().install();
});

afterEach(() => {
  jest.restoreAllMocks();
  redis.clear();
});

describe("SlackUserNames", () => {
  test("REGRESSION: a second message within a few minutes asks Slack nothing", async () => {
    const lookUp: Mock<() => Promise<string | null>> = slackAnswering("jane");

    await expect(nameOf({ lookUp })).resolves.toBe("jane");
    moveClock(5 * 60 * 1000);
    await expect(nameOf({ lookUp })).resolves.toBe("jane");

    expect(lookUp).toHaveBeenCalledTimes(1);
  });

  test("a name changed in Slack heads messages once the one remembered is ten minutes old", async () => {
    const lookUp: Mock<() => Promise<string | null>> = slackAnswering(
      "jane",
      "jane.doe",
    );

    await expect(nameOf({ lookUp })).resolves.toBe("jane");

    moveClock(SlackUserNames.NAME_CACHE_SECONDS * 1000 - 1);
    await expect(nameOf({ lookUp })).resolves.toBe("jane");

    moveClock(1);
    await expect(nameOf({ lookUp })).resolves.toBe("jane.doe");

    expect(SlackUserNames.NAME_CACHE_SECONDS).toBe(10 * 60);
    expect(lookUp).toHaveBeenCalledTimes(2);
  });

  /*
   * Slack answers without a name when it reports an error of its own
   * (ok: false) - a passing one too - so that is kept no longer than a
   * failure is.
   */
  test("an answer without a name is remembered for a minute", async () => {
    const lookUp: Mock<() => Promise<string | null>> = slackAnswering(
      null,
      "jane",
    );

    await expect(nameOf({ lookUp })).resolves.toBe(null);

    moveClock(SlackUserNames.NO_NAME_CACHE_SECONDS * 1000 - 1);
    await expect(nameOf({ lookUp })).resolves.toBe(null);
    expect(lookUp).toHaveBeenCalledTimes(1);

    moveClock(1);
    await expect(nameOf({ lookUp })).resolves.toBe("jane");
    expect(lookUp).toHaveBeenCalledTimes(2);
  });

  test("an empty name is no name", async () => {
    const lookUp: Mock<() => Promise<string | null>> = slackAnswering("");

    await expect(nameOf({ lookUp })).resolves.toBe(null);
    await expect(nameOf({ lookUp })).resolves.toBe(null);

    expect(lookUp).toHaveBeenCalledTimes(1);
  });

  test("a name that reads like what the cache marks no name with is still a name", async () => {
    const lookUp: Mock<() => Promise<string | null>> = slackAnswering("-");

    await expect(nameOf({ lookUp })).resolves.toBe("-");
    await expect(nameOf({ lookUp })).resolves.toBe("-");

    expect(lookUp).toHaveBeenCalledTimes(1);
  });

  test("each account, in each project, is asked about on its own", async () => {
    const lookUp: Mock<() => Promise<string | null>> = slackAnswering(
      "jane",
      "john",
      "jane-elsewhere",
    );

    await expect(nameOf({ lookUp })).resolves.toBe("jane");
    await expect(nameOf({ lookUp, slackUserId: "U456" })).resolves.toBe("john");
    await expect(nameOf({ lookUp, projectId: OTHER_PROJECT_ID })).resolves.toBe(
      "jane-elsewhere",
    );
    await expect(nameOf({ lookUp })).resolves.toBe("jane");

    expect(lookUp).toHaveBeenCalledTimes(3);
  });

  test("a failed lookup is told to the message it was for, and is not tried again for a minute", async () => {
    const lookUp: Mock<() => Promise<string | null>> = slackAnswering(
      new Error("ratelimited"),
      "jane",
    );

    await expect(nameOf({ lookUp })).rejects.toThrow("ratelimited");

    // Meanwhile no name, at once, as the failed lookup ended.
    moveClock(SlackUserNames.NO_NAME_CACHE_SECONDS * 1000 - 1);
    await expect(nameOf({ lookUp })).resolves.toBe(null);
    expect(lookUp).toHaveBeenCalledTimes(1);

    moveClock(1);
    await expect(nameOf({ lookUp })).resolves.toBe("jane");

    expect(SlackUserNames.NO_NAME_CACHE_SECONDS).toBe(60);
    expect(lookUp).toHaveBeenCalledTimes(2);
  });

  test("with the cache unreachable, Slack is asked every time, as before", async () => {
    redis.isReachable = false;
    const lookUp: Mock<() => Promise<string | null>> = slackAnswering(
      "jane",
      "jane",
    );

    await expect(nameOf({ lookUp })).resolves.toBe("jane");
    await expect(nameOf({ lookUp })).resolves.toBe("jane");

    expect(lookUp).toHaveBeenCalledTimes(2);
  });
});
