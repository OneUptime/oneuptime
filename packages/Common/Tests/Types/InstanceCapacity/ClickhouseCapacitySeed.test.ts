import {
  CLICKHOUSE_CAPACITY_DEFAULTS,
  CLICKHOUSE_CAPACITY_SEED_HELM_VALUES,
  CLICKHOUSE_CAPACITY_SEED_VARIABLES,
  ClickhouseCapacitySeed,
  ClickhouseCapacitySetting,
  getClickhouseCapacitySeedVariables,
  readClickhouseCapacitySeed,
} from "../../../Types/InstanceCapacity/ClickhouseCapacitySeed";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A NEW SERVER'S CLICKHOUSE PAGE, FROM ITS CONFIGURATION (#12783).
 *
 * The Helm chart's clickhouseCapacity values, or CLICKHOUSE_CAPACITY_* and
 * CLICKHOUSE_DATA_PRUNING_* in config.env, set whether ClickHouse's disk
 * tells the master admins it is filling and whether the oldest telemetry
 * is pruned. Each value is checked as the ClickHouse page checks it, one
 * it would refuse is left out with the reason, and empty keeps the default.
 */

// <repo>/packages/Common/Tests/Types/InstanceCapacity -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../../..");

const readRepositoryFile: (relativePath: string) => string = (
  relativePath: string,
): string => {
  return fs.readFileSync(path.join(REPOSITORY_ROOT, relativePath), "utf8");
};

describe("reading a new server's configuration", () => {
  test("nothing set, or set empty as config.env leaves it: nothing to write", () => {
    const empty: Record<string, string> = {};

    for (const variable of Object.values(CLICKHOUSE_CAPACITY_SEED_VARIABLES)) {
      empty[variable] = "  ";
    }

    for (const env of [{}, empty]) {
      const seed: ClickhouseCapacitySeed = readClickhouseCapacitySeed(env);

      expect(seed).toEqual({ values: {}, problems: [] });
      expect(getClickhouseCapacitySeedVariables(seed)).toEqual([]);
    }
  });

  test("every setting, each as the page stores it", () => {
    const seed: ClickhouseCapacitySeed = readClickhouseCapacitySeed({
      CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED: " TRUE ",
      CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT: "75",
      CLICKHOUSE_DATA_PRUNING_ENABLED: "true",
      CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT: "88",
      CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT: "70",
    });

    expect(seed).toEqual({
      values: {
        clickhouseCapacityNotificationEnabled: true,
        clickhouseCapacityNotificationThresholdPercent: 75,
        clickhouseDataPruningEnabled: true,
        clickhouseDataPruningThresholdPercent: 88,
        clickhouseDataPruningTargetPercent: 70,
      },
      problems: [],
    });
    expect(getClickhouseCapacitySeedVariables(seed).sort()).toEqual(
      Object.values(CLICKHOUSE_CAPACITY_SEED_VARIABLES).sort(),
    );
  });

  test("the notification turned off, from any case", () => {
    expect(
      readClickhouseCapacitySeed({
        CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED: "False",
      }).values,
    ).toEqual({ clickhouseCapacityNotificationEnabled: false });
  });

  test.each(["yes", "1", "on", "enabled"])(
    "a switch of %p is left out: it must be true or false",
    (value: string) => {
      expect(
        readClickhouseCapacitySeed({ CLICKHOUSE_DATA_PRUNING_ENABLED: value }),
      ).toEqual({
        values: {},
        problems: [
          {
            variable: "CLICKHOUSE_DATA_PRUNING_ENABLED",
            value,
            problem: "it must be true or false.",
          },
        ],
      });
    },
  );

  test.each(["0", "101", "85.5", "-5", "85%", "eighty", "1e2"])(
    "a share of %p is left out: it must be a whole percent from 1 to 100",
    (value: string) => {
      expect(
        readClickhouseCapacitySeed({
          CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT: value,
        }),
      ).toEqual({
        values: {},
        problems: [
          {
            variable: "CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT",
            value,
            problem: "it must be a whole percent from 1 to 100.",
          },
        ],
      });
    },
  );

  test("1% and 100% are shares the page takes", () => {
    expect(
      readClickhouseCapacitySeed({
        CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT: "1",
        CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT: "100",
      }).values,
    ).toEqual({
      clickhouseCapacityNotificationThresholdPercent: 1,
      clickhouseDataPruningThresholdPercent: 100,
    });
  });
});

describe("pruning down to a target below its trigger", () => {
  test("a target below the trigger is kept", () => {
    expect(
      readClickhouseCapacitySeed({
        CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT: "70",
        CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT: "60",
      }),
    ).toEqual({
      values: {
        clickhouseDataPruningThresholdPercent: 70,
        clickhouseDataPruningTargetPercent: 60,
      },
      problems: [],
    });
  });

  test("both set the wrong way round: both left out, so the defaults hold", () => {
    const seed: ClickhouseCapacitySeed = readClickhouseCapacitySeed({
      CLICKHOUSE_DATA_PRUNING_ENABLED: "true",
      CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT: "80",
      CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT: "85",
    });

    expect(seed.values).toEqual({ clickhouseDataPruningEnabled: true });
    expect(seed.problems).toEqual([
      {
        variable: "CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT",
        value: "80",
        problem:
          "the pruning target (85%) must be lower than the pruning trigger (80%).",
      },
      {
        variable: "CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT",
        value: "85",
        problem:
          "the pruning target (85%) must be lower than the pruning trigger (80%).",
      },
    ]);
  });

  test("one set against the other's default: only the one set is left out", () => {
    // A target of 95% against the 90% trigger it would otherwise have.
    expect(
      readClickhouseCapacitySeed({
        CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT: "95",
      }),
    ).toEqual({
      values: {},
      problems: [
        {
          variable: "CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT",
          value: "95",
          problem:
            "the pruning target (95%) must be lower than the pruning trigger (90%).",
        },
      ],
    });

    // A trigger of 80% against the 80% target it would otherwise have.
    expect(
      readClickhouseCapacitySeed({
        CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT: "80",
      }).values,
    ).toEqual({});
    expect(
      readClickhouseCapacitySeed({
        CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT: "81",
      }).values,
    ).toEqual({ clickhouseDataPruningThresholdPercent: 81 });
  });

  test("the defaults are the page's own: on from 80%, pruning off, from 90% down to 80%", () => {
    expect(CLICKHOUSE_CAPACITY_DEFAULTS).toEqual({
      clickhouseCapacityNotificationEnabled: true,
      clickhouseCapacityNotificationThresholdPercent: 80,
      clickhouseDataPruningEnabled: false,
      clickhouseDataPruningThresholdPercent: 90,
      clickhouseDataPruningTargetPercent: 80,
    });
  });
});

describe("where an installation sets them", () => {
  const settings: Array<ClickhouseCapacitySetting> = Object.keys(
    CLICKHOUSE_CAPACITY_SEED_VARIABLES,
  ) as Array<ClickhouseCapacitySetting>;

  test("the Helm chart passes each value to the server as its variable", () => {
    const helpers: string = readRepositoryFile(
      "HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/_helpers.tpl",
    );
    const values: string = readRepositoryFile(
      "HelmChart/Public/oneuptime/values.yaml",
    );

    for (const setting of settings) {
      const variable: string = CLICKHOUSE_CAPACITY_SEED_VARIABLES[setting];
      const helmValue: Array<string> =
        CLICKHOUSE_CAPACITY_SEED_HELM_VALUES[setting].split(".");

      expect(helpers).toContain(`- name: ${variable}\n`);
      expect(values).toContain(`\n${helmValue[0]}:\n`);
      expect(values).toMatch(new RegExp(`\\n {4}${helmValue[2]}: ""`));
    }
  });

  test("Docker Compose and config.env carry each variable, empty unless set", () => {
    const compose: string = readRepositoryFile("docker-compose.base.yml");
    const configEnv: string = readRepositoryFile("config.example.env");

    for (const variable of Object.values(CLICKHOUSE_CAPACITY_SEED_VARIABLES)) {
      expect(compose).toContain(`${variable}: \${${variable}:-}`);
      expect(configEnv).toContain(`\n${variable}=\n`);
    }
  });
});
