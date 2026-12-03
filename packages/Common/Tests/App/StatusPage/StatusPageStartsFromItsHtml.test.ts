/**
 * A STATUS PAGE STARTS FROM ITS HTML (#12396): the real index.ejs, rendered
 * with what the combined App server hands it, and run in a browser-like
 * window.
 *
 * The page used to wait, before its scripts could run, on its env.js - a
 * script in its <head> that no browser or cache may keep, so every view
 * asked the App for it - and the app, once running, asked the API which page
 * its address is before it could ask for anything else. The server that
 * renders the page already has both: it writes the environment into the
 * page, and the page the address is (Types/StatusPage/StatusPageBootstrap).
 * A server that writes neither - a standalone status page server - gets the
 * page as it always was.
 *
 * The public dashboard's page carries its environment the same way.
 */

import {
  FRONTEND_ENVIRONMENT_VIEW_VARIABLE,
  getInlineFrontendEnvironmentScript,
} from "../../../Server/Utils/FrontendEnvironment";
import {
  getStatusPageBootstrapScriptJson,
  STATUS_PAGE_BOOTSTRAP_GLOBAL,
  STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE,
} from "../../../Types/StatusPage/StatusPageBootstrap";
import { JSONObject } from "../../../Types/JSON";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import ejs from "ejs";
import fs from "fs";
import { JSDOM } from "jsdom";
import path from "path";

const FEATURE_SET: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
);

const STATUS_PAGE_TEMPLATE: string = path.join(
  FEATURE_SET,
  "StatusPage",
  "views",
  "index.ejs",
);

const PUBLIC_DASHBOARD_TEMPLATE: string = path.join(
  FEATURE_SET,
  "PublicDashboard",
  "views",
  "index.ejs",
);

const PAGE_ID: string = "5c000000-0000-4000-8000-000000000001";
const DOMAIN: string = "status.acme.example";

/*
 * A value a frontend's environment carries, and so the page: one an
 * operator writes, and none may end the <script> it is written into.
 */
const CNAME_VARIABLE: string = "STATUS_PAGE_CNAME_RECORD";
const HOSTILE_VALUE: string =
  "</script><script>window.ranOther = true</script><!--";

let cnameBefore: string | undefined;

beforeEach(() => {
  cnameBefore = process.env[CNAME_VARIABLE];
  process.env[CNAME_VARIABLE] = HOSTILE_VALUE;
});

afterEach(() => {
  if (cnameBefore === undefined) {
    delete process.env[CNAME_VARIABLE];
  } else {
    process.env[CNAME_VARIABLE] = cnameBefore;
  }
});

const render: (template: string, variables: JSONObject) => string = (
  template: string,
  variables: JSONObject,
): string => {
  return ejs.render(
    fs.readFileSync(template, "utf8"),
    { title: "Acme Status", ...variables },
    { filename: template },
  );
};

/*
 * What the combined App server hands the status page's template on its
 * domain: for a page anyone may read, unless told otherwise.
 */
const statusPageVariables: (options?: {
  isOpenToEveryone?: boolean | undefined;
}) => JSONObject = (options?: {
  isOpenToEveryone?: boolean | undefined;
}): JSONObject => {
  return {
    [FRONTEND_ENVIRONMENT_VIEW_VARIABLE]: getInlineFrontendEnvironmentScript({
      frontend: "/status-page",
    }),
    [STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE]: getStatusPageBootstrapScriptJson({
      statusPageId: PAGE_ID,
      host: DOMAIN,
      isOpenToEveryone: options?.isOpenToEveryone ?? true,
    }),
  };
};

const open: (html: string) => JSDOM = (html: string): JSDOM => {
  return new JSDOM(html, {
    url: `https://${DOMAIN}/`,
    runScripts: "dangerously",
    beforeParse: (pageWindow: JSDOM["window"]): void => {
      (pageWindow as unknown as { tailwind: JSONObject }).tailwind = {
        config: {},
      };
    },
  });
};

const pageGlobal: (page: JSDOM, name: string) => unknown = (
  page: JSDOM,
  name: string,
): unknown => {
  const value: unknown = (page.window as unknown as Record<string, unknown>)[
    name
  ];

  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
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

describe("the status page, as the combined App server renders it", () => {
  it("carries the app's environment: no env.js to wait on", () => {
    const page: JSDOM = open(
      render(STATUS_PAGE_TEMPLATE, statusPageVariables()),
    );

    expect(envScripts(page)).toEqual([]);

    const env: JSONObject = pageGlobal(page, "process") as JSONObject;

    expect((env["env"] as JSONObject)["IS_ENTERPRISE_EDITION"]).toMatch(
      /^(true|false)$/,
    );
  });

  it("carries the page its address is, for the app to start from", () => {
    const page: JSDOM = open(
      render(STATUS_PAGE_TEMPLATE, statusPageVariables()),
    );

    expect(pageGlobal(page, STATUS_PAGE_BOOTSTRAP_GLOBAL)).toEqual({
      statusPageId: PAGE_ID,
      host: DOMAIN,
      isOpenToEveryone: true,
    });
  });

  it("says whether anyone may read the page, as the server found it", () => {
    const page: JSDOM = open(
      render(
        STATUS_PAGE_TEMPLATE,
        statusPageVariables({ isOpenToEveryone: false }),
      ),
    );

    expect(pageGlobal(page, STATUS_PAGE_BOOTSTRAP_GLOBAL)).toEqual({
      statusPageId: PAGE_ID,
      host: DOMAIN,
      isOpenToEveryone: false,
    });
  });

  it("an environment value cannot end its script: it is read whole, and runs nothing", () => {
    const page: JSDOM = open(
      render(STATUS_PAGE_TEMPLATE, statusPageVariables()),
    );

    const env: JSONObject = (pageGlobal(page, "process") as JSONObject)[
      "env"
    ] as JSONObject;

    expect(env[CNAME_VARIABLE]).toBe(HOSTILE_VALUE);
    expect(pageGlobal(page, "ranOther")).toBeUndefined();
    // The page's own scripts after it still ran: the bootstrap is there.
    expect(pageGlobal(page, STATUS_PAGE_BOOTSTRAP_GLOBAL)).toBeDefined();
  });

  it("writes both where env.js was: after the sign-in code is scrubbed, before the app's bundle", () => {
    const html: string = render(STATUS_PAGE_TEMPLATE, statusPageVariables());

    const scrub: number = html.indexOf('searchParams.delete("loginCode")');
    const environment: number = html.indexOf("window.process.env =");
    const bootstrap: number = html.indexOf(
      `window.${STATUS_PAGE_BOOTSTRAP_GLOBAL} =`,
    );
    const bundle: number = html.indexOf(
      '<script type="module" src="/status-page/dist/Index.js"></script>',
    );

    expect(scrub).toBeGreaterThan(-1);
    expect(environment).toBeGreaterThan(scrub);
    expect(bootstrap).toBeGreaterThan(environment);
    expect(bundle).toBeGreaterThan(bootstrap);
  });
});

describe("the status page, rendered without them", () => {
  it("loads env.js and names no page, as it always did (a standalone server)", () => {
    const html: string = render(STATUS_PAGE_TEMPLATE, {});
    const page: JSDOM = open(html);

    expect(envScripts(page)).toEqual(["/status-page/env.js"]);
    expect(html).not.toContain(STATUS_PAGE_BOOTSTRAP_GLOBAL);
    expect(pageGlobal(page, STATUS_PAGE_BOOTSTRAP_GLOBAL)).toBeUndefined();
  });

  it("names no page where the server found none: a preview link, or no page at this address", () => {
    const html: string = render(STATUS_PAGE_TEMPLATE, {
      [FRONTEND_ENVIRONMENT_VIEW_VARIABLE]: getInlineFrontendEnvironmentScript({
        frontend: "/status-page",
      }),
      [STATUS_PAGE_BOOTSTRAP_VIEW_VARIABLE]: null,
    });
    const page: JSDOM = open(html);

    expect(envScripts(page)).toEqual([]);
    expect(html).not.toContain(STATUS_PAGE_BOOTSTRAP_GLOBAL);
  });
});

describe("the public dashboard", () => {
  it("carries its environment as the combined App server renders it", () => {
    const page: JSDOM = open(
      render(PUBLIC_DASHBOARD_TEMPLATE, {
        [FRONTEND_ENVIRONMENT_VIEW_VARIABLE]:
          getInlineFrontendEnvironmentScript({
            frontend: "/public-dashboard",
          }),
      }),
    );

    expect(envScripts(page)).toEqual([]);

    const env: JSONObject = (pageGlobal(page, "process") as JSONObject)[
      "env"
    ] as JSONObject;

    expect(env[CNAME_VARIABLE]).toBe(HOSTILE_VALUE);
    expect(pageGlobal(page, "ranOther")).toBeUndefined();
  });

  it("loads env.js where nothing was written", () => {
    const page: JSDOM = open(render(PUBLIC_DASHBOARD_TEMPLATE, {}));

    expect(envScripts(page)).toEqual(["/public-dashboard/env.js"]);
  });
});
