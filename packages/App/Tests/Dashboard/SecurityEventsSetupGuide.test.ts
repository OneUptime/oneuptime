import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import nodePath from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";

/*
 * The Security Events setup guide is the page that tells a customer how to
 * get SIEM signals into OneUptime, and everything it teaches is a copy of
 * something that lives somewhere else in the repo:
 *
 *  - the ingest path is declared in the Telemetry API router,
 *  - the auth header is read by the telemetry ingest middleware,
 *  - the `?format=` dialects are the aliases SecurityEventNormalizer
 *    accepts,
 *  - and reaching the page at all takes six hand-written wirings (PageMap
 *    key, SecurityEventsRoutePath entry, absolute RouteMap Route, a
 *    PageRoute in SecurityEventsRoutes.tsx, a side-menu item, a breadcrumb).
 *
 * Every one of those fails silently. A renamed route leaves the menu link
 * pointing at the wrong page or the breadcrumb trail empty; a changed
 * ingest path or a mistyped dialect leaves the guide confidently printing
 * a curl command that 404s or an event that is normalized as generic JSON.
 * Nothing about either looks wrong on screen, which is why they are pinned
 * here rather than left to review.
 *
 * Same deferred-import + browser-stub shape as
 * App/Tests/Dashboard/SessionReplayRoutes.test.ts: Common/UI/Config reads
 * `window` at module load and RouteMap pulls it in transitively.
 * The .tsx sources are read as text rather than imported, because react is
 * a Dashboard dependency that App's own install never provides.
 */

type RouteMapModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/RouteMap");
type PageMapModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/PageMap");
type RouteParamsModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/RouteParams");
type Route = InstanceType<(typeof import("Common/Types/API/Route"))["default"]>;
type Link = import("Common/Types/Link").default;
type SecurityEventFormat =
  import("Common/Types/SecurityEvent/SecurityEventFormat").default;
type NormalizedSecurityEvent =
  import("Common/Types/SecurityEvent/NormalizedSecurityEvent").default;
type JSONObject = import("Common/Types/JSON").JSONObject;
type SecurityEventNormalizerClass =
  typeof import("Common/Utils/SecurityEvent/SecurityEventNormalizer").default;

let RouteMap: RouteMapModule["default"];
let RouteUtil: RouteMapModule["RouteUtil"];
let SecurityEventsRoutePath: RouteMapModule["SecurityEventsRoutePath"];
let PageMap: PageMapModule["default"];
let RouteParams: RouteParamsModule["default"];
let getSecurityEventsBreadcrumbs: (path: string) => Array<Link> | undefined;
let SecurityEventNormalizer: SecurityEventNormalizerClass;
let parseFormat: (value: string) => SecurityEventFormat | null;
let setNavigationLocation: (pathname: string) => void;

/*
 * Read as constants rather than inline literals: eslint's wrap-regex wants
 * an inline regex parenthesised and prettier wants the parentheses gone,
 * and the two rules fight forever over the same line.
 */
const INGEST_ROUTE_PATTERN: RegExp =
  /\.route\(\s*"(\/security-events\/v1\/ingest)"/;
const SAMPLE_PATTERN: RegExp = /format: "([^"]*)",\s*body: `([\s\S]*?)`,/g;
const DIALECT_PATTERN: RegExp = /\?format=([a-z-]+)/g;
// A run of spaces and line breaks, read as one space.
const WHITESPACE_RUN: RegExp = /\s+/g;

const DASHBOARD_SRC: string = nodePath.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

function readDashboardSource(...relativeParts: Array<string>): string {
  return fs.readFileSync(
    nodePath.join(DASHBOARD_SRC, ...relativeParts),
    "utf8",
  );
}

const setupGuideSource: string = readDashboardSource(
  "Components",
  "SecurityEvents",
  "SecurityEventsSetupGuide.tsx",
);
const navigationSource: string = readDashboardSource(
  "Utils",
  "SecurityEventsNavigation.ts",
);
const layoutSource: string = readDashboardSource(
  "Pages",
  "SecurityEvents",
  "Layout.tsx",
);
const routesSource: string = readDashboardSource(
  "Routes",
  "SecurityEventsRoutes.tsx",
);
const eventsViewerSource: string = readDashboardSource(
  "Components",
  "SecurityEvents",
  "SecurityEventsViewer.tsx",
);
const eventsEmptyStateSource: string = readDashboardSource(
  "Components",
  "SecurityEvents",
  "SecurityEventsEmptyState.tsx",
);
const ingestApiSource: string = readRustModuleSource(
  nodePath.join(__dirname, "../../../../rust/crates/ou-ingest/src/secondary"),
);
const ingestMiddlewareSource: string = fs.readFileSync(
  nodePath.join(__dirname, "../../../../rust/crates/ou-telemetry/src/auth.rs"),
  "utf8",
);
const eventNormalizerSource: string = fs.readFileSync(
  nodePath.join(
    __dirname,
    "../../../../rust/crates/ou-security/src/event_normalizer.rs",
  ),
  "utf8",
);

beforeAll(async () => {
  (globalThis as Record<string, unknown>)["window"] = {
    location: { pathname: "/", search: "", hash: "" },
    history: {
      state: null,
      replaceState: (): void => {
        // no-op; these tests never navigate.
      },
    },
  };

  /*
   * Node 26 ships real sessionStorage/localStorage globals and plain
   * assignment over them throws inside jest's vm context; defining the
   * property works on every version.
   */
  for (const storageName of ["sessionStorage", "localStorage"]) {
    Object.defineProperty(globalThis, storageName, {
      value: {
        getItem: (): null => {
          return null;
        },
        setItem: (): void => {
          // no-op
        },
        removeItem: (): void => {
          // no-op
        },
      },
      configurable: true,
      writable: true,
    });
  }

  const routeMapModule: RouteMapModule = await import(
    "../../FeatureSet/Dashboard/src/Utils/RouteMap"
  );

  RouteMap = routeMapModule.default;
  RouteUtil = routeMapModule.RouteUtil;
  SecurityEventsRoutePath = routeMapModule.SecurityEventsRoutePath;
  PageMap = (await import("../../FeatureSet/Dashboard/src/Utils/PageMap"))
    .default;
  RouteParams = (
    await import("../../FeatureSet/Dashboard/src/Utils/RouteParams")
  ).default;
  getSecurityEventsBreadcrumbs = (
    await import(
      "../../FeatureSet/Dashboard/src/Utils/Breadcrumbs/SecurityEventsBreadcrumbs"
    )
  ).getSecurityEventsBreadcrumbs;
  SecurityEventNormalizer = (
    await import("Common/Utils/SecurityEvent/SecurityEventNormalizer")
  ).default;
  parseFormat = SecurityEventNormalizer.parseFormat.bind(
    SecurityEventNormalizer,
  );

  /*
   * The breadcrumb resolver walks the LIVE location to build ancestor
   * links, so a trail can only be produced with a concrete URL in place.
   */
  const Navigation: typeof import("Common/UI/Utils/Navigation").default = (
    await import("Common/UI/Utils/Navigation")
  ).default;

  setNavigationLocation = (pathname: string): void => {
    Navigation.setLocation({
      pathname: pathname,
      search: "",
      hash: "",
      state: null,
      key: "test",
    });
  };
});

describe("Security events setup guide wiring", () => {
  test("the page key exists and has a route path segment", () => {
    expect(PageMap.SECURITY_EVENTS_DOCUMENTATION).toBeTruthy();
    expect(SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_DOCUMENTATION]).toBe(
      "documentation",
    );
  });

  test("the key resolves to an absolute route under security-events", () => {
    const route: Route | undefined =
      RouteMap[PageMap.SECURITY_EVENTS_DOCUMENTATION];

    expect(route).toBeDefined();
    expect(route!.toString()).toBe(
      `/dashboard/${RouteParams.ProjectID}/security-events/documentation`,
    );
  });

  test("the route is registered in SecurityEventsRoutes", () => {
    expect(routesSource).toContain(
      'import SecurityEventsDocumentationPage from "../Pages/SecurityEvents/Documentation"',
    );
    expect(routesSource).toContain(
      "SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_DOCUMENTATION]",
    );
    expect(routesSource).toContain("<SecurityEventsDocumentationPage");
  });

  test("the setup guide is a page of its own beside Connections, in the Connections section", () => {
    const flat: string = navigationSource.replace(WHITESPACE_RUN, " ");

    expect(flat).toContain(
      'title: "Connections", startsCollapsed: true, items: [ { page: PageMap.SECURITY_EVENTS_CONNECTIONS, title: "Connections", icon: IconProp.Link, }, { page: PageMap.SECURITY_EVENTS_DOCUMENTATION, title: "Setup Guide", icon: IconProp.Book, }, ],',
    );
  });

  test("the layout renders the Security Events side menu", () => {
    expect(layoutSource).toContain(
      'import SecurityEventsSideMenu from "./SideMenu"',
    );
    expect(layoutSource).toContain("sideMenu={<SecurityEventsSideMenu />}");
  });

  test("the setup guide has a breadcrumb trail", () => {
    const pattern: string = RouteUtil.getRouteString(
      PageMap.SECURITY_EVENTS_DOCUMENTATION,
    );

    setNavigationLocation(pattern.replace(RouteParams.ProjectID, "proj-1"));

    const trail: Array<Link> | undefined =
      getSecurityEventsBreadcrumbs(pattern);

    expect(trail).toBeDefined();
    expect(
      trail!.map((link: Link) => {
        return link.title;
      }),
    ).toEqual(["Project", "Security Events", "Connections", "Setup Guide"]);
  });

  /*
   * The empty state is its own component (rendered and clicked through in
   * Common/Tests/App/Dashboard/SecurityEventsEmptyState.test.tsx); this pins
   * that the events explorer still falls back to it for a project that has
   * never received an event (SecurityEventsViewer.test.tsx drives that), and
   * that it still names both pages.
   */
  test("the empty events list points at the setup guide and at Connections", () => {
    expect(eventsViewerSource).toContain("<SecurityEventsEmptyState />");
    expect(eventsEmptyStateSource).toContain(
      "navigateTo(PageMap.SECURITY_EVENTS_DOCUMENTATION);",
    );
    expect(eventsEmptyStateSource).toContain(
      "navigateTo(PageMap.SECURITY_EVENTS_CONNECTIONS);",
    );
    expect(eventsEmptyStateSource).toContain(
      "RouteUtil.populateRouteParams(RouteMap[pageMap] as Route)",
    );
  });
});

describe("Security events setup guide content", () => {
  /*
   * The path is read out of the router rather than hardcoded here: this
   * test exists to catch the guide and the endpoint drifting apart, and a
   * second hardcoded copy would only move the drift into the test.
   */
  test("the guide teaches the path the ingest router actually serves", () => {
    const ingestPath: string = INGEST_ROUTE_PATTERN.exec(ingestApiSource)![1]!;

    expect(ingestPath).toBe("/security-events/v1/ingest");
    expect(setupGuideSource).toContain(ingestPath);
  });

  test("the advertised path is reachable through nginx on billing-enabled hosts", () => {
    /*
     * With BILLING_ENABLED=true nginx's catch-all `location /` proxies
     * to the marketing Home service, so a root-path ingest URL 404s
     * unless the path has its own location — the reason /otlp,
     * /pyroscope, /kubernetes-cost and /session-replay each have one.
     * The guide hands out the root path, so the location must exist.
     */
    const nginxTemplate: string = fs.readFileSync(
      nodePath.join(__dirname, "../../../Nginx/default.conf.template"),
      "utf8",
    );

    expect(nginxTemplate).toContain("location /security-events {");
  });

  test("the guide sends the token in the header ingest reads", () => {
    expect(ingestMiddlewareSource).toContain('"x-oneuptime-token"');
    expect(setupGuideSource).toContain("x-oneuptime-token");
  });

  /*
   * Every ?format= value printed in a snippet has to be one the server
   * recognizes. An unrecognized value is not rejected — parseFormat
   * returns null and ingest silently falls back to per-event sniffing —
   * so a typo here would teach a dialect that quietly does nothing.
   */
  test("every dialect the guide prints is one the normalizer accepts", () => {
    const formats: Array<string> = Array.from(
      setupGuideSource.matchAll(DIALECT_PATTERN),
    ).map((match: RegExpMatchArray) => {
      return match[1]!;
    });

    expect(formats.length).toBeGreaterThan(0);

    for (const format of formats) {
      expect(parseFormat(format)).not.toBeNull();
    }
  });

  /*
   * The guide claims the body may be a single object, a bare array or
   * { events: [...] }. That is a promise about the body the ingest route
   * unwraps, in ou-security's extract_security_events_from_body since
   * f9bf3597c8f, so it is only safe to print while it still unwraps all
   * three.
   */
  test("the body shapes the guide promises are the ones Rust ingest unwraps", () => {
    expect(ingestApiSource).toContain(
      "let items = extract_security_events_from_body(&val)",
    );
    const extract: string =
      eventNormalizerSource
        .split("pub fn extract_security_events_from_body(")[1]
        ?.split("\n}\n")[0] || "";

    // A bare array.
    expect(extract).toContain("Value::Array(arr) => {");
    // { events: [...] }.
    expect(extract).toContain('for key in ["events", "entries", "logs"] {');
    expect(extract).toContain(
      "if let Some(Value::Array(arr)) = map.get(key) {",
    );
    // A single object.
    expect(extract).toMatch(
      /if !found_envelope && !map\.is_empty\(\) \{\s*out\.push\(body\.clone\(\)\);/,
    );
    expect(setupGuideSource).toContain('"events": [');
  });

  /*
   * The samples are the whole point of the page: someone pastes one into a
   * terminal and expects a real event out the other end. Run each of them
   * through the normalizer the ingest queue actually uses, so a sample can
   * never quietly degrade into a row that says "Security event", Unknown
   * severity and no actor - which renders perfectly and teaches nothing.
   */
  test("every sample normalizes into a populated event", () => {
    const samples: Array<{ format: string; body: string }> = Array.from(
      setupGuideSource.matchAll(SAMPLE_PATTERN),
    ).map((match: RegExpMatchArray) => {
      return { format: match[1]!, body: match[2]! };
    });

    // One per dialect the guide offers.
    expect(samples.length).toBe(4);

    for (const sample of samples) {
      const declaredFormat: string =
        Array.from(sample.format.matchAll(DIALECT_PATTERN)).map(
          (match: RegExpMatchArray) => {
            return match[1]!;
          },
        )[0] || "";
      const payload: JSONObject = JSON.parse(sample.body);
      const events: Array<JSONObject> = Array.isArray(payload["events"])
        ? (payload["events"] as Array<JSONObject>)
        : [payload];

      expect(events.length).toBeGreaterThan(0);

      for (const event of events) {
        const normalized: NormalizedSecurityEvent | null =
          SecurityEventNormalizer.normalize(
            event,
            /*
             * The generic sample deliberately carries no ?format=, so it
             * goes through detection exactly as it would on ingest.
             */
            parseFormat(declaredFormat) || undefined,
          );

        expect(normalized).not.toBeNull();
        expect(normalized!.severityName).not.toBe("Unknown");
        expect(normalized!.message).toBeTruthy();
        expect(normalized!.message).not.toBe("Security event");
        expect(normalized!.principalUser).toBeTruthy();
        expect(normalized!.observables.length).toBeGreaterThan(0);
      }
    }
  });
});
