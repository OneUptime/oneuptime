import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import StatusPageFormsCopy from "../../FeatureSet/Dashboard/src/Components/StatusPage/StatusPageFormsCopy";

const APP_DIR: string = path.join(__dirname, "..", "..");
const STATUS_PAGE_SRC: string = path.join(
  APP_DIR,
  "FeatureSet",
  "StatusPage",
  "src",
);
const DASHBOARD_LOCALES_DIR: string = path.join(
  APP_DIR,
  "FeatureSet",
  "Dashboard",
  "src",
  "Locales",
);
const STATUS_PAGE_LOCALES_DIR: string = path.join(STATUS_PAGE_SRC, "Locales");

const PLACEHOLDER: RegExp = /\{\{[^}]+\}\}/g;

const read: (baseDir: string, relative: string) => string = (
  baseDir: string,
  relative: string,
): string => {
  return fs.readFileSync(path.join(baseDir, relative), "utf8");
};

const placeholders: (text: string) => Array<string> = (
  text: string,
): Array<string> => {
  return (text.match(PLACEHOLDER) || []).sort();
};

describe("Status Page Forms wiring and i18n", () => {
  test("StatusPage routes, NavBar, MasterPage, and lazy App.tsx wire the Requests tab", () => {
    const pageMap: string = read(STATUS_PAGE_SRC, "Utils/PageMap.ts");
    const routeMap: string = read(STATUS_PAGE_SRC, "Utils/RouteMap.ts");
    const navBar: string = read(
      STATUS_PAGE_SRC,
      "Components/NavBar/NavBar.tsx",
    );
    const masterPage: string = read(
      STATUS_PAGE_SRC,
      "Components/MasterPage/MasterPage.tsx",
    );
    const appTsx: string = read(STATUS_PAGE_SRC, "App.tsx");

    expect(pageMap).toContain('REQUESTS = "REQUESTS"');
    expect(pageMap).toContain('PREVIEW_REQUESTS = "PREVIEW_REQUESTS"');
    expect(routeMap).toContain("[PageMap.REQUESTS]: new Route(`/requests`)");
    expect(routeMap).toContain("[PageMap.PREVIEW_REQUESTS]: new Route(");
    expect(navBar).toContain("props.hasForms");
    expect(navBar).toContain('t("nav.requests")');
    expect(masterPage).toContain('masterPageData?.["hasForms"] === true');
    expect(appTsx).toContain('import("./Pages/Requests/Requests")');
    expect(appTsx).toContain("RouteMap[PageMap.REQUESTS]");
    expect(appTsx).toContain("RouteMap[PageMap.PREVIEW_REQUESTS]");
  });

  test("StatusPage Requests page strips deep-link tokens and checks StatusPage login", () => {
    const requestsTsx: string = read(
      STATUS_PAGE_SRC,
      "Pages/Requests/Requests.tsx",
    );
    const utilsTs: string = read(STATUS_PAGE_SRC, "Utils/StatusPageForms.ts");

    expect(requestsTsx).toContain("takeStatusPageRequestDeepLink");
    expect(requestsTsx).toContain("StatusPageUtil.checkIfUserHasLoggedIn()");
    expect(utilsTs).toContain("window.history.replaceState");
    expect(utilsTs).toContain("STATUS_PAGE_FORM_FOLLOW_UP_PARAMETER");
  });

  test("all 18 StatusPage locales carry nav.requests and every requests.* key used by Requests.tsx with matching placeholders", () => {
    const requestsTsx: string = read(
      STATUS_PAGE_SRC,
      "Pages/Requests/Requests.tsx",
    );
    const usedKeys: Array<string> = Array.from(
      new Set(
        Array.from(
          requestsTsx.matchAll(/\bt\(\s*"requests\.([A-Za-z0-9_]+)"/g),
        ).map((match: RegExpMatchArray): string => {
          return match[1]!;
        }),
      ),
    ).sort();

    const localeFiles: Array<string> = fs
      .readdirSync(STATUS_PAGE_LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .sort();

    expect(localeFiles).toHaveLength(18);

    const enLocale: Record<string, unknown> = JSON.parse(
      fs.readFileSync(path.join(STATUS_PAGE_LOCALES_DIR, "en.json"), "utf8"),
    ) as Record<string, unknown>;
    const enRequests: Record<string, string> = enLocale["requests"] as Record<
      string,
      string
    >;

    expect(Object.keys(enRequests).sort()).toEqual(usedKeys);

    for (const file of localeFiles) {
      const locale: Record<string, unknown> = JSON.parse(
        fs.readFileSync(path.join(STATUS_PAGE_LOCALES_DIR, file), "utf8"),
      ) as Record<string, unknown>;
      const nav: Record<string, string> = locale["nav"] as Record<
        string,
        string
      >;
      const requests: Record<string, string> = locale["requests"] as Record<
        string,
        string
      >;

      expect(typeof nav["requests"]).toBe("string");
      expect(nav["requests"]!.trim().length).toBeGreaterThan(0);
      expect(Object.keys(requests)).toEqual(Object.keys(enRequests));

      for (const key of usedKeys) {
        expect(typeof requests[key]).toBe("string");
        expect(requests[key]!.trim().length).toBeGreaterThan(0);
        expect(placeholders(requests[key]!)).toEqual(
          placeholders(enRequests[key]!),
        );
      }
    }
  });

  test("all 18 Dashboard locales carry every StatusPageFormsCopy string translated", () => {
    const copyStrings: Array<string> = Object.values(StatusPageFormsCopy);
    const localeFiles: Array<string> = fs
      .readdirSync(DASHBOARD_LOCALES_DIR)
      .filter((file: string): boolean => {
        return file.endsWith(".json");
      })
      .sort();

    expect(localeFiles).toHaveLength(18);

    for (const file of localeFiles) {
      const locale: Record<string, string> = JSON.parse(
        fs.readFileSync(path.join(DASHBOARD_LOCALES_DIR, file), "utf8"),
      ) as Record<string, string>;

      for (const text of copyStrings) {
        expect(typeof locale[text]).toBe("string");
        expect(locale[text]!.trim().length).toBeGreaterThan(0);

        if (file !== "en.json" && text !== "Forms") {
          expect(locale[text]).not.toBe(text);
        }
      }
    }
  });
});
