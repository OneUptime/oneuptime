import AsyncStorage from "@react-native-async-storage/async-storage";
import * as SecureStore from "expo-secure-store";
import {
  clearTokens,
  clearTokensIfCurrent,
  getCachedAccessToken,
  getCachedAccessTokenFor,
  getSignInRevision,
  getTokenRevision,
  getTokens,
  storeRenewedTokens,
  storeTokens,
  type StoredTokens,
} from "./keychain";
import { getServerUrl, setServerUrl } from "./serverUrl";
import { describe, expect, test, beforeEach } from "@jest/globals";

/*
 * This module holds the session, and it holds it twice: once on disk, where it
 * survives the app being killed, and once in a module-level variable that the
 * axios request interceptor reads. The interceptor is synchronous - it cannot
 * await storage on its way to attaching the Authorization header - so that
 * cached copy IS what signs every request the app makes.
 *
 * That makes the cache, not the disk, the thing most of these tests are about.
 * A cache that misses a write leaves a signed-in responder sending unsigned
 * requests and being bounced to the login screen mid-incident; a cache left
 * holding a token whose backing store is gone or unreadable does the opposite
 * and keeps signing requests as a user who is no longer there. Every read path
 * in getTokens therefore has to leave the cache agreeing with storage, and
 * there is a test below for each of them.
 */

/*
 * Restated rather than imported, because the module does not export it. The key
 * is the on-disk contract with every already-installed copy of the app:
 * renaming it would not log anyone out so much as silently lose them, since the
 * old session would sit unreachable under the old name.
 */
const STORAGE_KEY: string = "com.oneuptime.oncall.tokens";
const SERVER_URL_STORAGE_KEY: string = "oneuptime_server_url";

const SELF_HOSTED_URL: string = "https://oneuptime.acme.internal";
const CLOUD_URL: string = "https://oneuptime.com";

/*
 * A factory rather than a shared constant so that a test which stores a session
 * and then asserts on it cannot be reading back a mutated fixture, and so that
 * the "a refresh replaces the session" cases can differ in exactly one field.
 */
function makeTokens(overrides: Partial<StoredTokens> = {}): StoredTokens {
  return {
    accessToken: "access-token",
    refreshToken: "refresh-token",
    refreshTokenExpiresAt: "2099-01-01T00:00:00.000Z",
    serverUrl: CLOUD_URL,
    ...overrides,
  };
}

/*
 * Reads the raw slot, so the tests that care about what is actually on disk do
 * not have to go back through getTokens - which would repopulate the cache and
 * hide the very thing they are asserting.
 */
async function persistedSession(): Promise<unknown> {
  const raw: string | null = await SecureStore.getItemAsync(STORAGE_KEY);

  if (raw === null) {
    return null;
  }

  return JSON.parse(raw);
}

/*
 * The SecureStore and AsyncStorage mocks in src/__tests__/setup.ts are
 * module-level Maps for the whole file, and the token cache in keychain.ts is
 * one variable for the whole file. clearTokens empties SecureStore, legacy
 * AsyncStorage, and the cache.
 */
beforeEach(async () => {
  await AsyncStorage.clear();
  await clearTokens();
  jest.mocked(SecureStore.getItemAsync).mockClear();
  jest.mocked(SecureStore.setItemAsync).mockClear();
  jest.mocked(SecureStore.deleteItemAsync).mockClear();
  jest.mocked(AsyncStorage.setItem).mockClear();
  jest.mocked(AsyncStorage.removeItem).mockClear();
});

describe("storeTokens and getTokens round-trip the session", () => {
  test("a stored session comes back field for field", async () => {
    /*
     * All three fields matter downstream: the access token signs requests, the
     * refresh token buys a new one, and the expiry is how the app decides
     * whether refreshing is even worth attempting. Dropping any one of them on
     * the way through storage would surface as a mystery sign-out later.
     */
    const tokens: StoredTokens = makeTokens();

    await storeTokens(tokens);

    expect(await getTokens()).toEqual(tokens);
  });

  test("a refresh replaces the previous session outright", async () => {
    /*
     * Refresh is the common case, not the exceptional one - it runs whenever a
     * short-lived access token lapses. A merge, or a write that lost to the
     * older value, would leave the app re-presenting a token the server has
     * already retired.
     */
    const first: StoredTokens = makeTokens();
    const second: StoredTokens = makeTokens({
      accessToken: "second-access-token",
      refreshToken: "second-refresh-token",
    });

    await storeTokens(first);
    await storeTokens(second);

    expect(await getTokens()).toEqual(second);
  });

  test("the session is stored as JSON in hardware-backed SecureStore, never AsyncStorage", async () => {
    const tokens: StoredTokens = makeTokens();

    await storeTokens(tokens);

    expect(await persistedSession()).toEqual(tokens);
    expect(await AsyncStorage.getItem(STORAGE_KEY)).toBeNull();
  });

  test("migrates a legacy plaintext AsyncStorage session into SecureStore and deletes the plaintext copy", async () => {
    const tokens: StoredTokens = makeTokens({
      accessToken: "legacy-access-token",
    });
    await AsyncStorage.setItem(STORAGE_KEY, JSON.stringify(tokens));

    expect(await getTokens()).toEqual(tokens);
    expect(await persistedSession()).toEqual(tokens);
    expect(await AsyncStorage.getItem(STORAGE_KEY)).toBeNull();
  });
});

describe("the synchronous cache the request interceptor reads", () => {
  test("storeTokens fills the cache before anything reads storage back", async () => {
    /*
     * The first request after a login usually goes out in the same tick as the
     * login response is handled, long before anything calls getTokens. If the
     * cache were only filled on read, that request would go out unsigned and
     * the responder would appear to have failed to log in.
     */
    const tokens: StoredTokens = makeTokens();

    expect(getCachedAccessToken()).toBeNull();

    await storeTokens(tokens);

    expect(getCachedAccessToken()).toBe(tokens.accessToken);
  });

  test("a refresh replaces the cached token as well as the stored one", async () => {
    /*
     * A cache that kept the old value here would sign every subsequent request
     * with a token the server has just rotated away - a 401 loop that looks
     * like an expired session no matter how recently the user signed in.
     */
    await storeTokens(makeTokens());
    await storeTokens(makeTokens({ accessToken: "second-access-token" }));

    expect(getCachedAccessToken()).toBe("second-access-token");
  });

  test("getTokens fills a cache that never saw the write", async () => {
    /*
     * What a cold start looks like: the session is on disk from a previous run
     * of the app, so the module variable begins at null and stays there until
     * something reads storage. Written straight to the slot rather than through
     * storeTokens precisely because storeTokens would populate the cache and
     * there would be nothing left to prove.
     */
    const tokens: StoredTokens = makeTokens();
    await SecureStore.setItemAsync(STORAGE_KEY, JSON.stringify(tokens));

    expect(getCachedAccessToken()).toBeNull();

    expect(await getTokens()).toEqual(tokens);
    expect(getCachedAccessToken()).toBe(tokens.accessToken);
  });

  test("an unparseable blob yields no session and empties the cache", async () => {
    /*
     * Storage can come back truncated - a write interrupted by the OS killing
     * the app is the usual way. The dangerous outcome is not the null return,
     * it is the cache: leaving the previous token in place would keep signing
     * requests as whoever was last signed in on this device, while the app
     * itself believes nobody is.
     */
    await storeTokens(makeTokens());
    expect(getCachedAccessToken()).toBe("access-token");

    await SecureStore.setItemAsync(STORAGE_KEY, '{"accessToken": "trunc');

    expect(await getTokens()).toBeNull();
    expect(getCachedAccessToken()).toBeNull();
  });

  test("an absent session yields null and empties the cache", async () => {
    /*
     * The store can be emptied from outside this module - an OS-level clear of
     * app data, or another code path removing the key. The cache has to follow
     * storage rather than outlive it.
     */
    await storeTokens(makeTokens());
    await SecureStore.deleteItemAsync(STORAGE_KEY);

    expect(await getTokens()).toBeNull();
    expect(getCachedAccessToken()).toBeNull();
  });

  test("an empty value counts as no session at all", async () => {
    /*
     * "" is a distinct failure from a missing key - a write that opened the
     * slot and stored nothing in it - and it is not valid JSON, so it has to be
     * turned away before parsing rather than through the parse failure path.
     */
    await storeTokens(makeTokens());
    await SecureStore.setItemAsync(STORAGE_KEY, "");

    expect(await getTokens()).toBeNull();
    expect(getCachedAccessToken()).toBeNull();
  });
});

describe("clearTokens", () => {
  test("removes the session from storage", async () => {
    await storeTokens(makeTokens());

    await clearTokens();

    expect(await persistedSession()).toBeNull();
  });

  test("empties the cache, so the next request goes out unsigned", async () => {
    /*
     * This is the half of signing out that has teeth. Storage being cleared
     * only matters at the next cold start; the cache being cleared is what
     * stops the very next request from carrying the departed user's token.
     */
    await storeTokens(makeTokens());
    expect(getCachedAccessToken()).toBe("access-token");

    await clearTokens();

    expect(getCachedAccessToken()).toBeNull();
  });

  test("leaves getTokens with nothing to find", async () => {
    await storeTokens(makeTokens());
    await clearTokens();

    expect(await getTokens()).toBeNull();
  });

  test("is harmless when there is no session to clear", async () => {
    /*
     * Sign-out runs on paths that cannot know whether a session exists - an
     * auth failure handler firing twice, for one - so a redundant clear has to
     * be a no-op rather than an error.
     */
    await clearTokens();

    expect(await getTokens()).toBeNull();
    expect(getCachedAccessToken()).toBeNull();
  });
});

describe("the session and the server URL are kept apart", () => {
  /*
   * Where to call and who to call as are stored by different modules under
   * different keys, and the app relies on that: it signs users in and out far
   * more often than it changes instances. serverUrl.test.ts pins the same
   * separation from the other side.
   */
  test("storing a session does not disturb the configured server", async () => {
    await setServerUrl(SELF_HOSTED_URL);
    await storeTokens(makeTokens());

    expect(await AsyncStorage.getItem(SERVER_URL_STORAGE_KEY)).toBe(
      SELF_HOSTED_URL,
    );
    expect(await getServerUrl()).toBe(SELF_HOSTED_URL);
  });

  test("signing out leaves the configured server in place", async () => {
    /*
     * A self-hosted responder who signs out should land on the login screen for
     * their own instance. If clearing the session also cleared the URL they
     * would land on the setup screen instead, be asked to remember an internal
     * hostname, and - failing that - be quietly handed the hosted default.
     */
    await setServerUrl(SELF_HOSTED_URL);
    await storeTokens(makeTokens());

    await clearTokens();

    expect(await getServerUrl()).toBe(SELF_HOSTED_URL);
  });
});

/*
 * A SESSION SAYS WHICH SERVER ISSUED IT, and is handed out for that one.
 *
 * The address the app is connected to can change while a session is stored,
 * so a request is signed by what the session says, never by the address.
 */
describe("getCachedAccessTokenFor: the token for the server that issued it", () => {
  test.each([
    ["the server itself", CLOUD_URL],
    ["a path on it", `${CLOUD_URL}/api/incident/get-list`],
    ["a path with a query", `${CLOUD_URL}/api/incident?limit=10`],
    ["its name in capitals", "https://OneUptime.com/api/incident"],
    ["its own port written out", "https://oneuptime.com:443/api/incident"],
  ])("is given for %s", async (_: string, url: string) => {
    await storeTokens(makeTokens());

    expect(getCachedAccessTokenFor(url)).toBe("access-token");
  });

  test.each([
    ["another server", "https://oneuptime.acme.internal/api/incident"],
    ["a name that only begins the same", "https://oneuptime.com.example/api"],
    ["a name that only ends the same", "https://not-oneuptime.com/api"],
    [
      "its name as what is signed in with",
      "https://oneuptime.com@other.example",
    ],
    ["another port", "https://oneuptime.com:8443/api/incident"],
    ["the same name without encryption", "http://oneuptime.com/api/incident"],
    ["a path alone", "/api/incident"],
    ["nothing", ""],
  ])("is not given for %s", async (_: string, url: string) => {
    await storeTokens(makeTokens());

    expect(getCachedAccessTokenFor(url)).toBeNull();
  });

  test("a server served under a path is told from its neighbour", async () => {
    await storeTokens(makeTokens({ serverUrl: "https://host.example/one" }));

    expect(getCachedAccessTokenFor("https://host.example/one/api")).toBe(
      "access-token",
    );
    expect(getCachedAccessTokenFor("https://host.example/two/api")).toBeNull();
    expect(getCachedAccessTokenFor("https://host.example/one-two")).toBeNull();
    expect(getCachedAccessTokenFor("https://host.example/api")).toBeNull();
  });

  test("nobody signed in: none, for any server", async () => {
    expect(getCachedAccessTokenFor(CLOUD_URL)).toBeNull();

    await storeTokens(makeTokens());
    await clearTokens();

    expect(getCachedAccessTokenFor(CLOUD_URL)).toBeNull();
  });
});

describe("a session stored before it said which server issued it", () => {
  // What an app that is updated finds, as the version before wrote it.
  const BEFORE: Record<string, string> = {
    accessToken: "access-token",
    refreshToken: "refresh-token",
    refreshTokenExpiresAt: "2099-01-01T00:00:00.000Z",
  };

  beforeEach(async () => {
    await setServerUrl(SELF_HOSTED_URL);
    await SecureStore.setItemAsync(STORAGE_KEY, JSON.stringify(BEFORE));
  });

  test("is of the server the app is connected to, and is kept as such", async () => {
    expect(await getTokens()).toEqual({
      ...BEFORE,
      serverUrl: SELF_HOSTED_URL,
    });
    expect(await persistedSession()).toEqual({
      ...BEFORE,
      serverUrl: SELF_HOSTED_URL,
    });
    expect(getCachedAccessTokenFor(SELF_HOSTED_URL)).toBe("access-token");
  });

  test("stays that server's when the app is connected to another", async () => {
    await getTokens();
    await setServerUrl(CLOUD_URL);

    expect((await getTokens())?.serverUrl).toBe(SELF_HOSTED_URL);
    expect(getCachedAccessTokenFor(CLOUD_URL)).toBeNull();
  });

  test("a renewal that began by reading it still stores what it brings back", async () => {
    /*
     * Else the first renewal after an update would be taken for one that a
     * sign-out had outlived, and everybody would be signed out by it.
     */
    const revision: number = getTokenRevision();
    await getTokens();

    expect(
      await storeRenewedTokens(
        makeTokens({ accessToken: "renewed", serverUrl: SELF_HOSTED_URL }),
        revision,
      ),
    ).toBe(true);
    expect(getCachedAccessToken()).toBe("renewed");
  });

  test("a sign-in that lands meanwhile is not written over", async () => {
    const newer: StoredTokens = makeTokens({ accessToken: "newer-sign-in" });
    const reading: Promise<StoredTokens | null> = getTokens();
    await storeTokens(newer);
    await reading;

    expect(await persistedSession()).toEqual(newer);
    expect(getCachedAccessToken()).toBe("newer-sign-in");
  });

  test("a store that cannot be written leaves them signed in", async () => {
    jest
      .mocked(SecureStore.setItemAsync)
      .mockRejectedValueOnce(new Error("storage failure"));

    expect((await getTokens())?.accessToken).toBe("access-token");
    expect(getCachedAccessTokenFor(SELF_HOSTED_URL)).toBe("access-token");
  });
});

describe("canceling an old passkey cannot erase a newer password or SSO session", () => {
  test("a newer write waits for an already-started conditional removal", async () => {
    const oldSession: StoredTokens = makeTokens({ accessToken: "old-passkey" });
    const newSession: StoredTokens = makeTokens({
      accessToken: "new-password",
    });
    await storeTokens(oldSession);
    let finishRemoval: (() => void) | undefined;
    const removalGate: Promise<void> = new Promise(
      (resolve: () => void): void => {
        finishRemoval = resolve;
      },
    );
    jest
      .mocked(SecureStore.deleteItemAsync)
      .mockImplementationOnce(async (key: string): Promise<void> => {
        await removalGate;
        await SecureStore.deleteItemAsync(key);
      });
    jest.mocked(SecureStore.setItemAsync).mockClear();

    const cleanup: Promise<void> = clearTokensIfCurrent(oldSession.accessToken);
    await Promise.resolve();
    const replacement: Promise<void> = storeTokens(newSession);
    expect(getCachedAccessToken()).toBe(newSession.accessToken);
    expect(SecureStore.setItemAsync).not.toHaveBeenCalled();

    finishRemoval?.();
    await Promise.all([cleanup, replacement]);
    expect(await persistedSession()).toEqual(newSession);
    expect(getCachedAccessToken()).toBe(newSession.accessToken);
  });

  test("pending old store, canceled cleanup and new SSO store commit in order", async () => {
    const oldSession: StoredTokens = makeTokens({ accessToken: "old-passkey" });
    const newSession: StoredTokens = makeTokens({ accessToken: "new-sso" });
    let finishWrite: (() => void) | undefined;
    const writeGate: Promise<void> = new Promise(
      (resolve: () => void): void => {
        finishWrite = resolve;
      },
    );
    jest
      .mocked(SecureStore.setItemAsync)
      .mockImplementationOnce(
        async (key: string, value: string): Promise<void> => {
          await writeGate;
          await SecureStore.setItemAsync(key, value);
        },
      );
    const oldWrite: Promise<void> = storeTokens(oldSession);
    await Promise.resolve();
    const cleanup: Promise<void> = clearTokensIfCurrent(oldSession.accessToken);
    const newWrite: Promise<void> = storeTokens(newSession);
    expect(getCachedAccessToken()).toBe(newSession.accessToken);

    finishWrite?.();
    await Promise.all([oldWrite, cleanup, newWrite]);
    expect(await persistedSession()).toEqual(newSession);
    expect(getCachedAccessToken()).toBe(newSession.accessToken);
  });

  test.each(["old", "missing", "corrupt"])(
    "a delayed %s storage read cannot restore an old cached owner",
    async (kind: string) => {
      const oldSession: StoredTokens = makeTokens({
        accessToken: "old-passkey",
      });
      const newSession: StoredTokens = makeTokens({
        accessToken: "new-password",
      });
      await storeTokens(oldSession);
      let finishRead: ((value: string | null) => void) | undefined;
      jest
        .mocked(SecureStore.getItemAsync)
        .mockImplementationOnce((): Promise<string | null> => {
          return new Promise(
            (resolve: (value: string | null) => void): void => {
              finishRead = resolve;
            },
          );
        });
      const staleRead: Promise<StoredTokens | null> = getTokens();
      await Promise.resolve();
      await storeTokens(newSession);
      finishRead?.(
        kind === "old"
          ? JSON.stringify(oldSession)
          : kind === "missing"
            ? null
            : "{broken",
      );
      await staleRead;

      expect(getCachedAccessToken()).toBe(newSession.accessToken);
      await clearTokensIfCurrent(oldSession.accessToken);
      expect(await persistedSession()).toEqual(newSession);
      expect(getCachedAccessToken()).toBe(newSession.accessToken);
    },
  );

  test("an already newer cached owner prevents old cleanup from being queued", async () => {
    const newSession: StoredTokens = makeTokens({
      accessToken: "new-password",
    });
    await storeTokens(newSession);
    jest.mocked(SecureStore.deleteItemAsync).mockClear();
    await clearTokensIfCurrent("old-passkey");
    expect(SecureStore.deleteItemAsync).not.toHaveBeenCalled();
    expect(await persistedSession()).toEqual(newSession);
  });

  test("a failed old write does not block a later successful login", async () => {
    jest
      .mocked(SecureStore.setItemAsync)
      .mockRejectedValueOnce(new Error("storage failure"));
    await expect(
      storeTokens(makeTokens({ accessToken: "old-passkey" })),
    ).rejects.toThrow("storage failure");
    const newSession: StoredTokens = makeTokens({
      accessToken: "new-password",
    });
    await storeTokens(newSession);
    expect(await persistedSession()).toEqual(newSession);
  });
});

/*
 * A RENEWAL'S TOKENS BELONG TO THE TOKENS IT STARTED FROM (issue #8382).
 *
 * The server rotates the refresh token at every renewal, so what a renewal
 * brings back must not land on anything written after it read the tokens
 * it renewed: over a sign-out it would sign the next launch in again, and
 * over a newer sign-in it would put the older session back.
 */
describe("storeRenewedTokens: a compare-and-store over the tokens a renewal started from", () => {
  test("nothing written since: stored, and the cache follows", async () => {
    await storeTokens(makeTokens());
    const revision: number = getTokenRevision();

    const renewed: StoredTokens = makeTokens({
      accessToken: "renewed-access",
      refreshToken: "renewed-refresh",
    });

    expect(await storeRenewedTokens(renewed, revision)).toBe(true);
    expect(await persistedSession()).toEqual(renewed);
    expect(getCachedAccessToken()).toBe("renewed-access");
  });

  test("cleared since (a sign-out): not stored, and storage stays empty", async () => {
    await storeTokens(makeTokens());
    const revision: number = getTokenRevision();

    await clearTokens();

    expect(
      await storeRenewedTokens(
        makeTokens({ accessToken: "renewed-access" }),
        revision,
      ),
    ).toBe(false);
    expect(await persistedSession()).toBeNull();
    expect(getCachedAccessToken()).toBeNull();
    expect(await getTokens()).toBeNull();
  });

  test("a sign-in since: not stored, and the newer sign-in's tokens stay", async () => {
    await storeTokens(makeTokens());
    const revision: number = getTokenRevision();

    const newer: StoredTokens = makeTokens({
      accessToken: "newer-sign-in",
      refreshToken: "newer-refresh",
    });
    await storeTokens(newer);

    expect(
      await storeRenewedTokens(
        makeTokens({ accessToken: "renewed-access" }),
        revision,
      ),
    ).toBe(false);
    expect(await persistedSession()).toEqual(newer);
    expect(getCachedAccessToken()).toBe("newer-sign-in");
  });

  test("another renewal since: the older renewal's answer is not stored over it", async () => {
    await storeTokens(makeTokens());
    const revision: number = getTokenRevision();

    const first: StoredTokens = makeTokens({ refreshToken: "first-renewal" });
    expect(await storeRenewedTokens(first, revision)).toBe(true);

    expect(
      await storeRenewedTokens(
        makeTokens({ refreshToken: "stale-renewal" }),
        revision,
      ),
    ).toBe(false);
    expect(await persistedSession()).toEqual(first);
  });

  test("a sign-out queued while a renewal's read was still waiting on storage wins", async () => {
    await storeTokens(makeTokens());

    // The revision is read, then the sign-out is queued before the tokens are.
    const revision: number = getTokenRevision();
    const clearing: Promise<void> = clearTokens();
    const read: StoredTokens | null = await getTokens();
    await clearing;

    expect(read).toBeNull();
    expect(
      await storeRenewedTokens(
        makeTokens({ accessToken: "renewed" }),
        revision,
      ),
    ).toBe(false);
    expect(await persistedSession()).toBeNull();
  });

  test("the comparison and the write leave no gap: a sign-out right after waits its turn and wins", async () => {
    await storeTokens(makeTokens());
    const revision: number = getTokenRevision();

    const storing: Promise<boolean> = storeRenewedTokens(
      makeTokens({ accessToken: "renewed" }),
      revision,
    );
    const clearing: Promise<void> = clearTokens();

    expect(await storing).toBe(true);
    await clearing;

    expect(await persistedSession()).toBeNull();
    expect(getCachedAccessToken()).toBeNull();
  });
});

describe("getSignInRevision counts the sign-ins that stored tokens, and nothing else", () => {
  test("a sign-in counts; a renewal and a sign-out do not", async () => {
    const before: number = getSignInRevision();

    await storeTokens(makeTokens());

    expect(getSignInRevision()).toBe(before + 1);

    await storeRenewedTokens(
      makeTokens({ refreshToken: "renewed" }),
      getTokenRevision(),
    );

    expect(getSignInRevision()).toBe(before + 1);

    await clearTokens();

    expect(getSignInRevision()).toBe(before + 1);

    await storeTokens(makeTokens({ accessToken: "next-sign-in" }));

    expect(getSignInRevision()).toBe(before + 2);
  });

  test("every write moves the token revision on: a sign-in, a renewal and a sign-out", async () => {
    const start: number = getTokenRevision();

    await storeTokens(makeTokens());
    await storeRenewedTokens(
      makeTokens({ refreshToken: "renewed" }),
      start + 1,
    );
    await clearTokens();

    expect(getTokenRevision()).toBe(start + 3);
  });

  test("a renewal refused by the comparison moves nothing", async () => {
    await storeTokens(makeTokens());
    const revision: number = getTokenRevision();
    const signIns: number = getSignInRevision();

    expect(await storeRenewedTokens(makeTokens(), revision - 1)).toBe(false);
    expect(getTokenRevision()).toBe(revision);
    expect(getSignInRevision()).toBe(signIns);
  });
});
