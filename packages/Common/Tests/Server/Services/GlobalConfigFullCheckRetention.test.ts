import GlobalConfigService, {
  Service as GlobalConfigServiceClass,
} from "../../../Server/Services/GlobalConfigService";
import { OnCreate, OnUpdate } from "../../../Server/Types/Database/Hooks";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import TableColumnType from "../../../Types/Database/TableColumnType";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import { FULL_CHECK_RETENTION } from "../../../Types/Retention/StoredCheckRetention";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * HOW LONG A SELF-HOSTED SERVER'S INCIDENTS, ALERTS AND MONITOR STATUS
 * CHANGES KEEP THE CHECK BEHIND THEM IN FULL (issue #12203), as GlobalConfig
 * stores it: a number of days that only master admins write, that a server
 * starts at - an upgraded one too, from the column's database default - and
 * that holds one of the picks or is empty to keep every check in full. A
 * typo is refused rather than stored: it must never trim more than was
 * meant.
 */

const COLUMN: string = "fullCheckRetentionInDays";

const apply: (data: Record<string, unknown>) => Record<string, unknown> = (
  data: Record<string, unknown>,
): Record<string, unknown> => {
  GlobalConfigServiceClass.applyLogRetentionRules(data);
  return data;
};

// The column as TypeORM creates it in the database.
function storedColumn(): ColumnMetadataArgs | undefined {
  return getMetadataArgsStorage().columns.find(
    (candidate: ColumnMetadataArgs): boolean => {
      return (
        (candidate.target as unknown) === GlobalConfig &&
        candidate.propertyName === COLUMN
      );
    },
  );
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the column", () => {
  test("is the length's own", () => {
    expect(FULL_CHECK_RETENTION.column).toBe(COLUMN);
  });

  test("a number of days, which only a master admin writes or reads", () => {
    const config: GlobalConfig = new GlobalConfig();
    const metadata: { type: TableColumnType; required?: boolean } =
      config.getTableColumnMetadata(COLUMN) as unknown as {
        type: TableColumnType;
        required?: boolean;
      };

    expect(metadata.type).toBe(TableColumnType.Number);
    expect(metadata.required).toBeFalsy();
    expect(config.getColumnAccessControlFor(COLUMN)).toEqual({
      create: [],
      read: [],
      update: [],
    });
  });

  test("the database starts every server - a new one, and one upgraded - at 90 days, and may hold empty", () => {
    const stored: ColumnMetadataArgs | undefined = storedColumn();

    expect(stored).toBeDefined();
    expect(stored?.options.default).toBe(FULL_CHECK_RETENTION.defaultInDays);
    expect(stored?.options.default).toBe(90);
    expect(stored?.options.nullable).toBe(true);
  });

  test("the API's description says what it does, every pick, what empty does and the default", () => {
    const description: string =
      new GlobalConfig().getTableColumnMetadata(COLUMN).description || "";

    expect(description).toContain("incidents, alerts and monitor status");
    expect(description).toContain("30, 90, 180, 365 or 730 days");
    expect(description).toContain("summary only");
    expect(description).toContain("Empty keeps every check in full.");
    expect(description).toContain("Default is 90 days.");
  });
});

describe("GlobalConfigService.applyLogRetentionRules", () => {
  test("every pick is stored as its number", () => {
    for (const days of FULL_CHECK_RETENTION.choicesInDays) {
      expect(apply({ [COLUMN]: days })).toEqual({ [COLUMN]: days });
      expect(apply({ [COLUMN]: String(days) })).toEqual({ [COLUMN]: days });
    }
  });

  test("empty, 0 or blank is stored as null: every check kept in full", () => {
    for (const empty of [null, "", " ", 0, "0"]) {
      expect(apply({ [COLUMN]: empty })).toEqual({ [COLUMN]: null });
    }
  });

  test.each([1, 7, 14, 45, 60, 1095, -30, 30.5, "a month", true])(
    "a check kept in full for %p days is refused, with the picks",
    (value: unknown) => {
      expect(() => {
        apply({ [COLUMN]: value });
      }).toThrow(
        new BadDataException(
          "Pick how long full checks are kept: 30, 90, 180, 365 or 730\u00A0days, or leave it empty to keep every one.",
        ),
      );
    },
  );

  test("a write that does not name it is not judged on it", () => {
    expect(apply({ monitorLogRetentionInDays: 3 })).toEqual({
      monitorLogRetentionInDays: 3,
    });
  });

  test("is judged beside the log lengths: each on its own picks", () => {
    expect(
      apply({
        notificationLogRetentionInDays: 30,
        runLogRetentionInDays: 365,
        [COLUMN]: 180,
      }),
    ).toEqual({
      notificationLogRetentionInDays: 30,
      runLogRetentionInDays: 365,
      [COLUMN]: 180,
    });

    // 1095 days is a run log pick, not a full check one.
    expect(() => {
      apply({ runLogRetentionInDays: 1095, [COLUMN]: 1095 });
    }).toThrow("full checks");
  });
});

describe("on every write of the config", () => {
  interface HookAccess {
    onBeforeCreate(
      createBy: CreateBy<GlobalConfig>,
    ): Promise<OnCreate<GlobalConfig>>;
    onBeforeUpdate(
      updateBy: UpdateBy<GlobalConfig>,
    ): Promise<OnUpdate<GlobalConfig>>;
  }

  const hooks: HookAccess = GlobalConfigService as unknown as HookAccess;

  test("an update stores what the Admin Dashboard's form sends: a pick as its days", async () => {
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue(null);

    const updateBy: UpdateBy<GlobalConfig> = {
      query: { _id: ObjectID.getZeroObjectID().toString() },
      data: { [COLUMN]: "365" },
      props: { isRoot: true },
    } as unknown as UpdateBy<GlobalConfig>;

    await hooks.onBeforeUpdate(updateBy);

    expect(updateBy.data).toEqual({ [COLUMN]: 365 });
  });

  test("an update with Forever stores empty", async () => {
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue(null);

    const updateBy: UpdateBy<GlobalConfig> = {
      query: { _id: ObjectID.getZeroObjectID().toString() },
      data: { [COLUMN]: 0 },
      props: { isRoot: true },
    } as unknown as UpdateBy<GlobalConfig>;

    await hooks.onBeforeUpdate(updateBy);

    expect(updateBy.data).toEqual({ [COLUMN]: null });
  });

  test("an update with a length that is no pick is refused", async () => {
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue(null);

    await expect(
      hooks.onBeforeUpdate({
        query: { _id: ObjectID.getZeroObjectID().toString() },
        data: { [COLUMN]: 7 },
        props: { isRoot: true },
      } as unknown as UpdateBy<GlobalConfig>),
    ).rejects.toThrow("Pick how long full checks are kept");
  });

  test("a create is held to the same picks", async () => {
    const createBy: CreateBy<GlobalConfig> = {
      data: { [COLUMN]: "30" },
      props: { isRoot: true },
    } as unknown as CreateBy<GlobalConfig>;

    await hooks.onBeforeCreate(createBy);

    expect((createBy.data as unknown as Record<string, unknown>)[COLUMN]).toBe(
      30,
    );

    await expect(
      hooks.onBeforeCreate({
        data: { [COLUMN]: 3 },
        props: { isRoot: true },
      } as unknown as CreateBy<GlobalConfig>),
    ).rejects.toThrow("Pick how long full checks are kept");
  });
});
