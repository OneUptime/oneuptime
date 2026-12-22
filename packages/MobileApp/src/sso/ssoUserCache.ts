import type { SsoCallbackUser } from "./callbackUrl";

/*
 * Holds the user identity carried by the most recent SSO callback or code
 * exchange so AuthProvider can immediately display the responder's name and
 * email even when the session is activated via `setIsAuthenticated(true)`.
 */
let lastSsoSignInUser: SsoCallbackUser | null = null;

export function setLastSsoSignInUser(user: SsoCallbackUser | null): void {
  lastSsoSignInUser = user;
}

export function consumeLastSsoSignInUser(): SsoCallbackUser | null {
  const captured: SsoCallbackUser | null = lastSsoSignInUser;
  lastSsoSignInUser = null;
  return captured;
}

export function clearLastSsoSignInUser(): void {
  lastSsoSignInUser = null;
}
