import { describe, expect, test } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { DOMWindow, JSDOM, VirtualConsole } from "jsdom";
import path from "path";
import { COOKIE_CONSENT_STORAGE_KEY } from "../../../Types/Analytics/CookieConsent";

/*
 * WHAT MEASURES A DASHBOARD PAGE IS NOT TOLD WHICH RECORD IT SHOWS (#22183).
 *
 * A Dashboard page is titled with the name of the record it shows: a
 * customer's incident, the message of an exception their code threw. On
 * OneUptime Cloud, Google Analytics sends the page's title with every hit
 * unless it is given another, so it is told "OneUptime Dashboard" on all of
 * them. The page as the server writes it, its scripts run. PostHog:
 * Analytics.test.
 */

const FEATURE_SETS: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet",
);

// What the page told Google's tag, in order: gtag's calls.
function toldGoogle(
  featureSet: "Dashboard" | "Accounts",
  variables: Record<string, unknown>,
): Array<Array<unknown>> | undefined {
  const index: string = path.join(FEATURE_SETS, featureSet, "views/index.ejs");
  const html: string = ejs.render(fs.readFileSync(index, "utf8"), variables, {
    filename: index,
  });
  const page: JSDOM = new JSDOM(html, {
    url: "https://oneuptime.test/dashboard",
    runScripts: "dangerously",
    // What the page's other scripts say of jsdom is not under test.
    virtualConsole: new VirtualConsole(),
    beforeParse: (window: DOMWindow): void => {
      window.localStorage.setItem(COOKIE_CONSENT_STORAGE_KEY, "true");
    },
  });
  const calls: Array<ArrayLike<unknown>> | undefined = page.window["dataLayer"];

  return calls?.map((call: ArrayLike<unknown>): Array<unknown> => {
    return Array.from(call);
  });
}

function configOf(
  calls: Array<Array<unknown>> | undefined,
): Array<unknown> | undefined {
  return calls?.find((call: Array<unknown>): boolean => {
    return call[0] === "config";
  });
}

describe("Google Analytics on OneUptime Cloud", () => {
  test("is told every page of the Dashboard is called 'OneUptime Dashboard'", () => {
    const config: Array<unknown> | undefined = configOf(
      toldGoogle("Dashboard", { enableGoogleTagManager: true }),
    );

    expect(config).toHaveLength(3);
    expect(config![2]).toEqual({ page_title: "OneUptime Dashboard" });
  });

  test("sign-up's pages, which show no one's records, keep their own titles", () => {
    expect(
      configOf(toldGoogle("Accounts", { enableGoogleTagManager: true })),
    ).toHaveLength(2);
  });

  test("a self-hosted Dashboard has no Google tag to tell", () => {
    expect(
      toldGoogle("Dashboard", { enableGoogleTagManager: false }),
    ).toBeUndefined();
  });
});
