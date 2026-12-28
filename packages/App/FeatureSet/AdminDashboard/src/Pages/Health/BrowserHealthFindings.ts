import Protocol from "Common/Types/API/Protocol";
import InstallationHealthUtil, {
  InstallationHealthFinding,
} from "Common/Types/InstallationHealth/InstallationHealth";
import OpenedAddressUtil, {
  InstallationHealthAddressMismatch,
} from "Common/Types/InstallationHealth/OpenedAddress";
import { HOST, HTTP_PROTOCOL } from "Common/UI/Config";
import { getPageServerInstallKind } from "Common/UI/Utils/ServerInstallKind";

/*
 * WHAT THE ADMIN'S BROWSER FINDS ITSELF, BESIDE THE SERVER'S FINDINGS.
 *
 * Some of what is wrong with an installation only a browser can see: where
 * the Admin Dashboard was opened (#12777). The browser says it in the same
 * words as the server, on the same card, and says it even when the
 * server's answer never arrives - a page opened at https while
 * HTTP_PROTOCOL is http cannot reach HTTP_PROTOCOL://HOST, which is where
 * every request it makes goes.
 */

// Where this page was opened: its origin, or null for one that is not http(s).
export const getOpenedAt: () => string | null = (): string | null => {
  if (typeof window === "undefined") {
    return null;
  }

  const origin: string = window.location?.origin || "";

  return OpenedAddressUtil.readOrigin(origin) ? origin : null;
};

/*
 * The page opened at another address than its links, as this browser sees
 * it: with the fix for the install the page's env.js names (#13059, the
 * standalone quickstart's .env among them), or for both kinds of install
 * when it names none. The server's own finding replaces it
 * (withBrowserFindings).
 */
export const getAddressFindings: (
  openedAt?: string | null,
) => Array<InstallationHealthFinding> = (
  openedAt: string | null = getOpenedAt(),
): Array<InstallationHealthFinding> => {
  const mismatch: InstallationHealthAddressMismatch | null =
    OpenedAddressUtil.getMismatch({
      openedAt: openedAt,
      host: HOST,
      httpProtocol: HTTP_PROTOCOL === Protocol.HTTPS ? "https" : "http",
      installKind: getPageServerInstallKind(),
    });

  return mismatch
    ? [InstallationHealthUtil.addressMismatchFinding(mismatch)]
    : [];
};

/*
 * The server's findings and the browser's, worst first. A finding both
 * made is the server's: it knows more, such as how it was installed.
 */
export const withBrowserFindings: (
  server: Array<InstallationHealthFinding>,
  browser: Array<InstallationHealthFinding>,
) => Array<InstallationHealthFinding> = (
  server: Array<InstallationHealthFinding>,
  browser: Array<InstallationHealthFinding>,
): Array<InstallationHealthFinding> => {
  const serverIds: Set<string> = new Set(
    server.map((finding: InstallationHealthFinding): string => {
      return finding.id;
    }),
  );

  return InstallationHealthUtil.worstFirst([
    ...server,
    ...browser.filter((finding: InstallationHealthFinding): boolean => {
      return !serverIds.has(finding.id);
    }),
  ]);
};
