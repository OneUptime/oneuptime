import { describe, expect, test } from "@jest/globals";
import {
  RUNNER_PLACEHOLDER_RELEASE,
  getGlobalRunnerRelease,
} from "../../../Types/Runner/GlobalRunnerRelease";
import Version from "../../../Types/Version";

/*
 * A global Runner's release as Settings > Global Runners shows it
 * (#12963): as it said on its heartbeat, older than the server's or not,
 * and nothing for a release nobody can act on.
 */

const HEARTBEAT: string = "2026-12-04T11:59:00.000Z";

describe("getGlobalRunnerRelease", () => {
  test("the release it said, level with the server's", () => {
    expect(
      getGlobalRunnerRelease({
        agentVersion: new Version("14.0.108"),
        lastAlive: HEARTBEAT,
        serverVersion: "14.0.108",
      }),
    ).toEqual({ version: "14.0.108", isOlder: false });
  });

  test("older than the server's says so; ahead of it is not older", () => {
    expect(
      getGlobalRunnerRelease({
        agentVersion: "14.0.9",
        lastAlive: HEARTBEAT,
        serverVersion: "14.0.10",
      }),
    ).toEqual({ version: "14.0.9", isOlder: true });
    expect(
      getGlobalRunnerRelease({
        agentVersion: "14.0.110",
        lastAlive: HEARTBEAT,
        serverVersion: "14.0.108",
      })?.isOlder,
    ).toBe(false);
  });

  test("a server whose own release cannot be told never calls it older", () => {
    for (const serverVersion of [null, undefined, "", "14.0.110-rc.1"]) {
      expect(
        getGlobalRunnerRelease({
          agentVersion: "14.0.9",
          lastAlive: HEARTBEAT,
          serverVersion: serverVersion,
        }),
      ).toEqual({ version: "14.0.9", isOlder: false });
    }
  });

  test("nothing for one that never heartbeated, said no release, or the placeholder", () => {
    expect(
      getGlobalRunnerRelease({
        agentVersion: "14.0.108",
        lastAlive: null,
        serverVersion: "14.0.108",
      }),
    ).toBeNull();

    for (const agentVersion of [
      null,
      "",
      "unknown",
      RUNNER_PLACEHOLDER_RELEASE,
      new Version(RUNNER_PLACEHOLDER_RELEASE),
    ]) {
      expect(
        getGlobalRunnerRelease({
          agentVersion: agentVersion,
          lastAlive: HEARTBEAT,
          serverVersion: "14.0.108",
        }),
      ).toBeNull();
    }
  });
});
