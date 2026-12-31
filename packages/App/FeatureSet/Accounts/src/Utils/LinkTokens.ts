import { JSONObject } from "Common/Types/JSON";
import SessionStorage from "Common/UI/Utils/SessionStorage";

/*
 * THE TOKENS OF THE LINK A PAGE WAS OPENED WITH.
 *
 * An invitation's link and a new server's setup link carry a token that the
 * page takes out of the address, so it is in no history and no screenshot.
 * It stays in this tab's session storage, so a reload, or Back, still has
 * the invitation or the setup it was opened for. A link opened later in the
 * tab takes its place, and the page forgets it once it has done its work.
 */

const STORAGE_KEY_PREFIX: string = "oneuptime-link-tokens:";

/*
 * The tokens of the link the page was opened with, which are kept, or else
 * those this tab kept under the same name.
 */
export function keepLinkTokens<T>(name: string, opened: T | null): T | null {
  try {
    if (opened) {
      SessionStorage.setItem(
        STORAGE_KEY_PREFIX + name,
        opened as unknown as JSONObject,
      );
      return opened;
    }

    const kept: unknown = SessionStorage.getItem(STORAGE_KEY_PREFIX + name);

    return kept && typeof kept === "object" ? (kept as T) : null;
  } catch {
    // Blocked storage: the tokens last as long as the page.
    return opened;
  }
}

export function forgetLinkTokens(name: string): void {
  try {
    SessionStorage.removeItem(STORAGE_KEY_PREFIX + name);
  } catch {
    // Nothing was kept.
  }
}
