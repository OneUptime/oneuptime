import {
  BrowserContext,
  expect,
  Locator,
  Page,
  Request as PlaywrightRequest,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import { escapeRegExp } from "Common/Utils/RegExpEscape";
import { SUPPORTED_DASHBOARD_LANGUAGE_CODES } from "Common/Types/Dashboard/DashboardLanguage";
import {
  SecurityEventDestinationCatalog,
  SecurityEventDestinationDefinition,
} from "Common/Types/SecurityEvent/Destinations/SecurityEventDestinationCatalog";
import { SECURITY_LOG_LINE_CHECK_PATH } from "Common/Types/SecurityEvent/SecurityLogLineCheck";
import fs from "fs/promises";
import path from "path";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { withSpacesShown, withUnit } from "../SuiteHelpers/NoBreakSpaces";
import { drawnTextOf, heardTextOf } from "../SuiteHelpers/QuietDash";

/*
 * Renders the real Security Events and Security Events > Connections pages
 * of a project that has neither sent nor connected anything, against the
 * offline fixture (Fixture/Fixture.js). The layout, both pages, the
 * Connections table and the Add connection form are production components;
 * only the data boundary and the signed-in user are synthetic. Every test
 * pins the browser clock to NOW and puts up a network fence that aborts
 * anything leaving the fixture server, and fails on an uncaught page error,
 * on a request the fixture does not model and on any request the fence had
 * to abort. Setup guide links open the docs in a new tab; those tabs have a
 * fence of their own that answers the one docs page each link names and
 * fails the test on anything else.
 */

const PORT: string =
  process.env["SECURITY_EVENTS_EMPTY_STATES_FIXTURE_PORT"] || "4232";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
// The fixture's ?latest=old event is dated before this.
const NOW: Date = new Date("2026-09-22T12:00:00.000Z");

const DASHBOARD: string = `/dashboard/${PROJECT_ID}`;
const EVENTS_PATH: string = `${DASHBOARD}/security-events`;
const CONNECTIONS_PATH: string = `${EVENTS_PATH}/connections`;
const DOCUMENTATION_PATH: string = `${EVENTS_PATH}/documentation`;

/*
 * server.js sets HOST to this made-up domain, and DOCS_URL is built from
 * it, so the setup guides point where they would on a real install.
 */
const DOCS_URL: string = "https://oneuptime.acme-commerce.example/docs";

const CONNECTIONS_ID: string = "security-event-connections-empty-state";
const EVENTS_ID: string = "security-events-empty-state";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/security-events-empty-states-ui",
);
// The Dashboard's locale files, for the words a dropdown shows in each language.
const DASHBOARD_LOCALES: string = path.resolve(
  __dirname,
  "../../App/FeatureSet/Dashboard/src/Locales",
);

/*
 * The connector catalog, in its order. Written out rather than imported so
 * a reordered, renamed or re-categorised catalog fails here, where the
 * tiles are seen, and not only in the unit tests.
 */
interface Provider {
  value: string;
  title: string;
  category: string;
  docsSlug: string;
  /*
   * The step Next opens from Provider: Connection, or Credentials for a
   * product whose settings are all picked from what its credentials read -
   * Cloudflare's account and zones, read with its API token (#10339).
   */
  settingsStep?: "Credentials";
}

const PROVIDERS: ReadonlyArray<Provider> = [
  {
    value: "microsoft-sentinel",
    title: "Microsoft Sentinel",
    category: "SIEM",
    docsSlug: "microsoft-sentinel",
  },
  {
    value: "microsoft-defender-xdr",
    title: "Microsoft Defender XDR",
    category: "EDR / XDR",
    docsSlug: "microsoft-defender-xdr",
  },
  {
    value: "crowdstrike-falcon",
    title: "CrowdStrike Falcon",
    category: "EDR / XDR",
    docsSlug: "crowdstrike-falcon",
  },
  {
    value: "splunk",
    title: "Splunk Enterprise Security",
    category: "SIEM",
    docsSlug: "splunk",
  },
  {
    value: "elastic-security",
    title: "Elastic Security",
    category: "SIEM",
    docsSlug: "elastic-security",
  },
  {
    value: "aws-security-hub",
    title: "AWS Security Hub",
    category: "Cloud security",
    docsSlug: "aws-security-hub",
  },
  {
    value: "okta",
    title: "Okta System Log",
    category: "Identity",
    docsSlug: "okta",
  },
  {
    value: "microsoft-entra-id",
    title: "Microsoft Entra ID",
    category: "Identity",
    docsSlug: "microsoft-entra-id",
  },
  {
    value: "google-workspace",
    title: "Google Workspace",
    category: "Identity",
    docsSlug: "google-workspace",
  },
  {
    value: "cloudflare",
    title: "Cloudflare",
    category: "Cloud security",
    docsSlug: "cloudflare",
    settingsStep: "Credentials",
  },
  {
    value: "crowdsec",
    title: "CrowdSec",
    category: "Network security",
    docsSlug: "crowdsec",
  },
  {
    value: "neuvector",
    title: "NeuVector",
    category: "EDR / XDR",
    docsSlug: "neuvector",
  },
  {
    value: "google-secops",
    title: "Google SecOps",
    category: "SIEM",
    docsSlug: "google-secops",
  },
];

function docsUrl(provider: Provider): string {
  return `${DOCS_URL}/integrations/${provider.docsSlug}`;
}

function provider(value: string): Provider {
  const found: Provider | undefined = PROVIDERS.find(
    (candidate: Provider): boolean => {
      return candidate.value === value;
    },
  );
  if (!found) {
    throw new Error(`No provider ${value} in the catalog`);
  }
  return found;
}

const SENTINEL: Provider = provider("microsoft-sentinel");
const DEFENDER: Provider = provider("microsoft-defender-xdr");
const CROWDSTRIKE: Provider = provider("crowdstrike-falcon");
const SPLUNK: Provider = provider("splunk");
const OKTA: Provider = provider("okta");
const AWS_SECURITY_HUB: Provider = provider("aws-security-hub");

const DOCS_GUIDE_URLS: ReadonlyArray<string> = PROVIDERS.map(
  (item: Provider): string => {
    return docsUrl(item);
  },
);

// What a docs tab is answered with. data: favicon: no second request.
const DOCS_STUB_TITLE: string = "Setup guide (stub)";
const DOCS_STUB_HTML: string = `<!doctype html><html><head><meta charset="utf-8"><link rel="icon" href="data:,"><title>${DOCS_STUB_TITLE}</title></head><body>Docs stub</body></html>`;

const CONNECTIONS_HEADING: string = "No security event connections yet";
const CONNECTIONS_DESCRIPTION: string =
  "Connect a SIEM, EDR / XDR, cloud security, network security or identity product, and OneUptime imports each new alert, finding or log event as a security event.";
// PermissionGate's sentence for a member who holds Security Viewer only.
const CREATE_DISABLED_REASON: string =
  "You do not have permission to create this Security Event Connection. You need one of these roles: Project Owner, Project Admin, Security Admin.";

const REQUIREMENTS: ReadonlyArray<{ id: string; title: string }> = [
  { id: "credential", title: "A read-only credential" },
  { id: "worker", title: "A running OneUptime worker" },
];

const EVENTS_HEADING: string = "No security events yet";
const EVENTS_DESCRIPTION: string =
  "Events show up here as soon as a source starts sending.";
const INGEST_METHOD: string = "POST";
const INGEST_PATH: string = "/security-events/v1/ingest";
const CATEGORIES_LINE: string =
  "SIEM · EDR / XDR · Cloud security · Network security · Identity";

interface WayIn {
  id: string;
  title: string;
  description: string;
  action: string;
}

/*
 * The three ways in, in the order the page draws them - the order
 * Connections and the docs give: your logs (nothing to install, the width
 * of the list), your security tools, anything you send.
 */
const WAYS_IN: ReadonlyArray<WayIn> = [
  {
    id: "logs",
    title: "Find security events in your logs",
    description:
      "Attacks often show up in the logs you already send OneUptime. Nothing to install.",
    action: "Turn on Your logs",
  },
  {
    id: "connect",
    title: "Pull from a security product",
    description:
      "OneUptime polls Microsoft Sentinel, CrowdStrike, Splunk and more on a schedule.",
    action: "Connect a security product",
  },
  {
    id: "send",
    title: "Send events to OneUptime",
    description:
      "POST JSON from a SIEM, a SOAR webhook, a log forwarder or any other source.",
    action: "Read the setup guide",
  },
];

// Your logs' action once it is on, or when it could not be read.
const LOGS_OPEN_ACTION: string = "Open Your logs";
// What Your logs reads, as its card on Connections lists it.
const LOG_FORMATS_LINE: string =
  "SSH sign-ins · sudo · Windows events · AWS CloudTrail · Google Cloud audit logs · Azure activity and Entra ID logs · Azure Key Vault, Storage and SQL logs · OpenStack audit trail · CEF · LEEF · Palo Alto Networks · Fortinet FortiGate · Cisco ASA · Kubernetes audit logs · Web attacks";

// Computed colours the assertions compare against.
const WHITE_RGB: string = "rgb(255, 255, 255)";
const GRAY_900_RGB: string = "rgb(17, 24, 39)";
// The grey of a tile's icon (text-gray-500), which a product's mark is drawn in.
const GRAY_500_RGB: string = "rgb(107, 114, 128)";
const GRAY_200_RGB: string = "rgb(229, 231, 235)";
const INDIGO_50_RGB: string = "rgb(238, 242, 255)";
const INDIGO_300_RGB: string = "rgb(165, 180, 252)";
const INDIGO_400_RGB: string = "rgb(129, 140, 248)";
const INDIGO_500_RGB: string = "rgb(99, 102, 241)";
const INDIGO_600_RGB: string = "rgb(79, 70, 229)";
const TRANSPARENT: string = "rgba(0, 0, 0, 0)";
// Theme.css's dark tint of bg-indigo-50: indigo-900 at partial opacity.
const DARK_INDIGO_TINT: RegExp = /^rgba\(49, 46, 129, 0\.\d+\)$/;

// WCAG AA for body text.
const MIN_CONTRAST: number = 4.5;

interface RecordedModelRequest {
  modelName: string;
  analytics?: boolean;
  query?: Record<string, unknown> | null;
  skip?: number;
  limit?: number;
}

interface RecordedApiRequest {
  method: string;
  url: string;
  body?: Record<string, unknown> | null;
}

interface RecordedWrite {
  modelName: string;
  data?: Record<string, unknown> | null;
}

interface UnhandledRequest {
  kind: string;
  modelName?: string;
  method?: string;
  url?: string;
}

interface FixtureState {
  role: string;
  latest: string;
  siem: string;
  events: string;
  cloud: string;
  cloudAudit: string;
  aws: string;
  listRequests: Array<RecordedModelRequest>;
  countRequests: Array<RecordedModelRequest>;
  aggregateRequests: Array<RecordedModelRequest>;
  apiRequests: Array<RecordedApiRequest>;
  creates: Array<RecordedWrite>;
  // Your logs' Open cases from and switch, and Your OneUptime data's switches.
  updates: Array<RecordedUpdate>;
  unhandled: Array<UnhandledRequest>;
}

interface RecordedUpdate {
  modelName: string;
  id: string;
  data: Record<string, unknown>;
}

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface Point {
  x: number;
  y: number;
}

interface OpenOptions {
  role?: "owner" | "viewer" | undefined;
  theme?: "light" | "dark" | undefined;
  latest?: "none" | "pending" | "old" | undefined;
  // Three SIEMs in the Send to your SIEM table.
  siem?: "none" | "rows" | undefined;
  /*
   * Three security tools in the Your security tools table, or ten: a row in
   * each state Health can say.
   */
  tools?: "none" | "rows" | "states" | undefined;
  /*
   * The Dashboard's German, Russian, Hindi, Arabic or Persian words (the
   * fixture's ?lang=); Arabic and Persian read right to left.
   */
  lang?: "en" | "de" | "ru" | "hi" | "ar" | "fa" | undefined;
  // One event in the window, so its drawer can be opened.
  events?: "none" | "one" | undefined;
  /*
   * Your logs on already (checked two minutes ago), on with its kinds found
   * now, before and never, its last check failed, or a read that fails.
   */
  logs?: "off" | "on" | "found" | "check-failed" | "fail" | undefined;
  // A cloud account connected under Cloud, which Cloud audit logs read.
  cloud?: "none" | "connected" | undefined;
  /*
   * Cloud audit logs on and not read yet, read with events found, or its
   * last read failed.
   */
  cloudAudit?: "off" | "on" | "found" | "check-failed" | undefined;
  // Every update refused by the server.
  save?: "ok" | "fail" | undefined;
  /*
   * What an AWS Security Hub connection may sign in with: an access key
   * alone, the server's own AWS identity too, or that on a server that has
   * none.
   */
  aws?: "key" | "server" | "no-identity" | undefined;
  width?: number | undefined;
  height?: number | undefined;
}

interface TileLayout {
  provider: string;
  box: Box;
  nameLines: number;
  nameClipped: boolean;
}

interface Paint {
  element: string;
  background: string;
  color: string;
  width: number;
  height: number;
}

interface ContrastFailure {
  text: string;
  color: string;
  background: string;
  ratio: number;
}

interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number;
}

// Where on a tile a click lands. "blank" is the tile's bottom-right padding.
type TileSpot = "category" | "blank" | "badge" | "plus" | "name";

const TILE_SPOTS: ReadonlyArray<TileSpot> = [
  "category",
  "blank",
  "badge",
  "plus",
  "name",
];

/*
 * Every test renders at 2x, so the screenshots are sharp enough for a PR.
 * Actions and locator.evaluate wait without limit by default; a selector
 * that matches nothing should fail on its own line, not as a test timeout.
 */
test.use({ deviceScaleFactor: 2, actionTimeout: 15000 });

const pageErrors: Map<Page, Array<string>> = new Map();
const abortedRequests: Map<Page, Array<string>> = new Map();
const docsNavigations: Map<Page, Array<string>> = new Map();

test.beforeEach(
  async ({ page, context }: { page: Page; context: BrowserContext }) => {
    const errors: Array<string> = [];
    const aborted: Array<string> = [];
    const docs: Array<string> = [];
    pageErrors.set(page, errors);
    abortedRequests.set(page, aborted);
    docsNavigations.set(page, docs);
    page.on("pageerror", (error: Error) => {
      errors.push(error.message);
    });

    // Nothing the page asks for may leave the fixture server.
    await page.route("**/*", async (route: PlaywrightRoute) => {
      const target: URL = new URL(route.request().url());
      if (target.hostname === "127.0.0.1" && target.port === PORT) {
        await route.continue();
        return;
      }
      aborted.push(route.request().url());
      await route.abort();
    });

    /*
     * page.route never sees a popup's requests: a new tab is a page of its
     * own, so it falls through to the context's routes (a page route wins
     * over a context route, so the page above never reaches this one). A
     * Setup guide link opens its docs page in a new tab. That one document
     * is answered here with a stub, so nothing leaves the machine and the
     * tab really lands on the docs URL, and it is recorded for the test to
     * claim. Anything else a new tab asks for is aborted and fails the test
     * like the page's own fence.
     */
    await context.route("**/*", async (route: PlaywrightRoute) => {
      const request: PlaywrightRequest = route.request();
      const url: string = request.url();
      if (request.isNavigationRequest() && DOCS_GUIDE_URLS.includes(url)) {
        docs.push(url);
        await route.fulfill({
          status: 200,
          contentType: "text/html",
          body: DOCS_STUB_HTML,
        });
        return;
      }
      aborted.push(url);
      await route.abort();
    });
  },
);

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
  expect(
    abortedRequests.get(page) || [],
    "requests that left the fixture server",
  ).toEqual([]);
  expect(
    docsNavigations.get(page) || [],
    "docs tabs no test asked for",
  ).toEqual([]);

  const hasFixture: boolean = await page
    .evaluate((): boolean => {
      return Boolean(
        (window as unknown as { __securityEventsEmptyStatesFixture?: unknown })
          .__securityEventsEmptyStatesFixture,
      );
    })
    .catch((): boolean => {
      return false;
    });
  if (hasFixture) {
    expect(
      (await fixture(page)).unhandled,
      "requests the fixture does not model",
    ).toEqual([]);
  }
});

/*
 * ---------------------------------------------------------------------------
 * Helpers
 * ---------------------------------------------------------------------------
 */

async function open(
  page: Page,
  pathname: string,
  options: OpenOptions = {},
): Promise<void> {
  if (options.width) {
    await page.setViewportSize({
      width: options.width,
      height: options.height || 1000,
    });
  }
  // The histogram and the ?latest=old event are relative to NOW.
  await page.clock.setFixedTime(NOW);
  const params: URLSearchParams = new URLSearchParams();
  if (options.role && options.role !== "owner") {
    params.set("role", options.role);
  }
  if (options.theme === "dark") {
    params.set("theme", "dark");
  }
  if (options.latest && options.latest !== "none") {
    params.set("latest", options.latest);
  }
  if (options.siem && options.siem !== "none") {
    params.set("siem", options.siem);
  }
  if (options.tools && options.tools !== "none") {
    params.set("tools", options.tools);
  }
  if (options.events && options.events !== "none") {
    params.set("events", options.events);
  }
  if (options.logs && options.logs !== "off") {
    params.set("logs", options.logs);
  }
  if (options.cloud && options.cloud !== "none") {
    params.set("cloud", options.cloud);
  }
  if (options.cloudAudit && options.cloudAudit !== "off") {
    params.set("cloudaudit", options.cloudAudit);
  }
  if (options.save === "fail") {
    params.set("save", "fail");
  }
  if (options.aws && options.aws !== "key") {
    params.set("aws", options.aws);
  }
  if (options.lang && options.lang !== "en") {
    params.set("lang", options.lang);
  }
  const query: string = params.toString();
  await page.goto(query ? `${pathname}?${query}` : pathname);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
  /*
   * The layout tests measure text, so they must measure it in Inter, the
   * font production ships, rather than in whatever the machine falls back to
   * while it loads (font-display: swap). Loading it by name also fails here,
   * rather than as a wrapped name, if the fixture stops serving it.
   */
  const interFaces: number = await page.evaluate(async (): Promise<number> => {
    const faces: Array<FontFace> = await document.fonts.load("600 14px Inter");
    await document.fonts.ready;
    return faces.length;
  });
  expect(interFaces, "Inter faces loaded").toBeGreaterThan(0);
}

async function openConnections(
  page: Page,
  options: OpenOptions = {},
): Promise<void> {
  await open(page, CONNECTIONS_PATH, options);
  await expect(connectionsEmptyState(page)).toBeVisible({ timeout: 30000 });
}

async function openEvents(
  page: Page,
  options: OpenOptions = {},
): Promise<void> {
  await open(page, EVENTS_PATH, options);
  await expect(eventsEmptyState(page)).toBeVisible({ timeout: 30000 });
}

async function fixture(page: Page): Promise<FixtureState> {
  return page.evaluate((): FixtureState => {
    return JSON.parse(
      JSON.stringify(
        (
          window as unknown as {
            __securityEventsEmptyStatesFixture: FixtureState;
          }
        ).__securityEventsEmptyStatesFixture,
      ),
    ) as FixtureState;
  });
}

// Hands the docs tabs opened so far to the test, which must expect them.
function claimDocsNavigations(page: Page): Array<string> {
  const docs: Array<string> = docsNavigations.get(page) || [];
  const claimed: Array<string> = [...docs];
  docs.length = 0;
  return claimed;
}

interface ScreenshotOptions {
  fullPage?: boolean | undefined;
  // Leave the pointer where it is, e.g. on a hovered tile.
  keepPointer?: boolean | undefined;
  // Capture only this element, padded, instead of the page.
  clip?: Locator | undefined;
}

async function screenshot(
  page: Page,
  name: string,
  options: ScreenshotOptions = {},
): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  if (!options.keepPointer) {
    await page.mouse.move(0, 0);
  }
  const file: string = path.join(SCREENSHOTS, `${name}-synthetic.png`);
  if (options.clip) {
    const box: Box = await viewportBox(options.clip);
    const padding: number = 16;
    await page.screenshot({
      path: file,
      clip: {
        x: Math.max(0, box.x - padding),
        y: Math.max(0, box.y - padding),
        width: box.width + 2 * padding,
        height: box.height + 2 * padding,
      },
      animations: "disabled",
    });
    return;
  }
  await page.screenshot({
    path: file,
    fullPage: options.fullPage !== false,
    animations: "disabled",
  });
}

// A bounding box in viewport coordinates, for clips and mouse positions.
async function viewportBox(locator: Locator): Promise<Box> {
  return locator.evaluate((element: Element): Box => {
    const rect: DOMRect = element.getBoundingClientRect();
    return {
      x: rect.left,
      y: rect.top,
      width: rect.width,
      height: rect.height,
    };
  });
}

function centreX(box: Box): number {
  return box.x + box.width / 2;
}

async function expectAbove(
  upper: Locator,
  lower: Locator,
  message: string,
): Promise<void> {
  const [upperBox, lowerBox] = (await boxesInOneFrame([upper, lower])) as [
    FrameBox,
    FrameBox,
  ];
  expect(upperBox.y + upperBox.height, message).toBeLessThanOrEqual(
    lowerBox.y + 1,
  );
}

async function expectInside(
  inner: Locator,
  outer: Locator,
  message: string,
): Promise<void> {
  const [innerBox, outerBox] = (await boxesInOneFrame([inner, outer])) as [
    FrameBox,
    FrameBox,
  ];
  expect(innerBox.x, `${message}: left edge`).toBeGreaterThanOrEqual(
    outerBox.x - 1,
  );
  expect(
    innerBox.x + innerBox.width,
    `${message}: right edge`,
  ).toBeLessThanOrEqual(outerBox.x + outerBox.width + 1);
}

async function backgroundColor(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    return getComputedStyle(element).backgroundColor;
  });
}

async function textColor(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    return getComputedStyle(element).color;
  });
}

async function borderColor(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    return getComputedStyle(element).borderTopColor;
  });
}

// The ring a stretched button draws on its ::after, which covers its card.
async function overlayRing(button: Locator): Promise<string> {
  return button.evaluate((element: Element): string => {
    return getComputedStyle(element, "::after").boxShadow;
  });
}

async function ownRing(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    return getComputedStyle(element).boxShadow;
  });
}

// The nearest ancestor that paints an opaque background.
async function surfaceOf(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    let current: Element | null = element.parentElement;
    while (current) {
      const background: string = getComputedStyle(current).backgroundColor;
      const alpha: RegExpMatchArray | null = background.match(
        /rgba\([^)]*,\s*([\d.]+)\)$/,
      );
      if (background.startsWith("rgb(") || (alpha && Number(alpha[1]) >= 1)) {
        return background;
      }
      current = current.parentElement;
    }
    return "rgb(255, 255, 255)";
  });
}

// Relative luminance of an "rgb(r, g, b)" colour, 0 (black) to 1 (white).
function luminance(rgb: string): number {
  const channels: Array<number> = (rgb.match(/\d+(\.\d+)?/g) || [])
    .slice(0, 3)
    .map((value: string): number => {
      const channel: number = Number(value) / 255;
      return channel <= 0.03928
        ? channel / 12.92
        : Math.pow((channel + 0.055) / 1.055, 2.4);
    });
  return (
    0.2126 * (channels[0] || 0) +
    0.7152 * (channels[1] || 0) +
    0.0722 * (channels[2] || 0)
  );
}

/*
 * Every piece of visible text in `scope` whose colour does not reach
 * `minimum` contrast against the opaque background behind it. Hidden and
 * screen-reader-only text is skipped; semi-transparent tints are looked
 * through to the surface under them.
 */
async function lowContrastText(
  scope: Locator,
  minimum: number,
): Promise<Array<ContrastFailure>> {
  return scope.evaluate(
    (root: Element, minimumRatio: number): Array<ContrastFailure> => {
      const parse: (value: string) => Rgba = (value: string): Rgba => {
        const parts: Array<number> = (value.match(/[\d.]+/g) || []).map(
          (part: string): number => {
            return Number(part);
          },
        );
        return {
          r: parts[0] || 0,
          g: parts[1] || 0,
          b: parts[2] || 0,
          a: parts.length > 3 ? (parts[3] as number) : 1,
        };
      };
      const linear: (value: number) => number = (value: number): number => {
        const channel: number = value / 255;
        return channel <= 0.03928
          ? channel / 12.92
          : Math.pow((channel + 0.055) / 1.055, 2.4);
      };
      const lum: (colour: Rgba) => number = (colour: Rgba): number => {
        return (
          0.2126 * linear(colour.r) +
          0.7152 * linear(colour.g) +
          0.0722 * linear(colour.b)
        );
      };
      const surface: (element: Element) => string = (
        element: Element,
      ): string => {
        let current: Element | null = element;
        while (current) {
          const background: string = getComputedStyle(current).backgroundColor;
          if (parse(background).a >= 0.99) {
            return background;
          }
          current = current.parentElement;
        }
        return "rgb(255, 255, 255)";
      };

      const failures: Array<ContrastFailure> = [];
      const elements: Array<Element> = [
        root,
        ...Array.from(root.querySelectorAll("*")),
      ];
      for (const element of elements) {
        const ownText: string = Array.from(element.childNodes)
          .filter((node: ChildNode): boolean => {
            return node.nodeType === Node.TEXT_NODE;
          })
          .map((node: ChildNode): string => {
            return node.textContent || "";
          })
          .join("")
          .trim();
        if (!ownText || element.closest("[aria-hidden='true'], .sr-only")) {
          continue;
        }
        const rect: DOMRect = element.getBoundingClientRect();
        if (rect.width <= 1 || rect.height <= 1) {
          continue;
        }
        const color: string = getComputedStyle(element).color;
        const background: string = surface(element);
        const light: number = Math.max(
          lum(parse(color)),
          lum(parse(background)),
        );
        const dark: number = Math.min(
          lum(parse(color)),
          lum(parse(background)),
        );
        const ratio: number = (light + 0.05) / (dark + 0.05);
        if (ratio < minimumRatio) {
          failures.push({
            text: ownText,
            color,
            background,
            ratio: Math.round(ratio * 100) / 100,
          });
        }
      }
      return failures;
    },
    minimum,
  );
}

// The painted colours of `scope` and everything in it.
async function paintOf(scope: Locator): Promise<Array<Paint>> {
  return scope.evaluate((root: Element): Array<Paint> => {
    return [root, ...Array.from(root.querySelectorAll("*"))].map(
      (element: Element): Paint => {
        const style: CSSStyleDeclaration = getComputedStyle(element);
        const rect: DOMRect = element.getBoundingClientRect();
        return {
          element: `${element.tagName.toLowerCase()}.${String(
            element.getAttribute("class") || "",
          ).slice(0, 60)}`,
          background: style.backgroundColor,
          color: style.color,
          width: Math.round(rect.width),
          height: Math.round(rect.height),
        };
      },
    );
  });
}

// What has keyboard focus, named the way the Tab-order tests compare it.
async function focusedStop(page: Page): Promise<string> {
  return page.evaluate((): string => {
    const element: Element | null = document.activeElement;
    if (!element || element === document.body) {
      return "body";
    }
    const tile: string | null = element.getAttribute("data-provider-tile");
    if (tile) {
      return `tile:${tile}`;
    }
    if (element.tagName === "A") {
      return `link:${element.getAttribute("href") || ""}`;
    }
    return `${element.tagName.toLowerCase()}:${(
      element.textContent || ""
    ).trim()}`;
  });
}

/*
 * ------------------------------- Connections -------------------------------
 */

function connectionsEmptyState(page: Page): Locator {
  return page.locator(`#${CONNECTIONS_ID}`);
}

function connectionsCard(page: Page): Locator {
  return page.getByTestId("card").filter({
    has: page.getByRole("heading", {
      level: 2,
      name: "Your security tools",
      exact: true,
    }),
  });
}

function heroAddConnection(page: Page): Locator {
  return page.getByTestId(`${CONNECTIONS_ID}-add-connection`);
}

// The Add connection button in the table card's own header.
function headerAddConnection(page: Page): Locator {
  return connectionsCard(page)
    .getByTestId("card-button")
    .filter({ hasText: "Add connection" });
}

function providersSection(page: Page): Locator {
  return page.locator(`#${CONNECTIONS_ID}-providers`);
}

function requirementsSection(page: Page): Locator {
  return page.locator(`#${CONNECTIONS_ID}-requirements`);
}

/*
 * The category filters between the products' heading and their tiles
 * (#13161): All, then each category in the catalog's order, each a toggle
 * button with how many products it holds.
 */
const CATEGORIES: ReadonlyArray<string> = [
  "SIEM",
  "EDR / XDR",
  "Cloud security",
  "Network security",
  "Identity",
];

function categoryFilters(page: Page): Locator {
  return providersSection(page)
    .getByRole("group", { name: "Filter by category", exact: true })
    .getByRole("button");
}

// Each filter as focusedStop reads it: its words, then its count ("button:SIEM4").
function categoryFilterStops(): Array<string> {
  return [
    `button:All${PROVIDERS.length}`,
    ...CATEGORIES.map((category: string): string => {
      const count: number = PROVIDERS.filter((item: Provider): boolean => {
        return item.category === category;
      }).length;

      return `button:${category}${count}`;
    }),
  ];
}

function tiles(page: Page): Locator {
  return connectionsEmptyState(page).locator(
    `li[data-testid^='${CONNECTIONS_ID}-provider-']`,
  );
}

function tile(page: Page, item: Provider): Locator {
  return page.getByTestId(`${CONNECTIONS_ID}-provider-${item.value}`);
}

function tileButton(page: Page, item: Provider): Locator {
  return tile(page, item).locator(`button[data-provider-tile='${item.value}']`);
}

function guideLink(page: Page, item: Provider): Locator {
  return tile(page, item).getByRole("link");
}

function tileCategory(page: Page, item: Provider): Locator {
  return page.locator(`#${CONNECTIONS_ID}-provider-${item.value}-category`);
}

/*
 * The badge: the product's official mark (Common's ProviderLogoImage, a tile
 * holding the mark as an inline SVG in one colour - or, for a brand that
 * allows no logo here, OneUptime's icon), the tile's first child. Then the
 * name block and, where the member can connect, the plus at the end.
 */
function tileBadge(page: Page, item: Provider): Locator {
  return tile(page, item).locator("[data-provider-logo]");
}

// The badge's one drawing: the mark, or the icon that stands in for it.
function tileMark(page: Page, item: Provider): Locator {
  return tileBadge(page, item).locator("svg");
}

function tilePlus(page: Page, item: Provider): Locator {
  return tile(page, item).locator("[data-provider-plus] svg");
}

// Whether a drawing has shapes and takes room: a mark that did not arrive draws nothing.
async function isDrawn(drawing: Locator): Promise<boolean> {
  return drawing.evaluate((element: Element): boolean => {
    const box: DOMRect = element.getBoundingClientRect();
    return (
      element.querySelectorAll("path").length > 0 &&
      box.width > 0 &&
      box.height > 0
    );
  });
}

function addConnectionDialog(page: Page): Locator {
  return page.getByRole("dialog", { name: "Add connection", exact: true });
}

function providerOption(page: Page, item: Provider): Locator {
  return addConnectionDialog(page).getByTestId(
    `card-select-option-${item.value}`,
  );
}

function checkedOptions(page: Page): Locator {
  return addConnectionDialog(page).locator(
    "[role='radio'][aria-checked='true']",
  );
}

function activeStep(page: Page): Locator {
  return addConnectionDialog(page).locator("[aria-current='step']");
}

async function cancelDialog(page: Page): Promise<void> {
  await addConnectionDialog(page)
    .getByRole("button", { name: "Cancel", exact: true })
    .click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
}

// The dialog is open on its first step with `item` (or nothing) chosen.
async function expectProviderStep(
  page: Page,
  item: Provider | null,
): Promise<void> {
  const dialog: Locator = addConnectionDialog(page);
  await expect(dialog).toBeVisible();
  await expect(activeStep(page)).toHaveText("Provider");
  await expect(dialog.getByRole("radio")).toHaveCount(PROVIDERS.length);
  await expect(
    dialog.getByRole("button", { name: "Next", exact: true }),
  ).toBeVisible();
  if (!item) {
    await expect(checkedOptions(page)).toHaveCount(0);
    return;
  }
  await expect(checkedOptions(page)).toHaveCount(1);
  await expect(providerOption(page, item)).toHaveAttribute(
    "aria-checked",
    "true",
  );
  for (const other of PROVIDERS) {
    if (other.value !== item.value) {
      await expect(providerOption(page, other)).toHaveAttribute(
        "aria-checked",
        "false",
      );
    }
  }
}

// A point on the tile, relative to its top-left corner.
async function tileSpot(
  page: Page,
  item: Provider,
  spot: TileSpot,
): Promise<Point> {
  return tile(page, item).evaluate((element: Element, where: string): Point => {
    const tileRect: DOMRect = element.getBoundingClientRect();
    const centre: (target: Element | null) => Point = (
      target: Element | null,
    ): Point => {
      if (!target) {
        throw new Error(`No ${where} on the tile`);
      }
      const rect: DOMRect = target.getBoundingClientRect();
      return {
        x: rect.left + rect.width / 2 - tileRect.left,
        y: rect.top + rect.height / 2 - tileRect.top,
      };
    };
    if (where === "category") {
      return centre(element.querySelector("[id$='-category']"));
    }
    if (where === "badge") {
      return centre(element.querySelector("[data-provider-logo]"));
    }
    if (where === "plus") {
      return centre(element.querySelector("[data-provider-plus]"));
    }
    if (where === "name") {
      return centre(
        element.querySelector("[data-provider-tile]") ||
          element.querySelector("p"),
      );
    }
    return { x: tileRect.width - 8, y: tileRect.height - 8 };
  }, spot);
}

/*
 * What a click at a spot of the tile hits, in page terms: the tile's
 * stretched button (its ::after covers the tile), the guide link, or
 * something else.
 */
async function hitAt(page: Page, item: Provider, spot: Point): Promise<string> {
  return tile(page, item).evaluate((element: Element, point: Point): string => {
    const rect: DOMRect = element.getBoundingClientRect();
    const hit: Element | null = document.elementFromPoint(
      rect.left + point.x,
      rect.top + point.y,
    );
    if (!hit) {
      return "nothing";
    }
    const button: Element | null = hit.closest("[data-provider-tile]");
    if (button) {
      return `tile:${button.getAttribute("data-provider-tile")}`;
    }
    if (hit.closest("a")) {
      return "link";
    }
    return `${hit.tagName.toLowerCase()}`;
  }, spot);
}

async function tileLayouts(page: Page): Promise<Array<TileLayout>> {
  return tiles(page).evaluateAll(
    (elements: Array<Element>): Array<TileLayout> => {
      return elements.map((element: Element): TileLayout => {
        const rect: DOMRect = element.getBoundingClientRect();
        // The name's box: the button, or the plain name a tile without one draws.
        const name: HTMLElement = (element.querySelector(
          "[data-provider-tile]",
        ) || element.querySelector("p")) as HTMLElement;
        /*
         * The words it shows: the button's visible name, never the sentence
         * only a screen reader reads, which takes no room (#8620, #8794).
         */
        const shown: HTMLElement =
          (name.querySelector(
            ':scope > [aria-hidden="true"]',
          ) as HTMLElement | null) || name;
        const lineHeight: number = parseFloat(
          getComputedStyle(name).lineHeight,
        );
        return {
          provider: (element.getAttribute("data-testid") || "").replace(
            /^.*-provider-/,
            "",
          ),
          box: {
            x: rect.left + window.scrollX,
            y: rect.top + window.scrollY,
            width: rect.width,
            height: rect.height,
          },
          // An inline name has a box on each line it is drawn on.
          nameLines:
            shown === name
              ? Math.round(name.getBoundingClientRect().height / lineHeight)
              : shown.getClientRects().length,
          nameClipped: name.scrollWidth > name.clientWidth + 1,
        };
      });
    },
  );
}

interface NameFit {
  provider: string;
  // The name's width on one line, in the tile's own font.
  textWidth: number;
  // The width the tile gives the name.
  columnWidth: number;
}

/*
 * Each tile's name measured on one line against the column it sits in, in
 * this browser's own text metrics. Only the visible title is measured: the
 * button also holds the sentence a screen reader reads, "Connect {{provider}}"
 * (sr-only), which takes no space; the name it shows is its aria-hidden part
 * (#8620, #8794).
 */
async function nameFits(page: Page): Promise<Array<NameFit>> {
  return tiles(page).evaluateAll((elements: Array<Element>): Array<NameFit> => {
    return elements.map((element: Element): NameFit => {
      const name: HTMLElement = (element.querySelector(
        "[data-provider-tile]",
      ) || element.querySelector("p")) as HTMLElement;
      const shown: Element =
        name.querySelector(':scope > [aria-hidden="true"]') || name;
      const title: string = (shown.textContent || "").trim();
      const style: CSSStyleDeclaration = getComputedStyle(name);
      const probe: HTMLSpanElement = document.createElement("span");
      probe.style.font = style.font;
      probe.style.letterSpacing = style.letterSpacing;
      probe.style.whiteSpace = "nowrap";
      probe.style.position = "absolute";
      probe.style.visibility = "hidden";
      probe.textContent = title;
      document.body.appendChild(probe);
      const textWidth: number = probe.getBoundingClientRect().width;
      probe.remove();
      return {
        provider: (element.getAttribute("data-testid") || "").replace(
          /^.*-provider-/,
          "",
        ),
        textWidth,
        columnWidth: (name.parentElement as HTMLElement).getBoundingClientRect()
          .width,
      };
    });
  });
}

// Tiles grouped into rows by their top edge, top to bottom.
/*
 * How many tiles each row holds when `count` tiles fill rows of `columns`:
 * full rows, then what is left. Eleven tiles in four columns: 4, 4, 3.
 */
function rowLengths(count: number, columns: number): Array<number> {
  const lengths: Array<number> = [];
  for (let left: number = count; left > 0; left -= columns) {
    lengths.push(Math.min(left, columns));
  }
  return lengths;
}

function rowsOf(layouts: Array<TileLayout>): Array<Array<TileLayout>> {
  const rows: Map<number, Array<TileLayout>> = new Map();
  for (const layout of layouts) {
    const top: number = Math.round(layout.box.y);
    rows.set(top, [...(rows.get(top) || []), layout]);
  }
  return Array.from(rows.keys())
    .sort((a: number, b: number): number => {
      return a - b;
    })
    .map((top: number): Array<TileLayout> => {
      return rows.get(top) || [];
    });
}

// What the tiles look like structurally, so every tile can be compared.
async function tileShapes(page: Page): Promise<Array<string>> {
  return tiles(page).evaluateAll((elements: Array<Element>): Array<string> => {
    return elements.map((element: Element): string => {
      const children: Array<string> = Array.from(element.children).map(
        (child: Element): string => {
          return `${child.tagName}.${child.getAttribute("class") || ""}[${
            child.querySelectorAll("svg").length
          }svg]`;
        },
      );
      return `${element.getAttribute("class") || ""} > ${children.join(" + ")}`;
    });
  });
}

/*
 * -------------------------------- Events ----------------------------------
 */

function eventsEmptyState(page: Page): Locator {
  return page.locator(`#${EVENTS_ID}`);
}

// The Security Events list card: TelemetryViewer's bordered list column.
function eventsListCard(page: Page): Locator {
  return page.getByTestId("telemetry-viewer-list");
}

// The row (md up) or column (below md) holding the facet sidebar and list.
function eventsMainArea(page: Page): Locator {
  return page.getByTestId("telemetry-viewer-main-area");
}

// Below md the facet sidebar is folded behind this toggle.
function filtersToggle(page: Page): Locator {
  return page.getByTestId("telemetry-viewer-filters-toggle");
}

// The facet sidebar, found through the toggle's aria-controls.
async function filtersSidebar(page: Page): Promise<Locator> {
  const id: string | null =
    await filtersToggle(page).getAttribute("aria-controls");
  expect(id, "the Filters toggle names the sidebar").toBeTruthy();
  // useId's ids contain colons, so match the attribute, not an #id selector.
  return page.locator(`[id="${id}"]`);
}

function wayInCard(page: Page, id: string): Locator {
  return page.getByTestId(`${EVENTS_ID}-${id}`);
}

function setupGuideButton(page: Page): Locator {
  return page.getByTestId(`${EVENTS_ID}-setup-guide`);
}

function yourLogsButton(page: Page): Locator {
  return page.getByTestId(`${EVENTS_ID}-your-logs`);
}

function connectButton(page: Page): Locator {
  return page.getByTestId(`${EVENTS_ID}-connections`);
}

function ingestEndpoint(page: Page): Locator {
  return page.getByTestId(`${EVENTS_ID}-ingest-endpoint`);
}

function noResults(page: Page): Locator {
  return page.locator("#security-events-no-results");
}

// The card's description paragraph, where a click should still count.
function wayInDescription(page: Page, id: string): Locator {
  return wayInCard(page, id).locator("p").first();
}

/*
 * The centre of `target`, relative to the way-in card `id`. The card's
 * stretched button covers the description and the categories line, so
 * Playwright refuses to click them directly ("intercepts pointer events");
 * clicking the card at that spot is what a pointer there really does, and
 * eventsHitAt() proves the overlay is what sits under it.
 */
async function spotOnWayIn(
  page: Page,
  id: string,
  target: Locator,
): Promise<Point> {
  const [cardBox, box] = (await boxesInOneFrame([
    wayInCard(page, id),
    target,
  ])) as [FrameBox, FrameBox];
  return {
    x: box.x + box.width / 2 - cardBox.x,
    y: box.y + box.height / 2 - cardBox.y,
  };
}

async function clickWayInAt(
  page: Page,
  id: string,
  target: Locator,
): Promise<void> {
  await wayInCard(page, id).scrollIntoViewIfNeeded();
  await wayInCard(page, id).click({
    position: await spotOnWayIn(page, id, target),
  });
}

/*
 * The Security Events page writes its time range into the query string
 * (?range=Past+1+Day), so compare paths, not whole URLs.
 */
async function expectPath(page: Page, pathname: string): Promise<void> {
  await expect
    .poll((): string => {
      return new URL(page.url()).pathname;
    })
    .toBe(pathname);
}

// What a click at the centre of `locator` hits in the events empty state.
async function eventsHitAt(locator: Locator): Promise<string> {
  return locator.evaluate((element: Element): string => {
    const rect: DOMRect = element.getBoundingClientRect();
    const hit: Element | null = document.elementFromPoint(
      rect.left + rect.width / 2,
      rect.top + rect.height / 2,
    );
    if (!hit) {
      return "nothing";
    }
    if (hit.closest("code")) {
      return "code";
    }
    const button: Element | null = hit.closest("button");
    return button
      ? `button:${button.getAttribute("data-testid") || ""}`
      : hit.tagName.toLowerCase();
  });
}

/*
 * ---------------------------------------------------------------------------
 * Connections: what is on the page
 * ---------------------------------------------------------------------------
 */

/*
 * The Connections empty state replaced a stack of differently aligned
 * blocks (icon and paragraph, button, grey requirements box, docs cards)
 * with a centred header, one tile per product and what a connection needs.
 * These tests hold where it sits, what it says and what it no longer has.
 */
test.describe("connections empty state", () => {
  test("sits inside the table card, with no Refresh? link or footer under it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    const tableCard: Locator = connectionsCard(page);
    await expect(tableCard).toHaveCount(1);

    /*
     * Rendered by the table as its no-items message, in the block it draws
     * under the table (not in a row, which would centre it across columns
     * scrolled out of view).
     */
    await expect(
      tableCard
        .getByTestId("security-event-connections-table-no-items")
        .locator(`#${CONNECTIONS_ID}`),
    ).toHaveCount(1);
    await expect(tableCard.locator(`td #${CONNECTIONS_ID}`)).toHaveCount(0);
    /*
     * Every table's empty state lost its "Refresh?" link (a reload of an
     * empty list shows the same nothing) and, on an empty first page, the
     * footer that said "No security event connections" a second time.
     */
    await expect(tableCard.getByTestId("refresh-button")).toHaveCount(0);
    await expect(tableCard.getByText("Refresh?")).toHaveCount(0);
    await expect(tableCard.getByTestId("pagination-summary")).toHaveCount(0);

    await expectAbove(
      tableCard.getByTestId("card-details-heading"),
      connectionsEmptyState(page),
      "card heading above the empty state",
    );
    await expectAbove(
      headerAddConnection(page),
      connectionsEmptyState(page),
      "card's Add connection above the empty state",
    );
    await expectInside(
      connectionsEmptyState(page),
      tableCard,
      "empty state within the table card",
    );

    // Read once; nothing written.
    const state: FixtureState = await fixture(page);
    expect(state.role).toBe("owner");
    expect(
      state.listRequests.filter((request: RecordedModelRequest): boolean => {
        return !request.analytics;
      }).length,
    ).toBeGreaterThanOrEqual(1);
    expect(state.creates).toEqual([]);
  });

  test("header: badge, heading, description and Add connection share one centre line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    const root: Locator = connectionsEmptyState(page);

    await expect(root.getByRole("heading", { level: 3 })).toHaveText(
      CONNECTIONS_HEADING,
    );
    await expect(page.getByTestId(`${CONNECTIONS_ID}-description`)).toHaveText(
      CONNECTIONS_DESCRIPTION,
    );
    await expect(heroAddConnection(page)).toBeEnabled();
    await expect(heroAddConnection(page)).toHaveText("Add connection");
    await expect(
      page.getByTestId(`${CONNECTIONS_ID}-disabled-reason`),
    ).toHaveCount(0);

    const badge: Locator = root.locator("div[aria-hidden='true']").first();
    await expect(badge).toHaveClass(/bg-indigo-50/);
    const centred: Array<[string, Locator]> = [
      ["badge", badge],
      ["heading", root.getByRole("heading", { level: 3 })],
      ["description", page.getByTestId(`${CONNECTIONS_ID}-description`)],
      ["Add connection", heroAddConnection(page)],
      ["table card", connectionsCard(page)],
    ];
    const [rootBox, ...centredBoxes] = await boxesInOneFrame([
      root,
      ...centred.map((entry: [string, Locator]): Locator => {
        return entry[1];
      }),
    ]);
    const rootCentre: number = centreX(rootBox!);
    for (let index: number = 0; index < centred.length; index++) {
      const label: string = centred[index]![0];
      expect(
        Math.abs(centreX(centredBoxes[index]!) - rootCentre),
        `${label} centred on the empty state`,
      ).toBeLessThanOrEqual(2);
    }

    // The header reads top to bottom: badge, heading, description, button.
    await expectAbove(badge, root.getByRole("heading", { level: 3 }), "badge");
    await expectAbove(
      root.getByRole("heading", { level: 3 }),
      page.getByTestId(`${CONNECTIONS_ID}-description`),
      "heading",
    );
    await expectAbove(
      page.getByTestId(`${CONNECTIONS_ID}-description`),
      heroAddConnection(page),
      "description",
    );
    await expectAbove(
      heroAddConnection(page),
      providersSection(page),
      "button",
    );
  });

  test("offers every catalog product as a tile, in catalog order, with its category and setup guide", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);

    await expect(tiles(page)).toHaveCount(PROVIDERS.length);
    expect(
      await tiles(page).evaluateAll(
        (elements: Array<Element>): Array<string> => {
          return elements.map((element: Element): string => {
            return element.getAttribute("data-testid") || "";
          });
        },
      ),
    ).toEqual(
      PROVIDERS.map((item: Provider): string => {
        return `${CONNECTIONS_ID}-provider-${item.value}`;
      }),
    );

    for (const item of PROVIDERS) {
      /*
       * A screen reader hears one sentence, the product where the reader's
       * language puts it; the tile shows the product alone (#8620, #8794).
       */
      await expect(tileButton(page, item)).toHaveAccessibleName(
        `Connect ${item.title}`,
      );
      expect(await drawnTextOf(tileButton(page, item))).toBe(item.title);
      expect(await heardTextOf(tileButton(page, item))).toBe(
        `Connect ${item.title}`,
      );
      await expect(tileButton(page, item)).toBeVisible();
      await expect(tileCategory(page, item)).toHaveText(item.category);
      const link: Locator = guideLink(page, item);
      await expect(link).toHaveCount(1);
      await expect(link).toHaveAttribute("href", docsUrl(item));
      await expect(link).toHaveAttribute("target", "_blank");
      await expect(link).toHaveAttribute(
        "href",
        new RegExp(`/docs/integrations/${item.docsSlug}$`),
      );
      /*
       * What a sighted reader sees is the short label; the product name and
       * "(opens in a new tab)" are sr-only. innerText counts sr-only text
       * (it is clipped, not hidden), so drop it before reading.
       */
      expect(
        await link.evaluate((element: Element): string => {
          const copy: Element = element.cloneNode(true) as Element;
          copy.querySelectorAll(".sr-only").forEach((node: Element): void => {
            node.remove();
          });
          return (copy.textContent || "").trim();
        }),
      ).toBe("Setup guide");
    }

    // The providers come first, then what a connection needs.
    await expect(
      providersSection(page).getByRole("heading", { level: 4 }),
    ).toHaveText("Pick a product to connect");
    await expect(
      requirementsSection(page).getByRole("heading", { level: 4 }),
    ).toHaveText("What you'll need");
    for (const requirement of REQUIREMENTS) {
      await expect(
        page.getByTestId(`${CONNECTIONS_ID}-requirement-${requirement.id}`),
      ).toContainText(requirement.title);
    }
  });

  test("every tile is built the same way, and each shows its own product's logo", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);

    // Same children on every tile: top bar (logo + plus), title/category, description, footer.
    const shapes: Array<string> = await tileShapes(page);
    expect(shapes).toHaveLength(PROVIDERS.length);
    expect(new Set(shapes).size, shapes.join("\n")).toBe(1);
    expect(await tile(page, SENTINEL).locator(":scope > *").count()).toBe(4);
    await expect(tileBadge(page, SENTINEL)).toHaveCount(1);

    /*
     * Three providers used to share a shield, then a generic icon each
     * (official logos audit): each badge is its product's own mark now -
     * an inline SVG in one colour that arrives with the installation and is
     * drawn, never an image (icons-svg-one-color).
     */
    const logos: Array<string> = [];
    for (const item of PROVIDERS) {
      logos.push(
        (await tileBadge(page, item).getAttribute("data-provider-logo")) || "",
      );
      await expect(tileBadge(page, item).locator("img")).toHaveCount(0);
      await expect(tileMark(page, item)).toHaveCount(1);
      await expect
        .poll(
          async (): Promise<boolean> => {
            return isDrawn(tileMark(page, item));
          },
          { message: `${item.title} mark is drawn` },
        )
        .toBe(true);
      // One colour: the grey of a tile's icon.
      expect(await textColor(tileBadge(page, item)), item.title).toBe(
        GRAY_500_RGB,
      );
    }
    expect(new Set(logos).size, "distinct tile logos").toBe(PROVIDERS.length);
    expect(logos).not.toContain("");
  });

  test("the old grey requirements box and the Setup guides list are gone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    const root: Locator = connectionsEmptyState(page);

    // The requirements come after the tiles, not in a box before them.
    await expectAbove(
      providersSection(page),
      requirementsSection(page),
      "providers above requirements",
    );
    expect(await backgroundColor(requirementsSection(page))).toBe(TRANSPARENT);
    await expect(
      root.getByText("Before you connect", { exact: true }),
    ).toHaveCount(0);

    /*
     * Nothing larger than an icon badge or the button paints a tinted
     * background: the grey box was a full-width bg-gray-50 panel.
     */
    const tinted: Array<Paint> = (await paintOf(root)).filter(
      (paint: Paint): boolean => {
        return (
          paint.background !== TRANSPARENT &&
          paint.background !== WHITE_RGB &&
          paint.height > 48
        );
      },
    );
    expect(tinted, "large tinted panels").toEqual([]);

    // One docs link per tile and none anywhere else: no docs-card list.
    await expect(root.getByText("Setup guides", { exact: true })).toHaveCount(
      0,
    );
    await expect(page.locator(`#${CONNECTIONS_ID}-guides`)).toHaveCount(0);
    await expect(root.getByRole("link")).toHaveCount(PROVIDERS.length);
    await expect(tiles(page).getByRole("link")).toHaveCount(PROVIDERS.length);
    // One list of products, one of requirements.
    await expect(root.getByRole("list")).toHaveCount(2);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Connections: accessibility
 * ---------------------------------------------------------------------------
 */

/*
 * A tile carries two actions: the whole tile starts a connection (a
 * stretched button) and a link opens the setup guide. They are siblings,
 * never nested, so a screen reader and the keyboard get two plain controls
 * with names of their own.
 */
/*
 * The page around the security tools: Your logs above them - one switch
 * that makes the logs the project already sends a source - and Send to
 * your SIEM below, for a team that already has one.
 */
test.describe("connections: your logs and your SIEM", () => {
  function logsSwitch(page: Page): Locator {
    return page.getByRole("switch", {
      name: "Find security events in your logs",
    });
  }

  function siemCard(page: Page): Locator {
    return page.getByTestId("card").filter({
      has: page.getByRole("heading", {
        level: 2,
        name: "Send to your SIEM",
        exact: true,
      }),
    });
  }

  test("reads top to bottom: your logs, your OneUptime data, your security tools, your SIEM", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);

    const headings: Array<string> = await page
      .getByTestId("card")
      .getByRole("heading", { level: 2 })
      .allInnerTexts();
    // Your OneUptime data (#5336): the traces, flows, audit log and replays Security watches.
    expect(headings).toEqual([
      "Your logs",
      "Your OneUptime data",
      "Your security tools",
      "Send to your SIEM",
    ]);
    await expect(logsSwitch(page)).toHaveAttribute("aria-checked", "false");
    await expect(
      page.getByTestId("security-log-format-ssh-sign-in"),
    ).toContainText("SSH sign-ins");
    // The card says who it is for; its empty state, what is true now.
    await expect(
      page.getByTestId("security-event-destinations-empty"),
    ).toContainText("Nothing is sent to a SIEM yet");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshot(page, "connections-cards-desktop");
  });

  test("the switch turns your logs on in one press, and says when the first check runs", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);

    await logsSwitch(page).click();
    await expect(logsSwitch(page)).toHaveAttribute("aria-checked", "true");
    await expect(page.getByTestId("security-logs-source-saving")).toHaveText(
      "Saved",
    );
    await expect(page.getByTestId("security-logs-source-status")).toHaveText(
      "The first check runs within a minute. No security event found yet.",
    );

    const creates: Array<RecordedWrite> = (await fixture(page)).creates;
    expect(
      creates.map((write: RecordedWrite): string => {
        return write.modelName;
      }),
    ).toEqual(["SecurityLogSource"]);
  });

  test("a viewer reads the switch but cannot flip it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { role: "viewer" });

    await expect(logsSwitch(page)).toHaveAttribute("aria-disabled", "true");
    await logsSwitch(page).click({ force: true });
    await expect(logsSwitch(page)).toHaveAttribute("aria-checked", "false");
    expect((await fixture(page)).creates).toEqual([]);
  });

  /*
   * Open cases from: once Your logs is on, which of the threats the
   * security devices report in the logs open a security case. A project's
   * record starts at High, as the column's default, and a level saves the
   * moment it is picked, as the switch above it does.
   */
  const CASE_SEVERITY_LABELS: ReadonlyArray<string> = [
    "Critical only",
    "High and above",
    "Medium and above",
    "Low and above",
    "Never - events only",
  ];
  const CASE_SEVERITY_DESCRIPTION: string =
    "Threats your security devices report at or above this severity open security cases, grouped by user, host or address.";
  // Your logs' record, as the fixture holds it.
  const LOGS_SOURCE_ID: string = "90000000-0000-4000-8000-000000000001";

  function caseSeverityRow(page: Page): Locator {
    return page.getByTestId("security-logs-case-severity-row");
  }

  function caseSeverity(page: Page): Locator {
    return page.getByRole("combobox", { name: "Open cases from" });
  }

  // The level the dropdown shows: what Your logs has.
  function caseSeverityShown(page: Page): Locator {
    return page
      .getByTestId("security-logs-case-severity")
      .locator(".ou-select__single-value");
  }

  async function pickCaseSeverity(page: Page, label: string): Promise<void> {
    await caseSeverity(page).click();
    await page.getByRole("option", { name: label, exact: true }).click();
  }

  // Every level, as each language the Dashboard speaks says it.
  async function caseSeverityLabelsInEveryLanguage(): Promise<
    Array<{ language: string; text: string }>
  > {
    const labels: Array<{ language: string; text: string }> = [];
    const files: Array<string> = (await fs.readdir(DASHBOARD_LOCALES)).filter(
      (file: string): boolean => {
        return file.endsWith(".json");
      },
    );
    // One for each language the Dashboard speaks, so none is left unread.
    expect(
      files
        .map((file: string): string => {
          return file.replace(".json", "");
        })
        .sort(),
    ).toEqual([...SUPPORTED_DASHBOARD_LANGUAGE_CODES].sort());
    for (const file of files) {
      const words: Record<string, unknown> = JSON.parse(
        await fs.readFile(path.join(DASHBOARD_LOCALES, file), "utf8"),
      ) as Record<string, unknown>;
      for (const label of CASE_SEVERITY_LABELS) {
        const said: unknown = words[label];
        labels.push({
          language: file.replace(".json", ""),
          text: typeof said === "string" && said ? said : label,
        });
      }
    }
    return labels;
  }

  // Whether an element's words fit it, none cut short with an ellipsis.
  async function isWhole(locator: Locator): Promise<boolean> {
    return locator.evaluate((element: Element): boolean => {
      return element.scrollWidth <= element.clientWidth + 1;
    });
  }

  test("Open cases from: under the switch once Your logs is on, from High, saying which threats it is for", async ({
    page,
  }: {
    page: Page;
  }) => {
    // Off, there is nothing to open cases from.
    await openConnections(page, { width: 1280 });
    await expect(logsSwitch(page)).toHaveAttribute("aria-checked", "false");
    await expect(caseSeverityRow(page)).toHaveCount(0);

    await openConnections(page, { logs: "on", width: 1280 });
    await expect(caseSeverityShown(page)).toHaveText("High and above");
    await expect(caseSeverity(page)).toHaveAccessibleDescription(
      CASE_SEVERITY_DESCRIPTION,
    );
    const description: Locator = page.getByTestId(
      "security-logs-case-severity-description",
    );
    await expect(description).toHaveText(CASE_SEVERITY_DESCRIPTION);

    // After what the checks last did, before the kinds Your logs reads.
    await expectAbove(
      page.getByTestId("security-logs-source-status"),
      caseSeverityRow(page),
      "the status line above Open cases from",
    );
    await expectAbove(
      caseSeverityRow(page),
      page.getByTestId("security-log-format-groups"),
      "Open cases from above the kinds",
    );

    // Its label beside the dropdown, and what it is for on one line under them.
    const [label, dropdown] = (await boxesInOneFrame([
      caseSeverityRow(page).getByText("Open cases from", { exact: true }),
      page.getByTestId("security-logs-case-severity"),
    ])) as [FrameBox, FrameBox];
    expect(dropdown.x).toBeGreaterThan(label.x + label.width);
    expect(
      Math.abs(label.y + label.height / 2 - (dropdown.y + dropdown.height / 2)),
    ).toBeLessThanOrEqual(2);
    const lines: number = await description.evaluate(
      (element: Element): number => {
        return Math.round(
          element.getBoundingClientRect().height /
            parseFloat(getComputedStyle(element).lineHeight),
        );
      },
    );
    expect(lines, "the description's lines at 1280").toBe(1);

    await caseSeverity(page).click();
    const options: Locator = page.getByRole("option");
    await expect(options).toHaveText([...CASE_SEVERITY_LABELS]);
    await screenshot(page, "connections-your-logs-open-cases-from-menu", {
      clip: logsCard(page),
    });
    await page.keyboard.press("Escape");
    await expect(options).toHaveCount(0);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await caseSeverityRow(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-your-logs-open-cases-from", {
      clip: caseSeverityRow(page),
    });
  });

  test("Open cases from: a level saves at once and says Saved; Never keeps the threats as events", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { logs: "on", width: 1280 });
    await expect(caseSeverityShown(page)).toHaveText("High and above");

    await pickCaseSeverity(page, "Critical only");
    await expect(
      page.getByTestId("security-logs-case-severity-status"),
    ).toContainText("Saved");
    await expect(caseSeverityShown(page)).toHaveText("Critical only");
    expect((await fixture(page)).updates).toEqual([
      {
        modelName: "SecurityLogSource",
        id: LOGS_SOURCE_ID,
        data: { caseMinimumSeverity: "Critical" },
      },
    ]);

    // Never is the empty value: no case, and every threat still an event.
    await pickCaseSeverity(page, "Never - events only");
    await expect
      .poll(async (): Promise<number> => {
        return (await fixture(page)).updates.length;
      })
      .toBe(2);
    expect((await fixture(page)).updates[1]).toEqual({
      modelName: "SecurityLogSource",
      id: LOGS_SOURCE_ID,
      data: { caseMinimumSeverity: "" },
    });
    await expect(caseSeverityShown(page)).toHaveText("Never - events only");
    expect(await isWhole(caseSeverityShown(page))).toBe(true);
    // Only the level was written: the switch and the rest stay as they are.
    expect((await fixture(page)).creates).toEqual([]);
    await expect(logsSwitch(page)).toHaveAttribute("aria-checked", "true");
  });

  test("Open cases from: a pick the server refuses goes back, with its reason", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { logs: "on", save: "fail", width: 1280 });
    await pickCaseSeverity(page, "Low and above");

    await expect(
      page.getByTestId("security-logs-case-severity-error"),
    ).toHaveText("This change could not be saved. Please try again.");
    await expect(caseSeverityShown(page)).toHaveText("High and above");
    await expect(
      page.getByTestId("security-logs-case-severity-status"),
    ).not.toContainText("Saved");
  });

  test("Open cases from: a viewer reads the level but cannot change it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { logs: "on", role: "viewer", width: 1280 });

    await expect(caseSeverityShown(page)).toHaveText("High and above");
    // A locked react-select hides its input; the level it shows stays.
    await expect(
      page.getByRole("combobox", {
        name: "Open cases from",
        includeHidden: true,
      }),
    ).toBeDisabled();
    await expect(
      page
        .getByTestId("security-logs-case-severity")
        .locator(".ou-select__control--is-disabled"),
    ).toBeVisible();
    await page
      .getByTestId("security-logs-case-severity")
      .click({ force: true });
    await expect(page.getByRole("option")).toHaveCount(0);
    expect((await fixture(page)).updates).toEqual([]);
  });

  test("Open cases from on a phone and in the dark: the card's width, every level whole, every word readable", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { logs: "on", width: 390, height: 844 });
    await expect(caseSeverityShown(page)).toHaveText("High and above");
    await expectInside(
      page.getByTestId("security-logs-case-severity"),
      logsCard(page),
      "the dropdown inside Your logs at 390",
    );
    await pickCaseSeverity(page, "Never - events only");
    await expect(caseSeverityShown(page)).toHaveText("Never - events only");
    expect(await isWhole(caseSeverityShown(page))).toBe(true);

    /*
     * Every level, in every language the Dashboard speaks, fits the room the
     * dropdown has for its value here, measured in the font it is drawn in:
     * "Never - keep them as events only" was cut after its second word in
     * French and Russian.
     */
    const value: Locator = caseSeverityShown(page).getByTestId(
      "dropdown-value-label",
    );
    const room: number = await caseSeverityShown(page).evaluate(
      (element: Element): number => {
        return element.getBoundingClientRect().width;
      },
    );
    const font: string = await value.evaluate((element: Element): string => {
      return getComputedStyle(element).font;
    });
    const tooWide: Array<string> = await page.evaluate(
      (data: {
        labels: Array<{ language: string; text: string }>;
        font: string;
        room: number;
      }): Array<string> => {
        const context: CanvasRenderingContext2D = document
          .createElement("canvas")
          .getContext("2d") as CanvasRenderingContext2D;
        context.font = data.font;
        return data.labels
          .filter((label: { language: string; text: string }): boolean => {
            return context.measureText(label.text).width > data.room;
          })
          .map((label: { language: string; text: string }): string => {
            return `${label.language}: ${label.text}`;
          });
      },
      { labels: await caseSeverityLabelsInEveryLanguage(), font, room },
    );
    expect(tooWide, `levels wider than ${Math.round(room)}px`).toEqual([]);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await caseSeverityRow(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-your-logs-open-cases-from-phone", {
      clip: caseSeverityRow(page),
    });

    await openConnections(page, { logs: "on", theme: "dark", width: 1280 });
    await expect(caseSeverityShown(page)).toHaveText("High and above");
    expect(
      await lowContrastText(caseSeverityRow(page), MIN_CONTRAST),
      "low-contrast text in the dark",
    ).toEqual([]);
    await caseSeverityRow(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-your-logs-open-cases-from-dark", {
      clip: caseSeverityRow(page),
    });
  });

  /*
   * Your OneUptime data's Cloud audit logs: the audit logs of the cloud
   * accounts connected under Cloud, read with each account's own read. With
   * none connected the row says so, links to connecting one, and promises
   * no first check that would have nothing to read.
   */
  function cloudAuditRow(page: Page): Locator {
    return page.getByTestId("security-telemetry-source-cloud-audit");
  }

  function cloudAuditSwitch(page: Page): Locator {
    return cloudAuditRow(page).getByRole("switch", {
      name: /^Cloud audit logs/,
    });
  }

  function cloudAuditNote(page: Page): Locator {
    return page.getByTestId("security-telemetry-source-cloud-note-cloud-audit");
  }

  function cloudAuditStatus(page: Page): Locator {
    return page.getByTestId("security-telemetry-source-status-cloud-audit");
  }

  async function cloudConnectionCounts(page: Page): Promise<number> {
    return (await fixture(page)).countRequests.filter(
      (request: RecordedModelRequest): boolean => {
        return request.modelName === "CloudConnection";
      },
    ).length;
  }

  test("Cloud audit logs: last in Your OneUptime data; with no cloud account it says so and links to connecting one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { width: 1280 });

    const rows: Locator = page
      .getByTestId("security-telemetry-sources")
      .getByRole("listitem");
    await expect(rows).toHaveCount(5);
    await expect(rows.last()).toHaveAttribute(
      "data-testid",
      "security-telemetry-source-cloud-audit",
    );
    await expect(cloudAuditRow(page)).toContainText(
      "Changes, refused calls and AWS console sign-ins in the cloud accounts connected under Cloud, from their own audit logs.",
    );
    await expect(cloudAuditSwitch(page)).toHaveAttribute(
      "aria-checked",
      "false",
    );

    // One sentence, then the way to connect one.
    await expect(cloudAuditNote(page)).toHaveText(
      "No cloud account is connected yet. Connect a cloud account",
    );
    const link: Locator = cloudAuditNote(page).getByRole("link", {
      name: "Connect a cloud account",
    });
    await expect(link).toHaveAttribute("href", `${DASHBOARD}/cloud/connect`);
    // The project's cloud accounts were counted once, and nothing else said of them.
    expect(await cloudConnectionCounts(page)).toBe(1);
    await expect(
      page.getByText("No cloud account is connected yet.", { exact: false }),
    ).toHaveCount(1);
    await cloudAuditRow(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-cloud-audit-logs-no-account", {
      clip: cloudAuditRow(page),
    });

    await link.click();
    await expectPath(page, `${DASHBOARD}/cloud/connect`);
  });

  test("Cloud audit logs: turned on with no cloud account, it keeps saying so and promises no first check", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { width: 1280 });
    await expect(cloudAuditNote(page)).toBeVisible();

    await cloudAuditSwitch(page).click();
    await expect(cloudAuditSwitch(page)).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await expect(cloudAuditRow(page).getByRole("status")).toHaveText("Saved");
    const creates: Array<RecordedWrite> = (await fixture(page)).creates;
    expect(
      creates.map((write: RecordedWrite): unknown => {
        return [
          write.modelName,
          write.data?.["kind"],
          write.data?.["isEnabled"],
        ];
      }),
    ).toEqual([["SecurityTelemetrySource", "cloud-audit", true]]);

    await expect(cloudAuditNote(page)).toBeVisible();
    await expect(cloudAuditStatus(page)).toHaveCount(0);
    await expect(cloudAuditRow(page)).not.toContainText("The first check runs");
  });

  test("Cloud audit logs with a cloud account: no note; turned on, its first check comes with the account's next read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { cloud: "connected", width: 1280 });
    await expect
      .poll(async (): Promise<number> => {
        return cloudConnectionCounts(page);
      })
      .toBe(1);
    await expect(cloudAuditNote(page)).toHaveCount(0);

    await cloudAuditSwitch(page).click();
    await expect(cloudAuditRow(page).getByRole("status")).toHaveText("Saved");
    await expect(cloudAuditStatus(page)).toHaveText(
      "The first check runs with your cloud accounts' next read, within a few minutes.",
    );
    await expect(cloudAuditNote(page)).toHaveCount(0);
  });

  test("Cloud audit logs read: when, and what the last read found; a failed read says why", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, {
      cloud: "connected",
      cloudAudit: "found",
      width: 1280,
    });
    // Two sentences and the count, read aloud with a space between them.
    await expect(cloudAuditStatus(page)).toHaveText(
      "Checked 2 minutes ago. Last security event found 2 minutes ago. Found in the last check: 7",
    );
    // As read, each time held to its unit (#8794), its spaces shown in a failure.
    expect(
      withSpacesShown(
        await cloudAuditStatus(page).evaluate((element: Element): string => {
          return element.textContent || "";
        }),
      ),
    ).toBe(
      withSpacesShown(
        `Checked ${withUnit(2, "minutes")} ago. Last security event found ${withUnit(2, "minutes")} ago. Found in the last check: 7`,
      ),
    );
    await expect(cloudAuditSwitch(page)).toHaveAttribute(
      "aria-checked",
      "true",
    );

    await openConnections(page, {
      cloud: "connected",
      cloudAudit: "check-failed",
      width: 1280,
    });
    await expect(
      page.getByTestId("security-telemetry-source-last-error-cloud-audit"),
    ).toHaveText(
      "The last check failed: Could not store the audit records of this read: the database did not answer in time.",
    );
  });

  test("Cloud audit logs on a phone and in the dark: the row and its link read, and fit", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { width: 390, height: 844 });
    await expect(cloudAuditNote(page)).toBeVisible();
    await expectInside(
      cloudAuditNote(page),
      cloudAuditRow(page),
      "the note inside its row at 390",
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await cloudAuditRow(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-cloud-audit-logs-phone", {
      clip: cloudAuditRow(page),
    });

    for (const options of [
      { theme: "dark" as const },
      {
        theme: "dark" as const,
        cloud: "connected" as const,
        cloudAudit: "found" as const,
      },
    ]) {
      await openConnections(page, { ...options, width: 1280 });
      await expect(cloudAuditSwitch(page)).toBeVisible();
      expect(
        await lowContrastText(cloudAuditRow(page), MIN_CONTRAST),
        `low-contrast text in the dark (${options.cloudAudit || "off"})`,
      ).toEqual([]);
    }
    await cloudAuditRow(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-cloud-audit-logs-dark", {
      clip: cloudAuditRow(page),
    });
  });

  /*
   * The SIEMs of the destination catalog, in its order, each with the
   * first setting its Connection step asks for and the settings it folds
   * under More fields (the ones most people leave at their defaults).
   */
  const SIEMS: ReadonlyArray<{
    title: string;
    firstSetting: string;
    folded: Array<string>;
  }> = [
    {
      title: "Google SecOps",
      firstSetting: "Instance resource name",
      folded: [],
    },
    {
      title: "Splunk",
      firstSetting: "HEC URL",
      folded: ["Index", "Source type"],
    },
    {
      title: "Microsoft Sentinel",
      firstSetting: "Directory (tenant) ID",
      folded: ["Stream", "Cloud"],
    },
    {
      title: "Elastic Security",
      firstSetting: "Elasticsearch URL",
      folded: ["Data stream"],
    },
  ];

  test("Send to your SIEM picks the SIEM first, then opens that SIEM's own settings", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);

    // The empty state's button and the card's Add destination open the same form.
    await siemCard(page)
      .getByRole("button", { name: "Send to your SIEM", exact: true })
      .click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Send to your SIEM",
    });
    await expect(dialog).toBeVisible();
    await expect(dialog.locator("[aria-current='step']")).toHaveText("SIEM");
    await expect(dialog.getByRole("radio")).toHaveCount(SIEMS.length);
    /*
     * Each card says in a line of its own how OneUptime sends to that SIEM;
     * what is sent - detections, or every event - is the form's last step,
     * not four repeats of one sentence.
     */
    for (const definition of SecurityEventDestinationCatalog) {
      const card: Locator = dialog
        .locator("[role='radio']")
        .filter({ hasText: definition.title });
      await expect(card).toContainText(definition.description);
      await expect(card).not.toContainText("detections");
    }
    expect(
      new Set(
        SecurityEventDestinationCatalog.map(
          (definition: SecurityEventDestinationDefinition): string => {
            return definition.description;
          },
        ),
      ).size,
    ).toBe(SecurityEventDestinationCatalog.length);
    await screenshot(page, "connections-siem-picker-desktop", {
      fullPage: false,
    });
    await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(page.getByRole("dialog")).toHaveCount(0);

    for (const siem of SIEMS) {
      await siemCard(page)
        .getByRole("button", { name: "Add destination", exact: true })
        .click();
      await expect(dialog).toBeVisible();
      await expect(dialog.locator("[aria-current='step']")).toHaveText("SIEM");

      await dialog
        .locator("[role='radio']")
        .filter({ hasText: siem.title })
        .click();
      await dialog.getByRole("button", { name: "Next", exact: true }).click();
      await expect(dialog.locator("[aria-current='step']")).toHaveText(
        "Connection",
      );
      // That SIEM's settings, and none of another's.
      await expect(
        dialog.getByText(siem.firstSetting, { exact: true }).first(),
      ).toBeVisible();
      for (const other of SIEMS) {
        if (other.title !== siem.title) {
          await expect(
            dialog.getByText(other.firstSetting, { exact: true }),
          ).toHaveCount(0);
        }
      }
      // What most people leave at its default waits under More fields.
      const moreFields: Locator = dialog.getByRole("button", {
        name: /^More fields/,
      });
      if (siem.folded.length === 0) {
        await expect(moreFields).toHaveCount(0);
      } else {
        await expect(moreFields).toHaveAttribute("aria-expanded", "false");
        await expect(dialog.getByTestId("folded-section-item")).toHaveText(
          siem.folded,
        );
        for (const title of siem.folded) {
          await expect(
            dialog.getByLabel(new RegExp(`^${escapeRegExp(title)}`)),
          ).toBeHidden();
        }
      }
      // Nothing is filled in, so there is nothing to test yet.
      await expect(
        dialog.getByTestId("security-event-destination-send-test"),
      ).toBeDisabled();
      if (siem.title === "Splunk") {
        await screenshot(page, "connections-siem-form-desktop", {
          fullPage: false,
        });
      }

      await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
      await expect(page.getByRole("dialog")).toHaveCount(0);
    }

    expect((await fixture(page)).creates).toEqual([]);
  });

  test("each SIEM's row says what it is sent under its name and how sending goes, and the table fits its card", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1280, 1440]) {
      await openConnections(page, { siem: "rows", width });
      const card: Locator = siemCard(page);
      const rows: Locator = card.locator("tbody tr");
      await expect(rows).toHaveCount(3);

      /*
       * Two columns between the row's checkbox and its actions: what it is
       * sent reads under its name, not beside it.
       */
      const headers: Array<string> = (
        await card.locator("thead th").allInnerTexts()
      ).map((text: string): string => {
        return text.trim();
      });
      expect(headers).toEqual([
        "Select all items",
        "Name",
        "Status",
        "Actions",
      ]);
      await expect(
        card.getByTestId("security-event-destination-detail"),
      ).toHaveText([
        "Google SecOps · Detections only",
        "Google SecOps · All security events",
        "Google SecOps · Detections only",
      ]);

      // Sending, failing, and not sent yet: when it last sent, where it has.
      await expect(rows.nth(0)).toContainText("Sending");
      await expect(rows.nth(1)).toContainText("Failing");
      await expect(rows.nth(2)).toContainText("Starting");
      await expect(
        card.getByTestId("security-event-destination-last-sent"),
      ).toHaveCount(2);
      // A failing SIEM's one button shows why; the others send a test.
      await expect(
        rows.nth(1).getByRole("button", { name: "View Error" }),
      ).toBeVisible();
      await expect(
        rows.nth(0).getByRole("button", { name: "Send a test event" }),
      ).toBeVisible();

      /*
       * Nothing scrolls sideways under the sticky actions: a Sends column
       * of its own ran the table past its card, and the actions covered
       * the status.
       */
      const overflow: number = await card
        .locator("table")
        .evaluate((element: Element): number => {
          const box: HTMLElement = element.parentElement as HTMLElement;
          return box.scrollWidth - box.clientWidth;
        });
      expect(
        overflow,
        `${width}: the table scrolls sideways`,
      ).toBeLessThanOrEqual(1);
      for (let index: number = 0; index < 3; index++) {
        const [status, actions] = (await boxesInOneFrame([
          rows.nth(index).locator("td").nth(2).locator(":scope > *").first(),
          rows.nth(index).getByTestId("row-actions"),
        ])) as [FrameBox, FrameBox];
        expect(
          status.x + status.width,
          `${width}: row ${index + 1}'s status runs under its actions`,
        ).toBeLessThanOrEqual(actions.x + 1);
      }
      await expectNoSidewaysScroll(page, { tolerance: 1 });
    }

    await siemCard(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-siem-rows-desktop", {
      clip: siemCard(page),
    });
  });

  function toolsCard(page: Page): Locator {
    return page.getByTestId("card").filter({
      has: page.getByRole("heading", {
        level: 2,
        name: "Your security tools",
        exact: true,
      }),
    });
  }

  /*
   * Your security tools was twice its card's width at 1280 with all eight
   * columns, its times out of sight under the row's buttons (#5246). Each
   * tool's provider, and what it imports, sits under its name, as each
   * SIEM's does; when it last polled and last brought an event in read as
   * how long ago; Status (Health says Paused), the poll interval and the
   * last successful poll wait in Customize Columns. The table fits.
   */
  test("each tool's row says what it is under its name, its times as how long ago, and the table fits its card", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1280, 1440]) {
      await open(page, CONNECTIONS_PATH, { tools: "rows", width });
      const card: Locator = toolsCard(page);
      const rows: Locator = card.locator("tbody tr");
      await expect(rows).toHaveCount(3, { timeout: 30000 });

      const headers: Array<string> = (
        await card.locator("thead th").allInnerTexts()
      ).map((text: string): string => {
        return text.replace(/\s+/g, " ").trim();
      });
      expect(headers).toEqual([
        "Select all items",
        "Name",
        "Health",
        "Last Polled",
        "Last Event Imported",
        "Actions",
      ]);

      // What each is, under its name, in the fixture's order.
      await expect(
        card.getByTestId("security-event-connection-provider"),
      ).toHaveText([
        "Okta System Log",
        "Microsoft Defender XDR",
        "Google SecOps · Alerts only",
      ]);
      const okta: Locator = rows.filter({ hasText: "Okta production" });
      const [name, provider] = (await boxesInOneFrame([
        okta.getByTestId("security-list-name"),
        okta.getByTestId("security-event-connection-provider"),
      ])) as [FrameBox, FrameBox];
      expect(provider.y).toBeGreaterThanOrEqual(name.y + name.height - 1);
      expect(Math.abs(provider.x - name.x)).toBeLessThanOrEqual(1);

      // Health, then how long ago it polled and an event came in.
      await expect(okta).toContainText("2 minutes ago");
      await expect(okta).toContainText("3 minutes ago");
      await expect(
        rows.filter({ hasText: "Google SecOps detections" }),
      ).toContainText("Schedule paused");
      await expect(
        rows
          .filter({ hasText: "Defender XDR - EU tenant" })
          .getByRole("button", { name: "View Error" }),
      ).toBeVisible();

      // Nothing scrolls sideways under the sticky actions.
      const overflow: number = await card
        .getByTestId("table-scroll")
        .evaluate((element: Element): number => {
          return element.scrollWidth - element.clientWidth;
        });
      expect(
        overflow,
        `${width}: the table scrolls sideways`,
      ).toBeLessThanOrEqual(1);
      await expect(card.getByTestId("table-scroll")).toHaveAttribute(
        "data-overflowing",
        "false",
      );
      await expectNoSidewaysScroll(page, { tolerance: 1 });
    }

    await toolsCard(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-tools-rows-desktop", {
      clip: toolsCard(page),
    });
  });

  /*
   * "Your security tools at 1280 cuts its Health pills to 8rem by the shared
   * table give-way rule; they are whole at 1440" - the maintainer's
   * follow-up to #5344. The table found the room it lacked at 1280 by
   * cutting the one word each row is read for ("Last poll succ...",
   * "Schedule pau..."), while the column of names beside them held on to a
   * product's name that never broke ("Microsoft Defender XDR"). A product's
   * name breaks between its words when it alone is wider than its column
   * now, and the pills are whole.
   */
  test("1280: every Health pill is whole, the name column wrapping a line more instead", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, CONNECTIONS_PATH, { tools: "rows", width: 1280 });
    const card: Locator = toolsCard(page);
    await expect(card.locator("tbody tr")).toHaveCount(3, { timeout: 30000 });

    interface HealthCell {
      text: string;
      give: string | null;
      isCut: boolean;
    }

    // Read in one frame, once the table has fitted itself to its card.
    const read: () => Promise<Array<HealthCell>> = async (): Promise<
      Array<HealthCell>
    > => {
      return await card.evaluate((element: Element): Array<HealthCell> => {
        const headers: Array<string> = Array.from(
          element.querySelectorAll("thead th"),
        ).map((th: Element): string => {
          return (th.textContent || "").trim();
        });
        const column: number = headers.indexOf("Health");

        return Array.from(element.querySelectorAll("tbody tr")).map(
          (row: Element): HealthCell => {
            const cell: Element = row.querySelectorAll("td")[column] as Element;
            const value: Element | null =
              cell.querySelector("[data-table-value]");

            return {
              text: ((cell as HTMLElement).innerText || "").trim(),
              give: value ? value.getAttribute("data-give") : null,
              // Anything in the cell narrower than its own words.
              isCut: Array.from(cell.querySelectorAll("*")).some(
                (part: Element): boolean => {
                  return part.scrollWidth > part.clientWidth + 1;
                },
              ),
            };
          },
        );
      });
    };

    await expect
      .poll(async (): Promise<Array<string | null>> => {
        return (await read()).map((cell: HealthCell): string | null => {
          return cell.give;
        });
      })
      .toEqual([null, null, null]);

    const health: Array<HealthCell> = await read();

    expect(
      health.map((cell: HealthCell): string => {
        return cell.text;
      }),
    ).toEqual(["Last poll succeeded", "Last poll failed", "Schedule paused"]);
    for (const cell of health) {
      expect(cell.isCut, `${cell.text} is cut short`).toBe(false);
    }

    // The product's name is all there, on as many lines as its column needs.
    await expect(
      card
        .locator("tbody tr")
        .filter({ hasText: "Defender XDR - EU tenant" })
        .getByTestId("security-event-connection-provider"),
    ).toHaveText("Microsoft Defender XDR");

    // And the table still fits its card: nothing scrolls sideways.
    const overflow: number = await card
      .getByTestId("table-scroll")
      .evaluate((element: Element): number => {
        return element.scrollWidth - element.clientWidth;
      });
    expect(overflow).toBeLessThanOrEqual(1);
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    await toolsCard(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-tools-health-whole-1280", {
      clip: toolsCard(page),
    });
  });

  /*
   * "Your security tools: the Health pills are cut off in Russian at
   * 1280px" (#6891). Russian, German and Hindi words for a poll's state run
   * longer than the English, and the table found the room it lacked by
   * cutting them to the 8rem a value gives way to: "Последний о...",
   * "Частичный и...", "Расписание п...". A Health pill now wraps onto a
   * next line instead, between its words and never inside one - held at
   * 8rem, "приостановлено" broke into "приостановле / но" - so each state
   * reads whole, every one of them (?tools=states), beside the side menu at
   * 1280 and at 1440, in Arabic and Persian too, read from the right.
   *
   * And the table fits its card. In Russian at 1280 the row's
   * "Проверить подключение" left it some 80px wider, and Last Event
   * Imported ran under the sticky buttons ("3 мин", "Никог"): there Last
   * Polled gives way (TableFit), drawn under Last Event Imported with its
   * name before it and its time whole on one line. Where the rows fit, it
   * keeps its column.
   */
  const HEALTH_STATES: ReadonlyArray<string> = [
    "Last poll succeeded",
    "Last poll failed",
    "Schedule paused",
    "Partial import",
    "Polling, no events imported yet",
    "Poll overdue",
    "Catching up",
    "Waiting for first poll",
    "No records returned",
    "Details unavailable",
  ];

  for (const language of ["ru", "de", "hi", "ar", "fa"] as const) {
    test(`${language}: every Health state reads whole at 1280 and 1440, wrapping between its words`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const locale: Record<string, string> = JSON.parse(
        await fs.readFile(
          path.join(DASHBOARD_LOCALES, `${language}.json`),
          "utf8",
        ),
      ) as Record<string, string>;
      const expected: Array<string> = HEALTH_STATES.map(
        (state: string): string => {
          const worded: string | undefined = locale[state];

          expect(worded, `${language} words "${state}"`).toBeTruthy();
          expect(worded).not.toBe(state);

          return worded as string;
        },
      );

      await open(page, CONNECTIONS_PATH, {
        tools: "states",
        lang: language,
        width: 1280,
      });
      // The card's heading is in the page's language: found by its rows.
      const card: Locator = page.getByTestId("card").filter({
        has: page.getByTestId("security-event-connection-provider"),
      });
      await expect(card.locator("tbody tr")).toHaveCount(HEALTH_STATES.length, {
        timeout: 30000,
      });

      interface HealthPill {
        text: string;
        give: string | null;
        isCut: boolean;
        // Each word drawn on more than one line.
        brokenWords: Array<string>;
        lines: number;
      }

      // Read in one frame, once the table has fitted itself to its card.
      const read: () => Promise<Array<HealthPill>> = async (): Promise<
        Array<HealthPill>
      > => {
        return await card.evaluate((element: Element): Array<HealthPill> => {
          return Array.from(element.querySelectorAll("tbody tr")).map(
            (row: Element): HealthPill => {
              const pill: Element = row.querySelector(
                "td [data-testid=pill]",
              ) as Element;
              const cell: Element = pill.closest("td") as Element;
              const words: Element = pill.querySelector(
                "[data-testid=pill-text]",
              ) as Element;
              const value: Element | null = pill.closest("[data-table-value]");
              const node: Node = words.firstChild as Node;
              const text: string = node.textContent || "";
              const brokenWords: Array<string> = [];
              const tops: Set<number> = new Set();
              let start: number = 0;

              // Each word's own boxes: one line each, or it was broken.
              for (const word of text.split(" ")) {
                const range: Range = document.createRange();
                range.setStart(node, start);
                range.setEnd(node, start + word.length);
                const wordTops: Set<number> = new Set(
                  Array.from(range.getClientRects())
                    .filter((rect: DOMRect): boolean => {
                      return rect.width > 0;
                    })
                    .map((rect: DOMRect): number => {
                      return Math.round(rect.top / 4);
                    }),
                );
                if (wordTops.size > 1) {
                  brokenWords.push(word);
                }
                wordTops.forEach((top: number) => {
                  tops.add(top);
                });
                start += word.length + 1;
              }

              return {
                text: text,
                give: value ? value.getAttribute("data-give") : null,
                // Anything in the cell narrower than its own words.
                isCut: Array.from(cell.querySelectorAll("*")).some(
                  (part: Element): boolean => {
                    return part.scrollWidth > part.clientWidth + 1;
                  },
                ),
                brokenWords: brokenWords,
                lines: tops.size,
              };
            },
          );
        });
      };

      for (const width of [1280, 1440]) {
        await page.setViewportSize({ width, height: 1000 });

        await expect
          .poll(async (): Promise<Array<unknown>> => {
            return (await read()).map((pill: HealthPill): unknown => {
              return {
                text: pill.text,
                give: pill.give,
                isCut: pill.isCut,
                brokenWords: pill.brokenWords,
              };
            });
          })
          .toEqual(
            expected.map((text: string): unknown => {
              return { text, give: null, isCut: false, brokenWords: [] };
            }),
          );

        // A state wraps only where it must: some read on one line.
        const pills: Array<HealthPill> = await read();
        expect(
          pills.some((pill: HealthPill): boolean => {
            return pill.lines === 1;
          }),
          `${language} ${width}: some state on one line`,
        ).toBe(true);

        // The table fits its card: nothing runs under the sticky buttons.
        const overflow: number = await card
          .getByTestId("table-scroll")
          .evaluate((element: Element): number => {
            return element.scrollWidth - element.clientWidth;
          });
        expect(overflow, `${language} ${width}`).toBeLessThanOrEqual(1);
        await expectNoSidewaysScroll(page, { tolerance: 1 });

        /*
         * Last Polled keeps its column where the rows fit; in Russian at
         * 1280 it is under Last Event Imported, named, its time whole.
         */
        const isFolded: boolean = language === "ru" && width === 1280;
        const headers: Array<string> = (
          await card.locator("thead th").allInnerTexts()
        ).map((text: string): string => {
          return text.replace(/\s+/g, " ").trim();
        });
        expect(
          headers.includes(locale["Last Polled"] as string),
          `${language} ${width}: Last Polled is a column`,
        ).toBe(!isFolded);
        expect(headers).toContain(
          (locale["Last Event Imported"] as string).replace(/\s+/g, " "),
        );

        interface FoldedTime {
          title: string;
          lines: number;
          isUnderLastEventImported: boolean;
        }

        const foldedTimes: Array<FoldedTime> = await card.evaluate(
          (element: Element): Array<FoldedTime> => {
            return Array.from(
              element.querySelectorAll(
                "tbody [data-testid=table-folded-value]",
              ),
            ).map((value: Element): FoldedTime => {
              const time: Element | null = value.querySelector(
                "[data-testid=relative-time-cell]",
              );
              const range: Range = document.createRange();
              if (time) {
                range.selectNodeContents(time);
              }

              return {
                title:
                  value.querySelector("[data-testid=table-folded-title]")
                    ?.textContent || "",
                lines: new Set(
                  Array.from(range.getClientRects())
                    .filter((rect: DOMRect): boolean => {
                      return rect.width > 0;
                    })
                    .map((rect: DOMRect): number => {
                      return Math.round(rect.top / 4);
                    }),
                ).size,
                // The cell's own value, above it, is Last Event Imported's time.
                isUnderLastEventImported: Boolean(
                  value
                    .closest("td")
                    ?.querySelector(
                      "[data-testid=table-folded-values] > div:first-child [data-testid=relative-time-cell]",
                    ),
                ),
              };
            });
          },
        );
        expect(foldedTimes, `${language} ${width}: folded times`).toEqual(
          isFolded
            ? HEALTH_STATES.map((): FoldedTime => {
                return {
                  title: locale["Last Polled"] as string,
                  lines: 1,
                  isUnderLastEventImported: true,
                };
              })
            : [],
        );

        await card.scrollIntoViewIfNeeded();
        await screenshot(
          page,
          `connections-tools-health-${language}-${width}`,
          {
            clip: card,
          },
        );
      }
    });
  }

  /*
   * The two tables of products on this page draw a product the same way: its
   * one-colour mark on a tile of one size, the name as far from the tile,
   * the tile level with the name's first line. Your security tools drew its
   * marks bare and small, Send to your SIEM on tiles, one under the other.
   */
  for (const width of [1280, 390]) {
    test(`${width}: Your security tools and Send to your SIEM draw a product's mark the same way`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, CONNECTIONS_PATH, {
        tools: "rows",
        siem: "rows",
        width,
      });

      interface MarkLayout {
        width: number;
        height: number;
        gap: number;
        topToName: number;
        drawings: number;
        images: number;
      }

      const layoutsIn: (card: Locator) => Promise<Array<MarkLayout>> = async (
        card: Locator,
      ): Promise<Array<MarkLayout>> => {
        await expect(card.locator("[data-provider-logo]")).toHaveCount(3, {
          timeout: 30000,
        });
        return card
          .locator("[data-provider-logo]")
          .evaluateAll((tiles: Array<Element>): Array<MarkLayout> => {
            return tiles.map((tile: Element): MarkLayout => {
              const box: DOMRect = tile.getBoundingClientRect();
              const words: Element = tile.nextElementSibling as Element;
              /*
               * The name's first line as its glyphs sit, from a range over
               * its first words: the same measure whether the name is a
               * block (Your security tools) or a line of text (a SIEM's).
               */
              const walker: TreeWalker = document.createTreeWalker(
                words,
                NodeFilter.SHOW_TEXT,
              );
              let text: Node | null = walker.nextNode();
              while (text && !(text.textContent || "").trim()) {
                text = walker.nextNode();
              }
              const range: Range = document.createRange();
              range.selectNodeContents(text as Node);
              const nameBox: DOMRect = range.getClientRects()[0] as DOMRect;

              return {
                width: Math.round(box.width),
                height: Math.round(box.height),
                gap: Math.round(words.getBoundingClientRect().left - box.right),
                topToName: Math.round(nameBox.top - box.top),
                drawings: tile.querySelectorAll("svg").length,
                images: tile.querySelectorAll("img").length,
              };
            });
          });
      };

      const tools: Array<MarkLayout> = await layoutsIn(toolsCard(page));
      const siems: Array<MarkLayout> = await layoutsIn(siemCard(page));
      const first: MarkLayout = siems[0] as MarkLayout;

      expect(first.width).toBe(32);
      expect(first.height).toBe(32);
      for (const layout of [...tools, ...siems]) {
        expect(layout.width).toBe(first.width);
        expect(layout.height).toBe(first.height);
        expect(Math.abs(layout.gap - first.gap)).toBeLessThanOrEqual(1);
        expect(
          Math.abs(layout.topToName - first.topToName),
        ).toBeLessThanOrEqual(2);
        // One inline drawing, never a picture.
        expect(layout.drawings).toBe(1);
        expect(layout.images).toBe(0);
      }

      await expectNoSidewaysScroll(page, { tolerance: 1 });
    });
  }

  test("a phone reads each tool as a card: its name over what it is, then its health and times", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, CONNECTIONS_PATH, { tools: "rows", width: 390 });
    const card: Locator = toolsCard(page);
    await expect(
      card.getByTestId("security-event-connection-provider"),
    ).toHaveCount(3, { timeout: 30000 });
    await expect(
      card.getByTestId("security-event-connection-provider").nth(2),
    ).toHaveText("Google SecOps · Alerts only");
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await toolsCard(page).scrollIntoViewIfNeeded();
    await screenshot(page, "connections-tools-rows-phone", {
      clip: toolsCard(page),
    });
  });

  test("dark theme and a phone", async ({ page }: { page: Page }) => {
    await openConnections(page, { theme: "dark" });
    await expect(logsSwitch(page)).toBeVisible();
    await screenshot(page, "connections-cards-dark");

    await openConnections(page, { width: 390 });
    await expect(logsSwitch(page)).toBeVisible();
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshot(page, "connections-cards-phone");
  });

  function logsCard(page: Page): Locator {
    return page.getByTestId("card").filter({
      has: page.getByRole("heading", {
        level: 2,
        name: "Your logs",
        exact: true,
      }),
    });
  }

  /*
   * Your logs lists its fifteen kinds by where they come from: each group
   * one list, a kind a row, as Your OneUptime data lists its sources under
   * it. Where the card itself is 44rem wide the groups flow down two
   * newspaper columns - Servers and Cloud in the first, Security devices
   * (its five kinds, the firewalls among them) and Applications in the
   * second - each kept whole, and the columns end near each other; below
   * that they stack: beside the side menu at a 768 window the card is about
   * 370px wide, whatever the window says. Ten bordered tiles in rows of
   * three left an empty third in two of the groups and made the card the
   * longest on the page; a grid's rows then left half a card of nothing
   * beside Applications once Security devices had five kinds.
   */
  const LOG_KIND_GROUPS: ReadonlyArray<{ id: string; kinds: number }> = [
    { id: "servers", kinds: 3 },
    { id: "cloud", kinds: 5 },
    { id: "security-devices", kinds: 5 },
    { id: "applications", kinds: 2 },
  ];
  const LOG_KIND_COUNT: number = LOG_KIND_GROUPS.reduce(
    (total: number, group: { kinds: number }): number => {
      return total + group.kinds;
    },
    0,
  );
  // The groups each column holds, top to bottom, where there are two.
  const LOG_KIND_COLUMNS: ReadonlyArray<ReadonlyArray<string>> = [
    ["servers", "cloud"],
    ["security-devices", "applications"],
  ];
  const LOG_KIND_LAYOUTS: ReadonlyArray<{ width: number; columns: number }> = [
    { width: 1440, columns: 2 },
    { width: 1280, columns: 2 },
    { width: 1024, columns: 1 },
    { width: 768, columns: 1 },
    { width: 390, columns: 1 },
  ];

  interface LogKindGroupLayout {
    id: string;
    group: Box;
    list: Box;
    kinds: Array<Box>;
  }

  // Every group's box, its list's and its kinds', read in one frame.
  async function logKindGroupLayouts(
    page: Page,
  ): Promise<Array<LogKindGroupLayout>> {
    return page
      .getByTestId("security-log-format-groups")
      .evaluate((root: Element): Array<LogKindGroupLayout> => {
        const box: (element: Element) => Box = (element: Element): Box => {
          const rect: DOMRect = element.getBoundingClientRect();
          return {
            x: rect.left + window.scrollX,
            y: rect.top + window.scrollY,
            width: rect.width,
            height: rect.height,
          };
        };
        return Array.from(root.children).map(
          (group: Element): LogKindGroupLayout => {
            const list: Element = group.querySelector("ul") as Element;
            return {
              id: (group.getAttribute("data-testid") || "").replace(
                "security-log-format-group-",
                "",
              ),
              group: box(group),
              list: box(list),
              kinds: Array.from(list.children).map(box),
            };
          },
        );
      });
  }

  for (const layout of LOG_KIND_LAYOUTS) {
    test(`${layout.width}: Your logs' groups flow down ${layout.columns} column${layout.columns === 1 ? "" : "s"}, each whole, each kind a row of its group's list`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConnections(page, { width: layout.width, height: 1000 });
      await expectNoSidewaysScroll(page, { tolerance: 1 });

      const groups: Array<LogKindGroupLayout> = await logKindGroupLayouts(page);
      const byId: (id: string) => LogKindGroupLayout = (
        id: string,
      ): LogKindGroupLayout => {
        return groups.find((group: LogKindGroupLayout): boolean => {
          return group.id === id;
        }) as LogKindGroupLayout;
      };

      // The groups, in order, for the eye and for a screen reader alike.
      expect(
        groups.map((group: LogKindGroupLayout): string => {
          return group.id;
        }),
      ).toEqual(
        LOG_KIND_GROUPS.map((group: { id: string }): string => {
          return group.id;
        }),
      );

      const columns: ReadonlyArray<ReadonlyArray<string>> =
        layout.columns === 2
          ? LOG_KIND_COLUMNS
          : [
              LOG_KIND_GROUPS.map((group: { id: string }): string => {
                return group.id;
              }),
            ];
      const width: number = (groups[0] as LogKindGroupLayout).group.width;

      for (const column of columns) {
        const first: LogKindGroupLayout = byId(column[0] as string);
        for (let index: number = 0; index < column.length; index++) {
          const group: LogKindGroupLayout = byId(column[index] as string);
          // Whole in its column: a group split between two would span both.
          expect(
            Math.abs(group.group.width - width),
            `${group.id} as wide as a column at ${layout.width}`,
          ).toBeLessThanOrEqual(1);
          expect(
            Math.abs(group.group.x - first.group.x),
            `${group.id} in ${first.id}'s column at ${layout.width}`,
          ).toBeLessThanOrEqual(1);
          if (index > 0) {
            const above: LogKindGroupLayout = byId(column[index - 1] as string);
            expect(
              group.group.y,
              `${group.id} under ${above.id} at ${layout.width}`,
            ).toBeGreaterThanOrEqual(above.group.y + above.group.height);
          }
        }
      }

      if (layout.columns === 2) {
        const left: LogKindGroupLayout = byId("servers");
        const right: LogKindGroupLayout = byId("security-devices");
        // Side by side, the second column starting where the first does.
        expect(right.group.x).toBeGreaterThan(left.group.x + left.group.width);
        expect(Math.abs(right.group.y - left.group.y)).toBeLessThanOrEqual(1);
        /*
         * And ending near each other: closer than the smallest group is
         * tall, so no group could even them out by moving across.
         */
        const bottom: (ids: ReadonlyArray<string>) => number = (
          ids: ReadonlyArray<string>,
        ): number => {
          const last: LogKindGroupLayout = byId(ids[ids.length - 1] as string);
          return last.group.y + last.group.height;
        };
        const smallest: number = Math.min(
          ...groups.map((group: LogKindGroupLayout): number => {
            return group.group.height;
          }),
        );
        expect(
          Math.abs(
            bottom(LOG_KIND_COLUMNS[0] as ReadonlyArray<string>) -
              bottom(LOG_KIND_COLUMNS[1] as ReadonlyArray<string>),
          ),
          `the columns' ends at ${layout.width}`,
        ).toBeLessThan(smallest);
      }

      // A kind a row: the list's whole width, each under the one before.
      for (const group of groups) {
        const expected: number = (
          LOG_KIND_GROUPS.find((item: { id: string }): boolean => {
            return item.id === group.id;
          }) as { kinds: number }
        ).kinds;
        expect(group.kinds, group.id).toHaveLength(expected);
        group.kinds.forEach((kind: Box, index: number): void => {
          expect(Math.abs(kind.x - group.list.x)).toBeLessThanOrEqual(1.5);
          expect(Math.abs(kind.width - group.list.width)).toBeLessThanOrEqual(
            3,
          );
          if (index > 0) {
            const above: Box = group.kinds[index - 1] as Box;
            expect(kind.y).toBeGreaterThanOrEqual(above.y + above.height - 1);
          }
        });
      }

      const card: Locator = logsCard(page);
      const allKinds: Locator = card.locator(
        "li[data-testid^='security-log-format-']",
      );
      await expect(allKinds).toHaveCount(LOG_KIND_COUNT);
      for (let index: number = 0; index < LOG_KIND_COUNT; index++) {
        await expectInside(
          allKinds.nth(index),
          card,
          `kind ${index} inside Your logs`,
        );
      }
    });
  }

  /*
   * Once Your logs is on, each kind says what the checks found of it, behind
   * a dot that reads down the list at a glance: green while the last check
   * found some, grey once some were found before, an empty ring while none
   * has been. ?logs=found has every state: Windows events and CEF found by
   * the last check, SSH sign-ins, AWS CloudTrail and Azure before, the rest
   * never.
   */
  const KIND_HEALTH: ReadonlyArray<{
    kind: string;
    health: "found-now" | "found-before" | "not-yet";
    text: string;
  }> = [
    {
      kind: "ssh-sign-in",
      health: "found-before",
      text: "Last found 3 hours ago",
    },
    { kind: "sudo", health: "not-yet", text: "None found yet" },
    {
      kind: "windows-events",
      health: "found-now",
      text: "Found in the last check: 12",
    },
    {
      kind: "aws-cloudtrail",
      health: "found-before",
      text: "Last found 2 days ago",
    },
    { kind: "google-cloud-audit", health: "not-yet", text: "None found yet" },
    {
      kind: "azure-activity",
      health: "found-before",
      text: "Last found 9 days ago",
    },
    { kind: "cef", health: "found-now", text: "Found in the last check: 3" },
    { kind: "leef", health: "not-yet", text: "None found yet" },
    { kind: "palo-alto", health: "not-yet", text: "None found yet" },
    { kind: "fortigate", health: "not-yet", text: "None found yet" },
    { kind: "cisco-asa", health: "not-yet", text: "None found yet" },
    { kind: "kubernetes-audit", health: "not-yet", text: "None found yet" },
    { kind: "web-attack", health: "not-yet", text: "None found yet" },
  ];

  for (const theme of ["light", "dark"] as const) {
    test(`${theme}: each kind says its health behind a dot, every word readable`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConnections(page, { logs: "found", theme, width: 1280 });

      await expect(page.getByTestId("security-logs-source-status")).toHaveText(
        "Checked 2 minutes ago. Last security event found 2 minutes ago.",
      );

      for (const item of KIND_HEALTH) {
        const line: Locator = page.getByTestId(
          `security-log-format-health-${item.kind}`,
        );
        await expect(line).toHaveText(item.text);
        await expect(line).toHaveAttribute("data-health", item.health);

        const dot: Locator = page.getByTestId(
          `security-log-format-health-dot-${item.kind}`,
        );
        const paint: { background: string; border: string; size: number } =
          await dot.evaluate(
            (
              element: Element,
            ): { background: string; border: string; size: number } => {
              const style: CSSStyleDeclaration = getComputedStyle(element);
              return {
                background: style.backgroundColor,
                border: style.borderTopWidth,
                size: Math.round(element.getBoundingClientRect().width),
              };
            },
          );
        expect(paint.size, `${item.kind} dot`).toBe(8);
        if (item.health === "found-now") {
          // Emerald 500, the same in both themes.
          expect(paint.background, item.kind).toBe("rgb(16, 185, 129)");
        } else if (item.health === "found-before") {
          expect(paint.background, item.kind).not.toBe(TRANSPARENT);
          expect(paint.border, item.kind).toBe("0px");
        } else {
          // An empty ring.
          expect(paint.background, item.kind).toBe(TRANSPARENT);
          expect(paint.border, item.kind).toBe("1px");
        }
      }

      expect(
        await lowContrastText(
          page.getByTestId("security-log-format-groups"),
          MIN_CONTRAST,
        ),
        `low-contrast text in ${theme}`,
      ).toEqual([]);

      await screenshot(page, `connections-your-logs-found-${theme}`, {
        clip: logsCard(page),
      });
    });
  }

  // The folded section's header, named by its title.
  const CHECK_A_LOG_LINE: RegExp = /Check a log line/;

  function lineCheck(page: Page): Locator {
    return page.getByTestId("security-log-line-check");
  }

  /*
   * Opens the section and brings its box to the middle of the screen, so a
   * menu opened from it has room to hang below its trigger.
   */
  async function openLineCheck(page: Page): Promise<void> {
    await page.getByRole("button", { name: CHECK_A_LOG_LINE }).click();
    await expect(lineCheck(page)).toBeVisible();
    await lineCheck(page)
      .getByRole("textbox", { name: "Log line" })
      .evaluate((element: Element): void => {
        element.scrollIntoView({ block: "center" });
      });
  }

  function examplesTrigger(page: Page): Locator {
    return page.getByTestId("security-log-line-check-examples");
  }

  /*
   * The heights a menu's items come in, each rounded: one height for a menu
   * whose every name keeps one line (the examples menu is the wide one,
   * where 14rem broke "Azure activity and Entra ID logs" in two, and 20rem
   * "Azure Key Vault, Storage and SQL logs").
   */
  async function menuItemHeights(menu: Locator): Promise<Array<number>> {
    const heights: Array<number> = await menu
      .getByRole("menuitem")
      .evaluateAll((items: Array<Element>): Array<number> => {
        return items.map((item: Element): number => {
          return Math.round(item.getBoundingClientRect().height);
        });
      });
    return Array.from(new Set(heights));
  }

  // What every kind is called, as Your logs and the menu name it, in order.
  const LOG_KIND_TITLES: ReadonlyArray<string> = [
    "SSH sign-ins",
    "sudo",
    "Windows events",
    "AWS CloudTrail",
    "Google Cloud audit logs",
    "Azure activity and Entra ID logs",
    "Azure Key Vault, Storage and SQL logs",
    "OpenStack audit trail",
    "CEF",
    "LEEF",
    "Palo Alto Networks",
    "Fortinet FortiGate",
    "Cisco ASA",
    "Kubernetes audit logs",
    "Web attacks",
  ];

  // label: value, for each field a checked event shows.
  async function checkedFields(page: Page): Promise<Array<string>> {
    return lineCheck(page)
      .getByTestId("security-log-line-check-field")
      .evaluateAll((fields: Array<Element>): Array<string> => {
        return fields.map((field: Element): string => {
          return `${field.querySelector("dt")?.textContent}: ${
            field.querySelector("dd")?.textContent
          }`;
        });
      });
  }

  /*
   * Check a log line has the server read a line as the scans read the
   * project's logs, with its trusted proxies (#11046), so the client it
   * names is the one a stored event names. Its examples are one menu at the
   * end of the box's label row, as a form field keeps its setup guide link
   * there; a pick fills the box and checks it at once. Nothing is saved:
   * each check asks the server to read its line, and for nothing else.
   */
  test("Check a log line: Try an example checks a line of each kind as the scans read it, and saves nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { logs: "on", width: 1280 });
    await openLineCheck(page);

    const input: Locator = lineCheck(page).getByRole("textbox", {
      name: "Log line",
    });
    await expect(input).toHaveAccessibleDescription(
      "OneUptime reads it as its scans read your logs, with your trusted proxies, and saves nothing.",
    );
    await expect(
      lineCheck(page).getByTestId("security-log-line-check-run"),
    ).toBeDisabled();

    // Named by the words it shows, never MoreMenu's "More options".
    await expect(examplesTrigger(page)).toHaveAccessibleName("Try an example");

    // The menu's trigger ends the label's row, level with the label.
    const [label, trigger, box] = (await boxesInOneFrame([
      lineCheck(page).getByText("Log line", { exact: true }),
      examplesTrigger(page),
      input,
    ])) as [FrameBox, FrameBox, FrameBox];
    expect(
      Math.abs(trigger.x + trigger.width - (box.x + box.width)),
    ).toBeLessThanOrEqual(6);
    expect(trigger.y).toBeLessThan(label.y + label.height);
    expect(trigger.y + trigger.height).toBeGreaterThan(label.y);

    const before: FixtureState = await fixture(page);

    await examplesTrigger(page).click();
    const menu: Locator = page.getByRole("menu");
    await expect(menu).toBeVisible();
    await expect(menu.getByRole("menuitem")).toHaveText([...LOG_KIND_TITLES]);
    // Wide enough for every kind's name on one line beside its mark.
    expect(await menuItemHeights(menu)).toHaveLength(1);

    // It hangs from the trigger's right edge, under it, on screen.
    const [menuBox, triggerOnScreen] = (await boxesInOneFrame([
      menu,
      examplesTrigger(page),
    ])) as [FrameBox, FrameBox];
    expect(
      Math.abs(
        menuBox.x + menuBox.width - (triggerOnScreen.x + triggerOnScreen.width),
      ),
    ).toBeLessThanOrEqual(2);
    expect(menuBox.y).toBeGreaterThan(triggerOnScreen.y);
    expect(menuBox.x).toBeGreaterThanOrEqual(0);
    await screenshot(page, "connections-check-a-log-line-examples", {
      clip: lineCheck(page),
    });

    // Each line a pick checked, in the order they were checked.
    const checkedLines: Array<string> = [];

    await menu.getByRole("menuitem", { name: "CEF", exact: true }).click();
    await expect(menu).toBeHidden();
    await expect(input).toHaveValue(
      "CEF:0|Imperva Inc.|SecureSphere|15.0|Protocol|SQL injection|High|act=block src=203.0.113.7 dst=10.0.0.5 dpt=443 request=/item?id\\=1' or 1\\=1",
    );
    checkedLines.push(await input.inputValue());

    const result: Locator = lineCheck(page).getByTestId(
      "security-log-line-check-result",
    );
    await expect(result).toContainText(
      "OneUptime makes 1 security event of this:",
    );
    await expect(
      result.getByTestId("security-log-line-check-format"),
    ).toHaveText("CEF");
    await expect(
      result.getByTestId("security-log-line-check-message"),
    ).toHaveText("SQL injection from 203.0.113.7 to 10.0.0.5:443 (block)");
    expect(await checkedFields(page)).toEqual([
      "Event Class: Detection Finding",
      "Activity: Create",
      "Status: Blocked",
      "Vendor: Imperva Inc.",
      "Product: SecureSphere",
      "Detection Rule: SQL injection",
      "Principal IP: 203.0.113.7",
      "Target IP: 10.0.0.5",
      "Target Port: 443",
      "Target Resource: /item?id=1' or 1=1",
    ]);

    // At 1280 the event's box holds three columns, label over value.
    const fieldTops: Array<number> = await lineCheck(page)
      .getByTestId("security-log-line-check-field")
      .evaluateAll((fields: Array<Element>): Array<number> => {
        return fields.map((field: Element): number => {
          return Math.round(field.getBoundingClientRect().top);
        });
      });
    expect(fieldTops[0]).toBe(fieldTops[1]);
    expect(fieldTops[1]).toBe(fieldTops[2]);
    expect(fieldTops[3]).toBeGreaterThan(fieldTops[2] as number);

    // Every other kind becomes an event of its kind.
    for (const title of LOG_KIND_TITLES) {
      await examplesTrigger(page).click();
      await page
        .getByRole("menu")
        .getByRole("menuitem", { name: title, exact: true })
        .click();
      await expect(
        result.getByTestId("security-log-line-check-format"),
      ).toHaveText(title);
      checkedLines.push(await input.inputValue());
    }

    /*
     * Each check asked the server to read its line - the line as the box
     * holds it - and for nothing else: no list read, nothing saved.
     */
    const after: FixtureState = await fixture(page);
    expect(after.apiRequests.slice(0, before.apiRequests.length)).toEqual(
      before.apiRequests,
    );
    expect(
      after.apiRequests
        .slice(before.apiRequests.length)
        .map((request: RecordedApiRequest): Array<unknown> => {
          return [
            request.method,
            new URL(request.url).pathname.endsWith(
              SECURITY_LOG_LINE_CHECK_PATH,
            ),
            request.body?.["text"],
          ];
        }),
    ).toEqual(
      checkedLines.map((line: string): Array<unknown> => {
        return ["POST", true, line];
      }),
    );
    expect(after.listRequests).toEqual(before.listRequests);
    expect(after.creates).toEqual([]);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
  });

  test("Check a log line: an everyday line stays a log", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { logs: "on", width: 1280 });
    await openLineCheck(page);

    await lineCheck(page)
      .getByRole("textbox", { name: "Log line" })
      .fill(
        '10.0.0.4 - - [22/Sep/2026:11:58:00 +0000] "GET /index.html HTTP/1.1" 200 512',
      );
    await lineCheck(page).getByTestId("security-log-line-check-run").click();

    await expect(
      lineCheck(page).getByTestId("security-log-line-check-none"),
    ).toContainText("OneUptime makes no security event of this.");
    await expect(
      lineCheck(page).getByTestId("security-log-line-check-result"),
    ).toHaveCount(0);
  });

  /*
   * On a phone the menu stays on screen under its trigger, and a checked
   * event's fields are one line each, the label beside the value, instead
   * of a label over every value down the screen.
   */
  test("390: Check a log line keeps its menu on screen, and each field is one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { logs: "on", width: 390, height: 844 });
    await openLineCheck(page);

    await examplesTrigger(page).click();
    const menu: Locator = page.getByRole("menu");
    await expect(menu).toBeVisible();
    const menuBox: Box = await viewportBox(menu);
    expect(menuBox.x).toBeGreaterThanOrEqual(0);
    expect(menuBox.x + menuBox.width).toBeLessThanOrEqual(390);
    // Wide, and still every name on one line on a phone.
    expect(await menuItemHeights(menu)).toHaveLength(1);

    await menu
      .getByRole("menuitem", { name: "Windows events", exact: true })
      .click();
    await expect(
      lineCheck(page).getByTestId("security-log-line-check-message"),
    ).toHaveText(
      "Failed sign-in for alice to WIN-01 over the network from 203.0.113.7: wrong password",
    );

    const rows: Array<{ label: Box; value: Box }> = await lineCheck(page)
      .getByTestId("security-log-line-check-field")
      .evaluateAll(
        (fields: Array<Element>): Array<{ label: Box; value: Box }> => {
          const box: (element: Element) => Box = (element: Element): Box => {
            const rect: DOMRect = element.getBoundingClientRect();
            return {
              x: rect.left,
              y: rect.top,
              width: rect.width,
              height: rect.height,
            };
          };
          return fields.map((field: Element): { label: Box; value: Box } => {
            return {
              label: box(field.querySelector("dt") as Element),
              value: box(field.querySelector("dd") as Element),
            };
          });
        },
      );
    expect(rows.length).toBeGreaterThan(4);
    for (const row of rows) {
      // Beside each other, on one line.
      expect(row.value.x).toBeGreaterThan(row.label.x + row.label.width - 1);
      expect(Math.abs(row.value.y - row.label.y)).toBeLessThanOrEqual(4);
    }

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshot(page, "connections-check-a-log-line-phone", {
      clip: lineCheck(page),
    });
  });

  test("dark: Check a log line's result is readable", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { logs: "on", theme: "dark", width: 1280 });
    await openLineCheck(page);

    await examplesTrigger(page).click();
    await page
      .getByRole("menu")
      .getByRole("menuitem", { name: "LEEF", exact: true })
      .click();
    await expect(
      lineCheck(page).getByTestId("security-log-line-check-format"),
    ).toHaveText("LEEF");

    expect(
      await lowContrastText(
        lineCheck(page).getByTestId("security-log-line-check-result"),
        MIN_CONTRAST,
      ),
    ).toEqual([]);
    // No light surface left in the dark.
    expect(
      (
        await paintOf(
          lineCheck(page).getByTestId("security-log-line-check-result"),
        )
      ).filter((paint: Paint): boolean => {
        return paint.background === WHITE_RGB;
      }),
    ).toEqual([]);
    await screenshot(page, "connections-check-a-log-line-dark", {
      clip: lineCheck(page),
    });
  });
});

test.describe("connections empty state accessibility", () => {
  test("sections, lists, headings and tile controls have names", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    const root: Locator = connectionsEmptyState(page);

    await expect(
      root.getByRole("heading", { level: 3, name: CONNECTIONS_HEADING }),
    ).toBeVisible();
    await expect(
      root.getByRole("region", { name: "Pick a product to connect" }),
    ).toBeVisible();
    await expect(
      root.getByRole("region", { name: "What you'll need" }),
    ).toBeVisible();

    const products: Locator = root.getByRole("list", {
      name: "Pick a product to connect",
    });
    await expect(products.getByRole("listitem")).toHaveCount(PROVIDERS.length);
    const needs: Locator = root.getByRole("list", { name: "What you'll need" });
    await expect(needs.getByRole("listitem")).toHaveCount(REQUIREMENTS.length);

    for (const item of PROVIDERS) {
      const button: Locator = tileButton(page, item);
      await expect(button).toHaveAttribute("type", "button");
      await expect(button).toHaveAccessibleName(`Connect ${item.title}`);
      // "Connect Okta System Log", described by "Identity".
      await expect(button).toHaveAccessibleDescription(item.category);
      await expect(
        page.getByRole("button", {
          name: `Connect ${item.title}`,
          exact: true,
        }),
      ).toHaveCount(1);
      await expect(guideLink(page, item)).toHaveAccessibleName(
        `${item.title} Setup guide (opens in a new tab)`,
      );

      /*
       * Decoration stays out of the accessibility tree: the badge, and the
       * plus beside it on the tile's top row (#13161) - not the name block
       * under them, which holds the tile's button.
       */
      await expect(tileBadge(page, item)).toHaveAttribute(
        "aria-hidden",
        "true",
      );
      await expect(
        tile(page, item).locator("[data-provider-plus]"),
      ).toHaveAttribute("aria-hidden", "true");

      // The two controls are siblings, never one inside the other.
      await expect(tile(page, item).locator("button a, a button")).toHaveCount(
        0,
      );
      // The tile itself is not a control and takes no focus.
      await expect(tile(page, item)).not.toHaveAttribute("tabindex", /.*/);
      await expect(tile(page, item)).not.toHaveAttribute("role", /.*/);
    }
  });

  test("Tab visits each tile, then its guide, in catalog order", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    await heroAddConnection(page).focus();
    expect(await focusedStop(page)).toBe("button:Add connection");

    // The category filters above the tiles come first (#13161).
    const filters: Array<string> = categoryFilterStops();
    const expected: Array<string> = [...filters];
    for (const item of PROVIDERS) {
      expected.push(`tile:${item.value}`, `link:${docsUrl(item)}`);
    }

    const visited: Array<string> = [];
    for (let stop: number = 0; stop < expected.length; stop++) {
      await page.keyboard.press("Tab");
      visited.push(await focusedStop(page));
    }
    expect(visited).toEqual(expected);

    /*
     * And back: the first tile's Shift+Tab lands on the last filter, and
     * the first filter's on the hero button.
     */
    await tileButton(page, SENTINEL).focus();
    await page.keyboard.press("Shift+Tab");
    expect(await focusedStop(page)).toBe(filters[filters.length - 1]);
    await categoryFilters(page).first().focus();
    await page.keyboard.press("Shift+Tab");
    expect(await focusedStop(page)).toBe("button:Add connection");
  });

  test("a focused tile shows a ring and opens Add connection with Enter or Space", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    // Nothing is ringed before the keyboard arrives.
    for (const item of PROVIDERS) {
      expect(await overlayRing(tileButton(page, item))).toBe("none");
    }

    // The keyboard arrives from the last category filter above the tiles (#13161).
    await categoryFilters(page).last().focus();
    await page.keyboard.press("Tab");
    await expect(tileButton(page, SENTINEL)).toBeFocused();
    /*
     * The button's own outline is off (focus:outline-none); the ring is
     * drawn on the ::after that covers the tile, so it wraps the tile.
     */
    expect(await overlayRing(tileButton(page, SENTINEL))).toContain(
      INDIGO_500_RGB,
    );
    expect(await overlayRing(tileButton(page, DEFENDER))).toBe("none");
    expect(await ownRing(guideLink(page, SENTINEL))).not.toContain(
      INDIGO_500_RGB,
    );

    // The guide is its own stop, with a ring of its own.
    await page.keyboard.press("Tab");
    await expect(guideLink(page, SENTINEL)).toBeFocused();
    expect(await ownRing(guideLink(page, SENTINEL))).toContain(INDIGO_500_RGB);
    expect(await overlayRing(tileButton(page, SENTINEL))).toBe("none");

    // On to CrowdStrike: Defender's tile, its guide, then CrowdStrike.
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await expect(tileButton(page, CROWDSTRIKE)).toBeFocused();
    const ring: string = await overlayRing(tileButton(page, CROWDSTRIKE));
    expect(ring).toContain(INDIGO_500_RGB);
    // A 2px ring, not a hairline.
    expect(ring).toMatch(/0px 0px 0px 2px/);
    await screenshot(page, "connections-tile-focus", {
      clip: providersSection(page),
    });

    await page.keyboard.press("Enter");
    await expectProviderStep(page, CROWDSTRIKE);
    // Escape closes and hands focus back to the tile that opened it.
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(tileButton(page, CROWDSTRIKE)).toBeFocused();

    await page.keyboard.press("Space");
    await expectProviderStep(page, CROWDSTRIKE);
    await cancelDialog(page);
    await expect(tileButton(page, CROWDSTRIKE)).toBeFocused();
    expect((await fixture(page)).creates).toEqual([]);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Connections: what a click does
 * ---------------------------------------------------------------------------
 */

/*
 * A tile is one click target through a stretched button, so a click on the
 * name, the category, the badge, the plus or empty padding must all open
 * the real Add connection form with that product chosen. The guide link is
 * raised above that overlay and must never open the form.
 */
test.describe("connections empty state actions", () => {
  test("anywhere on a tile opens Add connection on the Provider step with only that product chosen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);

    for (const [index, item] of PROVIDERS.entries()) {
      const spot: TileSpot = TILE_SPOTS[index % TILE_SPOTS.length] as TileSpot;
      /*
       * Your logs sits above the table now, so a tile can start below the
       * fold; a hit test only sees what is on screen.
       */
      await tile(page, item).scrollIntoViewIfNeeded();
      const point: Point = await tileSpot(page, item, spot);
      // The overlay really is what sits under that spot.
      expect(await hitAt(page, item, point), `${item.title} ${spot}`).toBe(
        `tile:${item.value}`,
      );
      await tile(page, item).click({ position: point });

      await expectProviderStep(page, item);
      await expect(
        addConnectionDialog(page).getByRole("heading", {
          name: "Add connection",
        }),
      ).toBeVisible();

      /*
       * Next skips straight to that product's own settings: on Connection,
       * or with its credentials where they are read from them.
       */
      await addConnectionDialog(page)
        .getByRole("button", { name: "Next", exact: true })
        .click();
      await expect(activeStep(page)).toHaveText(
        item.settingsStep || "Connection",
      );
      await expect(
        addConnectionDialog(page).getByText(`${item.title} settings`, {
          exact: true,
        }),
      ).toBeVisible();
      for (const other of PROVIDERS) {
        if (other.value !== item.value) {
          await expect(
            addConnectionDialog(page).getByText(`${other.title} settings`, {
              exact: true,
            }),
          ).toHaveCount(0);
        }
      }
      // The form's guide is the tile's guide.
      await expect(
        addConnectionDialog(page).getByRole("link", {
          name: `${item.title} setup guide`,
        }),
      ).toHaveAttribute("href", docsUrl(item));

      await cancelDialog(page);
    }

    expect((await fixture(page)).creates).toEqual([]);
  });

  test("the picker shows the same products as the tiles, each with its tile's logo", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    await tile(page, CROWDSTRIKE).click({
      position: await tileSpot(page, CROWDSTRIKE, "blank"),
    });
    await expectProviderStep(page, CROWDSTRIKE);

    const pickerLogos: Array<string> = [];
    for (const item of PROVIDERS) {
      const option: Locator = providerOption(page, item);
      await expect(option).toContainText(item.title);
      const pickerLogo: string =
        (await option
          .locator("[data-provider-logo]")
          .first()
          .getAttribute("data-provider-logo")) || "";
      const tileLogo: string =
        (await tileBadge(page, item).getAttribute("data-provider-logo")) || "";
      expect(pickerLogo, `${item.title} logo`).toBe(tileLogo);
      pickerLogos.push(pickerLogo);
    }
    expect(new Set(pickerLogos).size, "distinct picker logos").toBe(
      PROVIDERS.length,
    );

    // The chosen card is on screen when the dialog opens, no scrolling.
    const [content, chosen] = (await boxesInOneFrame([
      addConnectionDialog(page).getByTestId("modal-content"),
      providerOption(page, CROWDSTRIKE),
    ])) as [FrameBox, FrameBox];
    expect(chosen.y).toBeGreaterThanOrEqual(content.y);
    expect(chosen.y + chosen.height).toBeLessThanOrEqual(
      content.y + content.height,
    );

    await screenshot(page, "connections-preselected-modal", {
      fullPage: false,
    });
    await cancelDialog(page);
  });

  test("the hero and card-header Add connection open the form with nothing chosen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);

    await heroAddConnection(page).click();
    await expectProviderStep(page, null);
    await cancelDialog(page);

    await expect(headerAddConnection(page)).toHaveCount(1);
    await expect(headerAddConnection(page)).toBeEnabled();
    await headerAddConnection(page).click();
    await expectProviderStep(page, null);
    await cancelDialog(page);

    // A tile's choice does not stick to the next plain open.
    await tileButton(page, SPLUNK).click();
    await expectProviderStep(page, SPLUNK);
    await cancelDialog(page);
    await headerAddConnection(page).click();
    await expectProviderStep(page, null);
    await cancelDialog(page);
    await heroAddConnection(page).click();
    await expectProviderStep(page, null);
    await cancelDialog(page);
  });

  test("a Setup guide opens its docs in a new tab and never the form", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);

    for (const item of PROVIDERS) {
      // The link is raised above the tile's overlay.
      const link: Locator = guideLink(page, item);
      await tile(page, item).scrollIntoViewIfNeeded();
      const [linkBox, tileBox] = (await boxesInOneFrame([
        link,
        tile(page, item),
      ])) as [FrameBox, FrameBox];
      expect(
        await hitAt(page, item, {
          x: linkBox.x + linkBox.width / 2 - tileBox.x,
          y: linkBox.y + linkBox.height / 2 - tileBox.y,
        }),
        `${item.title} guide on top`,
      ).toBe("link");

      const [popup]: [Page, void] = await Promise.all([
        page.waitForEvent("popup"),
        link.click(),
      ]);
      await popup.waitForLoadState("domcontentloaded");
      expect(popup.url()).toBe(docsUrl(item));
      expect(await popup.title()).toBe(DOCS_STUB_TITLE);
      await popup.close();

      await expect(page.getByRole("dialog")).toHaveCount(0);
      expect(new URL(page.url()).pathname).toBe(CONNECTIONS_PATH);
    }

    expect(claimDocsNavigations(page)).toEqual([...DOCS_GUIDE_URLS]);
    expect((await fixture(page)).creates).toEqual([]);
  });

  test("hovering a tile turns its border and plus indigo; the mark keeps the tile's grey", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    expect(await borderColor(tile(page, CROWDSTRIKE))).toBe(GRAY_200_RGB);
    const restingBadge: string = await backgroundColor(
      tileBadge(page, CROWDSTRIKE),
    );

    await tile(page, CROWDSTRIKE).hover({
      position: await tileSpot(page, CROWDSTRIKE, "blank"),
    });
    await expect
      .poll(async (): Promise<string> => {
        return borderColor(tile(page, CROWDSTRIKE));
      })
      .toBe(INDIGO_300_RGB);
    await expect
      .poll(async (): Promise<string> => {
        return textColor(tilePlus(page, CROWDSTRIKE));
      })
      .toBe(INDIGO_600_RGB);
    // The badge stays as it was: its tile, and its mark in the tile's grey.
    expect(await backgroundColor(tileBadge(page, CROWDSTRIKE))).toBe(
      restingBadge,
    );
    expect(await textColor(tileBadge(page, CROWDSTRIKE))).toBe(GRAY_500_RGB);
    // The name keeps its colour, and the cursor says it is clickable.
    expect(await textColor(tileButton(page, CROWDSTRIKE))).toBe(GRAY_900_RGB);
    expect(
      await tileButton(page, CROWDSTRIKE).evaluate(
        (element: Element): string => {
          return getComputedStyle(element, "::after").cursor;
        },
      ),
    ).toBe("pointer");
    // Only the hovered tile changes.
    expect(await borderColor(tile(page, SENTINEL))).toBe(GRAY_200_RGB);
    expect(await textColor(tilePlus(page, SENTINEL))).not.toBe(INDIGO_600_RGB);

    await screenshot(page, "connections-tile-hover", {
      keepPointer: true,
      clip: providersSection(page),
    });

    await page.mouse.move(0, 0);
    await expect
      .poll(async (): Promise<string> => {
        return borderColor(tile(page, CROWDSTRIKE));
      })
      .toBe(GRAY_200_RGB);
    await expect
      .poll(async (): Promise<string> => {
        return textColor(tilePlus(page, CROWDSTRIKE));
      })
      .not.toBe(INDIGO_600_RGB);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Connections: how AWS Security Hub signs in
 * ---------------------------------------------------------------------------
 */

/*
 * How an AWS Security Hub connection signs in (#14913): with an access key,
 * or as the server OneUptime runs on where its operator allows that (?aws=),
 * and from either on to an IAM role. The form asks what the way picked needs
 * and no more, and gives the role's trust policy to copy.
 */
test.describe("connections: how AWS Security Hub signs in", () => {
  const ROLE_ARN: string =
    "arn:aws:iam::123456789012:role/security/OneUptimeSecurityHubReadOnly";
  const EXTERNAL_ID: string = "oneuptime-4f1c8e2ab7d94c06a35e9d1f7b60c284";

  // The Add connection form on its Connection step, with AWS Security Hub picked.
  async function openAwsConnectionStep(
    page: Page,
    options: OpenOptions = {},
  ): Promise<Locator> {
    await openConnections(page, options);
    await tileButton(page, AWS_SECURITY_HUB).click();
    await expectProviderStep(page, AWS_SECURITY_HUB);
    const dialog: Locator = addConnectionDialog(page);
    await dialog.getByRole("button", { name: "Next", exact: true }).click();
    await expect(activeStep(page)).toHaveText("Connection");
    return dialog;
  }

  function signInChoice(dialog: Locator): Locator {
    return dialog.getByRole("radiogroup", { name: /^How OneUptime signs in/ });
  }

  function stepsOf(dialog: Locator): Locator {
    return dialog
      .getByRole("navigation", { name: "Progress" })
      .getByRole("listitem");
  }

  // Nothing in the form is wider than the form: a role's ARN is one long word.
  async function expectNothingWiderThan(dialog: Locator): Promise<void> {
    const tooWide: Array<string> = await dialog
      .getByTestId("modal-content")
      .evaluate((content: Element): Array<string> => {
        const right: number = content.getBoundingClientRect().right;
        return Array.from(content.querySelectorAll<HTMLElement>("*"))
          .filter((element: HTMLElement): boolean => {
            const box: DOMRect = element.getBoundingClientRect();
            return box.width > 0 && box.right > right + 1;
          })
          .map((element: HTMLElement): string => {
            return `${element.tagName} ${(element.textContent || "").slice(0, 60)}`;
          });
      });
    expect(tooWide).toEqual([]);
  }

  test("where only an access key will do, the form asks for one, with the role folded away", async ({
    page,
  }: {
    page: Page;
  }) => {
    const dialog: Locator = await openAwsConnectionStep(page);

    await expect(dialog.getByLabel(/^Region/)).toBeVisible();
    await expect(dialog.getByLabel(/^Access key ID/)).toBeVisible();
    await expect(signInChoice(dialog)).toHaveCount(0);
    await expect(stepsOf(dialog)).toHaveText([
      "Provider",
      "Connection",
      "Credentials",
      "Polling",
    ]);

    const moreFields: Locator = dialog.getByRole("button", {
      name: /^More fields/,
    });
    await expect(moreFields).toHaveAttribute("aria-expanded", "false");
    await expect(dialog.getByTestId("folded-section-item").first()).toHaveText(
      "IAM role ARN",
    );
    await screenshot(page, "connections-aws-access-key-desktop", {
      fullPage: false,
    });

    // The role's setup: this project's external id, and the key's account to fill in.
    await moreFields.click();
    await dialog.getByLabel(/^IAM role ARN/).fill(ROLE_ARN);
    await dialog
      .getByRole("button", { name: /^Set Up the Role in AWS/ })
      .click();
    await expect(
      dialog.getByTestId("aws-security-hub-role-external-id"),
    ).toContainText(EXTERNAL_ID);
    await expect(
      dialog.getByTestId("aws-security-hub-role-trust-policy"),
    ).toContainText("arn:aws:iam::123456789012:root");
    await dialog
      .getByTestId("aws-security-hub-role-setup")
      .scrollIntoViewIfNeeded();
    await expectNothingWiderThan(dialog);
    await screenshot(page, "connections-aws-access-key-role-desktop", {
      fullPage: false,
    });

    // The server is asked once, however far the form is gone through.
    const asked: Array<RecordedApiRequest> = (
      await fixture(page)
    ).apiRequests.filter((request: RecordedApiRequest): boolean => {
      return request.url.endsWith("/aws-role-setup");
    });
    expect(asked).toHaveLength(1);
    await cancelDialog(page);
  });

  for (const look of [
    { name: "desktop", options: { width: 1440 } },
    { name: "dark", options: { width: 1440, theme: "dark" } },
    { name: "phone", options: { width: 390, height: 1100 } },
    {
      name: "phone-dark",
      options: { width: 390, height: 1100, theme: "dark" },
    },
  ] as ReadonlyArray<{ name: string; options: OpenOptions }>) {
    test(`where the server's identity is allowed, it is a card beside the access key, and asks for no key (${look.name})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const dialog: Locator = await openAwsConnectionStep(page, {
        ...look.options,
        aws: "server",
      });

      const cards: Locator = signInChoice(dialog).getByRole("radio");
      await expect(cards).toHaveCount(2);
      await expect(cards.nth(0)).toBeChecked();
      await expect(dialog.getByLabel(/^Access key ID/)).toBeVisible();
      await screenshot(page, `connections-aws-choice-${look.name}`, {
        fullPage: false,
      });

      await signInChoice(dialog)
        .getByText("This server's AWS identity", { exact: true })
        .click();
      await expect(cards.nth(1)).toBeChecked();
      await expect(dialog.getByLabel(/^Access key ID/)).toHaveCount(0);
      // The role is no extra here: it stands under the choice, unfolded.
      await expect(dialog.getByLabel(/^IAM role ARN/)).toBeVisible();
      await expect(
        dialog.getByRole("button", { name: /^More fields/ }),
      ).toHaveCount(0);
      await expect(
        dialog.getByRole("button", { name: "Test these settings" }),
      ).toBeVisible();

      await dialog.getByLabel(/^Region/).fill("us-east-1");
      await dialog.getByLabel(/^IAM role ARN/).fill(ROLE_ARN);
      await dialog
        .getByRole("button", { name: /^Set Up the Role in AWS/ })
        .click();
      // The policy trusts the account this server is in, ready to paste.
      await expect(
        dialog.getByTestId("aws-security-hub-role-trust-policy"),
      ).toContainText("arn:aws:iam::210987654321:root");
      await expectNothingWiderThan(dialog);
      for (const part of [
        signInChoice(dialog),
        dialog.getByTestId("aws-security-hub-role-setup"),
      ]) {
        expect(await lowContrastText(part, MIN_CONTRAST)).toEqual([]);
      }
      await signInChoice(dialog).scrollIntoViewIfNeeded();
      await screenshot(page, `connections-aws-server-${look.name}`, {
        fullPage: false,
      });
      await cancelDialog(page);
    });
  }

  test("the test says at which step AWS stopped, and what to change there", async ({
    page,
  }: {
    page: Page;
  }) => {
    const dialog: Locator = await openAwsConnectionStep(page, {
      width: 1440,
      height: 1200,
      aws: "server",
    });
    await signInChoice(dialog)
      .getByText("This server's AWS identity", { exact: true })
      .click();
    await dialog.getByLabel(/^Region/).fill("us-east-1");
    await dialog.getByLabel(/^IAM role ARN/).fill(ROLE_ARN);
    await dialog.getByRole("button", { name: "Test these settings" }).click();

    await expect(dialog).toContainText("Sign in to the IAM role");
    await expect(dialog).toContainText(
      `Check that the role exists and that its trust policy trusts this OneUptime with your project's external ID, ${EXTERNAL_ID}`,
    );
    await expectNothingWiderThan(dialog);

    // No key was asked for, and none is sent.
    const [sent] = (await fixture(page)).apiRequests.filter(
      (request: RecordedApiRequest): boolean => {
        return request.url.endsWith("/security-event-connection/test");
      },
    );
    expect(sent?.body).toMatchObject({
      provider: "aws-security-hub",
      config: {
        region: "us-east-1",
        authMethod: "server-identity",
        roleArn: ROLE_ARN,
      },
    });
    expect(sent?.body?.["secrets"] || {}).toEqual({});

    await dialog
      .getByRole("button", { name: "Test these settings" })
      .scrollIntoViewIfNeeded();
    await screenshot(page, "connections-aws-role-refused-desktop", {
      fullPage: false,
    });
    await cancelDialog(page);
  });

  test("a server that is no one in AWS says so where it is picked, and offers no role to it", async ({
    page,
  }: {
    page: Page;
  }) => {
    const dialog: Locator = await openAwsConnectionStep(page, {
      aws: "no-identity",
    });
    await expect(
      dialog.getByTestId("aws-server-identity-unavailable"),
    ).toHaveCount(0);
    await signInChoice(dialog)
      .getByText("This server's AWS identity", { exact: true })
      .click();
    await expect(
      dialog.getByTestId("aws-server-identity-unavailable"),
    ).toContainText("This server has no AWS identity that works.");
    await expect(dialog.getByTestId("aws-security-hub-role-setup")).toHaveCount(
      0,
    );
    await screenshot(page, "connections-aws-no-identity-desktop", {
      fullPage: false,
    });
    await cancelDialog(page);
  });

  for (const lang of ["de", "ru", "ar"] as const) {
    test(`${lang}: the choice and the role's setup fit a phone`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openConnections(page, {
        lang,
        aws: "server",
        width: 390,
        height: 1100,
      });
      await tileButton(page, AWS_SECURITY_HUB).click();
      const dialog: Locator = page.getByRole("dialog");
      // Next, in the form's language: the last of the dialog's buttons.
      await dialog.getByRole("button").last().click();
      const cards: Locator = dialog.locator("input[type='radio']");
      await expect(cards).toHaveCount(2);
      await cards.nth(1).check({ force: true });
      const fold: Locator = dialog.getByTestId("aws-security-hub-role-setup");
      await fold.getByRole("button").first().click();
      await expect(
        dialog.getByTestId("aws-security-hub-role-trust-policy"),
      ).toBeVisible();
      await expectNothingWiderThan(dialog);
      await expectNoSidewaysScroll(page);
      await screenshot(page, `connections-aws-server-phone-${lang}`, {
        fullPage: false,
      });
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * Connections: layout
 * ---------------------------------------------------------------------------
 */

/*
 * The page sits beside the Security Events side menu from md up, so the
 * card is narrower than the viewport by a different amount at each size.
 * The tile grid takes its columns from the card's own width - at most four,
 * each at least a quarter of the row and as wide as a tile needs (17rem for
 * the row a tile is below lg, 11.5rem for the upright card it is from lg) -
 * and the tile stands upright from lg so a long name gets the tile's full
 * width. Measured in the browser: the unit tests cannot see a wrapped name
 * or a row of unequal tiles.
 */
test.describe("connections empty state layout", () => {
  test("1440: three tiles a row, the last row what is left, one size per row, every name on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { width: 1440, height: 1000 });
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    const layouts: Array<TileLayout> = await tileLayouts(page);
    const rows: Array<Array<TileLayout>> = rowsOf(layouts);
    expect(
      rows.map((row: Array<TileLayout>): number => {
        return row.length;
      }),
    ).toEqual(rowLengths(PROVIDERS.length, 3));
    // Row-major, in catalog order.
    expect(
      rows.flat().map((layout: TileLayout): string => {
        return layout.provider;
      }),
    ).toEqual(
      PROVIDERS.map((item: Provider): string => {
        return item.value;
      }),
    );

    const first: TileLayout = layouts[0] as TileLayout;
    for (const row of rows) {
      const rowHeight: number = (row[0] as TileLayout).box.height;
      for (const layout of row) {
        expect(
          Math.abs(layout.box.height - rowHeight),
          `${layout.provider} height in row`,
        ).toBeLessThanOrEqual(1);
        expect(
          Math.abs(layout.box.width - first.box.width),
          `${layout.provider} width`,
        ).toBeLessThanOrEqual(1);
        expect(layout.nameLines, `${layout.provider} name lines`).toBe(1);
        expect(layout.nameClipped, `${layout.provider} name clipped`).toBe(
          false,
        );
      }
    }

    // The grid spans the empty state's content box, inside the card.
    await expectInside(
      providersSection(page),
      connectionsCard(page),
      "providers",
    );
    // The two requirements sit side by side.
    const needs: Array<FrameBox> = await boxesInOneFrame(
      REQUIREMENTS.map((requirement: { id: string }): Locator => {
        return page.getByTestId(
          `${CONNECTIONS_ID}-requirement-${requirement.id}`,
        );
      }),
    );
    expect(
      Math.abs((needs[0] as FrameBox).y - (needs[1] as FrameBox).y),
    ).toBeLessThanOrEqual(1);

    await screenshot(page, "connections-desktop");
  });

  const LAYOUTS: ReadonlyArray<{
    width: number;
    height: number;
    columns: number;
    screenshot?: string;
    fullPage?: boolean;
  }> = [
    { width: 1280, height: 900, columns: 3 },
    { width: 1024, height: 900, columns: 2 },
    {
      width: 768,
      height: 1024,
      columns: 1,
      screenshot: "connections-tablet",
    },
    {
      width: 390,
      height: 844,
      columns: 1,
      screenshot: "connections-mobile",
      fullPage: true,
    },
  ];

  for (const layout of LAYOUTS) {
    test(`${layout.width}: ${layout.columns} column${
      layout.columns === 1 ? "" : "s"
    }, nothing wider than the card`, async ({ page }: { page: Page }) => {
      await openConnections(page, {
        width: layout.width,
        height: layout.height,
      });
      await expectNoSidewaysScroll(page, { tolerance: 1 });

      const layouts: Array<TileLayout> = await tileLayouts(page);
      const rows: Array<Array<TileLayout>> = rowsOf(layouts);
      // Full rows of the layout's columns, the last one what is left.
      expect(
        rows.map((row: Array<TileLayout>): number => {
          return row.length;
        }),
        `rows of ${layout.columns}`,
      ).toEqual(rowLengths(PROVIDERS.length, layout.columns));

      for (const row of rows) {
        const height: number = (row[0] as TileLayout).box.height;
        for (const cell of row) {
          expect(
            Math.abs(cell.box.height - height),
            `${cell.provider} as tall as its row`,
          ).toBeLessThanOrEqual(1);
          expect(cell.nameClipped, `${cell.provider} name clipped`).toBe(false);
        }
      }

      const card: Locator = connectionsCard(page);
      await expectInside(connectionsEmptyState(page), card, "empty state");
      for (const item of PROVIDERS) {
        await expectInside(tile(page, item), card, item.title);
      }
      // Nothing inside the table scrolls sideways either.
      const tableScroll: number = await connectionsEmptyState(page).evaluate(
        (element: Element): number => {
          const scroller: Element | null = element.closest(".overflow-x-auto");
          return scroller ? scroller.scrollWidth - scroller.clientWidth : 0;
        },
      );
      expect(tableScroll, "table scrolls sideways").toBeLessThanOrEqual(1);

      // The header stays centred on the card.
      const [emptyStateBox, addConnectionBox] = (await boxesInOneFrame([
        connectionsEmptyState(page),
        heroAddConnection(page),
      ])) as [FrameBox, FrameBox];
      expect(
        Math.abs(centreX(addConnectionBox) - centreX(emptyStateBox)),
      ).toBeLessThanOrEqual(2);

      if (layout.screenshot) {
        await screenshot(page, layout.screenshot, {
          fullPage: layout.fullPage !== false,
        });
      }
    });
  }

  /*
   * At 1280, beside the side menu, the four columns are about 186px wide,
   * the name's about 154px: narrower than "Splunk Enterprise Security" in
   * the tile's semibold, so it wraps, onto two lines. The grid keeps every
   * tile in its row the same height regardless (checked above).
   *
   * Which OTHER names wrap is a property of the platform's text rendering,
   * not of the layout: "Microsoft Defender XDR" is within a few pixels of
   * its column, and Chromium on macOS and FreeType's metrics on Linux
   * measure it differently - for real users too. So this pins the layout
   * instead: every name wraps exactly when it is wider than its column as
   * measured in this browser, and never before. A layout change that
   * narrowed the column, or made names wrap early, still fails here; a
   * rendering difference of a few pixels does not.
   */
  test("1280: every product name fits cleanly on one line without clipping", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { width: 1280, height: 900 });
    const layouts: Array<TileLayout> = await tileLayouts(page);
    const fits: Array<NameFit> = await nameFits(page);

    for (const layout of layouts) {
      const fit: NameFit | undefined = fits.find((item: NameFit): boolean => {
        return item.provider === layout.provider;
      });
      expect(fit, `${layout.provider} measured`).toBeDefined();
      expect(layout.nameClipped, `${layout.provider} name clipped`).toBe(false);
      expect(layout.nameLines, `${layout.provider} name lines`).toBe(1);
    }
  });

  test("1280: every row of tiles lines up - names on one line, each plus level with its mark", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { width: 1280, height: 900 });

    interface TileLine {
      provider: string;
      top: number;
      nameTop: number;
      markMiddle: number;
      plusMiddle: number;
      nameLines: number;
    }

    const lines: Array<TileLine> = await tiles(page).evaluateAll(
      (elements: Array<Element>): Array<TileLine> => {
        const middle: (element: Element) => number = (
          element: Element,
        ): number => {
          const rect: DOMRect = element.getBoundingClientRect();
          return rect.top + rect.height / 2;
        };

        return elements.map((element: Element): TileLine => {
          const name: HTMLElement = element.querySelector(
            "[data-provider-tile]",
          ) as HTMLElement;
          const mark: Element = element.querySelector(
            "[data-provider-logo]",
          ) as Element;
          const plus: Element = element.querySelector(
            "[data-provider-plus]",
          ) as Element;

          return {
            provider: element.getAttribute("data-testid") || "",
            top: element.getBoundingClientRect().top,
            nameTop: name.getBoundingClientRect().top,
            markMiddle: middle(mark),
            plusMiddle: middle(plus),
            nameLines: Math.round(
              name.getBoundingClientRect().height /
                parseFloat(getComputedStyle(name).lineHeight),
            ),
          };
        });
      },
    );

    expect(lines).toHaveLength(PROVIDERS.length);

    const rows: Map<number, Array<TileLine>> = new Map();
    for (const line of lines) {
      const top: number = Math.round(line.top);
      rows.set(top, [...(rows.get(top) || []), line]);
    }

    for (const row of Array.from(rows.values())) {
      const first: TileLine = row[0] as TileLine;
      for (const line of row) {
        expect(
          Math.abs(line.nameTop - first.nameTop),
          `${line.provider}'s name starts with its row's`,
        ).toBeLessThanOrEqual(1);
        expect(
          Math.abs(line.plusMiddle - line.markMiddle),
          `${line.provider}'s plus is level with its mark`,
        ).toBeLessThanOrEqual(1);
      }
    }

    await screenshot(page, "connections-1280-rows");
  });

  /*
   * What you'll need sits side by side only where the card has room for
   * both, taken from the card's own width as the tiles take theirs: beside
   * the side menu at a 768 window the card is about 370px wide, where a
   * window-keyed two columns squeezed each sentence to a word or two a line.
   */
  const REQUIREMENT_LAYOUTS: ReadonlyArray<{
    width: number;
    sideBySide: boolean;
  }> = [
    { width: 1440, sideBySide: true },
    { width: 1280, sideBySide: true },
    { width: 768, sideBySide: false },
    { width: 390, sideBySide: false },
  ];

  for (const layout of REQUIREMENT_LAYOUTS) {
    test(`${layout.width}: what you'll need sits ${
      layout.sideBySide ? "side by side" : "one under the other"
    }, each sentence with room to read`, async ({ page }: { page: Page }) => {
      await openConnections(page, { width: layout.width, height: 1000 });

      const [listBox, ...boxes] = await boxesInOneFrame([
        requirementsSection(page).getByRole("list", {
          name: "What you'll need",
        }),
        ...REQUIREMENTS.map((requirement: { id: string }): Locator => {
          return page.getByTestId(
            `${CONNECTIONS_ID}-requirement-${requirement.id}`,
          );
        }),
      ]);
      const [first, second] = boxes as [FrameBox, FrameBox];

      if (layout.sideBySide) {
        expect(Math.abs(first.y - second.y)).toBeLessThanOrEqual(1);
        expect(second.x).toBeGreaterThan(first.x + first.width);
      } else {
        expect(second.y).toBeGreaterThanOrEqual(first.y + first.height);
        expect(Math.abs(second.x - first.x)).toBeLessThanOrEqual(1);
      }

      // Never squeezed: each requirement is at least 18rem, or the card's width.
      const listWidth: number = listBox!.width;
      for (const box of boxes) {
        expect(box.width).toBeGreaterThanOrEqual(Math.min(288, listWidth) - 1);
      }
      await expectInside(
        requirementsSection(page),
        connectionsCard(page),
        "what you'll need",
      );
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * Connections: a member who cannot create connections
 * ---------------------------------------------------------------------------
 */

/*
 * ?role=viewer holds Security Viewer only. The gate disables both Add
 * connection buttons, and a tooltip never shows on a touch screen, so the
 * reason is written out under the hero button. The tiles become a plain
 * list headed "Supported products": no buttons, no plus, nothing that looks
 * clickable, but the setup guides still work.
 */
test.describe("connections empty state for a viewer", () => {
  test("says why Add connection is disabled and lists the products as static tiles", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { role: "viewer" });
    expect((await fixture(page)).role).toBe("viewer");

    await expect(heroAddConnection(page)).toBeDisabled();
    await expect(headerAddConnection(page)).toBeDisabled();
    const reason: Locator = page.getByTestId(
      `${CONNECTIONS_ID}-disabled-reason`,
    );
    await expect(reason).toBeVisible();
    await expect(reason).toHaveText(CREATE_DISABLED_REASON);
    // The lock icon, then the sentence.
    await expect(reason.locator("svg")).toHaveCount(1);
    await expectAbove(heroAddConnection(page), reason, "button above reason");
    await expectAbove(reason, providersSection(page), "reason above tiles");
    // Centred under the button, like the rest of the header.
    const [reasonBox, emptyStateBox] = (await boxesInOneFrame([
      reason,
      connectionsEmptyState(page),
    ])) as [FrameBox, FrameBox];
    expect(
      Math.abs(centreX(reasonBox) - centreX(emptyStateBox)),
    ).toBeLessThanOrEqual(2);

    await expect(
      connectionsEmptyState(page).getByRole("region", {
        name: "Supported products",
      }),
    ).toBeVisible();
    await expect(
      connectionsEmptyState(page).getByText("Pick a product to connect"),
    ).toHaveCount(0);

    // Static tiles: no connect buttons, no plus, the same shape as each other.
    await expect(page.locator("[data-provider-tile]")).toHaveCount(0);
    await expect(tiles(page).getByRole("button")).toHaveCount(0);
    await expect(tiles(page)).toHaveCount(PROVIDERS.length);
    const shapes: Array<string> = await tileShapes(page);
    expect(new Set(shapes).size, shapes.join("\n")).toBe(1);
    for (const item of PROVIDERS) {
      await expect(
        tile(page, item).locator("[data-provider-plus]"),
      ).toHaveCount(0);
      await expect(tileBadge(page, item)).toHaveCount(1);
      /*
       * The tile's drawings: the mark in its badge (or the icon a brand's
       * rules put there), the delivery mode icon, and the guide's
       * external-link icon.
       */
      await expect(tileMark(page, item)).toHaveCount(1);
      await expect(guideLink(page, item).locator("svg")).toHaveCount(1);
      await expect(tile(page, item).locator("svg")).toHaveCount(3);
      await expect(tile(page, item).locator("p").first()).toHaveText(
        item.title,
      );
      await expect(tileCategory(page, item)).toHaveText(item.category);
      await expect(guideLink(page, item)).toHaveAttribute(
        "href",
        docsUrl(item),
      );
      await expect(guideLink(page, item)).toHaveAttribute("target", "_blank");
    }

    // Hovering a static tile changes nothing, and clicking it opens nothing.
    await tile(page, OKTA).hover({
      position: await tileSpot(page, OKTA, "blank"),
    });
    await page.waitForTimeout(250);
    expect(await borderColor(tile(page, OKTA))).toBe(GRAY_200_RGB);
    expect(await backgroundColor(tileBadge(page, OKTA))).not.toBe(
      INDIGO_50_RGB,
    );
    for (const spot of ["badge", "name", "blank"] as Array<TileSpot>) {
      await tile(page, OKTA).click({
        position: await tileSpot(page, OKTA, spot),
      });
    }
    await expect(page.getByRole("dialog")).toHaveCount(0);
    expect(new URL(page.url()).pathname).toBe(CONNECTIONS_PATH);

    // Hovering the disabled button still shows its tooltip.
    await heroAddConnection(page).hover({ force: true });
    await expect(page.locator("[data-tippy-root]")).toHaveText(
      CREATE_DISABLED_REASON,
    );

    await screenshot(page, "connections-viewer");
    expect((await fixture(page)).creates).toEqual([]);
  });

  test("Tab moves from guide to guide, and a guide still opens its docs", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { role: "viewer" });

    await guideLink(page, SENTINEL).focus();
    const visited: Array<string> = [await focusedStop(page)];
    for (let stop: number = 1; stop < PROVIDERS.length; stop++) {
      await page.keyboard.press("Tab");
      visited.push(await focusedStop(page));
    }
    expect(visited).toEqual(
      PROVIDERS.map((item: Provider): string => {
        return `link:${docsUrl(item)}`;
      }),
    );

    const [popup]: [Page, void] = await Promise.all([
      page.waitForEvent("popup"),
      guideLink(page, OKTA).click(),
    ]);
    await popup.waitForLoadState("domcontentloaded");
    expect(popup.url()).toBe(docsUrl(OKTA));
    await popup.close();
    expect(claimDocsNavigations(page)).toEqual([docsUrl(OKTA)]);
    await expect(page.getByRole("dialog")).toHaveCount(0);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Connections: dark theme
 * ---------------------------------------------------------------------------
 */

/*
 * Theme.css re-colours the light classes under html.dark; a class it does
 * not remap stays light. The tiles, badges and requirement icons must sit on
 * the card's dark surface, and the text on them must stay readable.
 */
test.describe("connections empty state in the dark theme", () => {
  test("tiles sit on the card surface, text is readable, hover stays indigo", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page, { theme: "dark" });
    await expect(page.locator("html")).toHaveClass(/(^|\s)dark(\s|$)/);
    const root: Locator = connectionsEmptyState(page);

    const surface: string = await surfaceOf(root);
    expect(surface).not.toBe(WHITE_RGB);
    expect(luminance(surface), "card surface is dark").toBeLessThan(0.05);
    for (const item of PROVIDERS) {
      expect(await backgroundColor(tile(page, item)), item.title).toBe(surface);
    }

    const paints: Array<Paint> = await paintOf(root);
    expect(
      paints.filter((paint: Paint): boolean => {
        return paint.background === WHITE_RGB;
      }),
      "white backgrounds",
    ).toEqual([]);
    expect(
      paints.filter((paint: Paint): boolean => {
        return paint.color === GRAY_900_RGB;
      }),
      "near-black text",
    ).toEqual([]);
    expect(await lowContrastText(root, MIN_CONTRAST)).toEqual([]);
    expect(
      luminance(await textColor(root.getByRole("heading", { level: 3 }))),
      "heading is light",
    ).toBeGreaterThan(0.5);

    /*
     * Hover: indigo border and plus, still on the dark surface. The badge
     * keeps its tile - the dark theme's surface - and its mark in the grey
     * the dark theme gives a tile's icon: one colour, light on the dark
     * surface, the same mark as in the light theme.
     */
    const restingBadge: string = await backgroundColor(
      tileBadge(page, CROWDSTRIKE),
    );
    expect(restingBadge).not.toMatch(DARK_INDIGO_TINT);
    for (const item of PROVIDERS) {
      expect(
        luminance(await textColor(tileBadge(page, item))),
        `${item.title} mark is light on the dark surface`,
      ).toBeGreaterThan(0.2);
      await expect(tileBadge(page, item).locator("img")).toHaveCount(0);
    }
    await tile(page, CROWDSTRIKE).hover({
      position: await tileSpot(page, CROWDSTRIKE, "blank"),
    });
    await expect
      .poll(async (): Promise<string> => {
        return borderColor(tile(page, CROWDSTRIKE));
      })
      .toBe(INDIGO_400_RGB);
    expect(await backgroundColor(tileBadge(page, CROWDSTRIKE))).toBe(
      restingBadge,
    );
    await expect
      .poll(async (): Promise<string> => {
        return textColor(tilePlus(page, CROWDSTRIKE));
      })
      .toBe(INDIGO_300_RGB);
    expect(await backgroundColor(tile(page, CROWDSTRIKE))).toBe(surface);
    expect(
      await lowContrastText(tile(page, CROWDSTRIKE), MIN_CONTRAST),
    ).toEqual([]);

    await page.mouse.move(0, 0);
    await expect
      .poll(async (): Promise<string> => {
        return borderColor(tile(page, CROWDSTRIKE));
      })
      .not.toBe(INDIGO_400_RGB);
    await screenshot(page, "connections-dark");
  });

  test("light theme text meets the same contrast", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openConnections(page);
    await expect(page.locator("html")).not.toHaveClass(/(^|\s)dark(\s|$)/);
    expect(
      await lowContrastText(connectionsEmptyState(page), MIN_CONTRAST),
    ).toEqual([]);
  });
});

/*
 * ---------------------------------------------------------------------------
 * Security Events
 * ---------------------------------------------------------------------------
 */

/*
 * The Security Events list shows its empty state only for a project that
 * has never received an event, which it learns from a one-row lookup once
 * the window comes back empty. Until that answers (or when the newest
 * event is simply older than the window) it must say "nothing in this time
 * range" instead, and never offer setup to someone already ingesting.
 */
test.describe("security events empty state: when it shows", () => {
  test("waits for the newest-event lookup before saying nothing has arrived", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, EVENTS_PATH, { latest: "pending" });
    await expect(noResults(page)).toBeVisible({ timeout: 30000 });
    await expect(noResults(page)).toContainText(
      "No security events in this time range",
    );
    await expect(eventsEmptyState(page)).toHaveCount(0);

    const lookups: Array<RecordedModelRequest> = (
      await fixture(page)
    ).listRequests.filter((request: RecordedModelRequest): boolean => {
      return (
        Boolean(request.analytics) &&
        request.limit === 1 &&
        !(request.query && "time" in request.query)
      );
    });
    expect(lookups, "one newest-event lookup").toHaveLength(1);

    await page.evaluate((): void => {
      (
        window as unknown as {
          __securityEventsEmptyStatesFixture: {
            resolveLatestEvent: () => void;
          };
        }
      ).__securityEventsEmptyStatesFixture.resolveLatestEvent();
    });
    await expect(eventsEmptyState(page)).toBeVisible();
    await expect(noResults(page)).toHaveCount(0);
  });

  test("a project whose newest event is older than the window never sees it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, EVENTS_PATH, { latest: "old" });
    await expect(noResults(page)).toContainText(
      "The most recent security event arrived",
      { timeout: 30000 },
    );
    await expect(
      page.getByTestId("security-events-no-results-show-range"),
    ).toBeVisible();
    await expect(eventsEmptyState(page)).toHaveCount(0);
    await expect(page.getByText(EVENTS_HEADING)).toHaveCount(0);
  });
});

/*
 * Two equal cards replaced a primary and a secondary button under one long
 * sentence: push events to the ingest endpoint, or have OneUptime poll a
 * product. Each card is one click target through a stretched button, and
 * the endpoint chip is raised above it so it can be selected and copied.
 */
test.describe("security events empty state", () => {
  test("sits in the list card: header, then the three ways in", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page);
    const root: Locator = eventsEmptyState(page);
    const listCard: Locator = eventsListCard(page);

    await expect(listCard).toHaveCount(1);
    await expect(listCard.locator(`#${EVENTS_ID}`)).toHaveCount(1);
    await expectInside(root, listCard, "empty state within the list card");
    // The list's own pagination stays under it, in the same card.
    const pagination: Locator = listCard.getByTestId("telemetry-pagination");
    await expect(pagination).toHaveCount(1);
    await expect(pagination.getByTestId("pagination-summary")).toHaveText(
      "No security events",
    );
    await expectAbove(root, pagination, "empty state above the pagination");
    // The filters sidebar stays beside the list card, not above or in it.
    const filters: Locator = page.getByRole("heading", {
      name: "Filters",
      exact: true,
    });
    await expect(filters).toHaveCount(1);
    await expect(
      listCard.getByRole("heading", { name: "Filters", exact: true }),
    ).toHaveCount(0);
    const [filtersBox, listBox] = (await boxesInOneFrame([
      filters,
      listCard,
    ])) as [FrameBox, FrameBox];
    expect(centreX(filtersBox)).toBeLessThan(listBox.x);
    // From md up the sidebar always shows, so there is nothing to unfold.
    await expect(filtersToggle(page)).toBeHidden();

    await expect(root.getByRole("heading", { level: 3 })).toHaveText(
      EVENTS_HEADING,
    );
    await expect(page.getByTestId(`${EVENTS_ID}-description`)).toHaveText(
      EVENTS_DESCRIPTION,
    );
    const badge: Locator = root.locator(":scope > div[aria-hidden='true']");
    await expect(badge).toHaveCount(1);
    const centredOnList: Array<[string, Locator]> = [
      ["badge", badge],
      ["heading", root.getByRole("heading", { level: 3 })],
      ["description", page.getByTestId(`${EVENTS_ID}-description`)],
    ];
    const [listCardBox, ...centredBoxes] = await boxesInOneFrame([
      listCard,
      ...centredOnList.map((entry: [string, Locator]): Locator => {
        return entry[1];
      }),
    ]);
    const listCentre: number = centreX(listCardBox!);
    for (let index: number = 0; index < centredOnList.length; index++) {
      const label: string = centredOnList[index]![0];
      expect(
        Math.abs(centreX(centredBoxes[index]!) - listCentre),
        `${label} centred on the list card`,
      ).toBeLessThanOrEqual(2);
    }

    const ways: Locator = root.getByRole("list", {
      name: "Ways to start sending security events",
    });
    await expect(ways.getByRole("listitem")).toHaveCount(3);
    expect(
      await ways
        .getByRole("listitem")
        .evaluateAll((items: Array<Element>): Array<string> => {
          return items.map((item: Element): string => {
            return item.getAttribute("data-testid") || "";
          });
        }),
    ).toEqual(
      WAYS_IN.map((way: WayIn): string => {
        return `${EVENTS_ID}-${way.id}`;
      }),
    );

    for (const way of WAYS_IN) {
      const card: Locator = wayInCard(page, way.id);
      await expect(card.getByRole("heading", { level: 4 })).toHaveText(
        way.title,
      );
      await expect(wayInDescription(page, way.id)).toHaveText(way.description);
      await expect(card.getByRole("button")).toHaveCount(1);
      await expect(card.getByRole("button")).toHaveText(way.action);
    }
    await expectAbove(
      page.getByTestId(`${EVENTS_ID}-description`),
      ways,
      "description above the cards",
    );

    // The endpoint is code, method then path, and never a link.
    const chip: Locator = ingestEndpoint(page);
    expect(
      await chip.evaluate((element: Element): string => {
        return element.tagName;
      }),
    ).toBe("CODE");
    await expect(chip.locator("span")).toHaveText([INGEST_METHOD, INGEST_PATH]);
    expect(
      await chip.evaluate((element: Element): string => {
        return getComputedStyle(element).fontFamily;
      }),
    ).toMatch(/mono/i);
    await expect(page.getByTestId(`${EVENTS_ID}-categories`)).toHaveText(
      CATEGORIES_LINE,
    );
    await expect(page.getByTestId(`${EVENTS_ID}-log-formats`)).toHaveText(
      LOG_FORMATS_LINE,
    );
    await expect(root.getByRole("link")).toHaveCount(0);
    // Nothing of the schema events are stored in: a word nobody needs here.
    await expect(root).not.toContainText("OCSF");

    // Equal weight: same classes on every action, and the cards line up.
    const actionClasses: Array<string> = [
      (await yourLogsButton(page).getAttribute("class")) || "",
      (await connectButton(page).getAttribute("class")) || "",
      (await setupGuideButton(page).getAttribute("class")) || "",
    ];
    expect(new Set(actionClasses).size).toBe(1);
    const [logs, send, connect, setupGuide, connectAction] =
      (await boxesInOneFrame([
        wayInCard(page, "logs"),
        wayInCard(page, "send"),
        wayInCard(page, "connect"),
        setupGuideButton(page),
        connectButton(page),
      ])) as [FrameBox, FrameBox, FrameBox, FrameBox, FrameBox];
    expect(Math.abs(send.y - connect.y), "side by side").toBeLessThanOrEqual(1);
    expect(connect.x + connect.width).toBeLessThanOrEqual(send.x);
    expect(Math.abs(send.height - connect.height)).toBeLessThanOrEqual(1);
    expect(Math.abs(send.width - connect.width)).toBeLessThanOrEqual(1);
    expect(
      Math.abs(setupGuide.y - connectAction.y),
      "actions level",
    ).toBeLessThanOrEqual(1);
    // Your logs leads: the whole first row, above the two and as wide as both.
    expect(logs.y + logs.height, "Your logs above the two").toBeLessThanOrEqual(
      connect.y,
    );
    expect(
      Math.abs(logs.x - connect.x),
      "starts with them",
    ).toBeLessThanOrEqual(1);
    expect(
      Math.abs(logs.x + logs.width - (send.x + send.width)),
      "ends with them",
    ).toBeLessThanOrEqual(1);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    expect(await lowContrastText(root, MIN_CONTRAST)).toEqual([]);
    await screenshot(page, "events-desktop");
  });

  test("each card is one control, named by its action and described by its title", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page);

    await expect(yourLogsButton(page)).toHaveAccessibleName(
      "Turn on Your logs",
    );
    await expect(yourLogsButton(page)).toHaveAccessibleDescription(
      "Find security events in your logs",
    );
    await expect(setupGuideButton(page)).toHaveAccessibleName(
      "Read the setup guide",
    );
    await expect(setupGuideButton(page)).toHaveAccessibleDescription(
      "Send events to OneUptime",
    );
    await expect(connectButton(page)).toHaveAccessibleName(
      "Connect a security product",
    );
    await expect(connectButton(page)).toHaveAccessibleDescription(
      "Pull from a security product",
    );
    await expect(
      wayInCard(page, "send").locator("div[aria-hidden='true']"),
    ).toHaveCount(1);

    // Title, description and category line sit under the card's overlay.
    for (const way of WAYS_IN) {
      const expected: string = `button:${
        way.id === "send"
          ? `${EVENTS_ID}-setup-guide`
          : way.id === "logs"
            ? `${EVENTS_ID}-your-logs`
            : `${EVENTS_ID}-connections`
      }`;
      expect(await eventsHitAt(wayInDescription(page, way.id))).toBe(expected);
      expect(
        await eventsHitAt(wayInCard(page, way.id).getByRole("heading")),
      ).toBe(expected);
    }
    expect(await eventsHitAt(page.getByTestId(`${EVENTS_ID}-categories`))).toBe(
      `button:${EVENTS_ID}-connections`,
    );
    // The endpoint is raised above it.
    expect(await eventsHitAt(ingestEndpoint(page))).toBe("code");

    expect(
      await eventsHitAt(page.getByTestId(`${EVENTS_ID}-log-formats`)),
    ).toBe(`button:${EVENTS_ID}-your-logs`);

    // Keyboard: three stops in the order drawn, each ringing its whole card.
    expect(await overlayRing(yourLogsButton(page))).toBe("none");
    await yourLogsButton(page).focus();
    expect(await overlayRing(yourLogsButton(page))).toContain(INDIGO_500_RGB);
    await page.keyboard.press("Tab");
    await expect(connectButton(page)).toBeFocused();
    expect(await overlayRing(connectButton(page))).toContain(INDIGO_500_RGB);
    await page.keyboard.press("Tab");
    await expect(setupGuideButton(page)).toBeFocused();
    expect(await overlayRing(setupGuideButton(page))).toContain(INDIGO_500_RGB);
    expect(await overlayRing(connectButton(page))).toBe("none");
    await page.keyboard.press("Shift+Tab");
    await expect(connectButton(page)).toBeFocused();

    // Hover: the card's border turns indigo.
    await wayInCard(page, "connect").hover({
      position: await spotOnWayIn(
        page,
        "connect",
        wayInDescription(page, "connect"),
      ),
    });
    await expect
      .poll(async (): Promise<string> => {
        return borderColor(wayInCard(page, "connect"));
      })
      .toBe(INDIGO_300_RGB);
    expect(await borderColor(wayInCard(page, "send"))).toBe(GRAY_200_RGB);
  });

  test("Read the setup guide opens the Setup Guide page, and back returns", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page);

    await setupGuideButton(page).click();
    await expectPath(page, DOCUMENTATION_PATH);
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "SECURITY_EVENTS_DOCUMENTATION",
    );
    await expect(page.getByTestId("stub-page")).toHaveText(DOCUMENTATION_PATH);
    await expect(eventsEmptyState(page)).toHaveCount(0);

    await page.goBack();
    await expectPath(page, EVENTS_PATH);
    await expect(eventsEmptyState(page)).toBeVisible({ timeout: 30000 });

    // A click on the card's description counts as the card.
    await clickWayInAt(page, "send", wayInDescription(page, "send"));
    await expectPath(page, DOCUMENTATION_PATH);
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "SECURITY_EVENTS_DOCUMENTATION",
    );
    await page.goBack();
    await expectPath(page, EVENTS_PATH);
    await expect(eventsEmptyState(page)).toBeVisible({ timeout: 30000 });

    // And Enter on the focused action.
    await setupGuideButton(page).focus();
    await page.keyboard.press("Enter");
    await expectPath(page, DOCUMENTATION_PATH);
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "SECURITY_EVENTS_DOCUMENTATION",
    );
  });

  test("anywhere on Pull from a security product opens Connections, and back returns", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page);

    await clickWayInAt(page, "connect", wayInDescription(page, "connect"));
    await expectPath(page, CONNECTIONS_PATH);
    await expect(connectionsEmptyState(page)).toBeVisible({ timeout: 30000 });
    await expect(tiles(page)).toHaveCount(PROVIDERS.length);
    await expect(eventsEmptyState(page)).toHaveCount(0);
    // It is the real Connections page: its table card is there.
    await expect(
      page.getByRole("heading", {
        level: 2,
        name: "Your security tools",
        exact: true,
      }),
    ).toBeVisible();

    await page.goBack();
    await expectPath(page, EVENTS_PATH);
    await expect(eventsEmptyState(page)).toBeVisible({ timeout: 30000 });
    await expect(connectionsEmptyState(page)).toHaveCount(0);

    // The categories line is part of the card too.
    await clickWayInAt(
      page,
      "connect",
      page.getByTestId(`${EVENTS_ID}-categories`),
    );
    await expectPath(page, CONNECTIONS_PATH);
    await expect(connectionsEmptyState(page)).toBeVisible({ timeout: 30000 });
    await page.goBack();
    await expectPath(page, EVENTS_PATH);
    await expect(eventsEmptyState(page)).toBeVisible({ timeout: 30000 });
  });

  test("anywhere on Your logs opens Connections, its switch first, and back returns", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page);
    await expect(yourLogsButton(page)).toHaveText("Turn on Your logs");
    await expect(wayInCard(page, "logs")).toHaveAttribute("data-state", "off");

    await clickWayInAt(page, "logs", wayInDescription(page, "logs"));
    await expectPath(page, CONNECTIONS_PATH);
    // The first thing there is the switch the card offered.
    const toggle: Locator = page.getByRole("switch", {
      name: "Find security events in your logs",
    });
    await expect(toggle).toBeVisible({ timeout: 30000 });
    await expect(toggle).toHaveAttribute("aria-checked", "false");
    await expectAbove(
      page.getByTestId("security-logs-source"),
      page.getByRole("heading", {
        level: 2,
        name: "Your security tools",
        exact: true,
      }),
      "Your logs leads Connections",
    );
    await expect(eventsEmptyState(page)).toHaveCount(0);

    await page.goBack();
    await expectPath(page, EVENTS_PATH);
    await expect(eventsEmptyState(page)).toBeVisible({ timeout: 30000 });

    // And Enter on the focused action.
    await yourLogsButton(page).focus();
    await page.keyboard.press("Enter");
    await expectPath(page, CONNECTIONS_PATH);
  });

  test("Your logs already on: says so, when it last checked, and opens it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page, { logs: "on" });
    const logs: Locator = wayInCard(page, "logs");

    await expect(logs).toHaveAttribute("data-state", "on", { timeout: 30000 });
    await expect(page.getByTestId(`${EVENTS_ID}-logs-on`)).toHaveText("On");
    await expect(page.getByTestId(`${EVENTS_ID}-logs-status`)).toHaveText(
      "Checked 2 minutes ago. No security event found yet.",
    );
    // Not asked to turn on what is on.
    await expect(yourLogsButton(page)).toHaveText(LOGS_OPEN_ACTION);
    await expect(logs.getByRole("button")).toHaveCount(1);
    // The On pill sits beside the title, on its line.
    const [title, pill] = (await boxesInOneFrame([
      logs.getByRole("heading"),
      page.getByTestId(`${EVENTS_ID}-logs-on`),
    ])) as [FrameBox, FrameBox];
    expect(
      Math.abs(title.y + title.height / 2 - (pill.y + pill.height / 2)),
      "pill on the title's line",
    ).toBeLessThanOrEqual(3);
    expect(pill.x).toBeGreaterThanOrEqual(title.x + title.width);

    // Its checks work: nothing failed to say.
    await expect(page.getByTestId(`${EVENTS_ID}-logs-last-error`)).toHaveCount(
      0,
    );

    await screenshot(page, "events-logs-on");

    await yourLogsButton(page).click();
    await expectPath(page, CONNECTIONS_PATH);
    await expect(
      page.getByRole("switch", { name: "Find security events in your logs" }),
    ).toHaveAttribute("aria-checked", "true", { timeout: 30000 });
  });

  /*
   * A check that fails is stamped with when it ran and why
   * (SecurityLogScanner): "Checked 2 minutes ago. No security event found
   * yet." was all the card said while every check failed. It says what
   * Your logs' own card says, Open Your logs under it.
   */
  test("Your logs on, its last check failed: says why, above the way to it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page, { logs: "check-failed" });
    const logs: Locator = wayInCard(page, "logs");

    await expect(logs).toHaveAttribute("data-state", "on", { timeout: 30000 });
    await expect(page.getByTestId(`${EVENTS_ID}-logs-status`)).toHaveText(
      "Checked 2 minutes ago. No security event found yet.",
    );
    const failure: Locator = page.getByTestId(`${EVENTS_ID}-logs-last-error`);

    await expect(failure).toHaveText(
      "The last check failed: Could not read this project's logs: the query took longer than 30 seconds.",
    );
    await expect(yourLogsButton(page)).toHaveText(LOGS_OPEN_ACTION);

    // Under the status, inside the card, above its one action.
    const [status, said, action, card] = (await boxesInOneFrame([
      page.getByTestId(`${EVENTS_ID}-logs-status`),
      failure,
      yourLogsButton(page),
      logs,
    ])) as [FrameBox, FrameBox, FrameBox, FrameBox];

    expect(said.y).toBeGreaterThanOrEqual(status.y + status.height);
    expect(action.y).toBeGreaterThanOrEqual(said.y + said.height);
    expect(said.x).toBeGreaterThanOrEqual(card.x);
    expect(said.x + said.width).toBeLessThanOrEqual(card.x + card.width);

    await screenshot(page, "events-logs-check-failed");
  });

  test("Your logs that cannot be read: the way to it, and nothing claimed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page, { logs: "fail" });
    const logs: Locator = wayInCard(page, "logs");

    await expect(logs).toHaveAttribute("data-state", "unknown", {
      timeout: 30000,
    });
    await expect(yourLogsButton(page)).toHaveText(LOGS_OPEN_ACTION);
    await expect(page.getByTestId(`${EVENTS_ID}-logs-on`)).toHaveCount(0);
    await expect(page.getByTestId(`${EVENTS_ID}-logs-status`)).toHaveCount(0);
    // The page itself carries on: the other two ways in, no error banner.
    await expect(connectButton(page)).toBeVisible();
    await expect(setupGuideButton(page)).toBeVisible();
    await expect(eventsEmptyState(page)).not.toContainText("could not be read");
  });

  test("the endpoint can be clicked and selected without leaving the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page);
    const chip: Locator = ingestEndpoint(page);

    await chip.click();
    expect(new URL(page.url()).pathname).toBe(EVENTS_PATH);
    await expect(eventsEmptyState(page)).toBeVisible();

    await chip.click({ clickCount: 3 });
    const tripleSelection: string = await page.evaluate((): string => {
      return String(window.getSelection() || "");
    });
    expect(tripleSelection).toContain(INGEST_PATH);
    expect(new URL(page.url()).pathname).toBe(EVENTS_PATH);

    // A drag across the path selects that text and nothing navigates.
    await page.evaluate((): void => {
      window.getSelection()?.removeAllRanges();
    });
    const pathBox: Box = await viewportBox(chip.locator("span").nth(1));
    await page.mouse.move(pathBox.x + 1, pathBox.y + pathBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(
      pathBox.x + pathBox.width - 1,
      pathBox.y + pathBox.height / 2,
      { steps: 8 },
    );
    await page.mouse.up();
    const dragSelection: string = await page.evaluate((): string => {
      return String(window.getSelection() || "");
    });
    expect(dragSelection.length).toBeGreaterThan(10);
    expect(INGEST_PATH).toContain(dragSelection.trim());
    expect(new URL(page.url()).pathname).toBe(EVENTS_PATH);
    await expect(eventsEmptyState(page)).toBeVisible();
  });

  test("dark theme: the cards sit on the list surface with readable text", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page, { theme: "dark", width: 1440, height: 1000 });
    await expect(page.locator("html")).toHaveClass(/(^|\s)dark(\s|$)/);
    const root: Locator = eventsEmptyState(page);

    const surface: string = await backgroundColor(eventsListCard(page));
    expect(surface).not.toBe(WHITE_RGB);
    expect(luminance(surface), "list surface is dark").toBeLessThan(0.05);
    for (const way of WAYS_IN) {
      expect(await backgroundColor(wayInCard(page, way.id))).toBe(surface);
    }
    const paints: Array<Paint> = await paintOf(root);
    expect(
      paints.filter((paint: Paint): boolean => {
        return paint.background === WHITE_RGB;
      }),
      "white backgrounds",
    ).toEqual([]);
    expect(
      paints.filter((paint: Paint): boolean => {
        return paint.color === GRAY_900_RGB;
      }),
      "near-black text",
    ).toEqual([]);
    expect(await lowContrastText(root, MIN_CONTRAST)).toEqual([]);
    // The chip is a shade off the card, not a white pill.
    expect(await backgroundColor(ingestEndpoint(page))).not.toBe(surface);
    expect(luminance(await backgroundColor(ingestEndpoint(page)))).toBeLessThan(
      0.1,
    );
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshot(page, "events-dark");
  });

  test("768: the cards fit the list card without scrolling sideways", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEvents(page, { width: 768, height: 1024 });
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    const listCard: Locator = eventsListCard(page);

    // 768 is md: the sidebar is back beside the list and the toggle is gone.
    await expect(filtersToggle(page)).toBeHidden();
    const sidebar: Locator = await filtersSidebar(page);
    await expect(sidebar).toBeVisible();
    const [sidebarBox, listCardBox] = (await boxesInOneFrame([
      sidebar,
      listCard,
    ])) as [FrameBox, FrameBox];
    expect(
      sidebarBox.x + sidebarBox.width,
      "filters to the left of the list",
    ).toBeLessThanOrEqual(listCardBox.x);

    for (const way of WAYS_IN) {
      await expectInside(wayInCard(page, way.id), listCard, way.title);
      await expectInside(
        wayInCard(page, way.id).getByRole("button"),
        wayInCard(page, way.id),
        `${way.title} action`,
      );
    }
    await expectInside(ingestEndpoint(page), wayInCard(page, "send"), "chip");
    const listScroll: number = await listCard.evaluate(
      (element: Element): number => {
        return element.scrollWidth - element.clientWidth;
      },
    );
    expect(listScroll, "list card scrolls sideways").toBeLessThanOrEqual(1);

    // Side by side or stacked, but never overlapping, and the same width.
    const [send, connect, logs] = (await boxesInOneFrame([
      wayInCard(page, "send"),
      wayInCard(page, "connect"),
      wayInCard(page, "logs"),
    ])) as [FrameBox, FrameBox, FrameBox];
    const sideBySide: boolean = Math.abs(send.y - connect.y) <= 1;
    if (sideBySide) {
      expect(connect.x + connect.width).toBeLessThanOrEqual(send.x);
    } else {
      expect(connect.y + connect.height).toBeLessThanOrEqual(send.y);
    }
    expect(Math.abs(send.width - connect.width)).toBeLessThanOrEqual(1);
    // Your logs leads above them, never beside one with a hole by the other.
    expect(logs.y + logs.height).toBeLessThanOrEqual(
      Math.min(connect.y, send.y),
    );
  });

  /*
   * Below md the TelemetryViewer stacks its facet sidebar above the list,
   * folded behind a "Filters" toggle, and wraps its toolbar. The list and
   * its empty state used to share a row with the 14rem sidebar at every
   * width, which left them about 110px on a phone: one word per line, and
   * a pagination footer that scrolled the page sideways. Now the list gets
   * the page's full width and nothing sticks out.
   */
  test("390: the list gets the full width, the filters fold above it, nothing scrolls sideways", async ({
    page,
  }: {
    page: Page;
  }) => {
    const width: number = 390;
    await openEvents(page, { width, height: 844 });
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    const root: Locator = eventsEmptyState(page);
    const listCard: Locator = eventsListCard(page);

    // Folded by default: the toggle shows, the sidebar does not.
    const toggle: Locator = filtersToggle(page);
    await expect(toggle).toBeVisible();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    const sidebar: Locator = await filtersSidebar(page);
    await expect(sidebar).toBeHidden();

    /*
     * The list card is the main area's whole width, most of the phone's.
     * The page's own box is read in the frame too: it sits at minus the
     * scroll, so the list less it is where the list is in the document.
     */
    const heading: Locator = root.getByRole("heading", { level: 3 });
    const [list, main, headingBox, pageBox] = (await boxesInOneFrame([
      listCard,
      eventsMainArea(page),
      heading,
      page.locator("html"),
    ])) as [FrameBox, FrameBox, FrameBox, FrameBox];
    expect(
      Math.abs(list.x - main.x),
      "list starts where the row does",
    ).toBeLessThanOrEqual(1);
    expect(
      Math.abs(list.width - main.width),
      "list as wide as the main area",
    ).toBeLessThanOrEqual(1);
    expect(list.width, "list not squeezed by the sidebar").toBeGreaterThan(
      width - 80,
    );
    expect(list.x - pageBox.x + list.width).toBeLessThanOrEqual(width);
    const listScroll: number = await listCard.evaluate(
      (element: Element): number => {
        return element.scrollWidth - element.clientWidth;
      },
    );
    expect(listScroll, "list card scrolls sideways").toBeLessThanOrEqual(1);

    // The header reads normally: a one-line heading, centred on the card.
    const headingLines: number = await heading.evaluate(
      (element: Element): number => {
        return Math.round(
          element.getBoundingClientRect().height /
            parseFloat(getComputedStyle(element).lineHeight),
        );
      },
    );
    expect(headingLines, "heading lines").toBe(1);
    expect(
      Math.abs(centreX(headingBox) - centreX(list)),
      "heading centred on the list card",
    ).toBeLessThanOrEqual(2);

    // The three cards stack, in order, each the list's width less its gutters.
    const [logs, send, connect] = (await boxesInOneFrame([
      wayInCard(page, "logs"),
      wayInCard(page, "send"),
      wayInCard(page, "connect"),
    ])) as [FrameBox, FrameBox, FrameBox];
    expect(logs.y + logs.height, "Your logs first").toBeLessThanOrEqual(
      connect.y,
    );
    expect(connect.y + connect.height, "cards stacked").toBeLessThanOrEqual(
      send.y,
    );
    expect(Math.abs(send.x - connect.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(logs.x - connect.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(send.width - connect.width)).toBeLessThanOrEqual(1);
    expect(Math.abs(logs.width - connect.width)).toBeLessThanOrEqual(1);
    expect(send.width, "cards use the list's width").toBeGreaterThan(
      list.width - 64,
    );
    for (const way of WAYS_IN) {
      const card: Locator = wayInCard(page, way.id);
      await expectInside(card, listCard, way.title);
      await expectInside(card.getByRole("button"), card, `${way.title} action`);
      // The title stays beside its badge instead of wrapping under it.
      const [badge, title] = (await boxesInOneFrame([
        card.locator("div[aria-hidden='true']").first(),
        card.getByRole("heading"),
      ])) as [FrameBox, FrameBox];
      expect(
        Math.abs(title.y + title.height / 2 - (badge.y + badge.height / 2)),
        `${way.title} title beside its badge`,
      ).toBeLessThanOrEqual(2);
    }
    await expectInside(ingestEndpoint(page), wayInCard(page, "send"), "chip");

    // The pagination stays inside the card, under the empty state.
    const pagination: Locator = listCard.getByTestId("telemetry-pagination");
    await expectInside(pagination, listCard, "pagination");
    await expectAbove(root, pagination, "empty state above the pagination");

    await screenshot(page, "events-mobile");

    // Unfolded, the sidebar sits above the list at the same width.
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(sidebar).toBeVisible();
    await expectAbove(sidebar, listCard, "filters above the list");
    const [sidebarBox, unfoldedListBox] = (await boxesInOneFrame([
      sidebar,
      listCard,
    ])) as [FrameBox, FrameBox];
    expect(
      Math.abs(sidebarBox.width - main.width),
      "filters as wide as the list",
    ).toBeLessThanOrEqual(1);
    expect(
      Math.abs(unfoldedListBox.width - list.width),
      "list keeps its width",
    ).toBeLessThanOrEqual(1);
    await expect(root).toBeVisible();
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(sidebar).toBeHidden();
  });
});

/*
 * ---------------------------------------------------------------------------
 * An event's Connected tab (?events=one)
 * ---------------------------------------------------------------------------
 *
 * The drawer of the window's one event - Defender's encoded PowerShell on
 * web-03, by k.morgan@acme-commerce.example from 203.0.113.30 - and its
 * Connected tab: what the event names in the rest of OneUptime, looked up
 * only once the tab is opened, in the hour around the event, each record
 * whole inside the drawer at a laptop's width and a phone's, light and dark.
 */

// ?events=one's event: twenty minutes before NOW.
const EVENT_TIME: string = "2026-09-22T11:40:00.000Z";
// The records ConnectionsFixture.js lays out.
const WEB_03_ID: string = "2d000000-0000-4000-8000-000000000002";
const KAI_ID: string = "80000000-0000-4000-8000-000000000021";
const WEB_03_STAGING: string = "web-03.staging.acme-commerce.example";

function eventDrawer(page: Page): Locator {
  return page.getByTestId("security-event-detail-panel");
}

function drawerTab(page: Page, name: string): Locator {
  return eventDrawer(page).getByRole("tab", { name, exact: true });
}

function connectedRecords(page: Page): Locator {
  return eventDrawer(page).getByTestId("security-connected-record");
}

// A record's line, by the name it is drawn with.
function connectedRecord(page: Page, name: string): Locator {
  return connectedRecords(page).filter({
    has: page.getByTestId("security-connected-record-name").getByText(name, {
      exact: true,
    }),
  });
}

async function connectedNames(page: Page): Promise<Array<string>> {
  return (
    await eventDrawer(page)
      .getByTestId("security-connected-record-name")
      .allInnerTexts()
  ).map((text: string): string => {
    return text.trim();
  });
}

function connectionReads(state: FixtureState): Array<RecordedApiRequest> {
  return state.apiRequests.filter((request: RecordedApiRequest): boolean => {
    return (
      request.method === "POST" &&
      new URL(request.url).pathname.endsWith("/security-case/connections")
    );
  });
}

async function openEventDrawer(
  page: Page,
  options: OpenOptions = {},
): Promise<void> {
  await open(page, EVENTS_PATH, { ...options, events: "one" });
  const row: Locator = page.getByTestId("security-event-row");
  await expect(row).toHaveCount(1, { timeout: 30000 });
  await row.click();
  // The panel is fixed to the window's edge: its wrapper has no box of its own.
  await expect(page.getByTestId("telemetry-detail-panel")).toBeVisible();
}

async function openConnectedTab(page: Page): Promise<void> {
  await drawerTab(page, "Connected").click();
  await expect(connectedRecords(page).first()).toBeVisible({
    timeout: 30000,
  });
}

/*
 * The parts of the tab's records that run past the drawer's edges, or are
 * cut off inside a box that hides what overflows it: none may be.
 */
async function recordPartsCutOff(page: Page): Promise<Array<string>> {
  return page
    .getByTestId("telemetry-detail-panel")
    .evaluate((panel: Element): Array<string> => {
      const edge: DOMRect = panel.getBoundingClientRect();
      const problems: Array<string> = [];

      panel
        .querySelectorAll(
          "[data-testid='security-connected-record'], [data-testid='security-connected-record'] *, [data-testid='security-telemetry-mentions'] *",
        )
        .forEach((element: Element): void => {
          const box: DOMRect = element.getBoundingClientRect();
          const text: string = (element.textContent || "").trim().slice(0, 40);

          if (box.width === 0 || box.height === 0) {
            return;
          }

          if (box.left < edge.left - 1 || box.right > edge.right + 1) {
            problems.push(
              `${element.tagName.toLowerCase()} "${text}" ${Math.round(box.left)}-${Math.round(box.right)} outside ${Math.round(edge.left)}-${Math.round(edge.right)}`,
            );
          }

          const style: CSSStyleDeclaration = getComputedStyle(element);
          const hides: boolean = ["hidden", "clip"].includes(style.overflowX);

          if (hides && element.scrollWidth > element.clientWidth + 1) {
            problems.push(
              `${element.tagName.toLowerCase()} "${text}" cut off: ${element.scrollWidth} in ${element.clientWidth}`,
            );
          }
        });

      return problems;
    });
}

test.describe("an event's Connected tab", () => {
  test("is read only when it is opened: the host by its name and address, its staging namesake as a possible match, the member by email", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openEventDrawer(page);
    await expect(drawerTab(page, "Overview")).toHaveAttribute(
      "aria-selected",
      "true",
    );
    // The drawer opens on Overview: nothing has been looked up yet.
    expect(connectionReads(await fixture(page))).toEqual([]);

    await openConnectedTab(page);
    await expect(drawerTab(page, "Connected")).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // One read, of what the event names, at its time.
    const reads: Array<RecordedApiRequest> = connectionReads(
      await fixture(page),
    );
    expect(reads).toHaveLength(1);
    expect(reads[0]!.body).toEqual({
      entities: [
        { type: "User", value: "k.morgan@acme-commerce.example" },
        { type: "Host", value: "web-03" },
        { type: "IP Address", value: "203.0.113.30" },
      ],
      time: EVENT_TIME,
    });

    // Exact first - a host, then a member - and the possible match last.
    expect(await connectedNames(page)).toEqual([
      "web-03",
      "Kai Morgan",
      WEB_03_STAGING,
    ]);

    const web03: Locator = connectedRecord(page, "web-03");
    await expect(web03).toHaveAttribute("data-kind", "Host");
    await expect(web03).toHaveAttribute("data-certainty", "Exact");
    await expect(
      web03.getByTestId("security-connected-record-reason"),
    ).toContainText("Named web-03, the name it reports.");
    expect(
      await web03
        .getByTestId("security-connected-record-name")
        .getAttribute("href"),
    ).toBe(`${DASHBOARD}/host/${WEB_03_ID}`);
    await expect(web03.getByTestId("security-connected-possible")).toHaveCount(
      0,
    );

    // Its logs, on the host and the hour around the event, ending by now.
    const logs: URL = new URL(
      (await web03
        .getByTestId("security-connected-signal-links")
        .getByRole("link", { name: "Logs" })
        .getAttribute("href"))!,
      `http://127.0.0.1:${PORT}`,
    );
    expect(logs.pathname).toBe(`${DASHBOARD}/logs`);
    expect(JSON.parse(logs.searchParams.get("filters") || "[]")).toEqual([
      ["hostId", [WEB_03_ID]],
    ]);
    expect(new Date(logs.searchParams.get("start")!).toISOString()).toBe(
      "2026-09-22T11:10:00.000Z",
    );
    expect(new Date(logs.searchParams.get("end")!).toISOString()).toBe(
      NOW.toISOString(),
    );
    // What is going on there: its two open incidents and three monitors.
    await expect(
      web03.getByTestId("security-connected-incidents"),
    ).toContainText("2 active incidents");
    await expect(
      web03.getByTestId("security-connected-monitors"),
    ).toContainText("Watched by 3 monitors");

    const kai: Locator = connectedRecord(page, "Kai Morgan");
    await expect(kai).toHaveAttribute("data-kind", "User");
    await expect(kai).toHaveAttribute("data-certainty", "Exact");
    await expect(
      kai.getByTestId("security-connected-record-reason"),
    ).toHaveText("Named by k.morgan@acme-commerce.example, their email.");
    expect(
      await kai
        .getByTestId("security-connected-record-name")
        .getAttribute("href"),
    ).toBe(`${DASHBOARD}/users/${KAI_ID}`);

    const staging: Locator = connectedRecord(page, WEB_03_STAGING);
    await expect(staging).toHaveAttribute("data-certainty", "Possible");
    await expect(
      staging.getByTestId("security-connected-record-reason"),
    ).toHaveText(
      `Named web-03, a short or full form of its name ${WEB_03_STAGING}. Another machine may share it.`,
    );
    await expect(staging.getByTestId("security-connected-possible")).toHaveText(
      "Possible match",
    );

    // Everything it names was found: no "no matching record" line.
    await expect(
      eventDrawer(page).getByTestId("security-connected-not-found"),
    ).toHaveCount(0);
    await expect(
      eventDrawer(page).getByTestId("security-connected-window"),
    ).toContainText("Signals from");

    /*
     * Under the records, where what it names appears in the logs and traces
     * of the same hour - its email and its address; web-03 is a bare name,
     * which its record answers for. One read, of the same values and time.
     */
    const telemetry: Locator = eventDrawer(page).getByTestId(
      "security-telemetry-mentions",
    );
    await expect(telemetry.getByTestId("security-telemetry-value")).toHaveCount(
      2,
      { timeout: 30000 },
    );
    const telemetryReads: Array<RecordedApiRequest> = (
      await fixture(page)
    ).apiRequests.filter((request: RecordedApiRequest): boolean => {
      return (
        request.method === "POST" &&
        new URL(request.url).pathname.endsWith(
          "/security-case/connections/telemetry",
        )
      );
    });
    expect(telemetryReads).toHaveLength(1);
    expect(telemetryReads[0]!.body).toEqual({
      entities: reads[0]!.body!["entities"],
      time: EVENT_TIME,
    });

    const kaiLines: Locator = telemetry
      .getByTestId("security-telemetry-value")
      .filter({
        has: page
          .getByTestId("security-telemetry-value-name")
          .getByText("k.morgan@acme-commerce.example", { exact: true }),
      });
    await expect(
      kaiLines
        .getByTestId("security-telemetry-logs")
        .getByTestId("security-connected-fact-label"),
    ).toHaveText("In 3 log lines");
    await expect(
      kaiLines
        .getByTestId("security-telemetry-spans")
        .getByTestId("security-connected-fact-label"),
    ).toHaveText("In 5 spans");
    const web03Lines: Locator = telemetry
      .getByTestId("security-telemetry-value")
      .filter({
        has: page
          .getByTestId("security-telemetry-value-name")
          .getByText("203.0.113.30", { exact: true }),
      });
    await expect(web03Lines.getByTestId("security-telemetry-place")).toHaveText(
      /In the message\s*60/,
    );
    expect(
      JSON.parse(
        new URL(
          (await web03Lines
            .getByTestId("security-telemetry-place")
            .getAttribute("href"))!,
          `http://127.0.0.1:${PORT}`,
        ).searchParams.get("filters") || "[]",
      ),
    ).toEqual([["body", ["203.0.113.30"]]]);
  });

  for (const view of [
    { width: 1280, theme: "light" as const },
    { width: 1280, theme: "dark" as const },
    { width: 390, theme: "light" as const },
    { width: 390, theme: "dark" as const },
  ]) {
    test(`at ${view.width}, ${view.theme}, every record reads whole inside the drawer`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openEventDrawer(page, {
        width: view.width,
        height: view.width === 390 ? 844 : 1000,
        theme: view.theme,
      });
      await openConnectedTab(page);
      await expect(connectedRecords(page)).toHaveCount(3);

      await expectNoSidewaysScroll(page, { tolerance: 1 });
      const panel: Box = await viewportBox(
        page.getByTestId("telemetry-detail-panel"),
      );
      expect(panel.x, "drawer's left edge").toBeGreaterThanOrEqual(-1);
      expect(panel.x + panel.width, "drawer's right edge").toBeLessThanOrEqual(
        view.width + 1,
      );
      expect(await recordPartsCutOff(page)).toEqual([]);

      // Every name, sentence and fact readable on the drawer's surface.
      const signals: Locator = eventDrawer(page).getByTestId(
        "security-connected-signals",
      );
      expect(await lowContrastText(signals, MIN_CONTRAST)).toEqual([]);
      if (view.theme === "dark") {
        const white: Array<string> = await signals.evaluate(
          (root: Element, whiteRgb: string): Array<string> => {
            return Array.from(root.querySelectorAll("*"))
              .filter((element: Element): boolean => {
                return getComputedStyle(element).backgroundColor === whiteRgb;
              })
              .map((element: Element): string => {
                return `${element.tagName.toLowerCase()} "${(element.textContent || "").trim().slice(0, 40)}"`;
              });
          },
          WHITE_RGB,
        );
        expect(white, "white surfaces in the dark theme").toEqual([]);
      }

      await screenshot(
        page,
        `events-connected-tab-${view.width}${view.theme === "dark" ? "-dark" : ""}`,
        { fullPage: false },
      );
    });
  }
});
