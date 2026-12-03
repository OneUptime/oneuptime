import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import GitHubPullRequestDeliveries, {
  PULL_REQUEST_DELIVERIES_REMEMBERED_DAYS,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubPullRequestDeliveries";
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
 * WHETHER AN INSTALLATION'S PULL REQUEST DELIVERIES REACH THE SERVER (#12368).
 *
 * The sweep of the AI agent's pull requests reads one on GitHub once a day
 * only where GitHub's pull request webhook arrives; elsewhere, every run, as
 * before. A delivery is remembered by its installation for 30 days, in
 * Valkey: here, a map. Without Valkey nothing is remembered, and nothing
 * fails.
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

describe("GitHubPullRequestDeliveries", () => {
  test("an installation none came from has not delivered; one that did, has", async () => {
    expect(await GitHubPullRequestDeliveries.hasReceived(INSTALLATION_ID)).toBe(
      false,
    );

    await GitHubPullRequestDeliveries.markReceived(INSTALLATION_ID);

    expect(await GitHubPullRequestDeliveries.hasReceived(INSTALLATION_ID)).toBe(
      true,
    );
    expect(await GitHubPullRequestDeliveries.hasReceived("7")).toBe(false);
  });

  test("a delivery is remembered for 30 days, from the last one", async () => {
    await GitHubPullRequestDeliveries.markReceived(INSTALLATION_ID);

    expect(PULL_REQUEST_DELIVERIES_REMEMBERED_DAYS).toBe(30);
    expect(setString).toHaveBeenCalledWith(
      expect.any(String),
      INSTALLATION_ID,
      NOW.toISOString(),
      { expiresInSeconds: 30 * 24 * 60 * 60 },
    );
  });

  test("without the cache, nothing is remembered and nothing fails: every installation reads as not delivering", async () => {
    setString.mockRejectedValue(new Error("Cache is not connected"));
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Cache is not connected"));

    await expect(
      GitHubPullRequestDeliveries.markReceived(INSTALLATION_ID),
    ).resolves.toBeUndefined();
    expect(await GitHubPullRequestDeliveries.hasReceived(INSTALLATION_ID)).toBe(
      false,
    );
  });
});
