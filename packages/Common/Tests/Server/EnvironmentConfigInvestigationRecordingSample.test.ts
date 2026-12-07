import { afterEach, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT (#12381): the percent of
 * completed incident and alert investigations that keep a recording for a
 * replay (InvestigationRecordingSample). None unless the operator asks:
 * unset, as config.example.env ships it, and docker compose passing it
 * through empty, it reads 0. A value that is not a whole number from 0 to
 * 100 reads 0 too, with the warning the Health Doctor shows.
 *
 * EnvironmentConfig reads process.env at module load, so every case sets
 * the environment, resets the module registry and imports afresh.
 */

interface EnvironmentConfigShape {
  AiInvestigationRecordingSamplePercent: number;
  getEnvironmentConfigWarnings: () => Array<{ envVar: string }>;
}

const KEY: string = "AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT";

/* <repo>/packages/Common/Tests/Server -> <repo> */
const REPOSITORY: string = path.resolve(__dirname, "../../../..");

const originalEnv: NodeJS.ProcessEnv = { ...process.env };

async function load(
  value: string | undefined,
): Promise<EnvironmentConfigShape> {
  if (value === undefined) {
    delete process.env[KEY];
  } else {
    process.env[KEY] = value;
  }

  jest.resetModules();

  return (await import(
    "../../Server/EnvironmentConfig"
  )) as unknown as EnvironmentConfigShape;
}

function warnsAbout(config: EnvironmentConfigShape): boolean {
  return config
    .getEnvironmentConfigWarnings()
    .some((warning: { envVar: string }): boolean => {
      return warning.envVar === KEY;
    });
}

afterEach(() => {
  process.env = { ...originalEnv };
  jest.resetModules();
});

describe("AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT", () => {
  test("unset, or empty as docker compose passes it, no investigation keeps a recording", async () => {
    for (const value of [undefined, "", "  "]) {
      const config: EnvironmentConfigShape = await load(value);

      expect(config.AiInvestigationRecordingSamplePercent).toBe(0);
      expect(warnsAbout(config)).toBe(false);
    }
  });

  test.each([
    ["0", 0],
    ["1", 1],
    ["5", 5],
    [" 25 ", 25],
    ["100", 100],
  ])("%p reads %p", async (value: string, percent: number) => {
    const config: EnvironmentConfigShape = await load(value);

    expect(config.AiInvestigationRecordingSamplePercent).toBe(percent);
    expect(warnsAbout(config)).toBe(false);
  });

  test.each(["-1", "101", "2.5", "5%", "ten", "1e2"])(
    "%p is no percent it reads: it keeps none, and says so",
    async (value: string) => {
      const config: EnvironmentConfigShape = await load(value);

      expect(config.AiInvestigationRecordingSamplePercent).toBe(0);
      expect(warnsAbout(config)).toBe(true);
    },
  );

  test("config.example.env ships 0, and docker compose hands the setting to the server that runs investigations", () => {
    const example: string = fs.readFileSync(
      path.join(REPOSITORY, "config.example.env"),
      "utf8",
    );
    const compose: string = fs.readFileSync(
      path.join(REPOSITORY, "docker-compose.base.yml"),
      "utf8",
    );

    expect(example).toMatch(new RegExp(`^${KEY}=0$`, "m"));
    expect(compose).toContain(`${KEY}: \${${KEY}:-}`);
  });
});
