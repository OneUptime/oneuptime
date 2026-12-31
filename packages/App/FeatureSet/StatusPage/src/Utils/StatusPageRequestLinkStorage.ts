import { STATUS_PAGE_FORM_FOLLOW_UP_PARAMETER } from "Common/Types/StatusPage/StatusPageForms";

export const DEEP_LINK_STORAGE_PREFIX: string =
  "oneuptime-status-page-request:";
export const PENDING_HEAD_LINK_STORAGE_KEY: string =
  "oneuptime-status-page-pending-request-link";
export const FOLLOW_UP_ACTIVE_WINDOW_FLAG: string =
  "__ONEUPTIME_STATUS_PAGE_FOLLOW_UP_ACTIVE__";
export const STATUS_PAGE_VERIFICATION_TOKEN_STORAGE_KEY: string =
  "oneuptime-status-page-verification-token";
const VERIFICATION_TOKEN_WINDOW_KEY: string =
  "__ONEUPTIME_STATUS_PAGE_VERIFICATION_TOKEN__";

export const isConfirmSubscriptionRoute: (pathname: string) => boolean = (
  pathname: string,
): boolean => {
  const segments: Array<string> = String(pathname || "")
    .split("/")
    .filter((segment: string): boolean => {
      return segment.length > 0;
    });
  return segments.includes("confirm-subscription");
};

export const clearStatusPageVerificationToken: () => void = (): void => {
  try {
    if (typeof window !== "undefined") {
      delete (window as unknown as Record<string, unknown>)[
        VERIFICATION_TOKEN_WINDOW_KEY
      ];
    }
    if (typeof window !== "undefined" && window.sessionStorage) {
      window.sessionStorage.removeItem(
        STATUS_PAGE_VERIFICATION_TOKEN_STORAGE_KEY,
      );
    }
  } catch {
    // Ignore blocked storage.
  }
};

/*
 * The code of the confirm link this tab was opened with. It stays in the tab,
 * since it is no longer in the address: a reload, or another try after the
 * network failed, asks with it again, and confirming twice changes nothing.
 * It goes before any custom code runs (clearStatusPageVerificationToken).
 */
export const readStatusPageVerificationToken: () => string | null = ():
  | string
  | null => {
  if (typeof window === "undefined") {
    return null;
  }

  let token: string | null = null;
  try {
    if (window.sessionStorage) {
      token = window.sessionStorage.getItem(
        STATUS_PAGE_VERIFICATION_TOKEN_STORAGE_KEY,
      );
    }
  } catch {
    // Fall through to in-memory handoff.
  }

  if (!token) {
    const mem: unknown = (window as unknown as Record<string, unknown>)[
      VERIFICATION_TOKEN_WINDOW_KEY
    ];
    if (typeof mem === "string" && mem.length > 0) {
      token = mem;
    }
  }

  if (!token) {
    try {
      const currentUrl: globalThis.URL = new globalThis.URL(
        window.location.href,
      );
      const fromQuery: string | null =
        currentUrl.searchParams.get("verification-token");
      if (fromQuery) {
        token = fromQuery;
        try {
          window.sessionStorage.setItem(
            STATUS_PAGE_VERIFICATION_TOKEN_STORAGE_KEY,
            fromQuery,
          );
        } catch {
          // Blocked storage: this opening of the page still has it.
        }
        currentUrl.searchParams.delete("verification-token");
        const queryString: string = currentUrl.searchParams.toString();
        window.history.replaceState(
          window.history.state,
          "",
          currentUrl.pathname +
            (queryString ? `?${queryString}` : "") +
            currentUrl.hash,
        );
      }
    } catch {
      // Ignore URL/history errors.
    }
  }

  return token && token.length > 0 ? token : null;
};

const isPlainObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return value !== null && typeof value === "object" && !Array.isArray(value);
};

export const getDeepLinkStorageKey: (statusPageId: string) => string = (
  statusPageId: string,
): string => {
  return `${DEEP_LINK_STORAGE_PREFIX}${statusPageId}`;
};

// The Requests page, on a custom domain and on the page's own address.
const isRequestsRoute: (pathname: string) => boolean = (
  pathname: string,
): boolean => {
  return pathname.replace(/\/+$/, "").endsWith("/requests");
};

export const hasPendingStatusPageRequestFollowUp: () => boolean =
  (): boolean => {
    try {
      /*
       * Only the Requests page works with the credential of the link the tab
       * was opened with: past it, the page's own header and footer are back.
       */
      if (
        typeof window !== "undefined" &&
        (window as unknown as Record<string, unknown>)[
          FOLLOW_UP_ACTIVE_WINDOW_FLAG
        ] === true &&
        isRequestsRoute(window.location.pathname)
      ) {
        return true;
      }

      if (typeof window !== "undefined") {
        const address: globalThis.URL = new globalThis.URL(
          window.location.href,
        );
        if (address.searchParams.has(STATUS_PAGE_FORM_FOLLOW_UP_PARAMETER)) {
          return true;
        }
      }

      if (typeof window === "undefined" || !window.sessionStorage) {
        return false;
      }

      const pendingHead: string | null = window.sessionStorage.getItem(
        PENDING_HEAD_LINK_STORAGE_KEY,
      );
      if (pendingHead) {
        const parsed: unknown = JSON.parse(pendingHead);
        if (isPlainObject(parsed) && typeof parsed["followUp"] === "string") {
          return true;
        }
      }

      for (let i: number = 0; i < window.sessionStorage.length; i++) {
        const statusPageRequestDeepLinkKey: string | null =
          window.sessionStorage.key(i);
        if (
          !statusPageRequestDeepLinkKey ||
          !statusPageRequestDeepLinkKey.startsWith(DEEP_LINK_STORAGE_PREFIX)
        ) {
          continue;
        }
        const raw: string | null = window.sessionStorage.getItem(
          statusPageRequestDeepLinkKey,
        );
        if (!raw) {
          continue;
        }
        const parsed: unknown = JSON.parse(raw);
        if (
          isPlainObject(parsed) &&
          isPlainObject(parsed["access"]) &&
          typeof parsed["access"]["credential"] === "string" &&
          parsed["access"]["credential"].trim().length > 0
        ) {
          return true;
        }
      }
    } catch {
      // Ignore storage/URL errors.
    }

    return false;
  };

/*
 * Whether a kept link only names a request, which is no credential: the
 * request opens for whoever is signed in to see it. What cannot be read is
 * taken for one.
 */
const isLinkWithoutCredential: (raw: string | null) => boolean = (
  raw: string | null,
): boolean => {
  try {
    const link: unknown = JSON.parse(raw || "");

    if (!isPlainObject(link)) {
      return false;
    }

    const access: unknown = link["access"];

    return isPlainObject(access)
      ? typeof access["submissionId"] === "string" && !access["credential"]
      : typeof link["request"] === "string" && !link["followUp"];
  } catch {
    return false;
  }
};

// The links that carry a follow-up credential. One that names a request stays.
export const clearAllStatusPageRequestDeepLinks: () => void = (): void => {
  try {
    if (typeof window !== "undefined") {
      delete (window as unknown as Record<string, unknown>)[
        FOLLOW_UP_ACTIVE_WINDOW_FLAG
      ];
    }
    if (typeof window === "undefined" || !window.sessionStorage) {
      return;
    }
    const keptKeys: Array<string> = [];
    for (let i: number = 0; i < window.sessionStorage.length; i++) {
      keptKeys.push(window.sessionStorage.key(i) || "");
    }
    for (const statusPageRequestDeepLinkKey of keptKeys) {
      if (
        (statusPageRequestDeepLinkKey === PENDING_HEAD_LINK_STORAGE_KEY ||
          statusPageRequestDeepLinkKey.startsWith(DEEP_LINK_STORAGE_PREFIX)) &&
        !isLinkWithoutCredential(
          window.sessionStorage.getItem(statusPageRequestDeepLinkKey),
        )
      ) {
        window.sessionStorage.removeItem(statusPageRequestDeepLinkKey);
      }
    }
  } catch {
    // Private browsing or blocked storage.
  }
};
