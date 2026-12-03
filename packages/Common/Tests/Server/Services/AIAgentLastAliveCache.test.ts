import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import AIAgentService, {
  AI_AGENT_LAST_ALIVE_CACHE_TTL_SECONDS,
} from "../../../Server/Services/AIAgentService";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * AN AI AGENT'S LAST HEARTBEAT TIME, AS THE CACHE KEEPS IT (#12180).
 *
 * A heartbeat writes lastAlive to the database at most every 30 seconds:
 * the time of the last write is kept in the cache, and a heartbeat within
 * 30 seconds of it skips the database. That time was kept 30 days,
 * GlobalCache's default then, for every agent that ever checked in. It is
 * kept five minutes now: only the throttle reads it, and a time that has
 * run out was more than 30 seconds old anyway, so the next heartbeat
 * writes, as it would have.
 */

const AGENT_ID: ObjectID = new ObjectID("6a5f0d6e8b1c4d2e9f3a7b10");

function cachedTime(secondsAgo: number): string {
  return OneUptimeDate.toString(
    OneUptimeDate.addRemoveSeconds(OneUptimeDate.getCurrentDate(), -secondsAgo),
  );
}

describe("an AI agent's last heartbeat time in the cache", () => {
  let setString: jest.SpiedFunction<typeof GlobalCache.setString>;

  beforeEach(() => {
    setString = jest
      .spyOn(GlobalCache, "setString")
      .mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is kept five minutes: longer than the 30-second throttle, nowhere near 30 days", async () => {
    jest.spyOn(GlobalCache, "getString").mockResolvedValue(null);

    await expect(AIAgentService.shouldSaveLastAlive(AGENT_ID)).resolves.toBe(
      true,
    );

    expect(setString).toHaveBeenCalledTimes(1);
    expect(setString).toHaveBeenCalledWith(
      "ai-agent-last-alive",
      AGENT_ID.toString(),
      expect.any(String),
      { expiresInSeconds: AI_AGENT_LAST_ALIVE_CACHE_TTL_SECONDS },
    );
    expect(AI_AGENT_LAST_ALIVE_CACHE_TTL_SECONDS).toBe(5 * 60);
  });

  test("a heartbeat within 30 seconds of the last write skips the database", async () => {
    jest.spyOn(GlobalCache, "getString").mockResolvedValue(cachedTime(10));

    await expect(AIAgentService.shouldSaveLastAlive(AGENT_ID)).resolves.toBe(
      false,
    );
    expect(setString).not.toHaveBeenCalled();
  });

  test("one past the 30 seconds writes, and keeps its time five minutes again", async () => {
    jest.spyOn(GlobalCache, "getString").mockResolvedValue(cachedTime(40));

    await expect(AIAgentService.shouldSaveLastAlive(AGENT_ID)).resolves.toBe(
      true,
    );
    expect(setString).toHaveBeenCalledWith(
      "ai-agent-last-alive",
      AGENT_ID.toString(),
      expect.any(String),
      { expiresInSeconds: AI_AGENT_LAST_ALIVE_CACHE_TTL_SECONDS },
    );
  });
});
