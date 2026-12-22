import { decodeJwtPayload, type JwtPayload } from "../utils/jwt";
import { getCachedAccessToken, getTokens } from "../storage/keychain";

/*
 * Who is signed in, from the app's own point of view.
 *
 * The auth context only knows the user once a LOGIN has happened in this
 * process; on a cold start the app restores a session from stored tokens and
 * never sees a login response, so `useAuth().user` is null for the rest of the
 * run. Every on-call screen has to compare the signed-in user against a roster
 * ("is that me on call?"), and getting null there does not degrade the screen,
 * it inverts it - the user is shown as off duty while their handset is the one
 * that will ring.
 *
 * The access token already carries the id (the server puts `userId` in the
 * payload), so read it from there. The token is not trusted for anything - the
 * server verifies it on every request - it is just the one place the id is
 * guaranteed to be, session after session.
 */

export interface CurrentUserFromToken {
  _id: string;
  email: string;
  name: string;
  isMasterAdmin: boolean;
  timezone?: string;
}

function readStringClaim(value: unknown): string {
  if (typeof value === "string") {
    return value.trim();
  }
  if (value && typeof value === "object" && "value" in value) {
    const nested: unknown = (value as { value?: unknown }).value;
    if (typeof nested === "string") {
      return nested.trim();
    }
  }
  return "";
}

/**
 * The user id inside a JWT, or null for anything that is not a readable token
 * with a string `userId` claim.
 */
export function getUserIdFromToken(
  token: string | null | undefined,
): string | null {
  if (!token) {
    return null;
  }

  const payload: JwtPayload | null = decodeJwtPayload(token);

  if (!payload) {
    return null;
  }

  const userId: string = readStringClaim(payload["userId"]);

  if (userId.length === 0) {
    return null;
  }

  return userId;
}

/**
 * Reads user identity claims (`userId`, `email`, `name`, `isMasterAdmin`,
 * optional `timezone`) from a JWT so cold starts and SSO sessions show the
 * responder's real identity immediately before any profile request finishes.
 */
export function getUserFromToken(
  token: string | null | undefined,
): CurrentUserFromToken | null {
  if (!token) {
    return null;
  }

  const payload: JwtPayload | null = decodeJwtPayload(token);

  if (!payload) {
    return null;
  }

  const userId: string = readStringClaim(payload["userId"]);
  if (userId.length === 0) {
    return null;
  }

  const email: string = readStringClaim(payload["email"]);
  const name: string = readStringClaim(payload["name"]);
  const timezone: string = readStringClaim(payload["timezone"]);

  return {
    _id: userId,
    email,
    name,
    isMasterAdmin: payload["isMasterAdmin"] === true,
    ...(timezone ? { timezone } : {}),
  };
}

/**
 * Whether a JWT says its user is a master admin, whom the server lets do
 * anything. Only ever used to offer something the server would allow - a
 * token that cannot be read says no, and the server still decides.
 */
export function isMasterAdminToken(token: string | null | undefined): boolean {
  if (!token) {
    return false;
  }

  return decodeJwtPayload(token)?.["isMasterAdmin"] === true;
}

/**
 * The signed-in user's id from the in-memory token only, with no await.
 *
 * Null does NOT mean "signed out" - it means the keychain has not been read
 * in this process yet. Use it where a value one render earlier is worth
 * having (a cache key that must not be shared between users) and where null
 * is handled anyway; `loadCurrentUserId` is the answer everywhere else.
 */
export function getCurrentUserIdSync(): string | null {
  return getUserIdFromToken(getCachedAccessToken());
}

/**
 * The signed-in user's id, reading the in-memory token first and falling back
 * to storage.
 *
 * The fallback is what makes this work on a cold start: the cached token is
 * only populated once something has read the keychain, and on the very first
 * render after launch nothing has.
 */
export async function loadCurrentUserId(): Promise<string | null> {
  const cached: string | null = getCurrentUserIdSync();

  if (cached) {
    return cached;
  }

  const stored: { accessToken: string } | null = await getTokens();

  return getUserIdFromToken(stored?.accessToken ?? null);
}
