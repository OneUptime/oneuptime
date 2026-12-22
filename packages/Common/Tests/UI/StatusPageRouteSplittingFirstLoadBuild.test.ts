import { beforeAll, describe, expect, test } from "@jest/globals";
import path from "path";
import {
  buildFirstLoad,
  FirstLoadBuild,
  inputsUnder,
} from "../Helpers/FirstLoadBuild";

const COMMON_ROOT: string = path.resolve(__dirname, "..", "..");
const STATUS_PAGE_ROOT: string = path.resolve(
  COMMON_ROOT,
  "..",
  "App",
  "FeatureSet",
  "StatusPage",
);

/*
 * StatusPage route-level code splitting (#11751):
 *
 * Visitors landing on a public status page Overview must not download the
 * Account/SSO auth pages or Subscribe forms upfront. App.tsx imports each
 * route via its own dynamic import() instead of a single AllPages barrel.
 */
let appBuild: FirstLoadBuild | null = null;
let overviewBuild: FirstLoadBuild | null = null;

beforeAll(() => {
  appBuild = buildFirstLoad({
    entryLines: [
      `export { default as StatusPageApp } from ${JSON.stringify(
        path.join(STATUS_PAGE_ROOT, "src/App"),
      )};`,
    ],
    serviceName: "StatusPage",
    publicPath: "/status-page/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [
      path.join(STATUS_PAGE_ROOT, "node_modules"),
      path.join(COMMON_ROOT, "node_modules"),
    ],
    frontendOnlyPackages: ["i18next-browser-languagedetector"],
  });

  overviewBuild = buildFirstLoad({
    entryLines: [
      `export { default as StatusPageOverview } from ${JSON.stringify(
        path.join(STATUS_PAGE_ROOT, "src/Pages/Overview/Overview"),
      )};`,
    ],
    serviceName: "StatusPage",
    publicPath: "/status-page/dist/",
    additionalAlias: { Common: COMMON_ROOT },
    nodePaths: [
      path.join(STATUS_PAGE_ROOT, "node_modules"),
      path.join(COMMON_ROOT, "node_modules"),
    ],
    frontendOnlyPackages: ["i18next-browser-languagedetector"],
  });
}, 300000);

describe("StatusPage route-level code splitting", () => {
  test("App.tsx splits routes into separate lazy chunks and does not bundle AllPages", () => {
    expect(
      inputsUnder(
        [...appBuild!.firstLoad, ...appBuild!.loadedLater],
        "StatusPage/src/Pages/AllPages.tsx",
      ),
    ).toEqual([]);
    expect(appBuild!.laterFiles).toBeGreaterThanOrEqual(20);
  });

  test.each([
    ["Overview", "StatusPage/src/Pages/Overview/Overview.tsx"],
    ["Login", "StatusPage/src/Pages/Accounts/Login.tsx"],
    ["SSO", "StatusPage/src/Pages/Accounts/SSO.tsx"],
    ["ResetPassword", "StatusPage/src/Pages/Accounts/ResetPassword.tsx"],
    ["MagicLink", "StatusPage/src/Pages/Accounts/MagicLink.tsx"],
    ["EmailSubscribe", "StatusPage/src/Pages/Subscribe/EmailSubscribe.tsx"],
    ["SmsSubscribe", "StatusPage/src/Pages/Subscribe/SmsSubscribe.tsx"],
    ["SlackSubscribe", "StatusPage/src/Pages/Subscribe/SlackSubscribe.tsx"],
    ["WebhookSubscribe", "StatusPage/src/Pages/Subscribe/WebhookSubscribe.tsx"],
    ["IncidentList", "StatusPage/src/Pages/Incidents/List.tsx"],
    ["AnnouncementList", "StatusPage/src/Pages/Announcement/List.tsx"],
    ["ScheduledEventList", "StatusPage/src/Pages/ScheduledEvent/List.tsx"],
  ])(
    "keeps %s out of App firstLoad and in a split chunk",
    (_name: string, file: string) => {
      expect(inputsUnder(appBuild!.firstLoad, file)).toEqual([]);
      expect(inputsUnder(appBuild!.loadedLater, file).length).toBe(1);
    },
  );

  test("Overview chunk does not pull in Account auth or Subscribe routes", () => {
    expect(
      inputsUnder(
        overviewBuild!.firstLoad,
        "StatusPage/src/Pages/Overview/Overview.tsx",
      ).length,
    ).toBe(1);

    for (const file of [
      "StatusPage/src/Pages/Accounts/Login.tsx",
      "StatusPage/src/Pages/Accounts/SSO.tsx",
      "StatusPage/src/Pages/Accounts/ResetPassword.tsx",
      "StatusPage/src/Pages/Accounts/MagicLink.tsx",
      "StatusPage/src/Pages/Subscribe/EmailSubscribe.tsx",
      "StatusPage/src/Pages/Subscribe/SmsSubscribe.tsx",
      "StatusPage/src/Pages/Subscribe/ManageLinkRequestPage.tsx",
    ]) {
      expect(inputsUnder(overviewBuild!.firstLoad, file)).toEqual([]);
    }
  });
});
