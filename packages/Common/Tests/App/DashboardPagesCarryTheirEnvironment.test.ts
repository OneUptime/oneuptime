/**
 * THE DASHBOARD AND THE ADMIN DASHBOARD CARRY THEIR ENVIRONMENT (#12423):
 * each one's real index.ejs, rendered with what the combined App server
 * hands it, and run in a browser-like window.
 *
 * Each page waited, before its scripts could run, on its env.js: a script
 * in its <head> that no browser or cache may keep, so every view asked the
 * App for it. The server that renders the page builds the same script - the
 * Dashboard's with where the server sends its people for help, as its env.js
 * carries it (Types/HelpAndSupport/HelpAndSupport) while the Enterprise
 * Edition's Help and Support is active, and never on the Community Edition
 * (#13153) - and writes it into the page, as the sign-in pages, status pages
 * and public dashboards do (#12396).
 * A server that writes nothing - a standalone frontend server - gets the
 * page as it always was.
 *
 * The servers' half is App/Tests/FeatureSet/
 * DashboardPagesCarryTheirEnvironment.test.ts.
 */

import { getInlineFrontendEnvironmentScript } from "../../Server/Utils/FrontendEnvironment";
import {
  getDefaultHelpAndSupportSettings,
  HELP_AND_SUPPORT_ENVIRONMENT_KEY,
  HelpAndSupportSettings,
  HelpChoice,
  HelpItem,
  toHelpAndSupportEnvironmentValue,
} from "../../Types/HelpAndSupport/HelpAndSupport";
import { JSONObject } from "../../Types/JSON";
import {
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "../Server/Enterprise/FakeEnterpriseModule";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { JSDOM } from "jsdom";
import path from "path";

interface Frontend {
  name: string;
  // Its folder in App/FeatureSet.
  folder: string;
  // Where its routes are, and its env.js.
  routePrefix: string;
  // An address of one of its pages.
  url: string;
}

const FRONTENDS: Array<Frontend> = [
  {
    name: "the Dashboard",
    folder: "Dashboard",
    routePrefix: "/dashboard",
    url: "https://oneuptime.example/dashboard/5e000000-0000-4000-8000-000000012423/home",
  },
  {
    name: "the Admin Dashboard",
    folder: "AdminDashboard",
    routePrefix: "/admin",
    url: "https://oneuptime.example/admin/users",
  },
];

const templateOf: (frontend: Frontend) => string = (
  frontend: Frontend,
): string => {
  return path.join(
    __dirname,
    "..",
    "..",
    "..",
    "App",
    "FeatureSet",
    frontend.folder,
    "views",
    "index.ejs",
  );
};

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

/*
 * What the combined App server hands the template: the frontend's env.js,
 * built as its route builds it.
 */
const environmentVariables: (frontend: Frontend) => JSONObject = (
  frontend: Frontend,
): JSONObject => {
  return {
    frontendEnvironmentScript: getInlineFrontendEnvironmentScript({
      frontend: frontend.routePrefix,
      helpAndSupport: HELP_AND_SUPPORT,
    }),
  };
};

const render: (frontend: Frontend, variables: JSONObject) => string = (
  frontend: Frontend,
  variables: JSONObject,
): string => {
  const template: string = templateOf(frontend);

  return ejs.render(fs.readFileSync(template, "utf8"), variables, {
    filename: template,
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

describe.each(FRONTENDS)(
  "$name, as the combined App server renders it",
  (frontend: Frontend) => {
    it("carries the app's environment: no env.js to wait on", () => {
      const page: JSDOM = open(
        render(frontend, environmentVariables(frontend)),
        frontend.url,
      );

      expect(envScripts(page)).toEqual([]);
      expect(pageEnvironment(page)["IS_ENTERPRISE_EDITION"]).toMatch(
        /^(true|false)$/,
      );
    });

    it("an environment value cannot end its script: it is read whole, and runs nothing", () => {
      const page: JSDOM = open(
        render(frontend, environmentVariables(frontend)),
        frontend.url,
      );

      expect(pageEnvironment(page)[OPERATOR_VARIABLE]).toBe(HOSTILE_VALUE);
      expect(
        (page.window as unknown as { ranOther?: boolean }).ranOther,
      ).toBeUndefined();
      // The page's own scripts after it still ran: Tailwind was configured.
      expect(
        (page.window as unknown as { tailwind: { config: JSONObject } })
          .tailwind.config["darkMode"],
      ).toBe("class");
    });

    it("is written where env.js was: after the theme is drawn, before the app's bundle, which reads it", () => {
      const html: string = render(frontend, environmentVariables(frontend));

      const theme: number = html.indexOf(
        'var storageKey = "oneuptime-dashboard-theme"',
      );
      const environment: number = html.indexOf("window.process.env =");
      const bundle: number = html.indexOf(
        `<script type="module" src="${frontend.routePrefix}/dist/Index.js"></script>`,
      );

      expect(theme).toBeGreaterThan(-1);
      expect(environment).toBeGreaterThan(theme);
      expect(bundle).toBeGreaterThan(environment);
    });

    it("loads env.js where the server wrote none (a standalone server), as it always did", () => {
      const html: string = render(frontend, {});
      const page: JSDOM = open(html, frontend.url);

      expect(envScripts(page)).toEqual([`${frontend.routePrefix}/env.js`]);
      expect(html).not.toContain("window.process.env =");
    });

    it("loads env.js where the server wrote an empty one", () => {
      const page: JSDOM = open(
        render(frontend, { frontendEnvironmentScript: null }),
        frontend.url,
      );

      expect(envScripts(page)).toEqual([`${frontend.routePrefix}/env.js`]);
    });
  },
);

describe("where this server sends its people for help", () => {
  it("the Dashboard carries, as its env.js does", () => {
    const page: JSDOM = open(
      render(FRONTENDS[0]!, environmentVariables(FRONTENDS[0]!)),
      FRONTENDS[0]!.url,
    );

    expect(pageEnvironment(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY]).toBe(
      toHelpAndSupportEnvironmentValue(HELP_AND_SUPPORT),
    );
  });

  it("the Dashboard on the Community Edition does not, as its env.js does not: OneUptime's own help", () => {
    uninstallEnterpriseModule();

    const page: JSDOM = open(
      render(FRONTENDS[0]!, environmentVariables(FRONTENDS[0]!)),
      FRONTENDS[0]!.url,
    );

    expect(envScripts(page)).toEqual([]);
    expect(
      pageEnvironment(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY],
    ).toBeUndefined();
  });

  it("the Admin Dashboard never does, as its env.js never did", () => {
    const page: JSDOM = open(
      render(FRONTENDS[1]!, environmentVariables(FRONTENDS[1]!)),
      FRONTENDS[1]!.url,
    );

    expect(
      pageEnvironment(page)[HELP_AND_SUPPORT_ENVIRONMENT_KEY],
    ).toBeUndefined();
  });
});
