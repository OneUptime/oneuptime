import { APP_API_URL } from "../Config";
import API from "./API/API";
import UserUtil from "./User";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../Types/API/HTTPMethod";
import HTTPResponse from "../../Types/API/HTTPResponse";
import Route from "../../Types/API/Route";
import URL from "../../Types/API/URL";
import { JSONObject } from "../../Types/JSON";

/*
 * THE SERVER'S SETUP CHECKLIST, ASKED FOR WITHOUT ITS CHECKS.
 *
 * What each check is, and what it says of a server, is in
 * Types/ServerSetup/ServerSetupChecklist, with the backups', the providers'
 * and the workspace apps' words: some 14 KB as a browser is sent them,
 * which a page that draws the checklist needs (UI/Utils/ServerSetupChecklist).
 * The page /admin lands on draws none of it: it asks whether a required
 * check is still open, and the answer says so itself. So it asks here, and
 * a master admin on the way to Users loads no check (#22229,
 * packages/Common/Scripts/first-load-budgets.js). Keep them out of this
 * file.
 */

export const SERVER_SETUP_CHECKLIST_ROUTE: string =
  "/global-config/setup-checklist";

// Whether this reader may be told: a master admin, the only one who can act on it.
export const isServerSetupShownToReader: () => boolean = (): boolean => {
  return Boolean(UserUtil.isMasterAdmin());
};

/*
 * GET /global-config/setup-checklist, as the server wrote it. Null for
 * anyone but a master admin, who is never asked for it, and for a read that
 * fails: the checklist only ever helps.
 */
export const fetchServerSetupChecklist: () => Promise<JSONObject | null> =
  async (): Promise<JSONObject | null> => {
    if (!isServerSetupShownToReader()) {
      return null;
    }

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.fetch<JSONObject>({
          method: HTTPMethod.GET,
          url: URL.fromURL(APP_API_URL).addRoute(
            new Route(SERVER_SETUP_CHECKLIST_ROUTE),
          ),
        });

      return response.isSuccess() ? response.data : null;
    } catch {
      return null;
    }
  };

// Whether a required check is still open: email, HTTPS, who can sign up.
export const isServerSetupOpen: () => Promise<boolean> =
  async (): Promise<boolean> => {
    const openRequired: unknown = (await fetchServerSetupChecklist())?.[
      "openRequired"
    ];

    return Array.isArray(openRequired) && openRequired.length > 0;
  };
