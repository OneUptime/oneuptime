/**
 * THE SIGN-IN PAGES CARRY THEIR ENVIRONMENT (#12396): the sign-in app's real
 * index.ejs, rendered with what the combined App server hands it, and run in
 * a browser-like window.
 *
 * The page waited, before its scripts could run, on /accounts/env.js: a
 * script in its <head> that no browser or cache may keep, so every view
 * asked the App for it. The server that renders the page builds the same
 * script - with where the server sends its people for help, which the
 * sign-in pages' env.js carries (Types/HelpAndSupport/HelpAndSupport) while
 * the Enterprise Edition's Help and Support is active, and never on the
 * Community Edition (#13153) - and writes it into the page. The page of a
 * form on its owner's domain is this template too, and carries it the same
 * way. A server that writes nothing - a standalone sign-in server - gets the
 * page as it always was.
 *
 * The servers' half is App/Tests/Accounts/
 * SignInPagesCarryTheirEnvironment.test.ts.
 */

import { getInlineFrontendEnvironmentScript } from "../../../Server/Utils/FrontendEnvironment";
import {
  getDefaultHelpAndSupportSettings,
  HELP_AND_SUPPORT_ENVIRONMENT_KEY,
  HelpAndSupportSettings,
  HelpChoice,
  HelpItem,
  toHelpAndSupportEnvironmentValue,
} from "../../../Types/HelpAndSupport/HelpAndSupport";
import { JSONObject } from "../../../Types/JSON";
import {
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "../../Server/Enterprise/FakeEnterpriseModule";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { JSDOM } from "jsdom";
import path from "path";

const TEMPLATE: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "Accounts",
  "views",
  "index.ejs",
);

// Where this server sends its people for help: off OneUptime's default.
const HELP_AND_SUPPORT: HelpAndSupportSettings = {
  ...getDefaultHelpAndSupportSettings(),
  [HelpItem.SupportEmail]: {
    choice: HelpChoice.Email,
    value: "help@acme.example",
  },
};

/*
 * A value a frontend's environment carries, and so the page: one an
 * operator writes, and none may end the <script> it is written into.
 */
const OPERATOR_VARIABLE: string = "STATUS_PAGE_CNAME_RECORD";
const HOSTILE_VALUE: string =
  "</script><script>window.ranOther = true</script><!--";

let valueBefore: string | undefined;

beforeEach(() => {
  // The Enterprise Edition, on a license that covers Help and Support.
  installFakeEnterpriseModule();
  valueBefore = process.env[OPERATOR_VARIABLE];
  process.env[OPERATOR_VARIABLE] = HOSTILE_VALUE;
});

afterEach(() => {
  uninstallEnterpriseModule();
  if (valueBefore === undefined) {
    delete process.env[OPERATOR_VARIABLE];
  } else {
    process.env[OPERATOR_VARIABLE] = valueBefore;
  }
});

// What the combined App server hands the template: the sign-in app's env.js.
const environmentVariables: () => JSONObject = (): JSONObject => {
  return {
    frontendEnvironmentScript: getInlineFrontendEnvironmentScript({
      frontend: "/accounts",
      helpAndSupport: HELP_AND_SUPPORT,
    }),
  };
};

const render: (variables: JSONObject) => string = (
  variables: JSONObject,
): string => {
  return ejs.render(fs.readFileSync(TEMPLATE, "utf8"), variables, {
    filename: TEMPLATE,
  });
};

const open: (html: string, url: string) => JSDOM = (
  html: string,
  url: string,
): JSDOM => {
  return new JSDOM(html, {
    url: url,
    runScripts: "dangerously",
    beforeParse: (pageWindow: JSDOM["window"]): void => {
      (pageWindow as unknown as { tailwind: JSONObject }).tailwind = {
        config: {},
      };
    },
  });
};

const pageEnvironment: (page: JSDOM) => JSONObject = (
  page: JSDOM,
): JSONObject => {
  const pageProcess: { env?: JSONObject } | undefined = (
    page.window as unknown as { process?: { env?: JSONObject } }
  ).process;

  return JSON.parse(JSON.stringify(pageProcess?.env || {})) as JSONObject;
};

const envScripts: (page: JSDOM) => Array<string> = (
  page: JSDOM,
): Array<string> => {
  return Array.from(
    page.window.document.querySelectorAll('script[src$="/env.js"]'),
  ).map((script: Element): string => {
    return script.getAttribute("src") || "";
  });
};

describe("the sign-in pages, as the combined App server renders them", () => {
  it("carry the app's environment: no env.js to wait on", () => {
    const page: JSDOM = open(
      render(environmentVariables()),
      "https://oneuptime.example/accounts/login",
    );

    expect(envScripts(page)).toEqual([]);
    expect(pageEnvironment(page)["IS_ENTERPRISE_EDITION"]).toMatch(
      /^(true|false)$/,
    );
  });

  it("with where this server sends its people for help, as their env.js has it", () => {
    const page: JSDOM = open(
      render(environmentVariables()),
      "https://oneuptime.example/accounts/login",
    );

    expect(pageEnvironment(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY]).toBe(
      toHelpAndSupportEnvironmentValue(HELP_AND_SUPPORT),
    );
  });

  it("on the Community Edition, without it, as their env.js is: OneUptime's own help", () => {
    uninstallEnterpriseModule();

    const page: JSDOM = open(
      render(environmentVariables()),
      "https://oneuptime.example/accounts/login",
    );

    expect(envScripts(page)).toEqual([]);
    expect(
      pageEnvironment(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY],
    ).toBeUndefined();
  });

  it("an environment value cannot end its script: it is read whole, and runs nothing", () => {
    const page: JSDOM = open(
      render(environmentVariables()),
      "https://oneuptime.example/accounts/login",
    );

    expect(pageEnvironment(page)[OPERATOR_VARIABLE]).toBe(HOSTILE_VALUE);
    expect(
      (page.window as unknown as { ranOther?: boolean }).ranOther,
    ).toBeUndefined();
    // The page's own scripts after it still ran: Tailwind was configured.
    expect(
      (page.window as unknown as { tailwind: { config: JSONObject } }).tailwind
        .config["darkMode"],
    ).toBe("class");
  });

  it("is written where env.js was: after the address bar's token is put away and the theme is drawn, before the app's bundle", () => {
    const html: string = render(environmentVariables());

    const tokenPutAway: number = html.indexOf(
      'var STORAGE_KEY = "oneuptime-sensitive-url-token"',
    );
    const theme: number = html.indexOf(
      'var storageKey = "oneuptime-dashboard-theme"',
    );
    const environment: number = html.indexOf("window.process.env =");
    const bundle: number = html.indexOf(
      '<script type="module" src="/accounts/dist/Index.js"></script>',
    );

    expect(tokenPutAway).toBeGreaterThan(-1);
    expect(theme).toBeGreaterThan(tokenPutAway);
    expect(environment).toBeGreaterThan(theme);
    expect(bundle).toBeGreaterThan(environment);
    // The first script the page loads from a file comes after it all.
    expect(html.search(/<script\b[^>]*\bsrc=/)).toBeGreaterThan(environment);
  });
});

describe("a form on its owner's domain", () => {
  it("carries the sign-in app's environment the same way", () => {
    const page: JSDOM = open(
      render({
        isFormDomainPage: true,
        formDomainPageTitle: "Report a Problem",
        enableGoogleTagManager: false,
        ...environmentVariables(),
      }),
      "https://report.acme.example/",
    );

    expect(envScripts(page)).toEqual([]);
    expect(pageEnvironment(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY]).toBe(
      toHelpAndSupportEnvironmentValue(HELP_AND_SUPPORT),
    );
    expect(
      page.window.document.querySelector('meta[name="oneuptime-form-domain"]'),
    ).not.toBeNull();
  });

  it("loads env.js where the server wrote none", () => {
    const page: JSDOM = open(
      render({
        isFormDomainPage: true,
        formDomainPageTitle: "Report a Problem",
        frontendEnvironmentScript: null,
      }),
      "https://report.acme.example/",
    );

    expect(envScripts(page)).toEqual(["/accounts/env.js"]);
  });
});

describe("the sign-in pages, rendered without it", () => {
  it("load env.js, as they always did (a standalone server)", () => {
    const html: string = render({});
    const page: JSDOM = open(html, "https://oneuptime.example/accounts/login");

    expect(envScripts(page)).toEqual(["/accounts/env.js"]);
    expect(html).not.toContain("window.process.env =");
  });
});
