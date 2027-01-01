import {
  SECURE_ITEM_KEYS,
  deleteSecureItem,
  getSecureItem,
  setSecureItem,
  type SecureItemKey,
} from "./secureStore";
import { getServerUrl, isOnServer } from "./serverUrl";

const STORAGE_KEY: SecureItemKey = SECURE_ITEM_KEYS.TOKENS;

export interface StoredTokens {
  accessToken: string;
  refreshToken: string;
  refreshTokenExpiresAt: string;
  /*
   * The server that issued them, and the only one they are ever sent to.
   * Not read off the app's address (./serverUrl) when they are used: that
   * can be another server's by then.
   */
  serverUrl: string;
}

// What fast synchronous access needs of them, in memory.
type CachedSession = Pick<StoredTokens, "accessToken" | "serverUrl">;

let cachedSession: CachedSession | null = null;

// Counts every write of the tokens: a sign-in's, a renewal's and a sign-out's.
let tokenRevision: number = 0;

/*
 * Counts the sign-ins that stored tokens (storeTokens): every write but a
 * renewal's (storeRenewedTokens) and a sign-out's (clearTokens). A sign-out
 * closes renewals until the next sign-in (api/client.ts).
 */
let signInRevision: number = 0;

let tokenMutations: Promise<void> = Promise.resolve();

function queueTokenMutation(operation: () => Promise<void>): Promise<void> {
  const mutation: Promise<void> = tokenMutations.then(operation);
  // A failed write must not prevent a later sign-out or replacement session.
  tokenMutations = mutation.catch((): void => {
    // The caller still receives the original rejection through `mutation`.
  });
  return mutation;
}

export function getCachedAccessToken(): string | null {
  return cachedSession?.accessToken ?? null;
}

/*
 * The access token a request to `url` is signed with: none when the address
 * is not on the server that issued it.
 */
export function getCachedAccessTokenFor(url: string): string | null {
  return cachedSession && isOnServer(url, cachedSession.serverUrl)
    ? cachedSession.accessToken
    : null;
}

/*
 * The count of every write of the tokens so far. A renewal reads it before
 * it reads the tokens it renews, and stores what it brings back only while
 * it is unchanged (storeRenewedTokens).
 */
export function getTokenRevision(): number {
  return tokenRevision;
}

// The count of the sign-ins that stored tokens so far.
export function getSignInRevision(): number {
  return signInRevision;
}

// Writes the tokens; the count and the cache change before anything is awaited.
function writeTokens(tokens: StoredTokens): Promise<void> {
  tokenRevision++;
  cachedSession = {
    accessToken: tokens.accessToken,
    serverUrl: tokens.serverUrl,
  };
  return queueTokenMutation(async (): Promise<void> => {
    await setSecureItem(STORAGE_KEY, JSON.stringify(tokens));
  });
}

// A sign-in's tokens: a password, a second factor, a passkey or single sign-on.
export async function storeTokens(tokens: StoredTokens): Promise<void> {
  const mutation: Promise<void> = writeTokens(tokens);
  signInRevision++;
  await mutation;
}

/*
 * A renewal's tokens, stored only when nothing has written the tokens since
 * `revision` (getTokenRevision, read before the renewal read the tokens it
 * renewed). Resolves with whether they were stored.
 *
 * The server rotates the refresh token at every renewal, so what a renewal
 * brings back belongs to the tokens it started from, and to nothing written
 * after them (issue #8382): a sign-out that cleared them while the renewal
 * was on its way, or a sign-in that replaced them. Stored over a sign-out, a
 * renewal's tokens would sign the next launch in again; over a sign-in, they
 * would replace the newer session with the older one. The comparison and the
 * write happen with nothing awaited in between, so no other write can come
 * between them.
 */
export async function storeRenewedTokens(
  tokens: StoredTokens,
  revision: number,
): Promise<boolean> {
  if (tokenRevision !== revision) {
    return false;
  }

  await writeTokens(tokens);

  return true;
}

/*
 * Tokens without a server were stored by an earlier version of the app. They
 * are taken to be of the one it is connected to, which that version sent
 * them to as well. Written back at once, so that they stay that server's
 * when the app is connected to another - unless something has written the
 * tokens since `revision`. Not a write that counts (tokenRevision): a
 * renewal that started from these tokens still stores what it brings back.
 */
async function nameTheirServer(
  tokens: StoredTokens,
  revision: number,
): Promise<StoredTokens> {
  const named: StoredTokens = { ...tokens, serverUrl: await getServerUrl() };

  await queueTokenMutation(async (): Promise<void> => {
    if (revision === tokenRevision) {
      await setSecureItem(STORAGE_KEY, JSON.stringify(named));
    }
  }).catch((): void => {
    // Good for this run of the app; the next read tries again.
  });

  return named;
}

export async function getTokens(): Promise<StoredTokens | null> {
  const readRevision: number = tokenRevision;
  await tokenMutations;
  const value: string | null = await getSecureItem(STORAGE_KEY);

  if (!value) {
    if (readRevision === tokenRevision) {
      cachedSession = null;
    }
    return null;
  }

  try {
    const stored: StoredTokens = JSON.parse(value);
    const tokens: StoredTokens = stored.serverUrl
      ? stored
      : await nameTheirServer(stored, readRevision);
    if (readRevision === tokenRevision) {
      cachedSession = {
        accessToken: tokens.accessToken,
        serverUrl: tokens.serverUrl,
      };
    }
    return tokens;
  } catch {
    if (readRevision === tokenRevision) {
      cachedSession = null;
    }
    return null;
  }
}

export async function clearTokens(): Promise<void> {
  tokenRevision++;
  cachedSession = null;
  await queueTokenMutation(async (): Promise<void> => {
    await deleteSecureItem(STORAGE_KEY);
  });
}

/** Compare ownership and enqueue removal atomically before another login can write. */
export async function clearTokensIfCurrent(accessToken: string): Promise<void> {
  if (getCachedAccessToken() !== accessToken) {
    return;
  }
  /*
   * There is no await between the comparison, cache update and queued removal.
   * Any newer password, SSO or refresh write is ordered after this removal.
   */
  await clearTokens();
}
