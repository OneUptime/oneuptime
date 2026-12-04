import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import GitHubCheckSuiteDeliveries from "../../../../Server/Utils/CodeRepository/GitHub/GitHubCheckSuiteDeliveries";
import GitHubPullRequestDeliveries from "../../../../Server/Utils/CodeRepository/GitHub/GitHubPullRequestDeliveries";
import logger from "../../../../Server/Utils/Logger";
import OneUptimeDate from "../../../../Types/Date";
import { SpyInstance } from "jest-mock";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHETHER AN INSTALLATION'S CHECK SUITE DELIVERIES REACH THE SERVER (#12612).
 *
 * The sweep of the AI agent's pull requests waits for a check suite to
 * complete, rather than reading running CI on every run, only where GitHub's
 * check suite webhook arrives. A delivery is remembered by its installation
 * for 30 days, in Valkey: here, a map. Without Valkey nothing is
 * remembered, and nothing fails.
 */

const INSTALLATION_ID: string = "42424242";
const NOW: Date = new Date("2026-12-03T10:15:00.000Z");

let cache: Map<string, string>;
let setString: SpyInstance<typeof GlobalCache.setString>;

beforeEach(() => {
  cache = new Map();

  jest.spyOn(logger, "debug").mockImplementation((): void => {});
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

  setString = jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (namespace: string, key: string, value: string) => {
        cache.set(`${namespace}:${key}`, value);
      },
    );
  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(async (namespace: string, key: string) => {
      return cache.get(`${namespace}:${key}`) || null;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GitHubCheckSuiteDeliveries", () => {
  test("an installation none came from has not delivered; one that did, has", async () => {
    expect(await GitHubCheckSuiteDeliveries.hasReceived(INSTALLATION_ID)).toBe(
      false,
    );

    await GitHubCheckSuiteDeliveries.markReceived(INSTALLATION_ID);

    expect(await GitHubCheckSuiteDeliveries.hasReceived(INSTALLATION_ID)).toBe(
      true,
    );
    expect(await GitHubCheckSuiteDeliveries.hasReceived("7")).toBe(false);
  });

  test("a delivery is remembered for 30 days, from the last one", async () => {
    await GitHubCheckSuiteDeliveries.markReceived(INSTALLATION_ID);

    expect(setString).toHaveBeenCalledWith(
      expect.any(String),
      INSTALLATION_ID,
      NOW.toISOString(),
      { expiresInSeconds: 30 * 24 * 60 * 60 },
    );
  });

  test("a check suite delivery is not a pull request delivery, nor the other way round", async () => {
    await GitHubCheckSuiteDeliveries.markReceived(INSTALLATION_ID);

    expect(await GitHubPullRequestDeliveries.hasReceived(INSTALLATION_ID)).toBe(
      false,
    );

    await GitHubPullRequestDeliveries.markReceived("7");

    expect(await GitHubCheckSuiteDeliveries.hasReceived("7")).toBe(false);
  });

  test("without the cache, nothing is remembered and nothing fails: every installation reads as not delivering", async () => {
    setString.mockRejectedValue(new Error("Cache is not connected"));
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Cache is not connected"));

    await expect(
      GitHubCheckSuiteDeliveries.markReceived(INSTALLATION_ID),
    ).resolves.toBeUndefined();
    expect(await GitHubCheckSuiteDeliveries.hasReceived(INSTALLATION_ID)).toBe(
      false,
    );
  });
});
