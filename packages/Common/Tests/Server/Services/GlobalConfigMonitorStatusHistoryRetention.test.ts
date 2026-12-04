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
import { MONITOR_STATUS_HISTORY_RETENTION } from "../../../Types/Retention/MonitorStatusHistoryRetention";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * HOW LONG A SERVER KEEPS ITS MONITORS' STATUS HISTORY (issue #12211), as
 * GlobalConfig stores it: a number of days that only master admins write,
 * empty on every server - a new one and an upgraded one - so every status
 * change and feed item stays until one is picked, and either one of the
 * picks or empty. A typo is refused rather than stored, and so is any
 * length shorter than an SLO looks back: none is a pick.
 */

const COLUMN: string = "monitorStatusHistoryRetentionInDays";

const REFUSED: string =
  "Pick how long monitor status changes are kept: 400, 730, 1095 or 1825 days, or leave it empty to keep every one.";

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
    expect(MONITOR_STATUS_HISTORY_RETENTION.column).toBe(COLUMN);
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

  test("has no default: every server, a new one and an upgraded one, keeps every status change until a length is picked", () => {
    const stored: ColumnMetadataArgs | undefined = storedColumn();

    expect(stored).toBeDefined();
    expect(stored?.options.default).toBeUndefined();
    expect(stored?.options.nullable).toBe(true);
    expect(MONITOR_STATUS_HISTORY_RETENTION.defaultInDays).toBe(0);
  });

  test("the API's description says what it keeps, every pick, what always stays and what empty does", () => {
    const description: string =
      new GlobalConfig().getTableColumnMetadata(COLUMN).description || "";

    expect(description).toContain("every monitor's status changes and feed");
    expect(description).toContain("400, 730, 1095 or 1825 days");
    expect(description).toContain(
      "A monitor's current status and its changes of the last 90 days always stay.",
    );
    expect(description).toContain("Empty (the default) keeps every one.");
  });
});

describe("GlobalConfigService.applyLogRetentionRules", () => {
  test("every pick is stored as its number", () => {
    for (const days of MONITOR_STATUS_HISTORY_RETENTION.choicesInDays) {
      expect(apply({ [COLUMN]: days })).toEqual({ [COLUMN]: days });
      expect(apply({ [COLUMN]: String(days) })).toEqual({ [COLUMN]: days });
    }
  });

  test("empty, 0 or blank is stored as null: every status change kept", () => {
    for (const empty of [null, "", " ", 0, "0"]) {
      expect(apply({ [COLUMN]: empty })).toEqual({ [COLUMN]: null });
    }
  });

  /*
   * A year (365 or 366 days) is refused too: an SLO's rolling window looks
   * back as far as 366 days, and must never lose a row it measures.
   */
  test.each([
    1,
    30,
    90,
    180,
    365,
    366,
    367,
    399,
    401,
    1000,
    3650,
    -400,
    400.5,
    "a year",
    true,
  ])(
    "a status history of %p days is refused, with the picks",
    (value: unknown) => {
      expect(() => {
        apply({ [COLUMN]: value });
      }).toThrow(new BadDataException(REFUSED));
    },
  );

  test("a write that does not name it is not judged on it", () => {
    expect(apply({ monitorLogRetentionInDays: 3 })).toEqual({
      monitorLogRetentionInDays: 3,
    });
  });

  test("is judged beside the other lengths: each on its own picks", () => {
    expect(
      apply({
        runLogRetentionInDays: 1095,
        fullCheckRetentionInDays: 730,
        [COLUMN]: 1095,
      }),
    ).toEqual({
      runLogRetentionInDays: 1095,
      fullCheckRetentionInDays: 730,
      [COLUMN]: 1095,
    });

    // 365 days is a full check pick, not a status history one.
    expect(() => {
      apply({ fullCheckRetentionInDays: 365, [COLUMN]: 365 });
    }).toThrow("monitor status changes");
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
      data: { [COLUMN]: "730" },
      props: { isRoot: true },
    } as unknown as UpdateBy<GlobalConfig>;

    await hooks.onBeforeUpdate(updateBy);

    expect(updateBy.data).toEqual({ [COLUMN]: 730 });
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

  test("an update with a length shorter than an SLO looks back is refused", async () => {
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue(null);

    await expect(
      hooks.onBeforeUpdate({
        query: { _id: ObjectID.getZeroObjectID().toString() },
        data: { [COLUMN]: 365 },
        props: { isRoot: true },
      } as unknown as UpdateBy<GlobalConfig>),
    ).rejects.toThrow("Pick how long monitor status changes are kept");
  });

  test("a create is held to the same picks", async () => {
    const createBy: CreateBy<GlobalConfig> = {
      data: { [COLUMN]: "400" },
      props: { isRoot: true },
    } as unknown as CreateBy<GlobalConfig>;

    await hooks.onBeforeCreate(createBy);

    expect((createBy.data as unknown as Record<string, unknown>)[COLUMN]).toBe(
      400,
    );

    await expect(
      hooks.onBeforeCreate({
        data: { [COLUMN]: 90 },
        props: { isRoot: true },
      } as unknown as CreateBy<GlobalConfig>),
    ).rejects.toThrow("Pick how long monitor status changes are kept");
  });
});
