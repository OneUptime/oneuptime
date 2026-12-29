import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import type * as PageAlarmModule from "./pageAlarm";
import type { PageSound } from "./pageAlarm";

/*
 * The JavaScript side of the app's page alarm (modules/page-alarm): it asks
 * the native module where there is one, and does nothing, without an error,
 * where there is none - iOS, the web build, Expo Go.
 *
 * The module is asked for once, when the file loads, so each test loads it
 * fresh with the native module it wants.
 */

const mockRequireOptionalNativeModule: jest.Mock = jest.fn();

jest.mock("expo-modules-core", () => {
  return {
    requireOptionalNativeModule: (name: string): unknown => {
      return mockRequireOptionalNativeModule(name);
    },
  };
});

const SOUND: PageSound = {
  channelId: "oncall_alarm_klaxon",
  bypassesDoNotDisturb: true,
  hasDoNotDisturbAccess: true,
  heldBackBy: null,
  isSamsung: false,
};

function load(nativeModule: unknown): typeof PageAlarmModule {
  mockRequireOptionalNativeModule.mockReturnValue(nativeModule);

  jest.resetModules();

  return jest.requireActual<typeof PageAlarmModule>("./pageAlarm");
}

beforeEach(() => {
  mockRequireOptionalNativeModule.mockReset();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("with the native module (Android)", () => {
  test("asks Expo for it by the name it registers", () => {
    load({});

    expect(mockRequireOptionalNativeModule).toHaveBeenCalledWith(
      "OneUptimePageAlarm",
    );
  });

  test("has it make the channels", async () => {
    const prepareChannels: jest.Mock = jest.fn(async () => {
      return undefined;
    });

    await load({ prepareChannels }).preparePageAlarm();

    expect(prepareChannels).toHaveBeenCalledTimes(1);
  });

  test("reads the sound of the channel the server names", async () => {
    const readPageSound: jest.Mock = jest.fn(async () => {
      return SOUND;
    });

    expect(
      await load({ readPageSound }).readPageSound("oncall_critical_klaxon"),
    ).toEqual(SOUND);
    expect(readPageSound).toHaveBeenCalledWith("oncall_critical_klaxon");
  });

  test("a read that fails is thrown: the caller says it does not know, rather than guess", async () => {
    const readPageSound: jest.Mock = jest.fn(async () => {
      throw new Error("binder died");
    });

    await expect(
      load({ readPageSound }).readPageSound("oncall_critical"),
    ).rejects.toThrow("binder died");
  });

  test.each<[boolean]>([[true], [false]])(
    "reads and keeps whether pages ring until answered: %s",
    async (isOn: boolean) => {
      const readRingsUntilAnswered: jest.Mock = jest.fn(async () => {
        return isOn;
      });
      const setRingsUntilAnswered: jest.Mock = jest.fn(async () => {
        return undefined;
      });
      const pageAlarm: typeof PageAlarmModule = load({
        readRingsUntilAnswered,
        setRingsUntilAnswered,
      });

      expect(await pageAlarm.readRingsUntilAnswered()).toBe(isOn);

      await pageAlarm.saveRingsUntilAnswered(!isOn);
      expect(setRingsUntilAnswered).toHaveBeenCalledWith(!isOn);
    },
  );

  test("tells it that the app is used, which answers a page that rings", async () => {
    const appIsUsed: jest.Mock = jest.fn(async () => {
      return undefined;
    });

    await load({ appIsUsed }).noteAppIsUsed();

    expect(appIsUsed).toHaveBeenCalledTimes(1);
  });

  test("listens to changes of the phone until told to stop", () => {
    const remove: jest.Mock = jest.fn();
    const addListener: jest.Mock = jest.fn(() => {
      return { remove };
    });
    const listener: jest.Mock = jest.fn();

    const stop: () => void = load({ addListener }).onPhoneChange(listener);

    expect(addListener).toHaveBeenCalledWith("phoneChange", listener);
    expect(remove).not.toHaveBeenCalled();

    stop();

    expect(remove).toHaveBeenCalledTimes(1);
  });
});

describe("without it (iOS, the web, Expo Go)", () => {
  test("there is no channel to make, no sound to read and nothing to listen to", async () => {
    const pageAlarm: typeof PageAlarmModule = load(null);

    await expect(pageAlarm.preparePageAlarm()).resolves.toBeUndefined();
    expect(await pageAlarm.readPageSound("oncall_critical")).toBeNull();
    expect(await pageAlarm.readRingsUntilAnswered()).toBeNull();
    await expect(pageAlarm.noteAppIsUsed()).resolves.toBeUndefined();
    await expect(
      pageAlarm.saveRingsUntilAnswered(true),
    ).resolves.toBeUndefined();
    expect(() => {
      pageAlarm.onPhoneChange(jest.fn())();
    }).not.toThrow();
  });
});
