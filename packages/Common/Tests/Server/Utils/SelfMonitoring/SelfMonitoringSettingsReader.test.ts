import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import TelemetryIngestionKey from "../../../../Models/DatabaseModels/TelemetryIngestionKey";
import GlobalConfigService from "../../../../Server/Services/GlobalConfigService";
import TelemetryIngestionKeyService from "../../../../Server/Services/TelemetryIngestionKeyService";
import SelfMonitoringSettingsReader, {
  isSelfMonitoringKeyUsable,
} from "../../../../Server/Utils/SelfMonitoring/SelfMonitoringSettingsReader";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHETHER THIS ONEUPTIME MONITORS ITSELF NOW, AND WITH WHICH KEY (#12833),
 * as every App process reads it each minute: only while it is on, and only
 * with a key the project would take - never one deleted, turned off or
 * expired there, which every request would be refused with.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const KEY_ID: ObjectID = ObjectID.generate();
const NOW: Date = new Date("2026-12-04T10:00:00.000Z");

const keyOf: (data: {
  secretKey?: string | undefined;
  isEnabled?: boolean | undefined;
  expiresAt?: Date | undefined;
}) => TelemetryIngestionKey = (data: {
  secretKey?: string | undefined;
  isEnabled?: boolean | undefined;
  expiresAt?: Date | undefined;
}): TelemetryIngestionKey => {
  const key: TelemetryIngestionKey = new TelemetryIngestionKey();
  key.id = KEY_ID;

  if (data.secretKey !== undefined) {
    key.secretKey = new ObjectID(data.secretKey);
  }

  if (data.isEnabled !== undefined) {
    key.isEnabled = data.isEnabled;
  }

  if (data.expiresAt !== undefined) {
    key.expiresAt = data.expiresAt;
  }

  return key;
};

const configWith: (selfMonitoring: unknown) => GlobalConfig = (
  selfMonitoring: unknown,
): GlobalConfig => {
  const config: GlobalConfig = new GlobalConfig();
  (config as unknown as { selfMonitoring: unknown }).selfMonitoring =
    selfMonitoring;
  return config;
};

describe("a key OneUptime's own services can send with", () => {
  test("is there, with its secret", () => {
    expect(isSelfMonitoringKeyUsable(null, NOW)).toBe(false);
    expect(isSelfMonitoringKeyUsable(keyOf({}), NOW)).toBe(false);
    expect(isSelfMonitoringKeyUsable(keyOf({ secretKey: "secret" }), NOW)).toBe(
      true,
    );
  });

  test("is not one turned off in the project", () => {
    expect(
      isSelfMonitoringKeyUsable(
        keyOf({ secretKey: "secret", isEnabled: false }),
        NOW,
      ),
    ).toBe(false);
    expect(
      isSelfMonitoringKeyUsable(
        keyOf({ secretKey: "secret", isEnabled: true }),
        NOW,
      ),
    ).toBe(true);
  });

  test("is not one expired, at the moment it expires or after", () => {
    expect(
      isSelfMonitoringKeyUsable(
        keyOf({ secretKey: "secret", expiresAt: NOW }),
        NOW,
      ),
    ).toBe(false);
    expect(
      isSelfMonitoringKeyUsable(
        keyOf({
          secretKey: "secret",
          expiresAt: new Date(NOW.getTime() - 1000),
        }),
        NOW,
      ),
    ).toBe(false);
    expect(
      isSelfMonitoringKeyUsable(
        keyOf({
          secretKey: "secret",
          expiresAt: new Date(NOW.getTime() + 1000),
        }),
        NOW,
      ),
    ).toBe(true);
  });
});

describe("the key every App process sends with now", () => {
  let findConfig: SpyInstance<typeof GlobalConfigService.findOneById>;
  let findKey: SpyInstance<typeof TelemetryIngestionKeyService.findOneBy>;
  let stored: unknown;
  let key: TelemetryIngestionKey | null;

  beforeEach(() => {
    stored = null;
    key = keyOf({ secretKey: "secret" });

    findConfig = jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockImplementation(async (): Promise<GlobalConfig | null> => {
        return configWith(stored);
      }) as unknown as SpyInstance<typeof GlobalConfigService.findOneById>;
    findKey = jest
      .spyOn(TelemetryIngestionKeyService, "findOneBy")
      .mockImplementation(async (): Promise<TelemetryIngestionKey | null> => {
        return key;
      }) as unknown as SpyInstance<
      typeof TelemetryIngestionKeyService.findOneBy
    >;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is none while the server keeps no settings, and the key is never read", async () => {
    findConfig.mockImplementation(async (): Promise<GlobalConfig | null> => {
      return null;
    });

    expect(await SelfMonitoringSettingsReader.readSendingKey()).toBeNull();
    expect(findKey).not.toHaveBeenCalled();
  });

  test("is none while it is off, though what it made is kept", async () => {
    stored = {
      enabled: false,
      projectId: PROJECT_ID.toString(),
      telemetryIngestionKeyId: KEY_ID.toString(),
    };

    expect(await SelfMonitoringSettingsReader.readSendingKey()).toBeNull();
    expect(findKey).not.toHaveBeenCalled();
  });

  test("is the key's secret while it is on, read from the project it made", async () => {
    stored = {
      enabled: true,
      projectId: PROJECT_ID.toString(),
      telemetryIngestionKeyId: KEY_ID.toString(),
    };

    expect(await SelfMonitoringSettingsReader.readSendingKey()).toBe(
      new ObjectID("secret").toString(),
    );

    const query: Record<string, unknown> = (
      findKey.mock.calls[0]![0] as unknown as {
        query: Record<string, unknown>;
      }
    ).query;
    expect(query["_id"]).toBe(KEY_ID.toString());
    expect((query["projectId"] as ObjectID).toString()).toBe(
      PROJECT_ID.toString(),
    );
  });

  test("is none while it is on with a key deleted, turned off or expired in the project", async () => {
    stored = {
      enabled: true,
      projectId: PROJECT_ID.toString(),
      telemetryIngestionKeyId: KEY_ID.toString(),
    };

    for (const unusable of [
      null,
      keyOf({ secretKey: "secret", isEnabled: false }),
      keyOf({ secretKey: "secret", expiresAt: new Date(Date.now() - 1000) }),
    ]) {
      key = unusable;
      expect(await SelfMonitoringSettingsReader.readSendingKey()).toBeNull();
    }
  });

  test("is none while it is on with no project or key kept, and nothing is read for them", async () => {
    stored = { enabled: true, projectId: PROJECT_ID.toString() };

    expect(await SelfMonitoringSettingsReader.readSendingKey()).toBeNull();
    expect(findKey).not.toHaveBeenCalled();
  });
});
