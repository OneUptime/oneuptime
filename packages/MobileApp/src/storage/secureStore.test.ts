import AsyncStorage from "@react-native-async-storage/async-storage";
import * as SecureStore from "expo-secure-store";

/*
 * The iOS Keychain outlives the app, AsyncStorage does not. Each test is one
 * launch: the module decides once, so it is loaded afresh.
 */

type SecureStoreModule = typeof import("./secureStore");

const TOKENS_KEY: string = "com.oneuptime.oncall.tokens";

let platform: "ios" | "android" = "ios";

function launch(): SecureStoreModule {
  let launched: SecureStoreModule | null = null;

  jest.isolateModules((): void => {
    jest.doMock("@react-native-async-storage/async-storage", (): unknown => {
      return { __esModule: true, default: AsyncStorage };
    });
    jest.doMock("expo-secure-store", (): unknown => {
      return SecureStore;
    });
    jest.doMock("react-native", (): unknown => {
      return { Platform: { OS: platform } };
    });
    launched = jest.requireActual<SecureStoreModule>("./secureStore");
  });

  return launched!;
}

let getAllKeys: jest.Mock;

beforeEach(async () => {
  platform = "ios";
  await AsyncStorage.clear();
  getAllKeys = jest.fn(async (): Promise<Array<string>> => {
    return Array.from(
      (
        AsyncStorage as unknown as { __store: Map<string, string> }
      ).__store.keys(),
    );
  });
  AsyncStorage.getAllKeys = getAllKeys;

  // The Keychain, as the app left it.
  await SecureStore.setItemAsync(TOKENS_KEY, "kept-tokens");
});

describe("what a launch does with the secrets the phone kept", () => {
  test("installed again on iOS: forgets every one of them", async () => {
    const { SECURE_ITEM_KEYS, getSecureItem } = launch();

    for (const key of Object.values(SECURE_ITEM_KEYS)) {
      await SecureStore.setItemAsync(key, "kept");
    }

    for (const key of Object.values(SECURE_ITEM_KEYS)) {
      expect(await getSecureItem(key)).toBeNull();
    }
  });

  test("a sign-in after that is still there at the next launch", async () => {
    const first: SecureStoreModule = launch();
    await first.setSecureItem(first.SECURE_ITEM_KEYS.TOKENS, "new-tokens");

    const next: SecureStoreModule = launch();
    expect(await next.getSecureItem(next.SECURE_ITEM_KEYS.TOKENS)).toBe(
      "new-tokens",
    );
  });

  test("updated: keeps the sign-in, whatever AsyncStorage holds of the older version", async () => {
    await AsyncStorage.setItem("oneuptime_server_url", "https://acme.example");
    const { SECURE_ITEM_KEYS, getSecureItem } = launch();

    expect(await getSecureItem(SECURE_ITEM_KEYS.TOKENS)).toBe("kept-tokens");
  });

  test("updated from a version that kept the tokens in AsyncStorage: moves them, and has them at the next launch", async () => {
    await SecureStore.deleteItemAsync(TOKENS_KEY);
    await AsyncStorage.setItem(TOKENS_KEY, "older-tokens");

    for (let launches: number = 0; launches < 2; launches++) {
      const { SECURE_ITEM_KEYS, getSecureItem } = launch();
      expect(await getSecureItem(SECURE_ITEM_KEYS.TOKENS)).toBe("older-tokens");
    }

    expect(await AsyncStorage.getItem(TOKENS_KEY)).toBeNull();
  });

  test("storage that cannot be read yet: keeps the sign-in", async () => {
    getAllKeys.mockRejectedValue(new Error("The phone is locked"));
    const { SECURE_ITEM_KEYS, getSecureItem } = launch();

    expect(await getSecureItem(SECURE_ITEM_KEYS.TOKENS)).toBe("kept-tokens");
  });

  test("on Android, which removes both with the app: looks at nothing", async () => {
    platform = "android";
    const { SECURE_ITEM_KEYS, getSecureItem } = launch();

    expect(await getSecureItem(SECURE_ITEM_KEYS.TOKENS)).toBe("kept-tokens");
    expect(getAllKeys).not.toHaveBeenCalled();
  });
});
