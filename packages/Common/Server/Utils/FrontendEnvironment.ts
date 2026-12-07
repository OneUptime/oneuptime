import {
  getFrontendEnvVars,
  isEnterpriseEditionRequested,
} from "../EnvironmentConfig";
import { parseBooleanEnvVar } from "./EnvParse";
import EnterpriseEdition from "../Enterprise/EnterpriseEdition";
import EnterpriseFeature from "../Enterprise/EnterpriseFeature";
import { ExpressRequest, ExpressResponse } from "./Express";
import Response from "./Response";
import { JSONObject } from "../../Types/JSON";
import ProductBrandingUtil, {
  PRODUCT_BRANDING_ENVIRONMENT_KEY,
  ProductBranding,
} from "../../Types/Branding/ProductBranding";
import {
  HELP_AND_SUPPORT_ENVIRONMENT_KEY,
  HelpAndSupportSettings,
  shouldCarryHelpAndSupport,
  toHelpAndSupportEnvironmentValue,
} from "../../Types/HelpAndSupport/HelpAndSupport";
import { toInlineScriptJson } from "../../Utils/InlineScriptJson";
import { getServerInstallKind } from "./ServerSetup/ServerInstallKind";
import { SERVER_INSTALL_KIND_ENVIRONMENT_KEY } from "../../Types/InstallationHealth/InstallKindWords";
import VapidKeys, { VAPID_PUBLIC_KEY_SETTING } from "./VapidKeys";

export const FRONTEND_ENVIRONMENT_CACHE_CONTROL: string =
  "private, no-store, no-cache, must-revalidate";

/*
 * What a route knows about the env.js it serves, beyond the environment
 * itself: which frontend asks, and where the server sends its people for
 * help (Types/HelpAndSupport/HelpAndSupport), read by the combined App
 * server, which has the database. The Dashboard's and the sign-in pages'
 * env.js carry it (HELP_AND_SUPPORT_ENVIRONMENT_KEY) while any place is off
 * its default; no other frontend's ever does. A standalone frontend server
 * reads no database and hands neither, so its env.js reads as it always did.
 */
export interface FrontendEnvironmentOptions {
  // The frontend asking, as its route names it: "dashboard", "accounts".
  frontend?: string | undefined;
  helpAndSupport?: HelpAndSupportSettings | null | undefined;
}

/*
 * The switches a frontend reads as well as the server, handed to it as the
 * server reads them (#12876). The server takes true and false in any case; a
 * frontend reads only "true" - so DISABLE_INSTANCE_CHECK_IN=TRUE, which turns
 * the check-in off, reaches the sign-up page as "true" too, and a value the
 * server refuses reaches it as "false", the default both keep. Each is handed
 * only while it is set, as before. (BILLING_ENABLED and HTTP_PROTOCOL are
 * read exactly as written on both sides, and need no such care.)
 */
export const FRONTEND_SWITCHES: ReadonlyArray<string> = [
  "CAPTCHA_ENABLED",
  "DISABLE_INSTANCE_CHECK_IN",
  "DISABLE_TELEMETRY",
  "GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY",
];

/*
 * The edition the frontends are told about is the EFFECTIVE one: whether the
 * enterprise module actually loaded in this process, not what the raw
 * IS_ENTERPRISE_EDITION variable claims. A Community image with a leftover
 * IS_ENTERPRISE_EDITION=true must not show enterprise pages whose server
 * routes do not exist; ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED lets the
 * admin UI explain that mismatch to a master admin instead.
 *
 * "Requested" is EnvironmentConfig's isEnterpriseEditionRequested, the same
 * definition the App's boot guard uses: an explicit ONEUPTIME_EDITION=community
 * withdraws the request, so the Enterprise image (which bakes
 * IS_ENTERPRISE_EDITION=true) run as the Community Edition on purpose is not
 * told to switch images. It is read on every call, like the rest of the
 * environment served here.
 */
export const getFrontendEnvironmentVariables: (
  options?: FrontendEnvironmentOptions | undefined,
) => JSONObject = (
  options?: FrontendEnvironmentOptions | undefined,
): JSONObject => {
  const frontendEnv: JSONObject = getFrontendEnvVars();

  for (const name of FRONTEND_SWITCHES) {
    if (typeof frontendEnv[name] === "string") {
      frontendEnv[name] = parseBooleanEnvVar(name, false) ? "true" : "false";
    }
  }

  const isEnterpriseEditionLoaded: boolean = EnterpriseEdition.isLoaded();
  const isEnterpriseEditionExpected: boolean = isEnterpriseEditionRequested(
    process.env,
  );

  frontendEnv["IS_ENTERPRISE_EDITION"] = isEnterpriseEditionLoaded
    ? "true"
    : "false";
  frontendEnv["ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED"] =
    isEnterpriseEditionExpected && !isEnterpriseEditionLoaded
      ? "true"
      : "false";

  /*
   * The public key browsers subscribe to push with (#12843): of the pair the
   * server pushes with - VAPID_PUBLIC_KEY with VAPID_PRIVATE_KEY, or the
   * installation's own when neither is set - and none when there is no
   * pair, so the Dashboard never registers a browser nothing is pushed to.
   */
  const vapidPublicKey: string | null = VapidKeys.getPublicKey();

  if (vapidPublicKey) {
    frontendEnv[VAPID_PUBLIC_KEY_SETTING] = vapidPublicKey;
  } else {
    delete frontendEnv[VAPID_PUBLIC_KEY_SETTING];
  }

  /*
   * How the installation names and shows itself, only when the enterprise
   * module says it may differ from OneUptime's own (see
   * Types/Branding/ProductBranding.ts). Otherwise the key is not there at
   * all, and the frontends show OneUptime.
   */
  const productBranding: ProductBranding | null =
    EnterpriseEdition.getProductBranding();

  if (productBranding) {
    frontendEnv[PRODUCT_BRANDING_ENVIRONMENT_KEY] =
      ProductBrandingUtil.toEnvironmentValue(productBranding);
  }

  /*
   * Where the server sends its people for help: every place's choice, and
   * only the values a page anybody can open shows - never a chat link or
   * the mobile app's page, which signed-in people read from the server.
   * Only emitted while EnterpriseFeature.HelpAndSupport is active (never on
   * the Community Edition or a lapsed Enterprise license), left out while
   * every place is on OneUptime's default, and on every frontend but the
   * Dashboard and the sign-in pages.
   */
  const helpAndSupportValue: string | null =
    options?.frontend &&
    options.helpAndSupport &&
    EnterpriseEdition.isFeatureActive(EnterpriseFeature.HelpAndSupport) &&
    shouldCarryHelpAndSupport(options.frontend)
      ? toHelpAndSupportEnvironmentValue(options.helpAndSupport)
      : null;

  if (helpAndSupportValue) {
    frontendEnv[HELP_AND_SUPPORT_ENVIRONMENT_KEY] = helpAndSupportValue;
  }

  /*
   * How the server was installed (#12793), derived, never copied: under an
   * error the server could not explain, a page tells the person who runs
   * it where to look on this install - kubectl and diagnose.sh on
   * Kubernetes, not npm run doctor. OneUptime Cloud, which never tells
   * them, says nothing of it.
   */
  if (frontendEnv["BILLING_ENABLED"] !== "true") {
    frontendEnv[SERVER_INSTALL_KIND_ENVIRONMENT_KEY] = getServerInstallKind(
      process.env,
    );
  }

  return frontendEnv;
};

/*
 * The combined App server and the five standalone frontend servers must emit
 * exactly the same environment payload. Keeping the serializer here prevents
 * either route family from growing a second, less restrictive copy - and the
 * pages that carry the script in their HTML write the same one
 * (getInlineFrontendEnvironmentScript).
 */
const toFrontendEnvironmentScript: (environmentJson: string) => string = (
  environmentJson: string,
): string => {
  return `
if(!window.process){
  window.process = {}
}

if(!window.process.env){
  window.process.env = {}
}
window.process.env = ${environmentJson};
`;
};

export const getFrontendEnvironmentScript: (
  options?: FrontendEnvironmentOptions | undefined,
) => string = (options?: FrontendEnvironmentOptions | undefined): string => {
  return toFrontendEnvironmentScript(
    JSON.stringify(getFrontendEnvironmentVariables(options)),
  );
};

// The index.ejs variable a page that carries the script is handed it in.
export const FRONTEND_ENVIRONMENT_VIEW_VARIABLE: string =
  "frontendEnvironmentScript";

/*
 * The same script, written into a page's HTML rather than fetched as its
 * env.js (#12396), so the page waits on no request to the App before its
 * scripts run. Its JSON is escaped for the <script> element it is written
 * into (toInlineScriptJson), and the page is sent under env.js's own cache
 * policy (setFrontendEnvironmentCacheHeaders).
 */
export const getInlineFrontendEnvironmentScript: (
  options?: FrontendEnvironmentOptions | undefined,
) => string = (options?: FrontendEnvironmentOptions | undefined): string => {
  return toFrontendEnvironmentScript(
    toInlineScriptJson(getFrontendEnvironmentVariables(options)),
  );
};

/*
 * Keep the cache policy beside the one serializer used by every frontend. A
 * pre-remediation env.js may contain a backend exporter credential, so merely
 * fixing the next response is insufficient if a browser or intermediary is
 * allowed to retain the old bytes. `private` is defence in depth for shared
 * caches; `no-store` is the controlling requirement. A page that carries the
 * script in its HTML is sent under the same policy (#12396).
 */
export const setFrontendEnvironmentCacheHeaders: (
  res: ExpressResponse,
) => void = (res: ExpressResponse): void => {
  Response.setNoCacheHeaders(res);
  res.setHeader("Cache-Control", FRONTEND_ENVIRONMENT_CACHE_CONTROL);
};

export const sendFrontendEnvironmentResponse: (
  req: ExpressRequest,
  res: ExpressResponse,
  options?: FrontendEnvironmentOptions | undefined,
) => void = (
  req: ExpressRequest,
  res: ExpressResponse,
  options?: FrontendEnvironmentOptions | undefined,
): void => {
  setFrontendEnvironmentCacheHeaders(res);
  Response.sendJavaScriptResponse(
    req,
    res,
    getFrontendEnvironmentScript(options),
  );
};
