import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import type * as UnifiedPushModule from "./unifiedPush";

/*
 * The JavaScript side of pages without Google (modules/unified-push): which
 * way a phone is paged, and what the native module is asked for. Where there
 * is no such module - iOS, the web build - nothing here does anything.
 *
 * The module is asked for once, when the file loads, so each test loads it
 * fresh with the native module and the build it wants.
 */

const mockRequireOptionalNativeModule: jest.Mock = jest.fn();
const mockExtra: { unifiedPushPreferred?: boolean } = {};

jest.mock("expo-modules-core", () => {
  return {
    requireOptionalNativeModule: (name: string): unknown => {
      return mockRequireOptionalNativeModule(name);
    },
  };
});

jest.mock("expo-constants", () => {
  return { __esModule: true, default: { expoConfig: { extra: mockExtra } } };
});

function load(nativeModule: unknown): typeof UnifiedPushModule {
  mockRequireOptionalNativeModule.mockReturnValue(nativeModule);

  jest.resetModules();

  return jest.requireActual<typeof UnifiedPushModule>("./unifiedPush");
}

// A phone, by what is on it.
function phone(
  has: { googlePush: boolean; pushApp: boolean },
  more: Record<string, unknown> = {},
): typeof UnifiedPushModule {
  return load({
    hasGooglePush: async () => {
      return has.googlePush;
    },
    hasPushApp: async () => {
      return has.pushApp;
    },
    ...more,
  });
}

beforeEach(() => {
  delete mockExtra.unifiedPushPreferred;
});

afterEach(() => {
  mockRequireOptionalNativeModule.mockReset();
});

describe("which way a phone is paged", () => {
  test("through Google where its push service is on the phone, push app or not", async () => {
    const { usesUnifiedPush, isPushAppMissing } = phone({
      googlePush: true,
      pushApp: false,
    });

    expect(await usesUnifiedPush()).toBe(false);
    expect(await isPushAppMissing()).toBe(false);
  });

  test("through a push app where it is not", async () => {
    const { usesUnifiedPush, isPushAppMissing } = phone({
      googlePush: false,
      pushApp: true,
    });

    expect(await usesUnifiedPush()).toBe(true);
    expect(await isPushAppMissing()).toBe(false);
  });

  test("and it says when there is no push app", async () => {
    expect(
      await phone({ googlePush: false, pushApp: false }).isPushAppMissing(),
    ).toBe(true);
  });

  test("through a push app on every phone, in the build made without Firebase", async () => {
    mockExtra.unifiedPushPreferred = true;

    expect(
      await phone({ googlePush: true, pushApp: true }).usesUnifiedPush(),
    ).toBe(true);
  });
});

describe("what the native module is asked for", () => {
  test("it is asked for by the name it registers", () => {
    load({});

    expect(mockRequireOptionalNativeModule).toHaveBeenCalledWith(
      "OneUptimeUnifiedPush",
    );
  });

  test("the token to page the phone with, and whether the person may be asked for a push app", async () => {
    const register: jest.Mock = jest.fn(async () => {
      return "token";
    });

    expect(await load({ register }).registerUnifiedPush(false)).toBe("token");
    expect(register).toHaveBeenCalledWith(false);
  });

  test("to register again, once the push app has ended it", () => {
    const remove: jest.Mock = jest.fn();
    const addListener: jest.Mock = jest.fn(() => {
      return { remove };
    });
    const listener: jest.Mock = jest.fn();

    const stop: () => void = load({
      addListener,
    }).onUnifiedPushRegistrationLost(listener);

    expect(addListener).toHaveBeenCalledWith("registrationLost", listener);

    stop();

    expect(remove).toHaveBeenCalledTimes(1);
  });
});

test("without the native module there is nothing to ask, and nothing fails", async () => {
  const unifiedPush: typeof UnifiedPushModule = load(null);

  expect(await unifiedPush.usesUnifiedPush()).toBe(false);
  expect(await unifiedPush.isPushAppMissing()).toBe(false);
  expect(await unifiedPush.registerUnifiedPush(true)).toBeNull();
  await expect(unifiedPush.unregisterUnifiedPush()).resolves.toBeUndefined();
  expect(() => {
    unifiedPush.onUnifiedPushRegistrationLost(jest.fn())();
  }).not.toThrow();
});
