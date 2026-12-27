import { describe, expect, test } from "@jest/globals";
import CapacityPlanUtil, {
  CapacityPlan,
  CapacityPlanChangeKind,
  CapacityPlanFit,
  CapacityPlanReason,
  CapacityPlanSteadyStateBasis,
  CapacityPlanWords,
  SCALE_PROFILE_UP_TO_GB_PER_DAY,
  ScaleProfileName,
} from "../../../Types/Capacity/CapacityPlan";
import { InstanceCapacityCheck } from "../../../Types/InstanceCapacity/InstanceCapacity";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import { Translator, createTranslator } from "../../../Types/Translator";
import {
  CAPACITY_PLAN_SERVERS,
  SERVER_SCALE_PROFILES,
  getCapacityPlanOf,
} from "../../Helpers/CapacityPlans";

/*
 * WHAT ONEUPTIME HEALTH > CAPACITY > PLAN SAYS (#12915, #13095) of each server
 * whose plan the server's own tests write down (Helpers/CapacityPlans): the
 * profile to move to or that none is needed, the change ready to copy, how each
 * resource fits, and what was measured.
 */

const ENGLISH: Translator = createTranslator(undefined, "en");
const NO_BREAK_SPACES: RegExp = /\u00a0/g;

const parse: (answer: JSONObject) => CapacityPlan = (
  answer: JSONObject,
): CapacityPlan => {
  const plan: CapacityPlan | null = CapacityPlanUtil.parse(answer);

  if (!plan) {
    throw new Error("The answer is no plan.");
  }

  return plan;
};

// The words of a plan, with plain spaces for the no-break ones of "20 GB".
const wordsOf: (answer: JSONObject) => CapacityPlanWords = (
  answer: JSONObject,
): CapacityPlanWords => {
  return JSON.parse(
    JSON.stringify(
      CapacityPlanUtil.getWords({
        plan: parse(answer),
        translator: ENGLISH,
        formatDay: (day: string): string => {
          return day;
        },
      }),
    ).replace(NO_BREAK_SPACES, " "),
  ) as CapacityPlanWords;
};

const rowOf: (
  answer: JSONObject,
  resource: string,
) => { title: string; fitName: string; sentence: string } = (
  answer: JSONObject,
  resource: string,
): { title: string; fitName: string; sentence: string } => {
  const row: CapacityPlanWords["fits"][number] | undefined = wordsOf(
    answer,
  ).fits.find((each: CapacityPlanWords["fits"][number]): boolean => {
    return each.resource === resource;
  });

  if (!row) {
    throw new Error(`The plan has no row of ${resource}.`);
  }

  return { title: row.title, fitName: row.fitName, sentence: row.sentence };
};

// A plan with a part of what was measured in place of the server's.
const measuring: (server: string, measured: JSONObject) => JSONObject = (
  server: string,
  measured: JSONObject,
): JSONObject => {
  const answer: JSONObject = getCapacityPlanOf(server);

  return {
    ...answer,
    measured: { ...(answer["measured"] as JSONObject), ...measured },
  };
};

const FITS_SMALL: string =
  "small fits what this server measured: nothing to change.";
const SMALL_DISK_GROWS: string =
  "small fits what this server measured. ClickHouse's disk needs to grow.";
const TO_MEDIUM_FOR_LIMITS: string =
  "Move to medium: the resources below that are tight or over need the room it gives.";
const MEDIUM_WHERE_UNTOLD: string =
  "medium fits what this server measured: it is the starting tier for up to 30 GB of telemetry a day, and this server took 20 GB.";
const UPGRADE: string =
  "Run this upgrade. It keeps your values, and the chart version you run:";
const UPGRADE_WITH_NAMES: string =
  "Run this upgrade, with your release, namespace and chart version in place of the names in angle brackets:";
const IN_CONFIG_ENV: string = "Set these in config.env:";

const LITTLE_ON_SMALL: string =
  "3 GB a day on average, 3 GB on the busiest day: small is the starting tier for up to 7 GB.";
const MUCH_ON_SMALL: string =
  "20 GB a day on average, 20 GB on the busiest day: small is the starting tier for up to 7 GB.";
const MUCH_ON_MEDIUM: string =
  "20 GB a day on average, 20 GB on the busiest day: medium is the starting tier for up to 30 GB.";

const HELM_SMALL: string = "Installed with the Helm chart, at scale: small.";
const HELM_STOCK: string =
  "Installed with the Helm chart, with no scale profile: the chart's stock defaults.";
const COMPOSE_SMALL: string =
  "Installed with Docker Compose, as the small profile runs it: without the scale overlay's tiers.";

// Of each server: what comes next, its changes, how its telemetry fits, and its install.
const SAID: Record<
  string,
  { next: string; changes: Array<string>; telemetry: string; install: string }
> = {
  fits: {
    next: FITS_SMALL,
    changes: [],
    telemetry: LITTLE_ON_SMALL,
    install: HELM_SMALL,
  },
  // More telemetry than the tier it runs, and nothing on it short: it stays (#13095).
  "past-its-tier": {
    next: FITS_SMALL,
    changes: [],
    telemetry: `${MUCH_ON_SMALL} Nothing measured on this server is short, so it need not move yet.`,
    install: HELM_SMALL,
  },
  "disk-too-small": {
    next: SMALL_DISK_GROWS,
    changes: [UPGRADE],
    telemetry: MUCH_ON_SMALL,
    install: HELM_SMALL,
  },
  "disk-by-its-partitions": {
    next: SMALL_DISK_GROWS,
    changes: [UPGRADE],
    telemetry: LITTLE_ON_SMALL,
    install: HELM_SMALL,
  },
  "short-of-connections": {
    next: TO_MEDIUM_FOR_LIMITS,
    changes: [UPGRADE],
    telemetry: MUCH_ON_SMALL,
    install: HELM_SMALL,
  },
  "telemetry-refused": {
    next: TO_MEDIUM_FOR_LIMITS,
    changes: [UPGRADE],
    telemetry: `${MUCH_ON_SMALL} OneUptime refuses telemetry now: it comes in faster than ClickHouse stores it.`,
    install: HELM_SMALL,
  },
  "large-short-on-altinity": {
    next: "Move to petabyte: the resources below that are tight or over need the room it gives.",
    changes: [UPGRADE],
    telemetry:
      "200 GB a day on average, 200 GB on the busiest day: large is the starting tier for up to 100 GB.",
    install: "Installed with the Helm chart, at scale: large.",
  },
  "largest-short": {
    next: "petabyte is the largest profile: the resources below that are tight or over need the setting Limits names for each.",
    changes: [],
    telemetry:
      "200 GB a day on average, 200 GB on the busiest day: petabyte is the starting tier for up to 400 GB.",
    install: "Installed with the Helm chart, at scale: petabyte.",
  },
  auto: {
    next: "medium fits what this server measured: nothing to change.",
    changes: [],
    telemetry: MUCH_ON_MEDIUM,
    install:
      "Installed with the Helm chart, at scale: auto, which chose medium.",
  },
  "stock-defaults": {
    next: "Move to small: the chart's stock defaults are not sized for production, and small is the starting tier for up to 7 GB of telemetry a day.",
    changes: [UPGRADE],
    telemetry:
      "1 GB a day on average, 1 GB on the busiest day: small is the starting tier for up to 7 GB.",
    install: HELM_STOCK,
  },
  "stock-defaults-past-every-tier": {
    next: "Move to petabyte: the chart's stock defaults are not sized for production, and petabyte is the starting tier for up to 400 GB of telemetry a day. This server took 500 GB of telemetry a day, past the 400 GB that petabyte, the largest profile, is the starting tier for: size this server from the sizing guide.",
    changes: [UPGRADE],
    telemetry:
      "500 GB a day on average, 500 GB on the busiest day: small is the starting tier for up to 7 GB.",
    install: HELM_STOCK,
  },
  "chart-untold": {
    next: MEDIUM_WHERE_UNTOLD,
    changes: [UPGRADE_WITH_NAMES],
    telemetry: MUCH_ON_MEDIUM,
    install:
      "Installed on Kubernetes, with a Helm chart that did not say which scale profile it runs.",
  },
  "clickhouse-of-its-own": {
    next: SMALL_DISK_GROWS,
    changes: [
      "Grow the disk of your ClickHouse, which the chart does not run, to at least 170Gi.",
    ],
    telemetry: MUCH_ON_SMALL,
    install: HELM_SMALL,
  },
  "compose-short": {
    next: TO_MEDIUM_FOR_LIMITS,
    changes: [IN_CONFIG_ENV],
    telemetry: LITTLE_ON_SMALL,
    install: COMPOSE_SMALL,
  },
  "compose-medium-short": {
    next: "Move to large: the resources below that are tight or over need the room it gives. large runs on Kubernetes only: Docker Compose runs everything on one server, and goes up to medium. Install OneUptime with the Helm chart at scale: large.",
    changes: [""],
    telemetry: MUCH_ON_MEDIUM,
    install:
      "Installed with Docker Compose, as the medium profile runs it: with the scale overlay's tiers.",
  },
  "compose-disk-too-small": {
    next: SMALL_DISK_GROWS,
    changes: [
      "Grow the disk of the server Docker Compose runs on, which holds ClickHouse's data, to at least 30Gi.",
    ],
    telemetry: LITTLE_ON_SMALL,
    install: COMPOSE_SMALL,
  },
  "quickstart-short": {
    next: TO_MEDIUM_FOR_LIMITS,
    changes: [
      "The quickstart runs one size. For more, install OneUptime with the Docker Compose installer, which runs up to medium, or on Kubernetes, which runs every profile.",
    ],
    telemetry: LITTLE_ON_SMALL,
    install: "Installed with the Docker Compose quickstart.",
  },
  "install-unknown": {
    next: MEDIUM_WHERE_UNTOLD,
    changes: [
      `With the Helm chart: ${UPGRADE_WITH_NAMES}`,
      `With Docker Compose: ${IN_CONFIG_ENV}`,
    ],
    telemetry: MUCH_ON_MEDIUM,
    install: "OneUptime could not tell how this server was installed.",
  },
  "nothing-read": {
    next: "The telemetry this server counted could not be read, so the plan cannot say which profile fits.",
    changes: [],
    telemetry: "The daily usage counts could not be read.",
    install: HELM_SMALL,
  },
};

describe("what the plan says of each server", () => {
  test("every server whose plan is written down is here", () => {
    expect(Object.keys(SAID).sort()).toEqual([...CAPACITY_PLAN_SERVERS].sort());
  });

  test.each([...CAPACITY_PLAN_SERVERS])("%s", (server: string) => {
    const answer: JSONObject = getCapacityPlanOf(server);
    const words: CapacityPlanWords = wordsOf(answer);

    expect({
      next: words.next,
      changes: words.changes.map(
        (change: CapacityPlanWords["changes"][number]): string => {
          return change.lead;
        },
      ),
      telemetry: rowOf(answer, "telemetry").sentence,
      install: words.measured[words.measured.length - 1],
    }).toEqual(SAID[server]);
  });

  test("telemetry is refused although its daily counts could not be read: both are said", () => {
    expect(
      rowOf(measuring("telemetry-refused", { telemetry: null }), "telemetry")
        .sentence,
    ).toBe(
      "The daily usage counts could not be read. OneUptime refuses telemetry now: it comes in faster than ClickHouse stores it.",
    );
  });

  test("a profile named for what is short is named without the daily counts too", () => {
    expect(
      wordsOf(measuring("short-of-connections", { telemetry: null })).next,
    ).toBe(TO_MEDIUM_FOR_LIMITS);
  });

  test("a disk that is short, PostgreSQL's too, keeps the plan from saying that nothing is", () => {
    const answer: JSONObject = getCapacityPlanOf("past-its-tier");

    for (const fit of [CapacityPlanFit.Tight, CapacityPlanFit.Over]) {
      expect(
        rowOf(
          {
            ...answer,
            fits: [
              ...(answer["fits"] as JSONArray),
              { resource: InstanceCapacityCheck.PostgresDisk, fit: fit },
            ],
          },
          "telemetry",
        ).sentence,
      ).toBe(MUCH_ON_SMALL);
    }
  });
});

describe("the changes, ready to copy", () => {
  test("are the server's own, with npm start after config.env's lines", () => {
    for (const server of CAPACITY_PLAN_SERVERS) {
      const answer: JSONObject = getCapacityPlanOf(server);

      expect(
        wordsOf(answer).changes.map(
          (change: CapacityPlanWords["changes"][number]): JSONObject => {
            return {
              code: change.code,
              then: change.then,
              thenCode: change.thenCode,
            };
          },
        ),
      ).toEqual(
        (answer["changes"] as JSONArray).map(
          (change: JSONObject): JSONObject => {
            const isLines: boolean =
              change["kind"] === CapacityPlanChangeKind.ConfigEnv;

            return {
              code: change["code"] || null,
              then: isLines ? "Then run, in the oneuptime folder:" : null,
              thenCode: isLines ? "npm start" : null,
            };
          },
        ),
      );
    }
  });

  // The standalone quickstart has no config.env, npm script or Helm chart (#13405).
  test("of the quickstart name the installs that run more, never config.env, npm or Helm", () => {
    const words: CapacityPlanWords = wordsOf(
      getCapacityPlanOf("quickstart-short"),
    );

    for (const sentence of [
      words.next,
      words.changes[0]!.lead,
      ...words.measured,
    ]) {
      expect(sentence).not.toMatch(/config\.env|\bnpm\b|\bhelm\b|kubectl/i);
    }
  });
});

describe("how each resource fits", () => {
  const DISK: string = InstanceCapacityCheck.ClickhouseDisk;

  test.each([
    [
      "fits",
      "OK",
      "It settles at 17 GB, and the disk holds 54 GB: room for half again as much, 26 GB.",
    ],
    [
      "disk-by-its-partitions",
      "Tight",
      "It settles at 70 GB, and the disk holds 100 GB: less than half again as much, 105 GB.",
    ],
    [
      "disk-too-small",
      "Over",
      "The disk is too small: it holds 54 GB, and its data settles at 115 GB. Half again as much is 172 GB.",
    ],
    [
      "chart-untold",
      "Unknown",
      "It settles at 115 GB; the disk's size could not be read.",
    ],
    ["nothing-read", "Unknown", "What it settles at could not be told."],
  ])(
    "ClickHouse's disk on %s is %s",
    (server: string, fit: string, sentence: string) => {
      expect(rowOf(getCapacityPlanOf(server), DISK)).toEqual({
        title: "ClickHouse disk",
        fitName: fit,
        sentence: sentence,
      });
    },
  );

  test("the telemetry's own name and fit", () => {
    expect(
      CAPACITY_PLAN_SERVERS.map((server: string): string => {
        const row: { title: string; fitName: string } = rowOf(
          getCapacityPlanOf(server),
          "telemetry",
        );

        return `${row.title} ${row.fitName}`;
      }).filter((each: string, index: number, all: Array<string>): boolean => {
        return all.indexOf(each) === index;
      }),
    ).toEqual(
      expect.arrayContaining([
        "Telemetry OK",
        "Telemetry Tight",
        "Telemetry Over",
        "Telemetry Unknown",
      ]),
    );
  });

  test("a capacity check says what it measured, as under Limits", () => {
    expect(
      rowOf(
        getCapacityPlanOf("short-of-connections"),
        InstanceCapacityCheck.PostgresConnections,
      ),
    ).toEqual({
      title: "PostgreSQL connections",
      fitName: "Over",
      sentence: "PostgreSQL has 95% of its connections in use: 95 of 100.",
    });
  });
});

describe("what was measured", () => {
  const KEPT: string =
    "It is kept for 15 days on average, each project's by its own retention.";
  const WATCHED: string =
    "120 monitors with active monitoring, and 2 probes, 2 of them connected.";

  test("the telemetry and its days, ClickHouse's disk, the monitors and probes, and the install", () => {
    expect(wordsOf(getCapacityPlanOf("fits")).measured).toEqual([
      "Telemetry: 3 GB a day on average over the 30 days from 2026-11-06 to 2026-12-05, and 3 GB on the busiest day.",
      KEPT,
      "ClickHouse's disk settles at about 17 GB by the sizing formula: the telemetry a day ÷ 3, times the days it is kept plus one. Its own partitions say once they hold three days.",
      WATCHED,
      HELM_SMALL,
    ]);
  });

  test("ClickHouse's own partitions say what its disk settles at once they can", () => {
    expect(
      wordsOf(getCapacityPlanOf("disk-by-its-partitions")).measured[2],
    ).toBe(
      "ClickHouse's fullest disk settles at 70 GB, from what a day of telemetry takes on it and how long a day stays.",
    );
  });

  test("what could not be read is said, or left out where it is only a count", () => {
    expect(wordsOf(getCapacityPlanOf("nothing-read")).measured).toEqual([
      "Telemetry: the daily usage counts could not be read.",
      "What ClickHouse's disk settles at could not be told.",
      HELM_SMALL,
    ]);
    expect(
      wordsOf(measuring("fits", { monitors: null })).measured,
    ).not.toContain(WATCHED);
  });

  test("days with no telemetry at all", () => {
    const telemetry: JSONObject = (
      getCapacityPlanOf("fits")["measured"] as JSONObject
    )["telemetry"] as JSONObject;

    expect(
      wordsOf(
        measuring("fits", {
          telemetry: {
            ...telemetry,
            totalGb: 0,
            perDayGb: 0,
            busiestDayGb: 0,
            retentionDays: null,
          },
        }),
      ).measured.slice(0, 2),
    ).toEqual([
      "Telemetry: none was counted over the 30 days from 2026-11-06 to 2026-12-05.",
      "ClickHouse's disk settles at about 17 GB by the sizing formula: the telemetry a day ÷ 3, times the days it is kept plus one. Its own partitions say once they hold three days.",
    ]);
  });
});

describe("the plan as the server writes it", () => {
  test("every name in it is one the page knows, and every one the page knows is in it", () => {
    const names: Record<string, Set<string>> = {
      reason: new Set<string>(),
      fit: new Set<string>(),
      change: new Set<string>(),
      basis: new Set<string>(),
    };

    for (const server of CAPACITY_PLAN_SERVERS) {
      const answer: JSONObject = getCapacityPlanOf(server);
      const disk: JSONObject | null = answer["disk"] as JSONObject | null;

      names["reason"]!.add(answer["reason"] as string);

      for (const row of answer["fits"] as JSONArray) {
        names["fit"]!.add(row["fit"] as string);
      }

      for (const change of answer["changes"] as JSONArray) {
        names["change"]!.add(change["kind"] as string);
      }

      if (disk) {
        names["basis"]!.add(disk["basis"] as string);
      }
    }

    const sorted: (values: Iterable<string>) => Array<string> = (
      values: Iterable<string>,
    ): Array<string> => {
      return Array.from(values).sort();
    };

    expect(sorted(names["reason"]!)).toEqual(
      sorted(Object.values(CapacityPlanReason)),
    );
    expect(sorted(names["fit"]!)).toEqual(
      sorted(Object.values(CapacityPlanFit)),
    );
    expect(sorted(names["change"]!)).toEqual(
      sorted(Object.values(CapacityPlanChangeKind)),
    );
    expect(sorted(names["basis"]!)).toEqual(
      sorted(Object.values(CapacityPlanSteadyStateBasis)),
    );
  });

  test("is read as it stands, but for what the page has no use for", () => {
    for (const server of CAPACITY_PLAN_SERVERS) {
      const answer: JSONObject = getCapacityPlanOf(server);
      const plan: CapacityPlan = parse(answer);
      const install: JSONObject = answer["install"] as JSONObject;
      const helm: JSONObject | null = install["helm"] as JSONObject | null;

      expect(plan.install).toEqual({
        kind: install["kind"],
        helm: helm ? { scale: helm["scale"], profile: helm["profile"] } : null,
      });
      expect({
        current: plan.current,
        recommended: plan.recommended,
        telemetryProfile: plan.telemetryProfile,
        reason: plan.reason,
        isPastLargest: plan.isPastLargest,
        checkedAt: plan.checkedAt,
        measured: plan.measured,
        disk: plan.disk,
      }).toEqual({
        current: answer["current"],
        recommended: answer["recommended"],
        telemetryProfile: answer["telemetryProfile"],
        reason: answer["reason"],
        isPastLargest: answer["isPastLargest"],
        checkedAt: answer["checkedAt"],
        measured: answer["measured"],
        disk: answer["disk"],
      });
      expect(
        plan.fits.map((row: CapacityPlan["fits"][number]): JSONObject => {
          return { resource: row.resource, fit: row.fit };
        }),
      ).toEqual(
        (answer["fits"] as JSONArray).map((row: JSONObject): JSONObject => {
          return { resource: row["resource"], fit: row["fit"] };
        }),
      );
      expect(plan.changes).toHaveLength(
        (answer["changes"] as JSONArray).length,
      );
    }
  });

  test("is null when it is not one, and drops a row or change it does not know", () => {
    const answer: JSONObject = getCapacityPlanOf("fits");

    for (const other of [
      null,
      "plan",
      [],
      {},
      { ...answer, measured: null },
      { ...answer, install: null },
      { ...answer, fits: null },
    ]) {
      expect(CapacityPlanUtil.parse(other)).toBeNull();
    }

    expect(
      CapacityPlanUtil.parse({
        ...answer,
        fits: [
          { resource: "telemetry", fit: "great" },
          { resource: "disk-of-the-moon", fit: "ok" },
          "ok",
        ],
        changes: [{ kind: "reinstall", code: "rm -rf /" }],
      }),
    ).toMatchObject({ fits: [], changes: [] });
  });

  test("a telemetry or a disk that is not whole is not read", () => {
    const answer: JSONObject = getCapacityPlanOf("fits");
    const measured: JSONObject = answer["measured"] as JSONObject;
    const telemetry: JSONObject = measured["telemetry"] as JSONObject;

    for (const broken of [
      { ...telemetry, startDay: "yesterday" },
      { ...telemetry, endDay: null },
      { ...telemetry, perDayGb: -1 },
      { ...telemetry, busiestDayGb: "3" },
      "3 GB",
    ]) {
      expect(
        parse(measuring("fits", { telemetry: broken })).measured.telemetry,
      ).toBeNull();
    }

    for (const broken of [
      { ...(answer["disk"] as JSONObject), basis: "guess" },
      { ...(answer["disk"] as JSONObject), steadyStateBytes: null },
      "full",
    ]) {
      expect(parse({ ...answer, disk: broken }).disk).toBeNull();
    }
  });

  // While OneUptime is updated, a server of 18.8 or before may answer the new page.
  test("of a version before this one is still worded: it moved up for the telemetry alone", () => {
    const answer: JSONObject = getCapacityPlanOf("past-its-tier");
    const measured: JSONObject = { ...(answer["measured"] as JSONObject) };

    delete measured["isTelemetryRefused"];

    const older: JSONObject = {
      ...answer,
      measured: measured,
      recommended: "medium",
      reason: "telemetry",
      fits: [{ resource: "telemetry", fit: "over" }],
    };

    expect(wordsOf(older).next).toBe(TO_MEDIUM_FOR_LIMITS);
    expect(rowOf(older, "telemetry")).toEqual({
      title: "Telemetry",
      fitName: "Over",
      sentence: MUCH_ON_SMALL,
    });
  });
});

describe("the scale profiles", () => {
  test("are the server's, each with the telemetry a day it is the starting tier for", () => {
    expect(Object.entries(SCALE_PROFILE_UP_TO_GB_PER_DAY)).toEqual(
      SERVER_SCALE_PROFILES.map(
        (profile: {
          name: string;
          telemetryUpToGbPerDay: number;
        }): [string, number] => {
          return [profile.name, profile.telemetryUpToGbPerDay];
        },
      ),
    );
  });

  test("are read in any case, and nothing else is one", () => {
    for (const [name, profile] of [
      ["medium", ScaleProfileName.Medium],
      [" Medium ", ScaleProfileName.Medium],
      ["PETABYTE", ScaleProfileName.Petabyte],
      ["auto", null],
      ["", null],
      [3, null],
      [null, null],
    ] as Array<[string | number | null, ScaleProfileName | null]>) {
      expect(
        parse({ ...getCapacityPlanOf("fits"), current: name }).current,
      ).toBe(profile);
    }
  });
});
