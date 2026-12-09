import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import SchemaMigrationList from "Common/Server/Infrastructure/Postgres/SchemaMigrationList";
import DataMigration from "Common/Models/DatabaseModels/DataMigration";

/*
 * Which version ran the migrations here, and since when (#12775): the
 * first time a version runs them it records itself in DataMigrations
 * (MigratedBy:<newest schema migration's timestamp>:<version>), once, and
 * never stops the migrations. After a rollback the older version's Health
 * page names the newest of these records ahead of its own schema.
 */

type Create = (data: { data: DataMigration }) => Promise<unknown>;

const create: Mock<Create> = jest.fn<Create>();

jest.mock("Common/Server/Services/DataMigrationService", () => {
  return {
    __esModule: true,
    default: {
      create: (data: { data: DataMigration }): Promise<unknown> => {
        return create(data);
      },
    },
  };
});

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

/* eslint-disable @typescript-eslint/no-var-requires */
/* eslint-disable @typescript-eslint/no-require-imports */
const { recordMigratedBy } =
  require("../../../FeatureSet/Workers/Utils/MigratedByRecord") as typeof import("../../../FeatureSet/Workers/Utils/MigratedByRecord");
/* eslint-enable @typescript-eslint/no-require-imports */
/* eslint-enable @typescript-eslint/no-var-requires */

const NAMES: Array<string> = [
  "InitialMigration1717605043663",
  "AddRecordCreatedBy1809187400000",
];

beforeEach(() => {
  create.mockReset();
  create.mockResolvedValue({});
  jest.spyOn(SchemaMigrationList, "getNames").mockResolvedValue([...NAMES]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

const recordedNames: () => Array<string> = (): Array<string> => {
  return create.mock.calls.map((call: Parameters<Create>): string => {
    return String(call[0].data.name);
  });
};

describe("recordMigratedBy", () => {
  test("records the version and the newest schema migration it ships, the first time it runs them", async () => {
    await recordMigratedBy({
      executedNames: new Set(["AddDefaultGlobalConfig"]),
      version: "14.0.110",
    });

    expect(recordedNames()).toEqual(["MigratedBy:1809187400000:14.0.110"]);

    const record: DataMigration = create.mock.calls[0]![0].data;

    expect(record.executed).toBe(true);
    expect(record.executedAt).toBeInstanceOf(Date);
  });

  test("writes nothing the next time: its record ran already", async () => {
    await recordMigratedBy({
      executedNames: new Set(["MigratedBy:1809187400000:14.0.110"]),
      version: "14.0.110",
    });

    expect(create).not.toHaveBeenCalled();
  });

  test("writes nothing for a build that does not know its version, or where what ran could not be read", async () => {
    for (const version of ["unknown", "", "  "]) {
      await recordMigratedBy({ executedNames: new Set(), version: version });
    }
    await recordMigratedBy({ executedNames: null, version: "14.0.110" });

    expect(create).not.toHaveBeenCalled();
    expect(SchemaMigrationList.getNames).not.toHaveBeenCalled();
  });

  test("never stops the migrations: a record it cannot write, or names it cannot read, is left", async () => {
    create.mockRejectedValue(new Error("relation does not exist"));

    await expect(
      recordMigratedBy({ executedNames: new Set(), version: "14.0.110" }),
    ).resolves.toBe(undefined);

    jest
      .spyOn(SchemaMigrationList, "getNames")
      .mockRejectedValue(new Error("no names"));

    await expect(
      recordMigratedBy({ executedNames: new Set(), version: "14.0.110" }),
    ).resolves.toBe(undefined);
  });
});
