import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import {
  countInstallationHealthFindings,
  INSTALLATION_HEALTH_COUNTS_MAX_AGE_IN_SECONDS,
  readInstallationHealthCounts,
} from "../../../../Server/Utils/InstanceHealth/InstallationHealthCounts";
import {
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "../../../../Types/InstallationHealth/InstallationHealth";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHAT ONEUPTIME HEALTH FOUND LAST, COUNTED (#12790).
 *
 * The banner on a master admin's pages, the navigation's count and where
 * /admin lands read how many things the Workers' last check found to fix
 * and to watch, and the first to fix: from the answer the Workers keep,
 * never a check of their own, and nothing once it is 15 minutes old.
 */

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const finding: (
  id: string,
  level: InstallationHealthLevel,
  title: string,
) => InstallationHealthFinding = (
  id: string,
  level: InstallationHealthLevel,
  title: string,
): InstallationHealthFinding => {
  return {
    id: id,
    level: level,
    title: title,
    words: `${title} needs a look.`,
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence: `${title} needs a look.`,
    fixSentence: null,
  };
};

const answerOf: (data: {
  findings: Array<InstallationHealthFinding>;
  checkedAt: string;
}) => InstallationHealthAnswer = (data: {
  findings: Array<InstallationHealthFinding>;
  checkedAt: string;
}): InstallationHealthAnswer => {
  return {
    findings: data.findings,
    checked: Object.values(InstallationHealthCheck),
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    products: null,
    addressProof: null,
    checkedAt: data.checkedAt,
  };
};

const secondsBefore: (seconds: number) => string = (
  seconds: number,
): string => {
  return new Date(NOW.getTime() - seconds * 1000).toISOString();
};

const FINDINGS: Array<InstallationHealthFinding> = [
  finding("clickhouse-disk", InstallationHealthLevel.Warn, "ClickHouse disk"),
  finding("migration-failed", InstallationHealthLevel.Fix, "Migrations"),
  finding("valkey-memory", InstallationHealthLevel.Warn, "Valkey memory"),
  finding("served-certificate", InstallationHealthLevel.Fix, "Certificate"),
];

let kept: string | null = null;

beforeEach(() => {
  kept = null;
  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(async (): Promise<string | null> => {
      return kept;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("counting an answer", () => {
  test("how many to fix and to watch, and the first to fix as listed", () => {
    expect(
      countInstallationHealthFindings(
        answerOf({ findings: FINDINGS, checkedAt: secondsBefore(60) }),
      ),
    ).toEqual({
      fixCount: 2,
      warnCount: 2,
      worstTitle: "Migrations",
      checkedAt: secondsBefore(60),
    });
  });

  test("nothing to fix names nothing", () => {
    expect(
      countInstallationHealthFindings(
        answerOf({
          findings: [FINDINGS[0]!],
          checkedAt: secondsBefore(60),
        }),
      ),
    ).toMatchObject({ fixCount: 0, warnCount: 1, worstTitle: null });
  });
});

describe("reading the kept answer's counts", () => {
  test("a check of the last 15 minutes is counted", async () => {
    kept = JSON.stringify(
      answerOf({ findings: FINDINGS, checkedAt: secondsBefore(14 * 60) }),
    );

    expect(await readInstallationHealthCounts(NOW)).toMatchObject({
      fixCount: 2,
      warnCount: 2,
      worstTitle: "Migrations",
    });
  });

  test("an older one says nothing: what cleared is never shown as there", async () => {
    kept = JSON.stringify(
      answerOf({
        findings: FINDINGS,
        checkedAt: secondsBefore(
          INSTALLATION_HEALTH_COUNTS_MAX_AGE_IN_SECONDS + 1,
        ),
      }),
    );

    expect(await readInstallationHealthCounts(NOW)).toBeNull();
  });

  test("none kept, or Valkey not answering, says nothing", async () => {
    expect(await readInstallationHealthCounts(NOW)).toBeNull();

    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Valkey is not connected"));

    expect(await readInstallationHealthCounts(NOW)).toBeNull();
  });

  test("a check from a clock far ahead says nothing", async () => {
    kept = JSON.stringify(
      answerOf({ findings: FINDINGS, checkedAt: secondsBefore(-5 * 60) }),
    );

    expect(await readInstallationHealthCounts(NOW)).toBeNull();
  });
});
