import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { SpyInstance } from "jest-mock";
import logger from "Common/Server/Utils/Logger";
import PolicyMonitorsLetGoEarlier, {
  RECORD_POLICY_MONITORS_LET_GO_EARLIER_SQL,
} from "Common/Server/Utils/NetworkDevice/PolicyMonitorsLetGoEarlier";
import RecordPoliciesMonitorsWereLetGoFrom from "../../../FeatureSet/Workers/DataMigrations/RecordPoliciesMonitorsWereLetGoFrom";
import fs from "fs";
import path from "path";

/*
 * RecordPoliciesMonitorsWereLetGoFrom (#11541): on an existing install, each
 * monitor a person moved off an alert policy before this release has the
 * policy it was let go from recorded, so the policy gives its device no
 * second monitor once it is pointed at another template. What the statement
 * writes is run against a real Postgres in MonitorTemplateChangePostgres
 * (only the monitors the engine counts as a person's, the policy whose
 * template they were created from, nothing on a second run). Pinned here:
 * it runs that statement once, says how many it recorded, undoes nothing,
 * and is registered once, before the two slots kept last.
 */
jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

const MIGRATION_NAME: string = "RecordPoliciesMonitorsWereLetGoFrom";

const DATA_MIGRATIONS_DIR: string = path.join(
  __dirname,
  "../../../FeatureSet/Workers/DataMigrations",
);

function registeredMigrations(): Array<string> {
  const index: string = fs.readFileSync(
    path.join(DATA_MIGRATIONS_DIR, "Index.ts"),
    "utf8",
  );

  expect(index).toContain(
    `import ${MIGRATION_NAME} from "./${MIGRATION_NAME}";`,
  );

  return Array.from(
    index.replace(/\/\*[\s\S]*?\*\//g, " ").matchAll(/new ([A-Za-z0-9]+)\(\)/g),
  ).map((match: RegExpMatchArray): string => {
    return match[1]!;
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("RecordPoliciesMonitorsWereLetGoFrom", () => {
  test("is named for itself and runs on every install", () => {
    const migration: RecordPoliciesMonitorsWereLetGoFrom =
      new RecordPoliciesMonitorsWereLetGoFrom();

    expect(migration.name).toBe(MIGRATION_NAME);
    // Postgres only: nothing in it is ClickHouse's.
    expect(migration.runsInClusterMode()).toBe(true);
  });

  test("is registered once, before the two slots kept last", () => {
    const names: Array<string> = registeredMigrations();

    expect(
      names.filter((name: string): boolean => {
        return name === MIGRATION_NAME;
      }),
    ).toHaveLength(1);
    expect(names[names.length - 1]).toBe("AddAuditLogMcpClientColumns");
    expect(names.indexOf("BackfillIncidentCallTranscriptSignInAccount")).toBe(
      names.length - 2,
    );
    expect(names.indexOf(MIGRATION_NAME)).toBeLessThan(names.length - 2);
    expect(names.indexOf(MIGRATION_NAME)).toBeGreaterThan(
      names.indexOf("GroupHostsDashboardChartsByHost"),
    );
  });

  test("records the policies once, and says how many monitors it recorded", async () => {
    const record: SpyInstance<typeof PolicyMonitorsLetGoEarlier.record> = jest
      .spyOn(PolicyMonitorsLetGoEarlier, "record")
      .mockResolvedValue(4);

    await new RecordPoliciesMonitorsWereLetGoFrom().migrate();

    expect(record).toHaveBeenCalledTimes(1);
    expect(logger.info).toHaveBeenCalledWith(
      "RecordPoliciesMonitorsWereLetGoFrom: 4 monitors a person moved off an alert policy have the policy they were let go from recorded.",
    );
  });

  test("a statement that fails fails the migration, so it is tried again on the next boot", async () => {
    jest
      .spyOn(PolicyMonitorsLetGoEarlier, "record")
      .mockRejectedValue(new Error("connection lost"));

    await expect(
      new RecordPoliciesMonitorsWereLetGoFrom().migrate(),
    ).rejects.toThrow("connection lost");
  });

  test("its rollback writes nothing", async () => {
    const record: SpyInstance<typeof PolicyMonitorsLetGoEarlier.record> =
      jest.spyOn(PolicyMonitorsLetGoEarlier, "record");

    await expect(
      new RecordPoliciesMonitorsWereLetGoFrom().rollback(),
    ).resolves.toBeUndefined();
    expect(record).not.toHaveBeenCalled();
  });

  test("its statement writes only monitors no policy owns and none was recorded for, by the policy whose template they came from", () => {
    const where: string =
      RECORD_POLICY_MONITORS_LET_GO_EARLIER_SQL.split(" WHERE ")[1]!;

    for (const condition of [
      `"monitor"."networkAlertPolicyId" IS NULL`,
      `"monitor"."releasedFromNetworkAlertPolicyId" IS NULL`,
      `"monitor"."autoProvisionedNetworkDeviceId" IS NOT NULL`,
      `"monitor"."monitorTemplateId" IS DISTINCT FROM "monitor"."createdFromMonitorTemplateId"`,
      `"monitor"."deletedAt" IS NULL`,
      `"policy"."projectId" = "monitor"."projectId"`,
      `"policy"."monitorTemplateId" = "monitor"."createdFromMonitorTemplateId"`,
      `"policy"."deletedAt" IS NULL`,
    ]) {
      expect({ condition, isAsked: where.includes(condition) }).toEqual({
        condition,
        isAsked: true,
      });
    }

    expect(RECORD_POLICY_MONITORS_LET_GO_EARLIER_SQL).toMatch(
      /^UPDATE "Monitor" AS "monitor" SET "releasedFromNetworkAlertPolicyId" = "policy"\."_id" FROM "NetworkAlertPolicy" AS "policy" WHERE /,
    );
  });

  test("counts what TypeORM hands back for an UPDATE ... RETURNING, and what a driver hands back as rows", () => {
    expect(
      PolicyMonitorsLetGoEarlier.countRows([[{ _id: "a" }, { _id: "b" }], 2]),
    ).toBe(2);
    expect(PolicyMonitorsLetGoEarlier.countRows([{ _id: "a" }])).toBe(1);
    expect(PolicyMonitorsLetGoEarlier.countRows(undefined)).toBe(0);
  });
});
