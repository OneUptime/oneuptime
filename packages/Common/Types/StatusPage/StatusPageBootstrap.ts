import ObjectID from "../ObjectID";
import { toInlineScriptJson } from "../../Utils/InlineScriptJson";

/*
 * THE PAGE A STATUS PAGE'S HTML WAS RENDERED FOR (#12396).
 *
 * On a domain of its own, the status page app used to start by asking the
 * API which page the address is (POST /status-page-api/domain), and only
 * with that answer ask for the page's settings: one round trip to the App,
 * after the bundle, before anything else could start. The server that
 * rendered the page's HTML had looked the page up by the same address a
 * moment before (App/FeatureSet/Frontend/Utils/StatusPage.ts), so it writes
 * the page's id into the HTML, and the app starts from there
 * (StatusPage/src/Components/MasterPage/MasterPage.tsx).
 *
 * The id comes with the address it was looked up for, and the app takes it
 * only at that address. The server names the address as Express does -
 * from X-Forwarded-Host where it trusts a proxy, a header a caller can
 * write - so an HTML that a cache in front of OneUptime kept for one
 * address, from a request that named another, cannot make that address
 * show another page. With no id, at another address, or with anything
 * that is not an id, the app asks the API, as it always did.
 *
 * The id is no secret: the API answers it for any address, and a preview
 * link carries it.
 *
 * With it comes whether anyone may read the page: public, with no allow
 * list, single sign-on or master password (StatusPageAccessRulesUtil.
 * isOpenToEveryone). Such a page needs no sign-in before its overview, so
 * the app asks for the overview alongside the page's settings rather than
 * after them (StatusPage/src/Utils/OverviewRead.ts). That is no secret
 * either: the page's settings say it to anyone, and its overview answers
 * anyone or no one. For any other page - and when the server did not say -
 * the app reads the overview as it always did, once the page has decided
 * whether the visitor must sign in.
 *
 * React-free: the server that renders the HTML, the template's tests and
 * the status page app all read it.
 */

// The window property the page's HTML sets, and the app reads.
export const STATUS_PAGE_BOOTSTRAP_GLOBAL: string = "__ONEUPTIME_STATUS_PAGE__";

// The index.ejs variable the server hands the bootstrap's JSON in.
export const STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE: string =
  "statusPageBootstrapJson";

export interface StatusPageBootstrap {
  statusPageId: string;
  // The address the page was looked up by, as normalizeStatusPageHost has it.
  host: string;
  // Whether anyone may read the page; false when the server did not say.
  isOpenToEveryone: boolean;
}

// The page the HTML names, as the app takes it: only at its address.
export interface BootstrappedStatusPage {
  statusPageId: string;
  isOpenToEveryone: boolean;
}

// A host name: letters, digits, hyphens and dots, as a browser shows one.
const HOST_NAME_PATTERN: RegExp = /^[a-z0-9-]+(\.[a-z0-9-]+)*$/;

/*
 * An address as both ends compare it: in lower case, without a port. Null
 * for anything that is not a host name (an IPv6 literal among them, which
 * no status page's domain is).
 */
export const normalizeStatusPageHost: (host: unknown) => string | null = (
  host: unknown,
): string | null => {
  if (typeof host !== "string") {
    return null;
  }

  const withoutPort: string = host.trim().toLowerCase().split(":")[0] || "";

  if (withoutPort.length > 253 || !HOST_NAME_PATTERN.test(withoutPort)) {
    return null;
  }

  return withoutPort;
};

/*
 * What the server writes into the HTML for a page it found by its domain:
 * null when the id or the address is not one, and the page then starts as
 * it always did.
 */
export const getStatusPageBootstrap: (data: {
  statusPageId: string;
  host: string;
  isOpenToEveryone?: boolean | undefined;
}) => StatusPageBootstrap | null = (data: {
  statusPageId: string;
  host: string;
  isOpenToEveryone?: boolean | undefined;
}): StatusPageBootstrap | null => {
  const statusPageId: string = String(data.statusPageId || "");
  const host: string | null = normalizeStatusPageHost(data.host);

  if (!host || !ObjectID.isValidUUID(statusPageId)) {
    return null;
  }

  return {
    statusPageId: statusPageId,
    host: host,
    isOpenToEveryone: data.isOpenToEveryone === true,
  };
};

/*
 * The bootstrap as the template writes it into a <script>, unescaped: JSON
 * in which nothing can end the element (toInlineScriptJson). An id and a
 * host name hold no such character; this holds whatever they become.
 */
export const getStatusPageBootstrapScriptJson: (
  bootstrap: StatusPageBootstrap,
) => string = (bootstrap: StatusPageBootstrap): string => {
  return toInlineScriptJson({
    statusPageId: bootstrap.statusPageId,
    host: bootstrap.host,
    isOpenToEveryone: bootstrap.isOpenToEveryone === true,
  });
};

/*
 * The page the HTML was rendered for, when it was rendered for the address
 * the tab is at; null otherwise, and the app asks the API. Open to everyone
 * only when the HTML says exactly that.
 */
export const getBootstrappedStatusPage: (data: {
  bootstrap: unknown;
  hostname: string;
}) => BootstrappedStatusPage | null = (data: {
  bootstrap: unknown;
  hostname: string;
}): BootstrappedStatusPage | null => {
  const bootstrap: unknown = data.bootstrap;

  if (!bootstrap || typeof bootstrap !== "object" || Array.isArray(bootstrap)) {
    return null;
  }

  const statusPageId: unknown = (bootstrap as Record<string, unknown>)[
    "statusPageId"
  ];
  const host: string | null = normalizeStatusPageHost(
    (bootstrap as Record<string, unknown>)["host"],
  );
  const hostname: string | null = normalizeStatusPageHost(data.hostname);

  if (
    typeof statusPageId !== "string" ||
    !ObjectID.isValidUUID(statusPageId) ||
    !host ||
    host !== hostname
  ) {
    return null;
  }

  return {
    statusPageId: statusPageId,
    isOpenToEveryone:
      (bootstrap as Record<string, unknown>)["isOpenToEveryone"] === true,
  };
};

// The id of that page, or null.
export const getBootstrappedStatusPageId: (data: {
  bootstrap: unknown;
  hostname: string;
}) => string | null = (data: {
  bootstrap: unknown;
  hostname: string;
}): string | null => {
  return getBootstrappedStatusPage(data)?.statusPageId || null;
};
