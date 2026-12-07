import { beforeEach, describe, expect, test } from "@jest/globals";
import OneUptimeDate from "Common/Types/Date";
import { EVERY_HOUR } from "Common/Utils/CronTime";

/*
 * The server's own check of its Microsoft Teams app (#12944): without it, an
 * expired client secret on a server whose projects post nothing to Teams is
 * found only when the first post fails.
 */

const runCron: jest.Mock = jest.fn();

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: (...args: Array<unknown>): unknown => {
      return runCron(...args);
    },
  };
});

const checkMicrosoftTeamsApp: jest.Mock = jest.fn(
  async (): Promise<void> => {},
);

jest.mock("Common/Server/Utils/Workspace/WorkspaceAppHealthStatus", () => {
  return {
    __esModule: true,
    default: {
      checkMicrosoftTeamsApp: (...args: Array<unknown>): unknown => {
        return checkMicrosoftTeamsApp(...args);
      },
    },
  };
});

const requestToken: jest.Mock = jest.fn();

jest.mock(
  "Common/Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeamsAppCheck",
  () => {
    return {
      __esModule: true,
      default: {
        requestToken: (...args: Array<unknown>): unknown => {
          return requestToken(...args);
        },
      },
    };
  },
);

import "../../../../FeatureSet/Workers/Jobs/MicrosoftTeams/CheckApp";

type CheckData = { requestToken: () => Promise<unknown> };

function runOnce(): Promise<void> {
  return (runCron.mock.calls[0]![2] as () => Promise<void>)();
}

describe("MicrosoftTeams:CheckApp", () => {
  beforeEach((): void => {
    checkMicrosoftTeamsApp.mockClear();
    requestToken.mockClear();
  });

  test("is registered to run every hour with a timeout, not at startup", () => {
    expect(runCron).toHaveBeenCalledTimes(1);

    const [name, options] = runCron.mock.calls[0] as [
      string,
      { schedule: string; runOnStartup: boolean; timeoutInMS: number },
    ];

    expect(name).toBe("MicrosoftTeams:CheckApp");
    expect(options).toEqual({
      schedule: EVERY_HOUR,
      runOnStartup: false,
      timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(2),
    });
  });

  test("each run checks the app with a token request made as the bot makes one", async () => {
    await runOnce();

    expect(checkMicrosoftTeamsApp).toHaveBeenCalledTimes(1);

    const data: CheckData = checkMicrosoftTeamsApp.mock
      .calls[0]![0] as CheckData;

    await data.requestToken();

    expect(requestToken).toHaveBeenCalledTimes(1);
  });

  test("a run that cannot write down the check is reported to the cron runner", async () => {
    checkMicrosoftTeamsApp.mockRejectedValueOnce(new Error("database is down"));

    await expect(runOnce()).rejects.toThrow("database is down");
  });
});
