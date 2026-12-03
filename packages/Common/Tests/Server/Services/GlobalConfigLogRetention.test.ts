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
import {
  AI_HISTORY_RETENTION,
  LOG_RETENTION_POLICIES,
  LogRetentionPolicy,
  NOTIFICATION_LOG_RETENTION,
  RUN_LOG_RETENTION,
} from "../../../Types/Retention/LogRetention";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * HOW LONG A SELF-HOSTED SERVER KEEPS ITS NOTIFICATION AND RUN LOGS (issue
 * #12202) AND ITS AI HISTORY (#12205), as GlobalConfig stores it: a number
 * of days for each kind, which
 * only master admins write, that a server starts with - an upgraded one too,
 * from the columns' database defaults - and that holds one of the kind's
 * choices or is empty to keep every log. A typo is refused rather than
 * stored: it must never delete more than was meant.
 */

const KINDS: Array<[string, LogRetentionPolicy]> = [
  ["notificationLogRetentionInDays", NOTIFICATION_LOG_RETENTION],
  ["runLogRetentionInDays", RUN_LOG_RETENTION],
  ["aiHistoryRetentionInDays", AI_HISTORY_RETENTION],
];

const apply: (data: Record<string, unknown>) => Record<string, unknown> = (
  data: Record<string, unknown>,
): Record<string, unknown> => {
  GlobalConfigServiceClass.applyLogRetentionRules(data);
  return data;
};

// The column as TypeORM creates it in the database.
function storedColumn(column: string): ColumnMetadataArgs | undefined {
  return getMetadataArgsStorage().columns.find(
    (candidate: ColumnMetadataArgs): boolean => {
      return (
        (candidate.target as unknown) === GlobalConfig &&
        candidate.propertyName === column
      );
    },
  );
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the columns", () => {
  test("one a kind, named for what it holds", () => {
    expect(
      LOG_RETENTION_POLICIES.map((policy: LogRetentionPolicy): string => {
        return policy.column;
      }),
    ).toEqual([
      "notificationLogRetentionInDays",
      "runLogRetentionInDays",
      "aiHistoryRetentionInDays",
    ]);
  });

  test.each(KINDS)(
    "%s: a number of days, which only a master admin writes or reads",
    (column: string) => {
      const config: GlobalConfig = new GlobalConfig();
      const metadata: { type: TableColumnType; required?: boolean } =
        config.getTableColumnMetadata(column) as unknown as {
          type: TableColumnType;
          required?: boolean;
        };

      expect(metadata.type).toBe(TableColumnType.Number);
      expect(metadata.required).toBeFalsy();
      expect(config.getColumnAccessControlFor(column)).toEqual({
        create: [],
        read: [],
        update: [],
      });
    },
  );

  test.each(KINDS)(
    "%s: the database starts every server - a new one, and one upgraded - at the kind's default, and may hold empty",
    (column: string, policy: LogRetentionPolicy) => {
      const stored: ColumnMetadataArgs | undefined = storedColumn(column);

      expect(stored).toBeDefined();
      expect(stored?.options.default).toBe(policy.defaultInDays);
      expect(stored?.options.nullable).toBe(true);
    },
  );

  test.each(KINDS)(
    "%s: the API's description names every choice, what empty does and the default",
    (column: string, policy: LogRetentionPolicy) => {
      const description: string =
        new GlobalConfig().getTableColumnMetadata(column).description || "";

      const choices: Array<string> = policy.choicesInDays.map(
        (days: number): string => {
          return String(days);
        },
      );
      const said: string = `${choices.slice(0, -1).join(", ")} or ${choices[choices.length - 1]} days`;

      expect(description).toContain(said);
      expect(description).toContain("Empty keeps every one.");
      expect(description).toContain(`Default is ${policy.defaultInDays} days.`);
    },
  );
});

describe("GlobalConfigService.applyLogRetentionRules", () => {
  test("a choice is stored as its number, and empty, 0 or blank as null", () => {
    expect(
      apply({
        notificationLogRetentionInDays: "14",
        runLogRetentionInDays: 365,
      }),
    ).toEqual({
      notificationLogRetentionInDays: 14,
      runLogRetentionInDays: 365,
    });

    for (const empty of [null, "", " ", 0, "0"]) {
      expect(
        apply({
          notificationLogRetentionInDays: empty,
          runLogRetentionInDays: empty,
        }),
      ).toEqual({
        notificationLogRetentionInDays: null,
        runLogRetentionInDays: null,
      });
    }
  });

  test.each(KINDS)(
    "%s: every choice is stored",
    (column: string, policy: LogRetentionPolicy) => {
      for (const days of policy.choicesInDays) {
        expect(apply({ [column]: days })).toEqual({ [column]: days });
      }
    },
  );

  test.each([3, 45, -30, 30.5, 4000, "a month", true])(
    "notification logs kept for %p days are refused, with the choices",
    (value: unknown) => {
      expect(() => {
        apply({ notificationLogRetentionInDays: value });
      }).toThrow(
        new BadDataException(
          "Pick how long notification logs are kept: 7, 14, 30, 60, 90, 180 or 365\u00A0days, or leave it empty to keep every one.",
        ),
      );
    },
  );

  test.each([7, 30, 60, 89, 4000, "a quarter"])(
    "run logs kept for %p days are refused, with the choices",
    (value: unknown) => {
      expect(() => {
        apply({ runLogRetentionInDays: value });
      }).toThrow(
        "Pick how long run logs are kept: 90, 180, 365, 730 or 1095\u00A0days, or leave it empty to keep every one.",
      );
    },
  );

  test.each([1, 7, 14, 60, 4000, "a year"])(
    "AI history kept for %p days is refused, with the choices",
    (value: unknown) => {
      expect(() => {
        apply({ aiHistoryRetentionInDays: value });
      }).toThrow(
        "Pick how long AI tasks, investigations and chats are kept: 30, 90, 180, 365, 730 or 1095\u00A0days, or leave it empty to keep every one.",
      );
    },
  );

  test("a write that names none is not judged on them", () => {
    expect(apply({ monitorLogRetentionInDays: 3 })).toEqual({
      monitorLogRetentionInDays: 3,
    });
  });

  test("each kind is judged on its own: a refused one stops the write", () => {
    expect(() => {
      apply({
        notificationLogRetentionInDays: 30,
        runLogRetentionInDays: 30,
      });
    }).toThrow("run logs");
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

  test("an update stores what the Admin Dashboard's form sends: a pick as its days, Forever as empty", async () => {
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue(null);

    const updateBy: UpdateBy<GlobalConfig> = {
      query: { _id: ObjectID.getZeroObjectID().toString() },
      data: {
        notificationLogRetentionInDays: "60",
        runLogRetentionInDays: null,
        aiHistoryRetentionInDays: "365",
      },
      props: { isRoot: true },
    } as unknown as UpdateBy<GlobalConfig>;

    await hooks.onBeforeUpdate(updateBy);

    expect(updateBy.data).toEqual({
      notificationLogRetentionInDays: 60,
      runLogRetentionInDays: null,
      aiHistoryRetentionInDays: 365,
    });
  });

  test("an update with a length that is no choice is refused", async () => {
    jest.spyOn(GlobalConfigService, "findOneById").mockResolvedValue(null);

    await expect(
      hooks.onBeforeUpdate({
        query: { _id: ObjectID.getZeroObjectID().toString() },
        data: { runLogRetentionInDays: 30 },
        props: { isRoot: true },
      } as unknown as UpdateBy<GlobalConfig>),
    ).rejects.toThrow("Pick how long run logs are kept");
  });

  test("a create is held to the same choices", async () => {
    const createBy: CreateBy<GlobalConfig> = {
      data: { notificationLogRetentionInDays: "7" },
      props: { isRoot: true },
    } as unknown as CreateBy<GlobalConfig>;

    await hooks.onBeforeCreate(createBy);

    expect(
      (createBy.data as unknown as Record<string, unknown>)[
        "notificationLogRetentionInDays"
      ],
    ).toBe(7);

    await expect(
      hooks.onBeforeCreate({
        data: { notificationLogRetentionInDays: 1 },
        props: { isRoot: true },
      } as unknown as CreateBy<GlobalConfig>),
    ).rejects.toThrow("Pick how long notification logs are kept");
  });
});
