import TelegramUpdatePolling, {
  TELEGRAM_POLLING_SETTINGS_TTL_MS,
} from "../../../Server/Utils/TelegramUpdatePolling";
import CacheGenerations from "../../../Server/Infrastructure/CacheGenerations";
import GlobalConfigService from "../../../Server/Services/GlobalConfigService";
import NotificationGlobalConfigCacheGeneration, {
  isNotificationGlobalConfigTouched,
} from "../../../Server/Utils/Notification/NotificationGlobalConfigCacheGeneration";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import ObjectID from "../../../Types/ObjectID";
import FakeGlobalCacheStrings from "../TestingUtils/Redis/FakeGlobalCacheStrings";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * "Poll Telegram for Messages" as the poller reads it (#12338).
 *
 * Telegram:PollUpdates runs every ten seconds on every install, and nearly
 * every install never turns polling on: each run read the GlobalConfig row
 * only to find it off - 8,640 reads a day. A server now keeps what it read
 * for TELEGRAM_POLLING_SETTINGS_TTL_MS. Saving the settings in the Admin
 * Dashboard starts a new generation of the server's notification settings
 * (NotificationGlobalConfigCacheGeneration): the server that saved them
 * reads them again at its next run, every other server about a second later -
 * no restart. Redis here is FakeGlobalCacheStrings: one Redis that every
 * "server" of a test shares.
 */

const BOT_TOKEN: string = "8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321";
const OTHER_BOT_TOKEN: string =
  "8099999999:ZYXwvuTSRqpoNMLkjiHGFedcba-1234567890";

// The generation key every server reads the notification settings' by.
const GENERATION_NAMESPACE: string = "notification-global-config-generation";
const GENERATION_KEY: string = "notification-global-config";

// The GlobalConfig row, as the database holds it now.
let row: { telegramPollForUpdates?: boolean; telegramBotToken?: string };
let reads: ReturnType<typeof jest.spyOn>;
let redis: FakeGlobalCacheStrings;
let clock: number;

function moveClock(ms: number): void {
  clock += ms;
  jest.spyOn(Date, "now").mockReturnValue(clock);
}

// What GlobalConfigService does after the Admin Dashboard saves `data`.
async function saveInTheAdminDashboard(
  data: Record<string, unknown>,
): Promise<void> {
  Object.assign(row, data);

  jest
    .spyOn(GlobalConfigService, "forgetServerSendingHealthOf")
    .mockResolvedValue(undefined);

  const service: {
    onUpdateSuccess: (
      onUpdate: unknown,
      ids: Array<ObjectID>,
    ) => Promise<unknown>;
  } = GlobalConfigService as unknown as {
    onUpdateSuccess: (
      onUpdate: unknown,
      ids: Array<ObjectID>,
    ) => Promise<unknown>;
  };

  await service.onUpdateSuccess(
    {
      updateBy: {
        query: { _id: ObjectID.getZeroObjectID().toString() },
        data: data,
        props: { isRoot: true },
      },
      carryForward: null,
    },
    [ObjectID.getZeroObjectID()],
  );
}

// The same save, made on another server: its own memory, the same Redis.
async function saveOnAnotherServer(
  data: Record<string, unknown>,
): Promise<void> {
  Object.assign(row, data);

  const anotherServer: CacheGenerations = new CacheGenerations({
    namespace: GENERATION_NAMESPACE,
    ttlSeconds: 24 * 60 * 60,
    description: "another server's notification global config",
  });

  await anotherServer.bump([GENERATION_KEY]);
}

beforeEach(() => {
  clock = Date.UTC(2026, 11, 3, 12, 0, 0);
  jest.spyOn(Date, "now").mockReturnValue(clock);
  redis = new FakeGlobalCacheStrings().install();
  NotificationGlobalConfigCacheGeneration.clear();
  TelegramUpdatePolling.forgetPollingSettings();

  row = { telegramPollForUpdates: false, telegramBotToken: BOT_TOKEN };
  reads = jest
    .spyOn(GlobalConfigService, "findOneBy")
    .mockImplementation(async (): Promise<GlobalConfig> => {
      return Object.assign(new GlobalConfig(), { ...row });
    });
});

afterEach(() => {
  jest.restoreAllMocks();
  NotificationGlobalConfigCacheGeneration.clear();
  TelegramUpdatePolling.forgetPollingSettings();
  redis.clear();
});

describe("the Telegram polling settings, as each run reads them", () => {
  test("REGRESSION: with polling off, an hour of runs every ten seconds reads the settings once a minute, not every run", async () => {
    for (let run: number = 0; run < 360; run++) {
      await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
        undefined,
      );
      moveClock(10_000);
    }

    // 360 runs, 60 reads: one per TELEGRAM_POLLING_SETTINGS_TTL_MS.
    expect(TELEGRAM_POLLING_SETTINGS_TTL_MS).toBe(60_000);
    expect(reads).toHaveBeenCalledTimes(60);
  });

  test("reads only the switch and the token, as root", async () => {
    await TelegramUpdatePolling.getPollingBotToken();

    expect(reads).toHaveBeenCalledWith(
      expect.objectContaining({
        select: { telegramBotToken: true, telegramPollForUpdates: true },
        props: { isRoot: true },
      }),
    );
  });

  test("with polling on, the token read is kept as well: trimmed, as the poller uses it", async () => {
    row = { telegramPollForUpdates: true, telegramBotToken: ` ${BOT_TOKEN} ` };

    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      BOT_TOKEN,
    );
    moveClock(10_000);
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      BOT_TOKEN,
    );

    expect(reads).toHaveBeenCalledTimes(1);
  });

  test("turned on in the Admin Dashboard: the server that saved it polls at its next run", async () => {
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      undefined,
    );

    await saveInTheAdminDashboard({ telegramPollForUpdates: true });

    // No time has passed: the copy from before the save is not used.
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      BOT_TOKEN,
    );
    expect(reads).toHaveBeenCalledTimes(2);
  });

  test("turned on from another server: polled about a second later, without a restart", async () => {
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      undefined,
    );

    await saveOnAnotherServer({ telegramPollForUpdates: true });
    // How long a server goes by the generation it last read from Redis.
    moveClock(CacheGenerations.getSharedReadTtlMs() + 1);

    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      BOT_TOKEN,
    );
    expect(reads).toHaveBeenCalledTimes(2);
  });

  test("turned off: the next run stops polling", async () => {
    row = { telegramPollForUpdates: true, telegramBotToken: BOT_TOKEN };

    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      BOT_TOKEN,
    );

    await saveInTheAdminDashboard({ telegramPollForUpdates: false });

    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      undefined,
    );
  });

  test("a new bot token is used from the next run", async () => {
    row = { telegramPollForUpdates: true, telegramBotToken: BOT_TOKEN };

    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      BOT_TOKEN,
    );

    await saveInTheAdminDashboard({ telegramBotToken: OTHER_BOT_TOKEN });

    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      OTHER_BOT_TOKEN,
    );
  });

  test("changed in the database itself, not through OneUptime: seen once the copy is a minute old", async () => {
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      undefined,
    );

    row.telegramPollForUpdates = true;

    moveClock(TELEGRAM_POLLING_SETTINGS_TTL_MS - 1);
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      undefined,
    );

    moveClock(1);
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      BOT_TOKEN,
    );
    expect(reads).toHaveBeenCalledTimes(2);
  });

  test("a read that failed keeps nothing: the next run reads again", async () => {
    reads.mockRejectedValueOnce(new Error("database is down"));

    await expect(TelegramUpdatePolling.getPollingBotToken()).rejects.toThrow(
      "database is down",
    );
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      undefined,
    );
    expect(reads).toHaveBeenCalledTimes(2);
  });

  test("a read under way when the settings are saved answers its own run, and is not used again", async () => {
    let answerRead: (row: GlobalConfig) => void = (): void => {};

    reads.mockImplementationOnce(async (): Promise<GlobalConfig> => {
      return await new Promise<GlobalConfig>(
        (resolve: (row: GlobalConfig) => void) => {
          answerRead = resolve;
        },
      );
    });

    const readBeforeTheSave: Promise<string | undefined> =
      TelegramUpdatePolling.getPollingBotToken();
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    await saveInTheAdminDashboard({ telegramPollForUpdates: true });
    answerRead(
      Object.assign(new GlobalConfig(), {
        telegramPollForUpdates: false,
        telegramBotToken: BOT_TOKEN,
      }),
    );

    await expect(readBeforeTheSave).resolves.toBe(undefined);
    await expect(TelegramUpdatePolling.getPollingBotToken()).resolves.toBe(
      BOT_TOKEN,
    );
  });

  test("a save of the switch starts a new generation of the notification settings", () => {
    expect(
      isNotificationGlobalConfigTouched({ telegramPollForUpdates: true }),
    ).toBe(true);
    expect(
      isNotificationGlobalConfigTouched({ telegramPollForUpdates: false }),
    ).toBe(true);
    expect(
      isNotificationGlobalConfigTouched({ telegramBotToken: BOT_TOKEN }),
    ).toBe(true);
  });
});
