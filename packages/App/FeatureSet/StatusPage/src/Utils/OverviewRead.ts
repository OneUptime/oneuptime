import API from "./API";
import { STATUS_PAGE_API_URL } from "./Config";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import StatusPageOverviewTimelines from "Common/Utils/StatusPage/StatusPageOverviewTimelines";

/*
 * A STATUS PAGE'S OVERVIEW, AS THE APP READS IT.
 *
 * Read with GET (#12391), the first view and every refresh: a page for
 * everyone answers with an ETag that the browser, and any cache in front of
 * OneUptime, keeps for a few seconds - one copy for every visitor in the
 * same zone. A page that is not for everyone is answered no-store, kept by
 * none.
 *
 * ASKED FOR WITH THE PAGE'S SETTINGS (#12396). The overview page used to ask
 * for it only once the master page had read the page's settings and the
 * router had drawn the page: one round trip after the settings', on every
 * view. A page anyone may read, as its HTML says (Common/Types/StatusPage/
 * StatusPageBootstrap), has nothing to settle first - no sign-in, no master
 * password - so the master page starts the read beside the settings'
 * (startOverviewReadAhead) when the page was opened at its overview, and
 * the overview page takes it for its first view (takeOverviewReadAhead).
 *
 * It takes only a read for its own page, started at most
 * OVERVIEW_READ_AHEAD_MAX_AGE_MS before, once, and only one that succeeded.
 * Anything else - every refresh, a page that wants a sign-in, a read that
 * failed - is asked for by the overview page, as it always was, and fails
 * or sends the visitor to sign in as it always did.
 */

// How old a read started with the settings may be when the overview takes it.
export const OVERVIEW_READ_AHEAD_MAX_AGE_MS: number = 10_000;

// The overview of a page, as the overview page and the read-ahead ask for it.
export const readOverview: (
  statusPageId: ObjectID,
) => Promise<HTTPResponse<JSONObject>> = async (
  statusPageId: ObjectID,
): Promise<HTTPResponse<JSONObject>> => {
  return await API.get<JSONObject>({
    url: URL.fromString(STATUS_PAGE_API_URL.toString()).addRoute(
      `/overview/${statusPageId.toString()}`,
    ),
    /*
     * The zone the page shows every time in, so each bar of the uptime
     * history is one of the visitor's own days, and the incidents and
     * maintenance its tooltip lists - in that same zone - are the day's.
     * The bars used to be UTC days for everyone (issue #6697).
     */
    params: {
      timezone: OneUptimeDate.getCurrentTimezone(),
      /*
       * Without its timeline rows: up to 10,000 of them, about half a
       * kilobyte each, which the page draws nothing from. Its bars and
       * uptime come from the day buckets, which hold every day of every
       * monitor and monitor group it draws, and each resource's status
       * from its current status (StatusPageOverviewTimelines, #12393).
       * A server from before ignores this and sends them, and they are
       * read as before.
       */
      [StatusPageOverviewTimelines.PARAMETER]:
        StatusPageOverviewTimelines.LEAVE_OUT,
    },
    headers: API.getDefaultHeaders(),
  });
};

interface OverviewReadAhead {
  statusPageId: string;
  startedAt: number;
  // The answer; null for a read that threw, which the overview asks again.
  response: Promise<HTTPResponse<JSONObject> | null>;
}

let readAhead: OverviewReadAhead | null = null;

/*
 * Whether the address is a page's overview, on the page's own domain: its
 * root. The only address the master page starts the read at - a visitor
 * opening an incident's page does not wait on, or pay for, the overview.
 */
export const isOverviewAddress: (pathname: string) => boolean = (
  pathname: string,
): boolean => {
  return pathname.replace(/\/+$/, "") === "";
};

// Starts the overview's read beside the page's settings'.
export const startOverviewReadAhead: (statusPageId: ObjectID) => void = (
  statusPageId: ObjectID,
): void => {
  readAhead = {
    statusPageId: statusPageId.toString(),
    startedAt: OneUptimeDate.getCurrentDate().getTime(),
    response: readOverview(statusPageId).catch((): null => {
      return null;
    }),
  };
};

/*
 * The read started beside the settings, for the overview page's first view:
 * its answer when it was for this page, started at most
 * OVERVIEW_READ_AHEAD_MAX_AGE_MS ago, and succeeded; null otherwise, and
 * the overview page asks itself. Taken once.
 */
export const takeOverviewReadAhead: (
  statusPageId: ObjectID,
) => Promise<HTTPResponse<JSONObject> | null> = async (
  statusPageId: ObjectID,
): Promise<HTTPResponse<JSONObject> | null> => {
  const taken: OverviewReadAhead | null = readAhead;
  readAhead = null;

  if (
    !taken ||
    taken.statusPageId !== statusPageId.toString() ||
    OneUptimeDate.getCurrentDate().getTime() - taken.startedAt >
      OVERVIEW_READ_AHEAD_MAX_AGE_MS
  ) {
    return null;
  }

  const response: HTTPResponse<JSONObject> | null = await taken.response;

  return response && response.isSuccess() ? response : null;
};

// Forgets a read nobody took (tests).
export const forgetOverviewReadAhead: () => void = (): void => {
  readAhead = null;
};
